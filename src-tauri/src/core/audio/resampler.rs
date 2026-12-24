/// 目标 ASR 统一采样率：16kHz Mono PCM i16
pub const TARGET_SAMPLE_RATE: u32 = 16_000;

const AA_FIR_TAPS: usize = 15;
const AA_FIR_HISTORY: usize = AA_FIR_TAPS - 1;

/// 跨帧连续抗混叠重采样器：
/// 将任意采样率/声道数的 f32 交错音频下混为单声道，降采样前施加 Hamming 窗 Sinc 低通抗混叠滤波
/// （消除 8kHz 以上乐器泛音/镲片折叠进人声频带），再连续线性插值输出 16kHz Mono i16 PCM。
pub struct LinearResampler {
    in_rate: u32,
    out_rate: u32,
    channels: usize,
    /// 下一个输出采样在当前输入块中的小数位置
    phase: f64,
    /// 上一块最后一个单声道采样点，保证跨块插值连续无爆音
    last_sample: f32,
    has_last: bool,
    /// 降采样抗混叠低通 FIR 系数（仅在 in_rate > out_rate 时启用）
    aa_kernel: Option<[f32; AA_FIR_TAPS]>,
    aa_history: [f32; AA_FIR_HISTORY],
    aa_primed: bool,
}

fn build_antialiasing_kernel(in_rate: u32, out_rate: u32) -> Option<[f32; AA_FIR_TAPS]> {
    if in_rate <= out_rate {
        return None;
    }
    // 截止频率设为输出奈奎斯特频率的 88%（16kHz 输出约 7.04kHz），完整保留人声并强抑制混叠频带
    let fc = (0.44 * (out_rate as f64) / (in_rate as f64)).clamp(0.02, 0.48);
    let half = (AA_FIR_TAPS / 2) as f64;
    let denom = (AA_FIR_TAPS - 1) as f64;
    let mut raw = [0.0f64; AA_FIR_TAPS];
    let mut sum = 0.0f64;
    for (i, slot) in raw.iter_mut().enumerate() {
        let k = i as f64 - half;
        let sinc = if k.abs() < 1e-12 {
            2.0 * fc
        } else {
            (2.0 * std::f64::consts::PI * fc * k).sin() / (std::f64::consts::PI * k)
        };
        let hamming = 0.54 - 0.46 * (2.0 * std::f64::consts::PI * (i as f64) / denom).cos();
        let coeff = sinc * hamming;
        *slot = coeff;
        sum += coeff;
    }
    let mut kernel = [0.0f32; AA_FIR_TAPS];
    if sum.abs() > 1e-12 {
        for (dst, &src) in kernel.iter_mut().zip(raw.iter()) {
            *dst = (src / sum) as f32;
        }
    } else {
        kernel[AA_FIR_TAPS / 2] = 1.0;
    }
    Some(kernel)
}

impl LinearResampler {
    pub fn new(in_rate: u32, channels: u16, out_rate: u32) -> Self {
        let in_rate = in_rate.max(1);
        let out_rate = out_rate.max(1);
        Self {
            in_rate,
            out_rate,
            channels: (channels as usize).max(1),
            phase: 0.0,
            last_sample: 0.0,
            has_last: false,
            aa_kernel: build_antialiasing_kernel(in_rate, out_rate),
            aa_history: [0.0; AA_FIR_HISTORY],
            aa_primed: false,
        }
    }

    fn apply_antialiasing(&mut self, mono: &[f32]) -> Vec<f32> {
        let Some(kernel) = self.aa_kernel else {
            return mono.to_vec();
        };
        if mono.is_empty() {
            return Vec::new();
        }
        if !self.aa_primed {
            self.aa_history.fill(mono[0]);
            self.aa_primed = true;
        }

        let mut ext = Vec::with_capacity(AA_FIR_HISTORY + mono.len());
        ext.extend_from_slice(&self.aa_history);
        ext.extend_from_slice(mono);

        let mut out = Vec::with_capacity(mono.len());
        for i in 0..mono.len() {
            let window = &ext[i..i + AA_FIR_TAPS];
            let mut acc = 0.0f32;
            for (&s, &k) in window.iter().zip(kernel.iter()) {
                acc += s * k;
            }
            out.push(acc.clamp(-1.0, 1.0));
        }

        let tail_start = ext.len() - AA_FIR_HISTORY;
        self.aa_history.copy_from_slice(&ext[tail_start..]);
        out
    }

