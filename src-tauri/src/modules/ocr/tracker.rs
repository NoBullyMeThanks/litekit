use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::core::capture::capture_region_rgba;
use crate::core::local::manager::resolve_models_root;
use crate::core::local::ocr::PpOcrV4Engine;
use crate::core::local::online_translator::UnifiedTranslator;
use crate::core::local::text_clean::{clean_subtitle_text, is_primarily_chinese};
use crate::core::settings::{CustomApiConfig, LocalTranslatorKind};
use crate::modules::subtitle::pipeline::{SubtitleEventSink, SubtitleLine};

const POLL_INTERVAL_MS: u64 = 380;
const FRAME_DIFF_PIXEL_THRESHOLD: i16 = 20;
const FRAME_DIFF_RATIO_THRESHOLD: f32 = 0.015;
const DEDUP_SIMILARITY_THRESHOLD: f32 = 0.86;

#[derive(Debug, Clone, Copy)]
pub struct OcrTrackRegion {
    pub phys_x: i32,
    pub phys_y: i32,
    pub phys_w: u32,
    pub phys_h: u32,
}

pub struct OcrTrackerHandle {
    cancel: CancellationToken,
    translator: Arc<UnifiedTranslator>,
}

impl OcrTrackerHandle {
    pub fn stop(&self) {
        self.cancel.cancel();
        self.translator.shutdown();
    }
}

impl Drop for OcrTrackerHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.translator.shutdown();
    }
}

/// 将局部 RGBA 图像降采样为 96×32 灰度指纹，用于极低开销的画面变化检测。
fn downsample_luma(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    const GW: usize = 96;
    const GH: usize = 32;
    let mut out = vec![0u8; GW * GH];
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        return out;
    }
    for gy in 0..GH {
        let sy = (gy * h) / GH;
        for gx in 0..GW {
            let sx = (gx * w) / GW;
            let base = (sy * w + sx) * 4;
            let r = rgba[base] as u32;
            let g = rgba[base + 1] as u32;
            let b = rgba[base + 2] as u32;
            out[gy * GW + gx] = ((r * 77 + g * 150 + b * 29) >> 8) as u8;
        }
    }
    out
}

fn frame_diff_ratio(prev: &[u8], cur: &[u8]) -> f32 {
    if prev.len() != cur.len() || prev.is_empty() {
        return 1.0;
    }
    let changed = prev
        .iter()
        .zip(cur.iter())
        .filter(|(&a, &b)| (a as i16 - b as i16).abs() >= FRAME_DIFF_PIXEL_THRESHOLD)
        .count();
    changed as f32 / prev.len() as f32
}

fn normalize_for_dedup(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '.' | ',' | '!' | '?' | '，' | '。' | '！' | '？' | ':' | ';' | '"' | '\''))
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// 基于字符重叠的轻量相似度（0.0~1.0），用于过滤硬字幕边缘像素抖动导致的重复推送。
pub fn text_similarity(a: &str, b: &str) -> f32 {
    let na = normalize_for_dedup(a);
    let nb = normalize_for_dedup(b);
    if na.is_empty() && nb.is_empty() {
        return 1.0;
    }
    if na.is_empty() || nb.is_empty() {
        return 0.0;
    }
    if na == nb {
        return 1.0;
    }
    let ca: Vec<char> = na.chars().collect();
    let cb: Vec<char> = nb.chars().collect();
    let mut used = vec![false; cb.len()];
    let mut matched = 0usize;
    for &ch in &ca {
        if let Some((idx, _)) = cb
            .iter()
            .enumerate()
            .find(|&(i, &c)| !used[i] && c == ch)
        {
            used[idx] = true;
            matched += 1;
        }
    }
    (2.0 * matched as f32) / (ca.len() + cb.len()) as f32
}

