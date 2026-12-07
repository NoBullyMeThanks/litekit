use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use image::imageops::FilterType;
use image::{Rgb, RgbImage};
use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;
use serde::{Deserialize, Serialize};

use super::manager::{ocr_ppocr_dir, onnxruntime_dll};

static ORT_ENV: OnceLock<Result<Environment, String>> = OnceLock::new();

fn ensure_ort_env(models_root: &Path) -> Result<Environment, String> {
    let dll = onnxruntime_dll(models_root);
    let res = ORT_ENV.get_or_init(|| {
        if !dll.exists() {
            return Err(format!(
                "未找到 onnxruntime.dll（{}），请先下载 Whisper Turbo 或 PP-OCRv4 模型包",
                dll.display()
            ));
        }
        let env = ort::init_from(&dll)
            .map_err(|e| format!("初始化 ONNX Runtime 动态库失败: {e}"))?
            .build()
            .map_err(|e| format!("构建 ONNX Runtime 环境失败: {e}"))?;
        Ok(env)
    });
    res.clone()
}

const DET_MAX_SIDE: u32 = 960;
const DET_THRESH: f32 = 0.30;
const DET_BOX_THRESH: f32 = 0.48;
const DET_UNCLIP_RATIO: f32 = 1.65;
const REC_IMG_H: u32 = 48;
const REC_MAX_W: u32 = 1600;
const REC_SCORE_THRESH: f32 = 0.45;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrLine {
    pub text: String,
    pub score: f32,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrRecognition {
    pub text: String,
    pub lines: Vec<OcrLine>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Copy)]
struct TextBox {
    x1: u32,
    y1: u32,
    x2: u32,
    y2: u32,
}

/// 纯本地离线 PP-OCRv4 (Mobile ONNX) 文字检测与识别引擎。
/// 复用已有 `onnxruntime.dll`，零 Python、零云端、模型总计仅 ~15 MB。
pub struct PpOcrV4Engine {
    _env: Environment,
    det: Mutex<Session>,
    rec: Mutex<Session>,
    /// 索引 0 为 CTC blank ("")，1..=N 为 ppocr_keys_v1.txt，末尾追加空格字符 " "
    vocab: Vec<String>,
}

impl PpOcrV4Engine {
    pub fn load(models_root: &Path) -> Result<Self, String> {
        let env = ensure_ort_env(models_root)?;
        let dir = ocr_ppocr_dir(models_root);
        let det_path = dir.join("det.onnx");
        let rec_path = dir.join("rec.onnx");
        let keys_path = dir.join("keys.txt");

        if !det_path.exists() || !rec_path.exists() || !keys_path.exists() {
            return Err("未找到 PP-OCRv4 离线识字模型，请先在「引擎与模型」页一键下载（15 MB）".into());
        }

        let det = Session::builder(&env)
            .map_err(|e| format!("创建 OCR 检测会话失败: {e}"))?
            .with_intra_threads(4)
            .map_err(|e| format!("设置 OCR 检测线程数失败: {e}"))?
            .commit_from_file(&det_path)
            .map_err(|e| format!("加载 PP-OCRv4 检测模型失败: {e}"))?;

        let rec = Session::builder(&env)
            .map_err(|e| format!("创建 OCR 识别会话失败: {e}"))?
            .with_intra_threads(4)
            .map_err(|e| format!("设置 OCR 识别线程数失败: {e}"))?
            .commit_from_file(&rec_path)
            .map_err(|e| format!("加载 PP-OCRv4 识别模型失败: {e}"))?;

        let raw_keys = std::fs::read_to_string(&keys_path)
            .map_err(|e| format!("读取 OCR 词表失败: {e}"))?;
        let mut vocab = Vec::with_capacity(6700);
        vocab.push(String::new()); // 0: CTC blank
        for line in raw_keys.lines() {
            let trimmed = line.trim_end_matches('\r');
            if !trimmed.is_empty() {
                vocab.push(trimmed.to_string());
            }
        }
        vocab.push(" ".to_string()); // PaddleOCR use_space_char=True

        Ok(Self {
            _env: env,
            det: Mutex::new(det),
            rec: Mutex::new(rec),
            vocab,
        })
    }

    pub fn recognize_png(&self, png_bytes: &[u8]) -> Result<OcrRecognition, String> {
        let img = image::load_from_memory(png_bytes)
            .map_err(|e| format!("解码 OCR 图像失败: {e}"))?
            .to_rgb8();
        self.recognize_rgb(&img)
    }