    /// 处理一段交错 f32 采样（范围 [-1.0, 1.0]），返回重采样后的单声道 i16 PCM。
    pub fn process_f32(&mut self, interleaved: &[f32]) -> Vec<i16> {
        let frame_count = interleaved.len() / self.channels;
        if frame_count == 0 {
            return Vec::new();
        }

        // 1. 下混为单声道 f32：
        //    5.1/7.1 环绕设备索引 3 为 LFE 低音炮声道，下混时跳过可避免重低音鼓点污染人声
        let mut mono = Vec::with_capacity(frame_count);
        if self.channels == 1 {
            mono.extend_from_slice(&interleaved[..frame_count]);
        } else if self.channels == 2 {
            for frame in interleaved.chunks_exact(2) {
                mono.push((frame[0] + frame[1]) * 0.5);
            }
        } else if self.channels == 6 || self.channels == 8 {
            let inv_norm = 1.0 / ((self.channels - 1) as f32).sqrt();
            for frame in interleaved.chunks_exact(self.channels) {
                let mut sum = 0.0f32;
                for (ch_idx, &sample) in frame.iter().enumerate() {
                    if ch_idx != 3 {
                        sum += sample;
                    }
                }
                mono.push((sum * inv_norm).clamp(-1.0, 1.0));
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

        // 3. 降采样前抗混叠低通滤波
        let filtered = self.apply_antialiasing(&mono);

        // 4. 线性插值重采样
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
                    filtered[0]
                }
            } else {
                filtered[idx as usize]
            };

            let next_idx = idx + 1;
            let s1 = if (next_idx as usize) < frame_count {
                filtered[next_idx as usize]
            } else {
                // 等待下一块再插值边界
                break;
            };

            let interpolated = s0 + (s1 - s0) * frac;
            out.push(f32_to_i16(interpolated));
            pos += step;
        }

        self.phase = pos - frame_count as f64;
        self.last_sample = filtered[frame_count - 1];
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

    #[test]
    fn antialiasing_filter_attenuates_high_frequency_aliasing_while_preserving_speech_band() {
        let mut resampler_low = LinearResampler::new(48_000, 1, TARGET_SAMPLE_RATE);
        let mut resampler_high = LinearResampler::new(48_000, 1, TARGET_SAMPLE_RATE);
        let n = 4800; // 100ms at 48kHz
        let speech_tone: Vec<f32> = (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 48_000.0).sin() * 0.8)
            .collect();
        // 15kHz 在 16kHz 采样下会混叠到 1kHz，抗混叠低通应显著压低其幅度
        let alias_tone: Vec<f32> = (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * 15_000.0 * i as f32 / 48_000.0).sin() * 0.8)
            .collect();

        let out_speech = resampler_low.process_f32(&speech_tone);
        let out_alias = resampler_high.process_f32(&alias_tone);
        let rms = |pcm: &[i16]| -> f64 {
            let sum: f64 = pcm.iter().map(|&s| (s as f64) * (s as f64)).sum();
            (sum / pcm.len().max(1) as f64).sqrt()
        };
        let speech_rms = rms(&out_speech[32..]);
        let alias_rms = rms(&out_alias[32..]);
        assert!(speech_rms > 14_000.0, "speech tone attenuated too much: {speech_rms}");
        assert!(
            alias_rms < speech_rms * 0.12,
            "15kHz aliasing tone not sufficiently attenuated: alias={alias_rms}, speech={speech_rms}"
        );
    }
}