pub async fn start_ocr_tracker(
    region: OcrTrackRegion,
    ocr_engine: Arc<PpOcrV4Engine>,
    translator_kind: LocalTranslatorKind,
    custom_api: CustomApiConfig,
    history: Arc<Mutex<Vec<SubtitleLine>>>,
    sink: Arc<dyn SubtitleEventSink>,
) -> Result<OcrTrackerHandle, String> {
    let models_root = resolve_models_root();
    let translator = UnifiedTranslator::start(translator_kind, &custom_api, &models_root).await?;
    let translator_bg = translator.clone();

    let cancel = CancellationToken::new();
    let cancel_bg = cancel.clone();
    let next_id = Arc::new(AtomicU64::new(100_000));

    tokio::spawn(async move {
        let mut prev_luma: Option<Vec<u8>> = None;
        let mut last_emitted_src = String::new();
        let mut ticker = tokio::time::interval(Duration::from_millis(POLL_INTERVAL_MS));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        info!(
            "已启动选区硬字幕 OCR 追踪: pos=({},{}) size={}x{}",
            region.phys_x, region.phys_y, region.phys_w, region.phys_h
        );

        loop {
            tokio::select! {
                _ = cancel_bg.cancelled() => {
                    break;
                }
                _ = ticker.tick() => {}
            }

            let rgba = match tokio::task::spawn_blocking(move || {
                capture_region_rgba(region.phys_x, region.phys_y, region.phys_w, region.phys_h)
            })
            .await
            {
                Ok(Ok(buf)) => buf,
                Ok(Err(e)) => {
                    warn!("硬字幕选区抓屏失败: {e}");
                    continue;
                }
                Err(_) => continue,
            };

            let luma = downsample_luma(&rgba, region.phys_w, region.phys_h);
            if let Some(ref prev) = prev_luma {
                if frame_diff_ratio(prev, &luma) < FRAME_DIFF_RATIO_THRESHOLD {
                    continue;
                }
            }
            prev_luma = Some(luma);

            let t_cycle = Instant::now();
            let ocr_clone = ocr_engine.clone();
            let w = region.phys_w;
            let h = region.phys_h;
            let recognized = match tokio::task::spawn_blocking(move || {
                ocr_clone.recognize_rgba(&rgba, w, h)
            })
            .await
            {
                Ok(Ok(r)) => r,
                Ok(Err(e)) => {
                    warn!("硬字幕 OCR 推理失败: {e}");
                    continue;
                }
                Err(_) => continue,
            };

            // 硬字幕合并为紧凑单句（避免换行拆散翻译语义）
            let compact_src = recognized
                .text
                .lines()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let clean_src = clean_subtitle_text(&compact_src);
            if clean_src.chars().count() < 2 {
                continue;
            }
            if !last_emitted_src.is_empty()
                && text_similarity(&last_emitted_src, &clean_src) >= DEDUP_SIMILARITY_THRESHOLD
            {
                continue;
            }

            let translated = if is_primarily_chinese(&clean_src) {
                clean_src.clone()
            } else {
                match translator_bg.translate(&clean_src).await {
                    Ok(zh) if !zh.is_empty() => zh,
                    _ => clean_src.clone(),
                }
            };

            if cancel_bg.is_cancelled() {
                break;
            }

            last_emitted_src = clean_src.clone();
            let line = SubtitleLine {
                segment_id: next_id.fetch_add(1, Ordering::Relaxed),
                source_text: clean_src,
                translated_text: translated,
                is_translating: false,
                timestamp_ms: Utc::now().timestamp_millis(),
                latency_ms: t_cycle.elapsed().as_millis() as u64,
            };
            sink.on_subtitle(line.clone());
            let mut h_guard = history.lock().await;
            h_guard.push(line);
            if h_guard.len() > 200 {
                let excess = h_guard.len() - 200;
                h_guard.drain(0..excess);
            }
        }

        info!("已停止选区硬字幕 OCR 追踪并释放资源");
    });

    Ok(OcrTrackerHandle { cancel, translator })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similarity_filters_minor_jitter_and_keeps_new_lines() {
        assert!(text_similarity("Hello world.", "Hello world!") >= 0.95);
        assert!(text_similarity("This is a test sentence", "Completely different dialogue") < 0.5);
    }

    #[test]
    fn frame_diff_detects_static_vs_changed() {
        let a = vec![100u8; 96 * 32];
        let b = vec![102u8; 96 * 32];
        assert!(frame_diff_ratio(&a, &b) < 0.01);

        let mut c = a.clone();
        for px in c.iter_mut().take(300) {
            *px = 240;
        }
        assert!(frame_diff_ratio(&a, &c) > 0.05);
    }
}
