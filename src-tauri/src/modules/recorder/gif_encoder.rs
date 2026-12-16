use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use color_quant::NeuQuant;
use image::imageops::FilterType;
use image::RgbaImage;
use weezl::encode::Encoder as LzwEncoder;
use weezl::BitOrder;

#[cfg(test)]
const MAX_GIF_WIDTH: u32 = 960;

/// 纯 Rust 轻量 GIF89a 编码器（NeuQuant 256 色量化 + weezl LZW 压缩，零 FFmpeg 依赖）。
/// 自动限制最大宽度为 960px，并自动合并连续静止帧延长延时，兼顾清晰度与极小体积。
pub struct GifFileEncoder {
    writer: BufWriter<File>,
    out_w: u16,
    out_h: u16,
    frame_delay_cs: u16,
    pending_rgba: Option<Vec<u8>>,
    pending_delay_cs: u16,
    frames_written: u32,
}

impl GifFileEncoder {
    pub fn create(
        path: &Path,
        src_w: u32,
        src_h: u32,
        fps: u32,
        max_width: u32,
    ) -> Result<Self, String> {
        let cap_w = if max_width == 0 {
            u32::MAX
        } else {
            max_width.clamp(240, 3840)
        };
        let (out_w, out_h) = if src_w > cap_w {
            let scale = cap_w as f32 / src_w as f32;
            (cap_w, ((src_h as f32 * scale).round() as u32).max(16))
        } else {
            (src_w.max(16), src_h.max(16))
        };
        let out_w = out_w.min(u16::MAX as u32) as u16;
        let out_h = out_h.min(u16::MAX as u32) as u16;
        let frame_delay_cs = (100u32 / fps.clamp(1, 30)).max(3) as u16;

        let file = File::create(path).map_err(|e| format!("创建 GIF 文件失败: {e}"))?;
        let mut writer = BufWriter::new(file);

        // GIF89a Header + Logical Screen Descriptor（全局调色板留空，每帧带独立 256 色局部调色板画质最佳）
        writer
            .write_all(b"GIF89a")
            .map_err(|e| format!("写入 GIF 头失败: {e}"))?;
        writer
            .write_all(&out_w.to_le_bytes())
            .map_err(|e| format!("写入 GIF 宽度失败: {e}"))?;
        writer
            .write_all(&out_h.to_le_bytes())
            .map_err(|e| format!("写入 GIF 高度失败: {e}"))?;
        // Packed: Global Color Table=0, Color Res=7 (8-bit), Sort=0, Size=0
        writer
            .write_all(&[0x70, 0x00, 0x00])
            .map_err(|e| format!("写入 GIF 描述符失败: {e}"))?;

        // NETSCAPE2.0 无限循环扩展块
        writer
            .write_all(&[
                0x21, 0xFF, 0x0B, b'N', b'E', b'T', b'S', b'C', b'A', b'P', b'E', b'2', b'.',
                b'0', 0x03, 0x01, 0x00, 0x00, 0x00,
            ])
            .map_err(|e| format!("写入 GIF 循环块失败: {e}"))?;

        Ok(Self {
            writer,
            out_w,
            out_h,
            frame_delay_cs,
            pending_rgba: None,
            pending_delay_cs: 0,
            frames_written: 0,
        })
    }

    pub fn out_size(&self) -> (u32, u32) {
        (self.out_w as u32, self.out_h as u32)
    }

    /// 写入一帧顶向下 RGBA8 图像（自动缩放并与上一帧比对去重合并延时）。
    pub fn push_rgba_frame(&mut self, rgba: &[u8], src_w: u32, src_h: u32) -> Result<(), String> {
        let frame_rgba = if src_w == self.out_w as u32 && src_h == self.out_h as u32 {
            rgba.to_vec()
        } else {
            let Some(img) = RgbaImage::from_raw(src_w, src_h, rgba.to_vec()) else {
                return Err("GIF 输入帧像素尺寸不匹配".into());
            };
            image::imageops::resize(
                &img,
                self.out_w as u32,
                self.out_h as u32,
                FilterType::Triangle,
            )
            .into_raw()
        };

        if let Some(ref prev) = self.pending_rgba {
            if is_nearly_identical_rgba(prev, &frame_rgba)
                && self.pending_delay_cs.saturating_add(self.frame_delay_cs) <= 600
            {
                self.pending_delay_cs += self.frame_delay_cs;
                return Ok(());
            }
            let flush_buf = self.pending_rgba.take().unwrap();
            let flush_delay = self.pending_delay_cs;
            self.encode_single_frame(&flush_buf, flush_delay)?;
        }

        self.pending_rgba = Some(frame_rgba);
        self.pending_delay_cs = self.frame_delay_cs;
        Ok(())
    }

    pub fn finish(mut self) -> Result<u32, String> {
        if let Some(last) = self.pending_rgba.take() {
            self.encode_single_frame(&last, self.pending_delay_cs)?;
        }
        // GIF Trailer (0x3B)
        self.writer
            .write_all(&[0x3B])
            .map_err(|e| format!("写入 GIF 尾标记失败: {e}"))?;
        self.writer
            .flush()
            .map_err(|e| format!("刷新 GIF 文件失败: {e}"))?;
        Ok(self.frames_written)
    }

