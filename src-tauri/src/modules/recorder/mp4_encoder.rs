use std::path::Path;

#[cfg(windows)]
pub struct Mp4FileEncoder {
    writer: windows::Win32::Media::MediaFoundation::IMFSinkWriter,
    video_stream_index: u32,
    audio_stream_index: Option<u32>,
    width: u32,
    height: u32,
    fps: u32,
    finalized: bool,
}

#[cfg(windows)]
fn pack_u32_pair(high: u32, low: u32) -> u64 {
    ((high as u64) << 32) | (low as u64)
}

#[cfg(windows)]
impl Mp4FileEncoder {
    /// 使用 Windows 10/11 原生 Media Foundation (`IMFSinkWriter`) 创建硬件加速 H.264 + AAC MP4 文件（零 FFmpeg）。
    pub fn create(
        path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: Option<u32>,
        with_audio: bool,
    ) -> Result<Self, String> {
        use windows::core::HSTRING;
        use windows::Win32::Media::MediaFoundation::{
            MFAudioFormat_AAC, MFAudioFormat_PCM, MFCreateAttributes, MFCreateMediaType,
            MFCreateSinkWriterFromURL, MFMediaType_Audio, MFMediaType_Video, MFStartup,
            MFVideoFormat_H264, MFVideoFormat_RGB32, MFVideoInterlace_Progressive, MFSTARTUP_FULL,
            MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
            MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE,
            MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
            MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
            MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_VERSION,
        };
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

        // H.264 规范要求宽高为偶数
        let w = (width & !1).max(64);
        let h = (height & !1).max(64);
        let fps = fps.clamp(10, 60);

        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL)
                .map_err(|e| format!("初始化 Windows Media Foundation 失败: {e}"))?;

            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 1)
                .map_err(|e| format!("创建 MF 属性集失败: {e}"))?;
            let attrs = attrs.ok_or_else(|| "MF 属性集为空".to_string())?;
            let _ = attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);

            let url = HSTRING::from(path.as_os_str());
            let writer = MFCreateSinkWriterFromURL(&url, None, &attrs)
                .map_err(|e| format!("创建 MP4 SinkWriter 失败: {e}"))?;

            // 1. 配置 H.264 输出视频流
            let video_out =
                MFCreateMediaType().map_err(|e| format!("创建视频输出媒体类型失败: {e}"))?;
            video_out
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("设置视频主类型失败: {e}"))?;
            video_out
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                .map_err(|e| format!("设置 H.264 编码类型失败: {e}"))?;
            let auto_bitrate = ((w as u64) * (h as u64) * 4 * (fps as u64) / 30)
                .clamp(2_000_000, 20_000_000) as u32;
            let bitrate = bitrate_bps
                .filter(|&b| b > 0)
                .map(|b| b.clamp(500_000, 50_000_000))
                .unwrap_or(auto_bitrate);
            video_out
                .SetUINT32(&MF_MT_AVG_BITRATE, bitrate)
                .map_err(|e| format!("设置视频码率失败: {e}"))?;
            video_out
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| format!("设置逐行扫描失败: {e}"))?;
            video_out
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(w, h))
                .map_err(|e| format!("设置视频分辨率失败: {e}"))?;
            video_out
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(fps, 1))
                .map_err(|e| format!("设置视频帧率失败: {e}"))?;
            video_out
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32_pair(1, 1))
                .map_err(|e| format!("设置像素宽高比失败: {e}"))?;
            // eAVEncH264VProfile_Main = 77
            let _ = video_out.SetUINT32(&MF_MT_MPEG2_PROFILE, 77);

            let video_stream_index = writer
                .AddStream(&video_out)
                .map_err(|e| format!("添加 H.264 视频流失败: {e}"))?;

            // 2. 配置 RGB32（底向上 BGRA）输入视频流
            let video_in =
                MFCreateMediaType().map_err(|e| format!("创建视频输入媒体类型失败: {e}"))?;
            video_in
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("设置输入视频主类型失败: {e}"))?;
            video_in
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                .map_err(|e| format!("设置 RGB32 输入格式失败: {e}"))?;
            video_in
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| format!("设置输入逐行模式失败: {e}"))?;
            video_in
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(w, h))
                .map_err(|e| format!("设置输入视频分辨率失败: {e}"))?;
            video_in
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(fps, 1))
                .map_err(|e| format!("设置输入视频帧率失败: {e}"))?;
            video_in
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32_pair(1, 1))
                .map_err(|e| format!("设置输入像素宽高比失败: {e}"))?;

            writer
                .SetInputMediaType(video_stream_index, &video_in, None)
                .map_err(|e| format!("绑定 RGB32->H.264 编码输入失败: {e}"))?;

            // 3. 可选：配置 48kHz Stereo PCM -> AAC 音频流
            let audio_stream_index = if with_audio {
                let audio_out = MFCreateMediaType()
                    .map_err(|e| format!("创建音频输出媒体类型失败: {e}"))?;
                audio_out
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                    .map_err(|e| format!("设置音频主类型失败: {e}"))?;
                audio_out
                    .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)
                    .map_err(|e| format!("设置 AAC 编码格式失败: {e}"))?;
                audio_out
                    .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
                    .map_err(|e| format!("设置音频位深失败: {e}"))?;
                audio_out
                    .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000)
                    .map_err(|e| format!("设置音频采样率失败: {e}"))?;
                audio_out
                    .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)
                    .map_err(|e| format!("设置音频声道数失败: {e}"))?;
                audio_out
                    .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 16000) // 128 kbps
                    .map_err(|e| format!("设置 AAC 码率失败: {e}"))?;

                let a_idx = writer
                    .AddStream(&audio_out)
                    .map_err(|e| format!("添加 AAC 音频流失败: {e}"))?;

                let audio_in = MFCreateMediaType()
                    .map_err(|e| format!("创建音频输入媒体类型失败: {e}"))?;
                audio_in
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                    .map_err(|e| format!("设置输入音频主类型失败: {e}"))?;
                audio_in
                    .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)
                    .map_err(|e| format!("设置 PCM 输入格式失败: {e}"))?;
                audio_in
                    .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
                    .map_err(|e| format!("设置输入位深失败: {e}"))?;
                audio_in
                    .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000)
                    .map_err(|e| format!("设置输入采样率失败: {e}"))?;
                audio_in
                    .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)
                    .map_err(|e| format!("设置输入声道数失败: {e}"))?;

                writer
                    .SetInputMediaType(a_idx, &audio_in, None)
                    .map_err(|e| format!("绑定 PCM->AAC 音频输入失败: {e}"))?;
                Some(a_idx)
            } else {
                None
            };

            writer
                .BeginWriting()
                .map_err(|e| format!("启动 MP4 写入器失败: {e}"))?;

            Ok(Self {
                writer,
                video_stream_index,
                audio_stream_index,
                width: w,
                height: h,
                fps,
                finalized: false,
            })
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// 写入一帧底向上 BGRA32 视频帧（`timestamp_100ns` 为 100 纳秒单位时间戳）。
    pub fn write_video_frame_bgra(
        &mut self,
        bgra_bottom_up: &[u8],
        timestamp_100ns: i64,
        duration_100ns: i64,
    ) -> Result<(), String> {
        use windows::Win32::Media::MediaFoundation::{MFCreateMemoryBuffer, MFCreateSample};

        let expected = (self.width as usize) * (self.height as usize) * 4;
        if bgra_bottom_up.len() < expected {
            return Err("视频帧缓冲区长度不足".into());
        }

        unsafe {
            let buffer = MFCreateMemoryBuffer(expected as u32)
                .map_err(|e| format!("分配视频帧 MF 缓冲失败: {e}"))?;
            let mut ptr = std::ptr::null_mut();
            buffer
                .Lock(&mut ptr, None, None)
                .map_err(|e| format!("锁定视频帧缓冲失败: {e}"))?;
            std::ptr::copy_nonoverlapping(bgra_bottom_up.as_ptr(), ptr, expected);
            buffer
                .Unlock()
                .map_err(|e| format!("解锁视频帧缓冲失败: {e}"))?;
            buffer
                .SetCurrentLength(expected as u32)
                .map_err(|e| format!("设置视频帧长度失败: {e}"))?;

            let sample = MFCreateSample().map_err(|e| format!("创建视频 Sample 失败: {e}"))?;
            sample
                .AddBuffer(&buffer)
                .map_err(|e| format!("附加视频缓冲失败: {e}"))?;
            sample
                .SetSampleTime(timestamp_100ns)
                .map_err(|e| format!("设置视频时间戳失败: {e}"))?;
            sample
                .SetSampleDuration(duration_100ns.max(10_000_000 / self.fps as i64))
                .map_err(|e| format!("设置视频帧时长失败: {e}"))?;

            self.writer
                .WriteSample(self.video_stream_index, &sample)
                .map_err(|e| format!("写入 H.264 视频帧失败: {e}"))?;
            Ok(())
        }
    }

    /// 写入一段 48kHz Stereo 16-bit PCM 音频包。
    pub fn write_audio_pcm_48k_stereo(
        &mut self,
        pcm_i16_interleaved: &[i16],
        timestamp_100ns: i64,
    ) -> Result<(), String> {
        use windows::Win32::Media::MediaFoundation::{MFCreateMemoryBuffer, MFCreateSample};

        let Some(stream_idx) = self.audio_stream_index else {
            return Ok(());
        };
        if pcm_i16_interleaved.is_empty() {
            return Ok(());
        }

        let frames = pcm_i16_interleaved.len() / 2;
        let byte_len = frames * 4;
        let duration_100ns = (frames as i64 * 10_000_000) / 48_000;

        unsafe {
            let buffer = MFCreateMemoryBuffer(byte_len as u32)
                .map_err(|e| format!("分配音频 MF 缓冲失败: {e}"))?;
            let mut ptr = std::ptr::null_mut();
            buffer
                .Lock(&mut ptr, None, None)
                .map_err(|e| format!("锁定音频缓冲失败: {e}"))?;
            std::ptr::copy_nonoverlapping(
                pcm_i16_interleaved.as_ptr() as *const u8,
                ptr,
                byte_len,
            );
            buffer
                .Unlock()
                .map_err(|e| format!("解锁音频缓冲失败: {e}"))?;
            buffer
                .SetCurrentLength(byte_len as u32)
                .map_err(|e| format!("设置音频长度失败: {e}"))?;

            let sample = MFCreateSample().map_err(|e| format!("创建音频 Sample 失败: {e}"))?;
            sample
                .AddBuffer(&buffer)
                .map_err(|e| format!("附加音频缓冲失败: {e}"))?;
            sample
                .SetSampleTime(timestamp_100ns)
                .map_err(|e| format!("设置音频时间戳失败: {e}"))?;
            sample
                .SetSampleDuration(duration_100ns.max(1))
                .map_err(|e| format!("设置音频时长失败: {e}"))?;

            self.writer
                .WriteSample(stream_idx, &sample)
                .map_err(|e| format!("写入 AAC 音频帧失败: {e}"))?;
            Ok(())
        }
    }

    pub fn finalize(mut self) -> Result<(), String> {
        self.finalized = true;
        unsafe {
            self.writer
                .Finalize()
                .map_err(|e| format!("封装 MP4 文件尾失败: {e}"))?;
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for Mp4FileEncoder {
    fn drop(&mut self) {
        use windows::Win32::Media::MediaFoundation::MFShutdown;
        if !self.finalized {
            unsafe {
                let _ = self.writer.Finalize();
            }
        }
        unsafe {
            let _ = MFShutdown();
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn encodes_valid_h264_mp4_via_media_foundation() {
        let tmp = std::env::temp_dir().join("litekit_test_mf.mp4");
        let _ = std::fs::remove_file(&tmp);
        let mut enc = Mp4FileEncoder::create(&tmp, 320, 240, 30, None, false).expect("create mp4");
        let dur = 10_000_000i64 / 30;
        for f in 0..10i64 {
            let mut frame = vec![0u8; 320 * 240 * 4];
            for (i, px) in frame.chunks_exact_mut(4).enumerate() {
                px[0] = ((i % 320) as u8).wrapping_add((f * 15) as u8);
                px[1] = ((i / 320) as u8).wrapping_add(40);
                px[2] = 180;
                px[3] = 255;
            }
            enc.write_video_frame_bgra(&frame, f * dur, dur)
                .expect("write video frame");
        }
        enc.finalize().expect("finalize mp4");

        let bytes = std::fs::read(&tmp).expect("read mp4");
        assert!(bytes.len() > 1024, "mp4 too small: {}", bytes.len());
        assert_eq!(&bytes[4..8], b"ftyp", "missing MP4 ftyp header");
        let _ = std::fs::remove_file(&tmp);
    }
}