    pub fn recognize_rgba(&self, rgba: &[u8], width: u32, height: u32) -> Result<OcrRecognition, String> {
        let expected = (width as usize).saturating_mul(height as usize).saturating_mul(4);
        if width == 0 || height == 0 || rgba.len() < expected {
            return Err("OCR 输入图像尺寸无效".into());
        }
        let mut rgb = RgbImage::new(width, height);
        for (idx, px) in rgb.pixels_mut().enumerate() {
            let base = idx * 4;
            *px = Rgb([rgba[base], rgba[base + 1], rgba[base + 2]]);
        }
        self.recognize_rgb(&rgb)
    }

    pub fn recognize_rgb(&self, img: &RgbImage) -> Result<OcrRecognition, String> {
        let t0 = std::time::Instant::now();
        let (orig_w, orig_h) = img.dimensions();
        if orig_w < 4 || orig_h < 4 {
            return Ok(OcrRecognition {
                text: String::new(),
                lines: Vec::new(),
                elapsed_ms: t0.elapsed().as_millis() as u64,
            });
        }

        // 若截图非常小（如单行小字字幕），先轻度放大 2 倍提升检测与识别召回率
        let (work_img, upscale) = if orig_h < 48 && orig_w < 800 {
            let up = image::imageops::resize(img, orig_w * 2, orig_h * 2, FilterType::Triangle);
            (up, 2.0f32)
        } else {
            (img.clone(), 1.0f32)
        };

        let mut boxes = self.detect_text_boxes(&work_img)?;
        if boxes.is_empty() && work_img.height() <= 140 && work_img.width() <= 2400 {
            // 极紧凑单行选区兜底：直接整块送入识别网络
            boxes.push(TextBox {
                x1: 0,
                y1: 0,
                x2: work_img.width(),
                y2: work_img.height(),
            });
        }

        let mut recognized: Vec<OcrLine> = Vec::with_capacity(boxes.len());
        for b in boxes {
            let bw = b.x2.saturating_sub(b.x1);
            let bh = b.y2.saturating_sub(b.y1);
            if bw < 4 || bh < 4 {
                continue;
            }
            let crop = image::imageops::crop_imm(&work_img, b.x1, b.y1, bw, bh).to_image();
            if let Ok((text, score)) = self.recognize_crop(&crop) {
                let clean = text.trim();
                if !clean.is_empty() && score >= REC_SCORE_THRESH {
                    recognized.push(OcrLine {
                        text: clean.to_string(),
                        score,
                        x: (b.x1 as f32 / upscale).round() as u32,
                        y: (b.y1 as f32 / upscale).round() as u32,
                        w: (bw as f32 / upscale).round().max(1.0) as u32,
                        h: (bh as f32 / upscale).round().max(1.0) as u32,
                    });
                }
            }
        }

        let merged_text = join_ocr_lines(&recognized);
        Ok(OcrRecognition {
            text: merged_text,
            lines: recognized,
            elapsed_ms: t0.elapsed().as_millis() as u64,
        })
    }

