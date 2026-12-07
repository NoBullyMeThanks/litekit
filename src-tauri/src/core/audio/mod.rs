pub mod loopback;
pub mod resampler;

use serde::{Deserialize, Serialize};

/// 描述一个 Windows 音频输出（播放）设备，用于 WASAPI Loopback 系统内录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}
