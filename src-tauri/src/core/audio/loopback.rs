use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::AudioDeviceInfo;

/// 向异步流水线发送的 16kHz Mono PCM 音频块。
pub type PcmSender = mpsc::Sender<Vec<i16>>;

#[cfg(windows)]
mod platform {
    use super::*;
    use std::collections::VecDeque;
    use std::thread::{self, JoinHandle};

    use tracing::{error, info, warn};
    use wasapi::{
        get_default_device, initialize_mta, Device, DeviceCollection, Direction, SampleType,
        ShareMode,
    };

    use crate::core::audio::resampler::{LinearResampler, TARGET_SAMPLE_RATE};

    pub fn list_output_devices() -> Result<Vec<AudioDeviceInfo>, String> {
        let _ = initialize_mta();
        let default_id = get_default_device(&Direction::Render)
            .ok()
            .and_then(|d| d.get_id().ok());

        let collection = DeviceCollection::new(&Direction::Render)
            .map_err(|e| format!("枚举音频输出设备失败: {e:?}"))?;
        let count = collection
            .get_nbr_devices()
            .map_err(|e| format!("获取设备数量失败: {e:?}"))?;

        let mut devices = Vec::with_capacity(count as usize);
        for idx in 0..count {
            if let Ok(dev) = collection.get_device_at_index(idx) {
                let id = dev.get_id().unwrap_or_default();
                let name = dev
                    .get_friendlyname()
                    .unwrap_or_else(|_| format!("音频设备 #{idx}"));
                let is_default = default_id.as_deref() == Some(id.as_str());
                devices.push(AudioDeviceInfo {
                    id,
                    name,
                    is_default,
                });
            }
        }
        // 默认设备置顶
        devices.sort_by_key(|d| !d.is_default);
        Ok(devices)
    }

    fn resolve_render_device(device_id: Option<&str>) -> Result<Device, String> {
        if let Some(target_id) = device_id.filter(|s| !s.is_empty() && *s != "default") {
            let collection = DeviceCollection::new(&Direction::Render)
                .map_err(|e| format!("枚举音频设备失败: {e:?}"))?;
            let count = collection.get_nbr_devices().unwrap_or(0);
            for idx in 0..count {
                if let Ok(dev) = collection.get_device_at_index(idx) {
                    if dev.get_id().ok().as_deref() == Some(target_id) {
                        return Ok(dev);
                    }
                }
            }
            warn!("未找到指定音频设备 {target_id}，回退到系统默认输出设备");
        }
        get_default_device(&Direction::Render)
            .map_err(|e| format!("无法获取系统默认输出设备: {e:?}"))
    }

    pub fn spawn_loopback_capture(
        device_id: Option<String>,
        tx: PcmSender,
        cancel: CancellationToken,
    ) -> Result<JoinHandle<()>, String> {
        let handle = thread::Builder::new()
            .name("wasapi-loopback".into())
            .spawn(move || {
                if let Err(err) = run_capture_loop(device_id.as_deref(), &tx, &cancel) {
                    if !cancel.is_cancelled() {
                        error!("WASAPI Loopback 采集线程异常退出: {err}");
                    }
                }
                info!("WASAPI Loopback 采集线程已优雅停止");
            })
            .map_err(|e| format!("启动音频采集线程失败: {e}"))?;
        Ok(handle)
    }

