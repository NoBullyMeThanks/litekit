use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tracing::{info, warn};

#[cfg(not(windows))]
use crate::core::capture::capture_region_for_recording;
#[cfg(windows)]
use crate::core::capture::RegionCapturer;
use crate::core::capture::{resolve_recordings_dir_with, unique_timestamped_path};
use crate::core::settings::RecorderResolution;
use crate::modules::recorder::gif_encoder::GifFileEncoder;
use crate::modules::recorder::mp4_encoder::Mp4FileEncoder;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RecordingFormat {
    Mp4,
    Gif,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecorderStatusEvent {
    /// "idle" | "recording" | "paused" | "saving" | "done" | "error"
    pub state: String,
    pub format: RecordingFormat,
    pub elapsed_sec: u64,
    pub record_audio: bool,
    pub file_path: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RecordingConfig {
    pub phys_x: i32,
    pub phys_y: i32,
    pub phys_w: u32,
    pub phys_h: u32,
    pub format: RecordingFormat,
    pub record_audio: bool,
    pub audio_device_id: Option<String>,
    pub output_dir: Option<String>,
    pub resolution: RecorderResolution,
    pub mp4_fps: u32,
    pub mp4_bitrate_mbps: u32,
    pub gif_fps: u32,
    pub gif_max_width: u32,
    pub show_cursor: bool,
}

fn compute_mp4_output_size(src_w: u32, src_h: u32, res: RecorderResolution) -> (u32, u32) {
    let (max_w, max_h) = match res {
        RecorderResolution::Original => (u32::MAX, u32::MAX),
        RecorderResolution::P1080 => (1920, 1080),
        RecorderResolution::P720 => (1280, 720),
    };
    let (scaled_w, scaled_h) = if src_w > max_w || src_h > max_h {
        let scale = (max_w as f64 / src_w as f64).min(max_h as f64 / src_h as f64);
        (
            (src_w as f64 * scale).round() as u32,
            (src_h as f64 * scale).round() as u32,
        )
    } else {
        (src_w, src_h)
    };
    ((scaled_w & !1).max(64), (scaled_h & !1).max(64))
}

pub struct RecorderHandle {
    stop_flag: Arc<AtomicBool>,
    paused_flag: Arc<AtomicBool>,
    format: RecordingFormat,
    record_audio: bool,
    output_path: PathBuf,
    worker: Option<JoinHandle<Result<PathBuf, String>>>,
}

impl RecorderHandle {
    pub fn toggle_pause(&self) -> bool {
        let prev = self.paused_flag.load(Ordering::Acquire);
        let next = !prev;
        self.paused_flag.store(next, Ordering::Release);
        next
    }

    pub fn is_paused(&self) -> bool {
        self.paused_flag.load(Ordering::Acquire)
    }

    pub fn format(&self) -> RecordingFormat {
        self.format
    }

    pub fn record_audio(&self) -> bool {
        self.record_audio
    }

    pub fn output_path(&self) -> &PathBuf {
        &self.output_path
    }

    pub fn request_stop(&self) {
        self.stop_flag.store(true, Ordering::Release);
    }

    pub fn stop_and_finalize(mut self) -> Result<PathBuf, String> {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(handle) = self.worker.take() {
            handle
                .join()
                .map_err(|_| "录屏编码线程异常终止".to_string())?
        } else {
            Ok(self.output_path.clone())
        }
    }
}

impl Drop for RecorderHandle {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
    }
}

pub fn start_recording<F>(config: RecordingConfig, on_status: F) -> Result<RecorderHandle, String>
where
    F: Fn(RecorderStatusEvent) + Send + Sync + 'static,
{
    let rec_dir = resolve_recordings_dir_with(config.output_dir.as_deref())?;
    let ext = match config.format {
        RecordingFormat::Mp4 => "mp4",
        RecordingFormat::Gif => "gif",
    };
    let output_path = unique_timestamped_path(&rec_dir, "LiteKit", ext);

    let stop_flag = Arc::new(AtomicBool::new(false));
    let paused_flag = Arc::new(AtomicBool::new(false));

    let stop_bg = stop_flag.clone();
    let paused_bg = paused_flag.clone();
    let out_bg = output_path.clone();
    let format = config.format;
    let record_audio = config.record_audio && format == RecordingFormat::Mp4;

    let worker = thread::Builder::new()
        .name("litekit-recorder".into())
        .spawn(move || {
            let res = match config.format {
                RecordingFormat::Mp4 => run_mp4_recording(
                    &out_bg,
                    &config,
                    record_audio,
                    &stop_bg,
                    &paused_bg,
                    &on_status,
                ),
                RecordingFormat::Gif => {
                    run_gif_recording(&out_bg, &config, &stop_bg, &paused_bg, &on_status)
                }
            };
            match res {
                Ok(()) => {
                    let path_str = out_bg.display().to_string();
                    info!("录屏已保存: {path_str}");
                    on_status(RecorderStatusEvent {
                        state: "done".into(),
                        format,
                        elapsed_sec: 0,
                        record_audio,
                        file_path: Some(path_str),
                        error: None,
                    });
                    Ok(out_bg)
                }
                Err(err) => {
                    warn!("录屏异常: {err}");
                    on_status(RecorderStatusEvent {
                        state: "error".into(),
                        format,
                        elapsed_sec: 0,
                        record_audio,
                        file_path: None,
                        error: Some(err.clone()),
                    });
                    Err(err)
                }
            }
        })
        .map_err(|e| format!("启动录屏线程失败: {e}"))?;

    Ok(RecorderHandle {
        stop_flag,
        paused_flag,
        format,
        record_audio,
        output_path,
        worker: Some(worker),
    })
}

#[cfg(windows)]
fn run_mp4_recording<F>(
    output_path: &PathBuf,
    config: &RecordingConfig,
    record_audio: bool,
    stop_flag: &Arc<AtomicBool>,
    paused_flag: &Arc<AtomicBool>,
    on_status: &F,
) -> Result<(), String>
where
    F: Fn(RecorderStatusEvent),
{
    let fps = config.mp4_fps.clamp(10, 60);
    let frame_interval = Duration::from_nanos(1_000_000_000 / fps as u64);
    let default_dur_100ns = 10_000_000i64 / fps as i64;
    let pipeline_started = Instant::now();
    let (out_w, out_h) = compute_mp4_output_size(config.phys_w, config.phys_h, config.resolution);
    let bitrate_bps = if config.mp4_bitrate_mbps > 0 {
        Some(config.mp4_bitrate_mbps.clamp(1, 50) * 1_000_000)
    } else {
        None
    };

    let mut encoder = Mp4FileEncoder::create(
        output_path,
        out_w,
        out_h,
        fps,
        bitrate_bps,
        record_audio,
    )?;
    let w = encoder.width();
    let h = encoder.height();

    // 若开启系统声音，拉起独立 WASAPI Loopback 48kHz Stereo 采集线程
    let (audio_rx, audio_thread) = if record_audio {
        let (tx, rx) = mpsc::sync_channel::<Vec<i16>>(64);
        let stop_a = stop_flag.clone();
        let paused_a = paused_flag.clone();
        let dev_id = config.audio_device_id.clone();
        let th = thread::Builder::new()
            .name("recorder-audio".into())
            .spawn(move || {
                if let Err(e) = run_stereo_48k_loopback(dev_id.as_deref(), &tx, &stop_a, &paused_a)
                {
                    warn!("录屏音频采集停止: {e}");
                }
            })
            .ok();
        (Some(rx), th)
    } else {
        (None, None)
    };

    #[cfg(windows)]
    let mut capturer = RegionCapturer::new(config.phys_w, config.phys_h, w, h, true)?;

    let start_at = Instant::now();
    let mut paused_total = Duration::ZERO;
    let mut pause_started: Option<Instant> = None;
    let mut last_status_sec = u64::MAX;
    let mut audio_samples_written: i64 = 0; // per-channel frames at 48000 Hz
    let mut last_video_ts_100ns: i64 = -1;
    let mut first_frame_logged = false;
    info!(
        "录屏：编码器与音频采集就绪 {}ms",
        pipeline_started.elapsed().as_millis()
    );

    while !stop_flag.load(Ordering::Acquire) {
        if paused_flag.load(Ordering::Acquire) {
            if pause_started.is_none() {
                pause_started = Some(Instant::now());
                let sec = start_at.elapsed().saturating_sub(paused_total).as_secs();
                on_status(RecorderStatusEvent {
                    state: "paused".into(),
                    format: RecordingFormat::Mp4,
                    elapsed_sec: sec,
                    record_audio,
                    file_path: None,
                    error: None,
                });
            }
            // 暂停期间丢弃积压音频包
            if let Some(ref rx) = audio_rx {
                while rx.try_recv().is_ok() {}
            }
            thread::sleep(Duration::from_millis(30));
            continue;
        }

        if let Some(ps) = pause_started.take() {
            paused_total += ps.elapsed();
            last_status_sec = u64::MAX;
        }

        let tick_start = Instant::now();
        let active_elapsed = start_at.elapsed().saturating_sub(paused_total);
        let ts_100ns = (active_elapsed.as_nanos() / 100) as i64;

        // 1. 抓视频帧并写入 H.264 编码器（持久化 DIB 零拷贝直读，零每帧 GDI/堆分配）
        if ts_100ns > last_video_ts_100ns {
            #[cfg(windows)]
            let frame_res = capturer.capture_bgra_slice(config.phys_x, config.phys_y, config.show_cursor);
            #[cfg(not(windows))]
            let frame_res = capture_region_for_recording(
                config.phys_x,
                config.phys_y,
                config.phys_w,
                config.phys_h,
                w,
                h,
                config.show_cursor,
                true,
            );
            match frame_res {
                Ok(bgra) => {
                    let dur = if last_video_ts_100ns >= 0 {
                        (ts_100ns - last_video_ts_100ns).clamp(default_dur_100ns / 2, default_dur_100ns * 4)
                    } else {
                        default_dur_100ns
                    };
                    encoder.write_video_frame_bgra(&bgra, ts_100ns, dur)?;
                    last_video_ts_100ns = ts_100ns;
                    if !first_frame_logged {
                        first_frame_logged = true;
                        info!(
                            "录屏：首帧已写入 {}ms",
                            pipeline_started.elapsed().as_millis()
                        );
                    }
                }
                Err(e) => {
                    warn!("录屏抓帧跳过: {e}");
                }
            }
        }

        // 2. 写入已到达的 48kHz Stereo PCM 音频包（若静音期无包则补齐静音，保持严格音画同步）
        if let Some(ref rx) = audio_rx {
            while let Ok(pcm) = rx.try_recv() {
                let a_ts = (audio_samples_written * 10_000_000) / 48_000;
                encoder.write_audio_pcm_48k_stereo(&pcm, a_ts)?;
                audio_samples_written += (pcm.len() / 2) as i64;
            }
            // 若音频时钟落后视频超过 80ms（系统静音无 WASAPI 包），自动补零保持时间轴连续
            let target_frames = (active_elapsed.as_secs_f64() * 48_000.0) as i64;
            if target_frames - audio_samples_written > 3840 {
                let pad_frames = (target_frames - audio_samples_written).min(4800) as usize;
                let silence = vec![0i16; pad_frames * 2];
                let a_ts = (audio_samples_written * 10_000_000) / 48_000;
                encoder.write_audio_pcm_48k_stereo(&silence, a_ts)?;
                audio_samples_written += pad_frames as i64;
            }
        }

        let sec = active_elapsed.as_secs();
        if sec != last_status_sec {
            last_status_sec = sec;
            on_status(RecorderStatusEvent {
                state: "recording".into(),
                format: RecordingFormat::Mp4,
                elapsed_sec: sec,
                record_audio,
                file_path: None,
                error: None,
            });
        }

        let spent = tick_start.elapsed();
        if spent < frame_interval {
            thread::sleep(frame_interval - spent);
        }
    }

    on_status(RecorderStatusEvent {
        state: "saving".into(),
        format: RecordingFormat::Mp4,
        elapsed_sec: start_at.elapsed().saturating_sub(paused_total).as_secs(),
        record_audio,
        file_path: None,
        error: None,
    });

    if let Some(th) = audio_thread {
        let _ = th.join();
    }
    encoder.finalize()?;
    Ok(())
}

#[cfg(not(windows))]
fn run_mp4_recording<F>(
    _output_path: &PathBuf,
    _config: &RecordingConfig,
    _record_audio: bool,
    _stop_flag: &Arc<AtomicBool>,
    _paused_flag: &Arc<AtomicBool>,
    _on_status: &F,
) -> Result<(), String>
where
    F: Fn(RecorderStatusEvent),
{
    Err("当前平台暂不支持原生 MP4 编码".into())
}

fn run_gif_recording<F>(
    output_path: &PathBuf,
    config: &RecordingConfig,
    stop_flag: &Arc<AtomicBool>,
    paused_flag: &Arc<AtomicBool>,
    on_status: &F,
) -> Result<(), String>
where
    F: Fn(RecorderStatusEvent),
{
    let gif_fps = config.gif_fps.clamp(5, 30);
    let frame_interval = Duration::from_millis(1000 / gif_fps as u64);
    let pipeline_started = Instant::now();
    let mut encoder = GifFileEncoder::create(
        output_path,
        config.phys_w,
        config.phys_h,
        gif_fps,
        config.gif_max_width,
    )?;
    info!(
        "录屏：GIF 编码器就绪 {}ms",
        pipeline_started.elapsed().as_millis()
    );

    let (gif_w, gif_h) = encoder.out_size();
    #[cfg(windows)]
    let mut capturer = RegionCapturer::new(config.phys_w, config.phys_h, gif_w, gif_h, false)?;
    #[cfg(windows)]
    let mut rgba_buf: Vec<u8> = Vec::with_capacity((gif_w as usize) * (gif_h as usize) * 4);

    let start_at = Instant::now();
    let mut paused_total = Duration::ZERO;
    let mut pause_started: Option<Instant> = None;
    let mut last_status_sec = u64::MAX;
    let mut first_frame_logged = false;

    while !stop_flag.load(Ordering::Acquire) {
        if paused_flag.load(Ordering::Acquire) {
            if pause_started.is_none() {
                pause_started = Some(Instant::now());
                let sec = start_at.elapsed().saturating_sub(paused_total).as_secs();
                on_status(RecorderStatusEvent {
                    state: "paused".into(),
                    format: RecordingFormat::Gif,
                    elapsed_sec: sec,
                    record_audio: false,
                    file_path: None,
                    error: None,
                });
            }
            thread::sleep(Duration::from_millis(40));
            continue;
        }

        if let Some(ps) = pause_started.take() {
            paused_total += ps.elapsed();
            last_status_sec = u64::MAX;
        }

        let tick_start = Instant::now();
        #[cfg(windows)]
        let captured = capturer
            .capture_rgba_into(config.phys_x, config.phys_y, config.show_cursor, &mut rgba_buf)
            .is_ok();
        #[cfg(windows)]
        if captured {
            encoder.push_rgba_frame(&rgba_buf, gif_w, gif_h)?;
            if !first_frame_logged {
                first_frame_logged = true;
                info!(
                    "录屏：GIF 首帧已写入 {}ms",
                    pipeline_started.elapsed().as_millis()
                );
            }
        }
        #[cfg(not(windows))]
        if let Ok(rgba) = capture_region_for_recording(
            config.phys_x,
            config.phys_y,
            config.phys_w,
            config.phys_h,
            gif_w,
            gif_h,
            config.show_cursor,
            false,
        ) {
            encoder.push_rgba_frame(&rgba, gif_w, gif_h)?;
            if !first_frame_logged {
                first_frame_logged = true;
                info!(
                    "录屏：GIF 首帧已写入 {}ms",
                    pipeline_started.elapsed().as_millis()
                );
            }
        }

        let active_elapsed = start_at.elapsed().saturating_sub(paused_total);
        let sec = active_elapsed.as_secs();
        if sec != last_status_sec {
            last_status_sec = sec;
            on_status(RecorderStatusEvent {
                state: "recording".into(),
                format: RecordingFormat::Gif,
                elapsed_sec: sec,
                record_audio: false,
                file_path: None,
                error: None,
            });
        }

        let spent = tick_start.elapsed();
        if spent < frame_interval {
            thread::sleep(frame_interval - spent);
        }
    }

    on_status(RecorderStatusEvent {
        state: "saving".into(),
        format: RecordingFormat::Gif,
        elapsed_sec: start_at.elapsed().saturating_sub(paused_total).as_secs(),
        record_audio: false,
        file_path: None,
        error: None,
    });

    encoder.finish()?;
    Ok(())
}

/// 录屏专用 WASAPI Loopback 采集：原生设备混音格式线性重采样到 48kHz Stereo i16。
#[cfg(windows)]
fn run_stereo_48k_loopback(
    device_id: Option<&str>,
    tx: &mpsc::SyncSender<Vec<i16>>,
    stop_flag: &Arc<AtomicBool>,
    paused_flag: &Arc<AtomicBool>,
) -> Result<(), String> {
    use wasapi::{
        get_default_device, initialize_mta, DeviceCollection, Direction, SampleType, ShareMode,
    };

    let _ = initialize_mta();
    let device = if let Some(target_id) = device_id.filter(|s| !s.is_empty() && *s != "default") {
        let collection = DeviceCollection::new(&Direction::Render)
            .map_err(|e| format!("枚举音频设备失败: {e:?}"))?;
        let count = collection.get_nbr_devices().unwrap_or(0);
        let mut found = None;
        for idx in 0..count {
            if let Ok(dev) = collection.get_device_at_index(idx) {
                if dev.get_id().ok().as_deref() == Some(target_id) {
                    found = Some(dev);
                    break;
                }
            }
        }
        found.unwrap_or(
            get_default_device(&Direction::Render)
                .map_err(|e| format!("获取默认输出设备失败: {e:?}"))?,
        )
    } else {
        get_default_device(&Direction::Render)
            .map_err(|e| format!("获取默认输出设备失败: {e:?}"))?
    };

    let mut audio_client = device
        .get_iaudioclient()
        .map_err(|e| format!("创建 IAudioClient 失败: {e:?}"))?;
    let mix_format = audio_client
        .get_mixformat()
        .map_err(|e| format!("读取混音格式失败: {e:?}"))?;

    let in_rate = mix_format.get_samplespersec();
    let channels = mix_format.get_nchannels().max(1) as usize;
    let bits = mix_format.get_bitspersample();
    let subformat = mix_format.get_subformat().unwrap_or(SampleType::Float);
    let block_align = mix_format.get_blockalign() as usize;

    let (_def_time, min_time) = audio_client
        .get_periods()
        .map_err(|e| format!("获取音频周期失败: {e:?}"))?;
    audio_client
        .initialize_client(
            &mix_format,
            min_time,
            &Direction::Capture,
            &ShareMode::Shared,
            false,
        )
        .map_err(|e| format!("初始化录屏音频 Loopback 失败: {e:?}"))?;

    let h_event = audio_client
        .set_get_eventhandle()
        .map_err(|e| format!("绑定音频事件失败: {e:?}"))?;
    let capture_client = audio_client
        .get_audiocaptureclient()
        .map_err(|e| format!("获取音频采集端失败: {e:?}"))?;
    audio_client
        .start_stream()
        .map_err(|e| format!("启动录屏音频流失败: {e:?}"))?;

    let mut raw_queue: VecDeque<u8> = VecDeque::with_capacity(block_align * 4096);
    let step = in_rate as f64 / 48_000.0;
    let mut frac_pos: f64 = 0.0;

    while !stop_flag.load(Ordering::Acquire) {
        let _ = h_event.wait_for_event(40);
        if stop_flag.load(Ordering::Acquire) {
            break;
        }
        if capture_client.read_from_device_to_deque(&mut raw_queue).is_err() || raw_queue.is_empty()
        {
            continue;
        }
        let bytes: Vec<u8> = raw_queue.drain(..).collect();
        if paused_flag.load(Ordering::Acquire) {
            continue;
        }

        // 先提取交错立体声 f32 [L, R, L, R, ...]
        let stereo_f32: Vec<[f32; 2]> = match (subformat, bits) {
            (SampleType::Float, 32) => bytes
                .chunks_exact(4 * channels)
                .map(|frame| {
                    let l = f32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]);
                    let r = if channels >= 2 {
                        f32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]])
                    } else {
                        l
                    };
                    [l, r]
                })
                .collect(),
            (SampleType::Int, 16) => bytes
                .chunks_exact(2 * channels)
                .map(|frame| {
                    let l = i16::from_le_bytes([frame[0], frame[1]]) as f32 / 32768.0;
                    let r = if channels >= 2 {
                        i16::from_le_bytes([frame[2], frame[3]]) as f32 / 32768.0
                    } else {
                        l
                    };
                    [l, r]
                })
                .collect(),
            _ => continue,
        };

        if stereo_f32.is_empty() {
            continue;
        }

        let mut out_i16 = Vec::with_capacity(((stereo_f32.len() as f64 / step) as usize + 4) * 2);
        while (frac_pos as usize) < stereo_f32.len() {
            let idx = frac_pos as usize;
            let t = (frac_pos - idx as f64) as f32;
            let a = stereo_f32[idx];
            let b = if idx + 1 < stereo_f32.len() {
                stereo_f32[idx + 1]
            } else {
                a
            };
            let l = (a[0] + (b[0] - a[0]) * t).clamp(-1.0, 1.0);
            let r = (a[1] + (b[1] - a[1]) * t).clamp(-1.0, 1.0);
            out_i16.push((l * 32767.0) as i16);
            out_i16.push((r * 32767.0) as i16);
            frac_pos += step;
        }
        frac_pos -= stereo_f32.len() as f64;

        if !out_i16.is_empty() {
            let _ = tx.try_send(out_i16);
        }
    }

    let _ = audio_client.stop_stream();
    Ok(())
}