    fn detect_text_boxes(&self, img: &RgbImage) -> Result<Vec<TextBox>, String> {
        let (orig_w, orig_h) = img.dimensions();
        let max_side = orig_w.max(orig_h);
        let ratio = if max_side > DET_MAX_SIDE {
            DET_MAX_SIDE as f32 / max_side as f32
        } else {
            1.0
        };

        let rw = ((orig_w as f32 * ratio).round() as u32).max(16);
        let rh = ((orig_h as f32 * ratio).round() as u32).max(16);
        let det_w = rw.div_ceil(32) * 32;
        let det_h = rh.div_ceil(32) * 32;

        let resized = if rw == orig_w && rh == orig_h {
            img.clone()
        } else {
            image::imageops::resize(img, rw, rh, FilterType::Triangle)
        };

        // PaddleOCR DBNet 预处理：BGR 通道 + ImageNet 均值方差归一化，边缘补零对齐 32 倍数
        const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
        const STD: [f32; 3] = [0.229, 0.224, 0.225];
        let plane = (det_w * det_h) as usize;
        let mut input = vec![0.0f32; 3 * plane];

        for y in 0..rh {
            for x in 0..rw {
                let p = resized.get_pixel(x, y).0; // RGB
                let idx = (y * det_w + x) as usize;
                // BGR 顺序
                let b = p[2] as f32 / 255.0;
                let g = p[1] as f32 / 255.0;
                let r = p[0] as f32 / 255.0;
                input[idx] = (b - MEAN[0]) / STD[0];
                input[plane + idx] = (g - MEAN[1]) / STD[1];
                input[2 * plane + idx] = (r - MEAN[2]) / STD[2];
            }
        }

        let (prob_h, prob_w, prob_map) = {
            let mut det = self
                .det
                .lock()
                .map_err(|_| "OCR 检测会话锁异常".to_string())?;
            let tensor = Tensor::from_array(([1usize, 3, det_h as usize, det_w as usize], input))
                .map_err(|e| format!("构造 OCR 检测输入张量失败: {e}"))?;
            let outputs = det
                .run(ort::inputs![tensor])
                .map_err(|e| format!("OCR 检测模型推理失败: {e}"))?;
            let (shape, slice) = outputs[0]
                .try_extract_tensor::<f32>()
                .map_err(|e| format!("读取 OCR 检测输出失败: {e}"))?;
            if shape.len() != 4 {
                return Err(format!("意外的 OCR 检测输出维度: {shape:?}"));
            }
            (shape[2] as usize, shape[3] as usize, slice.to_vec())
        };

        let valid_w = (rw as usize).min(prob_w);
        let valid_h = (rh as usize).min(prob_h);
        let scale_x = orig_w as f32 / valid_w as f32;
        let scale_y = orig_h as f32 / valid_h as f32;

        // 连通域标记提取文本框 + DBNet Unclip 扩张
        let mut visited = vec![false; valid_w * valid_h];
        let mut queue = VecDeque::with_capacity(256);
        let mut boxes = Vec::new();

        for sy in 0..valid_h {
            for sx in 0..valid_w {
                let v_idx = sy * valid_w + sx;
                if visited[v_idx] || prob_map[sy * prob_w + sx] < DET_THRESH {
                    continue;
                }
                visited[v_idx] = true;
                queue.clear();
                queue.push_back((sx, sy));

                let mut min_x = sx;
                let mut max_x = sx;
                let mut min_y = sy;
                let mut max_y = sy;
                let mut area: usize = 0;
                let mut prob_sum: f32 = 0.0;

                while let Some((cx, cy)) = queue.pop_front() {
                    area += 1;
                    prob_sum += prob_map[cy * prob_w + cx];
                    if cx < min_x {
                        min_x = cx;
                    }
                    if cx > max_x {
                        max_x = cx;
                    }
                    if cy < min_y {
                        min_y = cy;
                    }
                    if cy > max_y {
                        max_y = cy;
                    }

                    let neighbors = [
                        (cx.wrapping_sub(1), cy),
                        (cx + 1, cy),
                        (cx, cy.wrapping_sub(1)),
                        (cx, cy + 1),
                    ];
                    for (nx, ny) in neighbors {
                        if nx < valid_w && ny < valid_h {
                            let n_idx = ny * valid_w + nx;
                            if !visited[n_idx] && prob_map[ny * prob_w + nx] >= DET_THRESH {
                                visited[n_idx] = true;
                                queue.push_back((nx, ny));
                            }
                        }
                    }
                }

                let bw = max_x - min_x + 1;
                let bh = max_y - min_y + 1;
                if area < 10 || bw < 3 || bh < 3 {
                    continue;
                }
                let mean_score = prob_sum / area as f32;
                if mean_score < DET_BOX_THRESH {
                    continue;
                }

                // DBNet 标准 Unclip 距离：d = area * unclip_ratio / perimeter
                let perimeter = 2.0 * (bw as f32 + bh as f32);
                let expand = (area as f32 * DET_UNCLIP_RATIO / perimeter).max(2.0);
                let ex_x = (expand * 1.18).min(bw as f32 * 0.6 + 12.0);
                let ex_y = (expand * 0.95).min(bh as f32 * 0.65 + 10.0);

                let x1 = ((min_x as f32 - ex_x).max(0.0) * scale_x).floor() as u32;
                let y1 = ((min_y as f32 - ex_y).max(0.0) * scale_y).floor() as u32;
                let x2 = (((max_x as f32 + 1.0 + ex_x) * scale_x).ceil() as u32).min(orig_w);
                let y2 = (((max_y as f32 + 1.0 + ex_y) * scale_y).ceil() as u32).min(orig_h);

                if x2 > x1 + 3 && y2 > y1 + 3 {
                    boxes.push(TextBox { x1, y1, x2, y2 });
                }
            }
        }

        sort_boxes_reading_order(&mut boxes);
        Ok(boxes)
    }