    fn encode_single_frame(&mut self, rgba: &[u8], delay_cs: u16) -> Result<(), String> {
        let nq = NeuQuant::new(15, 256, rgba);
        let palette = nq.color_map_rgb();
        let pixel_count = (self.out_w as usize) * (self.out_h as usize);
        let mut indices = Vec::with_capacity(pixel_count);
        for px in rgba.chunks_exact(4) {
            indices.push(nq.index_of(px) as u8);
        }

        // Graphic Control Extension
        self.writer
            .write_all(&[0x21, 0xF9, 0x04, 0x04])
            .map_err(|e| format!("写入 GIF 控制块失败: {e}"))?;
        self.writer
            .write_all(&delay_cs.to_le_bytes())
            .map_err(|e| format!("写入 GIF 延时失败: {e}"))?;
        self.writer
            .write_all(&[0x00, 0x00])
            .map_err(|e| format!("写入 GIF 控制块尾失败: {e}"))?;

        // Image Descriptor (Local Color Table=1, 256 colors => packed=0x87)
        self.writer
            .write_all(&[0x2C, 0x00, 0x00, 0x00, 0x00])
            .map_err(|e| format!("写入 GIF 图像头失败: {e}"))?;
        self.writer
            .write_all(&self.out_w.to_le_bytes())
            .map_err(|e| format!("写入 GIF 帧宽失败: {e}"))?;
        self.writer
            .write_all(&self.out_h.to_le_bytes())
            .map_err(|e| format!("写入 GIF 帧高失败: {e}"))?;
        self.writer
            .write_all(&[0x87])
            .map_err(|e| format!("写入 GIF 调色板标记失败: {e}"))?;

        // 256 * 3 = 768 bytes Local Color Table
        if palette.len() >= 768 {
            self.writer
                .write_all(&palette[..768])
                .map_err(|e| format!("写入 GIF 调色板失败: {e}"))?;
        } else {
            let mut padded = vec![0u8; 768];
            padded[..palette.len()].copy_from_slice(&palette);
            self.writer
                .write_all(&padded)
                .map_err(|e| format!("写入 GIF 调色板失败: {e}"))?;
        }

        // LZW Minimum Code Size = 8
        self.writer
            .write_all(&[0x08])
            .map_err(|e| format!("写入 LZW 头失败: {e}"))?;
        let mut lzw = LzwEncoder::new(BitOrder::Lsb, 8);
        let compressed = lzw
            .encode(&indices)
            .map_err(|e| format!("GIF LZW 压缩失败: {e:?}"))?;

        // 按 GIF 规范拆分成最大 255 字节 sub-blocks
        for chunk in compressed.chunks(255) {
            self.writer
                .write_all(&[chunk.len() as u8])
                .map_err(|e| format!("写入 GIF 子块长度失败: {e}"))?;
            self.writer
                .write_all(chunk)
                .map_err(|e| format!("写入 GIF 子块失败: {e}"))?;
        }
        // Block Terminator
        self.writer
            .write_all(&[0x00])
            .map_err(|e| format!("写入 GIF 帧结束符失败: {e}"))?;

        self.frames_written += 1;
        Ok(())
    }
}

fn is_nearly_identical_rgba(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let step = (a.len() / 4 / 512).max(1) * 4;
    let mut diff = 0usize;
    let mut total = 0usize;
    let mut i = 0usize;
    while i + 2 < a.len() {
        total += 1;
        let dr = (a[i] as i16 - b[i] as i16).abs();
        let dg = (a[i + 1] as i16 - b[i + 1] as i16).abs();
        let db = (a[i + 2] as i16 - b[i + 2] as i16).abs();
        if dr + dg + db > 24 {
            diff += 1;
        }
        i += step;
    }
    total > 0 && (diff as f32 / total as f32) < 0.005
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_valid_animated_gif89a() {
        let tmp = std::env::temp_dir().join("litekit_test_gif.gif");
        let mut enc = GifFileEncoder::create(&tmp, 64, 48, 12, MAX_GIF_WIDTH).expect("create gif");
        for f in 0..4u8 {
            let mut rgba = vec![0u8; 64 * 48 * 4];
            for (i, px) in rgba.chunks_exact_mut(4).enumerate() {
                px[0] = ((i % 64) as u8).wrapping_add(f * 40);
                px[1] = ((i / 64) as u8).wrapping_mul(4);
                px[2] = f * 60;
                px[3] = 255;
            }
            enc.push_rgba_frame(&rgba, 64, 48).expect("push frame");
        }
        let count = enc.finish().expect("finish gif");
        assert_eq!(count, 4);
        let bytes = std::fs::read(&tmp).expect("read gif");
        assert!(bytes.starts_with(b"GIF89a"));
        assert_eq!(*bytes.last().unwrap(), 0x3B);
        let _ = std::fs::remove_file(&tmp);
    }
}
