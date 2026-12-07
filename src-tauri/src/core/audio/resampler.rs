/// 目标 ASR 统一采样率：16kHz Mono PCM i16
pub const TARGET_SAMPLE_RATE: u32 = 16_000;

/// 跨帧连续线性插值重采样器：将任意采样率/声道数的 f32 交错音频转换为 16kHz 单声道 i16 PCM。
pub struct LinearResampler {
    in_rate: u32,
    out_rate: u32,
    channels: usize,
    /// 下一个输出采样在当前输入块中的小数位置
    phase: f64,
    /// 上一块最后一个单声道采样点，保证跨块插值连续无爆音
    last_sample: f32,
    has_last: bool,
}

impl LinearResampler {
    pub fn new(in_rate: u32, channels: u16, out_rate: u32) -> Self {
        Self {
            in_rate: in_rate.max(1),
            out_rate: out_rate.max(1),
            channels: (channels as usize).max(1),
            phase: 0.0,
            last_sample: 0.0,
            has_last: false,
        }
    }

    /// 处理一段交错 f32 采样（范围 [-1.0, 1.0]），返回重采样后的单声道 i16 PCM。
    pub fn process_f32(&mut self, interleaved: &[f32]) -> Vec<i16> {
        let frame_count = interleaved.len() / self.channels;
        if frame_count == 0 {
            return Vec::new();
        }

        // 1. 下混为单声道 f32（5.1/7.1 环绕设备常见仅前左右声道有声，按 sqrt(channels) 归一化防止音量被除以 6~8 倍）
        let mut mono = Vec::with_capacity(frame_count);
        if self.channels == 1 {
            mono.extend_from_slice(&interleaved[..frame_count]);
        } else if self.channels == 2 {
            for frame in interleaved.chunks_exact(2) {
                mono.push((frame[0] + frame[1]) * 0.5);
            }
        } else {
            let inv_norm = 1.0 / (self.channels as f32).sqrt();
            for frame in interleaved.chunks_exact(self.channels) {
                let sum: f32 = frame.iter().copied().sum();
                mono.push((sum * inv_norm).clamp(-1.0, 1.0));
            }
        }

        // 2. 若采样率一致，直接量化为 i16
        if self.in_rate == self.out_rate {
            if let Some(&last) = mono.last() {
                self.last_sample = last;
                self.has_last = true;
            }
            return mono.into_iter().map(f32_to_i16).collect();
        }

        // 3. 线性插值重采样
        let step = self.in_rate as f64 / self.out_rate as f64;
        let est_out = ((frame_count as f64) / step).ceil() as usize + 2;
        let mut out = Vec::with_capacity(est_out);

        let mut pos = self.phase;
        while pos < frame_count as f64 {
            let idx = pos.floor() as isize;
            let frac = (pos - idx as f64) as f32;

            let s0 = if idx < 0 {
                if self.has_last {
                    self.last_sample
                } else {
                    mono[0]
                }
            } else {
                mono[idx as usize]
            };

            let next_idx = idx + 1;
            let s1 = if (next_idx as usize) < frame_count {
                mono[next_idx as usize]
            } else {
                // 等待下一块再插值边界
                break;
            };

            let interpolated = s0 + (s1 - s0) * frac;
            out.push(f32_to_i16(interpolated));
            pos += step;
        }

        self.phase = pos - frame_count as f64;
        self.last_sample = mono[frame_count - 1];
        self.has_last = true;
        out
    }

    /// 便捷方法：直接处理 i16 交错输入（兼容少数非 IEEE Float 的音频驱动）。
    pub fn process_i16(&mut self, interleaved: &[i16]) -> Vec<i16> {
        let floats: Vec<f32> = interleaved
            .iter()
            .map(|&s| (s as f32) / 32768.0)
            .collect();
        self.process_f32(&floats)
    }
}

#[inline]
pub fn f32_to_i16(sample: f32) -> i16 {
    let clamped = sample.clamp(-1.0, 1.0);
    (clamped * 32767.0).round() as i16
}

/// 零磁盘 I/O：直接在内存中将单声道 i16 PCM 封装为标准 44 字节 RIFF/WAVE 文件字节流。
pub fn encode_wav_pcm16(samples: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_chunk_size = 36 + data_bytes;
    let byte_rate = sample_rate * 2; // mono * 16-bit (2 bytes)
    let block_align: u16 = 2;

    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_chunk_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");

    // fmt subchunk
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    wav.extend_from_slice(&1u16.to_le_bytes()); // AudioFormat = 1 (PCM)
    wav.extend_from_slice(&1u16.to_le_bytes()); // NumChannels = 1 (Mono)
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes()); // BitsPerSample = 16

    // data subchunk
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        wav.extend_from_slice(&s.to_le_bytes());
    }
    wav
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_48k_stereo_to_16k_mono_accurately() {
        let mut resampler = LinearResampler::new(48_000, 2, TARGET_SAMPLE_RATE);
        // 48000 stereo frames = 1 second of constant 0.5 signal (left=0.25, right=0.75 -> mono=0.5)
        let mut input = Vec::with_capacity(48_000 * 2);
        for _ in 0..48_000 {
            input.push(0.25f32);
            input.push(0.75f32);
        }

        let out = resampler.process_f32(&input);
        assert!(
            (out.len() as isize - 16_000).abs() <= 2,
            "expected ~16000 samples, got {}",
            out.len()
        );
        let expected = f32_to_i16(0.5);
        for &s in &out {
            assert!((s - expected).abs() <= 1);
        }
    }

    #[test]
    fn encodes_valid_riff_wav_header() {
        let pcm = vec![0i16, 1000, -1000, 32767];
        let wav = encode_wav_pcm16(&pcm, 16_000);
        assert_eq!(wav.len(), 44 + pcm.len() * 2);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
        let data_len = u32::from_le_bytes(wav[40..44].try_into().unwrap());
        assert_eq!(data_len, 8);
    }
}