    fn recognize_crop(&self, crop: &RgbImage) -> Result<(String, f32), String> {
        let (cw, ch) = crop.dimensions();
        if cw < 2 || ch < 2 {
            return Ok((String::new(), 0.0));
        }

        let target_w = (((cw as f32 / ch as f32) * REC_IMG_H as f32).round() as u32)
            .clamp(16, REC_MAX_W);
        let resized = image::imageops::resize(crop, target_w, REC_IMG_H, FilterType::Triangle);

        let plane = (REC_IMG_H * target_w) as usize;
        let mut input = vec![0.0f32; 3 * plane];
        for y in 0..REC_IMG_H {
            for x in 0..target_w {
                let p = resized.get_pixel(x, y).0; // RGB
                let idx = (y * target_w + x) as usize;
                // PP-OCRv4 Rec 归一化：BGR 通道，(v / 255.0 - 0.5) / 0.5
                input[idx] = (p[2] as f32 / 255.0 - 0.5) / 0.5;
                input[plane + idx] = (p[1] as f32 / 255.0 - 0.5) / 0.5;
                input[2 * plane + idx] = (p[0] as f32 / 255.0 - 0.5) / 0.5;
            }
        }

        let (timesteps, classes, probs) = {
            let mut rec = self
                .rec
                .lock()
                .map_err(|_| "OCR 识别会话锁异常".to_string())?;
            let tensor =
                Tensor::from_array(([1usize, 3, REC_IMG_H as usize, target_w as usize], input))
                    .map_err(|e| format!("构造 OCR 识别输入张量失败: {e}"))?;
            let outputs = rec
                .run(ort::inputs![tensor])
                .map_err(|e| format!("OCR 识别模型推理失败: {e}"))?;
            let (shape, slice) = outputs[0]
                .try_extract_tensor::<f32>()
                .map_err(|e| format!("读取 OCR 识别输出失败: {e}"))?;
            if shape.len() != 3 {
                return Err(format!("意外的 OCR 识别输出维度: {shape:?}"));
            }
            (shape[1] as usize, shape[2] as usize, slice.to_vec())
        };

        // CTC Greedy Decode
        let mut text = String::new();
        let mut prev_idx: usize = 0;
        let mut score_sum: f32 = 0.0;
        let mut char_count: usize = 0;

        for t in 0..timesteps {
            let row = &probs[t * classes..(t + 1) * classes];
            let mut best_idx = 0usize;
            let mut best_val = f32::NEG_INFINITY;
            for (c, &v) in row.iter().enumerate() {
                if v > best_val {
                    best_val = v;
                    best_idx = c;
                }
            }
            if best_idx != 0 && best_idx != prev_idx {
                if let Some(ch) = self.vocab.get(best_idx) {
                    text.push_str(ch);
                    score_sum += best_val;
                    char_count += 1;
                }
            }
            prev_idx = best_idx;
        }

        let avg_score = if char_count > 0 {
            score_sum / char_count as f32
        } else {
            0.0
        };
        Ok((text, avg_score))
    }
}

fn sort_boxes_reading_order(boxes: &mut [TextBox]) {
    boxes.sort_by_key(|b| (b.y1, b.x1));
    // 同一行内按 x1 从左到右冒泡调整（允许行内垂直中心误差 <= 0.5 * 行高）
    let n = boxes.len();
    for i in 0..n {
        for j in (i + 1)..n {
            let a = boxes[i];
            let b = boxes[j];
            let ha = (a.y2 - a.y1) as f32;
            let hb = (b.y2 - b.y1) as f32;
            let ca = (a.y1 + a.y2) as f32 * 0.5;
            let cb = (b.y1 + b.y2) as f32 * 0.5;
            if (ca - cb).abs() <= ha.min(hb) * 0.55 && b.x1 < a.x1 {
                boxes.swap(i, j);
            }
        }
    }
}

fn join_ocr_lines(lines: &[OcrLine]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let mut result = String::new();
    let mut prev: Option<&OcrLine> = None;

    for cur in lines {
        if let Some(p) = prev {
            let cy_p = p.y as f32 + p.h as f32 * 0.5;
            let cy_c = cur.y as f32 + cur.h as f32 * 0.5;
            let same_row = (cy_p - cy_c).abs() <= (p.h.min(cur.h) as f32) * 0.55 && cur.x >= p.x;
            if same_row {
                let last_ch = result.chars().last().unwrap_or(' ');
                let first_ch = cur.text.chars().next().unwrap_or(' ');
                if last_ch.is_ascii_alphanumeric() || first_ch.is_ascii_alphanumeric() {
                    result.push(' ');
                }
            } else {
                result.push('\n');
            }
        }
        result.push_str(&cur.text);
        prev = Some(cur);
    }

    result
}