    fn run_capture_loop(
        device_id: Option<&str>,
        tx: &PcmSender,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        initialize_mta()
            .ok()
            .map_err(|e| format!("COM MTA 初始化失败: {e:?}"))?;

        let device = resolve_render_device(device_id)?;
        let dev_name = device
            .get_friendlyname()
            .unwrap_or_else(|_| "Default Output".into());
        let mut audio_client = device
            .get_iaudioclient()
            .map_err(|e| format!("创建 IAudioClient 失败: {e:?}"))?;

        let mix_format = audio_client
            .get_mixformat()
            .map_err(|e| format!("读取系统混音格式失败: {e:?}"))?;

        let in_rate = mix_format.get_samplespersec();
        let channels = mix_format.get_nchannels();
        let bits = mix_format.get_bitspersample();
        let subformat = mix_format.get_subformat().unwrap_or(SampleType::Float);
        let block_align = mix_format.get_blockalign() as usize;

        info!(
            "WASAPI Loopback 已连接设备 [{dev_name}]: {in_rate}Hz, {channels}ch, {bits}bit ({subformat:?})"
        );

        let (_def_time, min_time) = audio_client
            .get_periods()
            .map_err(|e| format!("获取音频周期失败: {e:?}"))?;

        // 对 Render 设备使用 Direction::Capture 自动启用 AUDCLNT_STREAMFLAGS_LOOPBACK
        // 传入设备原生 mix_format 且 autoconvert=false，在 Rust 端重采样以获得最高驱动兼容性
        audio_client
            .initialize_client(
                &mix_format,
                min_time,
                &Direction::Capture,
                &ShareMode::Shared,
                false,
            )
            .map_err(|e| format!("初始化 WASAPI Loopback 失败: {e:?}"))?;

        let h_event = audio_client
            .set_get_eventhandle()
            .map_err(|e| format!("绑定音频事件句柄失败: {e:?}"))?;

        let capture_client = audio_client
            .get_audiocaptureclient()
            .map_err(|e| format!("获取 IAudioCaptureClient 失败: {e:?}"))?;

        audio_client
            .start_stream()
            .map_err(|e| format!("启动音频流失败: {e:?}"))?;

        let mut resampler = LinearResampler::new(in_rate, channels, TARGET_SAMPLE_RATE);
        let mut raw_queue: VecDeque<u8> = VecDeque::with_capacity(block_align * 4096);

        while !cancel.is_cancelled() {
            // 等待新音频包（最多 50ms 超时以便及时响应取消信号）
            let _ = h_event.wait_for_event(50);
            if cancel.is_cancelled() {
                break;
            }

            if let Err(e) = capture_client.read_from_device_to_deque(&mut raw_queue) {
                warn!("读取 WASAPI 音频包警告: {e:?}");
                continue;
            }

            if raw_queue.is_empty() {
                continue;
            }

            let bytes: Vec<u8> = raw_queue.drain(..).collect();
            let pcm_16k = match (subformat, bits) {
                (SampleType::Float, 32) => {
                    let floats: Vec<f32> = bytes
                        .chunks_exact(4)
                        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                        .collect();
                    resampler.process_f32(&floats)
                }
                (SampleType::Int, 16) => {
                    let ints: Vec<i16> = bytes
                        .chunks_exact(2)
                        .map(|c| i16::from_le_bytes([c[0], c[1]]))
                        .collect();
                    resampler.process_i16(&ints)
                }
                (SampleType::Int, 32) => {
                    let floats: Vec<f32> = bytes
                        .chunks_exact(4)
                        .map(|c| {
                            let v = i32::from_le_bytes([c[0], c[1], c[2], c[3]]);
                            (v as f64 / i32::MAX as f64) as f32
                        })
                        .collect();
                    resampler.process_f32(&floats)
                }
                _ => {
                    warn!("暂不支持的采样格式: {subformat:?} {bits}bit");
                    continue;
                }
            };

            if !pcm_16k.is_empty() {
                // 使用 try_send 避免网络慢时反向阻塞实时音频线程
                if tx.try_send(pcm_16k).is_err() && cancel.is_cancelled() {
                    break;
                }
            }
        }

        let _ = audio_client.stop_stream();
        Ok(())
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;
    use std::thread::JoinHandle;

    pub fn list_output_devices() -> Result<Vec<AudioDeviceInfo>, String> {
        Ok(vec![AudioDeviceInfo {
            id: "default".into(),
            name: "Default System Output (Non-Windows Stub)".into(),
            is_default: true,
        }])
    }

    pub fn spawn_loopback_capture(
        _device_id: Option<String>,
        _tx: PcmSender,
        _cancel: CancellationToken,
    ) -> Result<JoinHandle<()>, String> {
        Err("当前平台暂不支持 WASAPI Loopback（仅 Windows 可用）".into())
    }
}

pub use platform::{list_output_devices, spawn_loopback_capture};
