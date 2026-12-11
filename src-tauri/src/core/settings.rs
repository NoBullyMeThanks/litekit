use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use tracing::warn;

/// 本地语音识别引擎：默认采用纯 CPU 静音「SenseVoice 轻量多语种」，可选保留重型「Whisper Turbo」
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LocalAsrKind {
    SenseVoice,
    #[serde(other)]
    WhisperTurbo,
}

impl Default for LocalAsrKind {
    fn default() -> Self {
        Self::SenseVoice
    }
}

/// 字幕与识字翻译引擎：默认采用零占用的「极速在线翻译（免 Key 多源兜底）」，可选自定义 AI 接口或纯离线 Qwen2.5
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LocalTranslatorKind {
    OnlineFree,
    CustomApi,
    #[serde(other)]
    Qwen25Local,
}

impl Default for LocalTranslatorKind {
    fn default() -> Self {
        Self::OnlineFree
    }
}

/// 用户可选配置的 OpenAI 兼容在线大模型翻译参数（默认全部留空，由用户自行填写）
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CustomApiConfig {
    #[serde(default)]
    pub api_base: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayStyleConfig {
    pub bilingual: bool,
    pub font_size: u16,
    pub bg_opacity: f32,
    pub max_lines: usize,
    pub click_through: bool,
    pub show_audio_meter: bool,
}

impl Default for OverlayStyleConfig {
    fn default() -> Self {
        Self {
            bilingual: true,
            font_size: 20,
            bg_opacity: 0.72,
            max_lines: 2,
            click_through: false,
            show_audio_meter: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HotkeyConfig {
    pub toggle_subtitle: String,
    pub toggle_click_through: String,
    #[serde(default = "default_screenshot_hotkey")]
    pub screenshot: String,
    #[serde(default = "default_recorder_hotkey")]
    pub recorder: String,
    #[serde(default = "default_dictionary_hotkey")]
    pub dictionary: String,
    #[serde(default = "default_note_hotkey")]
    pub note: String,
    #[serde(default = "default_color_picker_hotkey")]
    pub color_picker: String,
}

fn default_screenshot_hotkey() -> String {
    "Alt+1".into()
}

fn default_recorder_hotkey() -> String {
    "Alt+5".into()
}

fn default_dictionary_hotkey() -> String {
    "Alt+3".into()
}

fn default_note_hotkey() -> String {
    "Alt+2".into()
}

fn default_color_picker_hotkey() -> String {
    "Alt+6".into()
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            toggle_subtitle: "Alt+4".into(),
            toggle_click_through: "Alt+L".into(),
            screenshot: default_screenshot_hotkey(),
            recorder: default_recorder_hotkey(),
            dictionary: default_dictionary_hotkey(),
            note: default_note_hotkey(),
            color_picker: default_color_picker_hotkey(),
        }
    }
}

/// 软件外观主题：夜间模式（深色）与日间模式（浅色）
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    Dark,
    Light,
}

impl Default for ThemeMode {
    fn default() -> Self {
        Self::Light
    }
}

/// 轻量录屏输出分辨率上限策略
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum RecorderResolution {
    #[serde(rename = "original")]
    Original,
    #[serde(rename = "1080p")]
    P1080,
    #[serde(rename = "720p")]
    P720,
}

impl Default for RecorderResolution {
    fn default() -> Self {
        Self::Original
    }
}

/// 轻量录屏参数设置（分辨率、帧率、码率、GIF 压缩及光标选项）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecorderSettingsConfig {
    /// 默认导出格式："mp4" | "gif"
    #[serde(default = "default_recorder_format")]
    pub default_format: String,
    #[serde(default)]
    pub resolution: RecorderResolution,
    #[serde(default = "default_mp4_fps")]
    pub mp4_fps: u32,
    /// MP4 视频码率（Mbps），0 表示按分辨率和帧率自动计算
    #[serde(default)]
    pub mp4_bitrate_mbps: u32,
    #[serde(default = "default_gif_fps")]
    pub gif_fps: u32,
    /// GIF 最大宽度（像素），0 表示不缩放
    #[serde(default = "default_gif_max_width")]
    pub gif_max_width: u32,
    #[serde(default = "default_true")]
    pub record_audio: bool,
    #[serde(default = "default_true")]
    pub show_cursor: bool,
}

fn default_recorder_format() -> String {
    "mp4".into()
}

fn default_mp4_fps() -> u32 {
    30
}

fn default_gif_fps() -> u32 {
    12
}

fn default_gif_max_width() -> u32 {
    960
}

fn default_true() -> bool {
    true
}

impl Default for RecorderSettingsConfig {
    fn default() -> Self {
        Self {
            default_format: default_recorder_format(),
            resolution: RecorderResolution::Original,
            mp4_fps: default_mp4_fps(),
            mp4_bitrate_mbps: 0,
            gif_fps: default_gif_fps(),
            gif_max_width: default_gif_max_width(),
            record_audio: true,
            show_cursor: true,
        }
    }
}

/// 点击主窗口关闭按钮时的默认行为
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CloseAction {
    MinimizeToTray,
    Exit,
}

impl Default for CloseAction {
    fn default() -> Self {
        Self::MinimizeToTray
    }
}

/// 实时字幕语音触发灵敏度（控制 Silero VAD 阈值与短语捕获速度）
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VadSensitivity {
    /// 高灵敏度（默认）：轻松捕获低音量、快语速及带 BGM 的视频人声
    High,
    /// 标准均衡
    Standard,
    /// 强抗噪：背景音乐/杂音非常大时减少误触发
    NoiseResistant,
}

impl Default for VadSensitivity {
    fn default() -> Self {
        Self::High
    }
}

/// 用户全局配置（支持轻量模式与纯离线模式无缝切换）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default)]
    pub theme: ThemeMode,
    #[serde(default)]
    pub auto_start: bool,
    #[serde(default)]
    pub close_action: CloseAction,
    #[serde(default)]
    pub asr_engine: LocalAsrKind,
    #[serde(default)]
    pub translator_engine: LocalTranslatorKind,
    #[serde(default)]
    pub custom_api: CustomApiConfig,
    /// 语音识别语种提示：auto / en / ja / ko / yue
    #[serde(default = "default_source_lang")]
    pub source_lang: String,
    #[serde(default)]
    pub vad_sensitivity: VadSensitivity,
    pub audio_device_id: Option<String>,
    #[serde(default)]
    pub screenshots_dir: Option<String>,
    #[serde(default)]
    pub recordings_dir: Option<String>,
    #[serde(default)]
    pub models_dir: Option<String>,
    #[serde(default)]
    pub overlay: OverlayStyleConfig,
    #[serde(default)]
    pub hotkeys: HotkeyConfig,
    #[serde(default)]
    pub recorder: RecorderSettingsConfig,
    /// 标记是否已完成 v3 轻量翻译默认迁移（仅首次升级触发一次，后续完全尊重用户手动选择）
    #[serde(default)]
    pub lightweight_migrated_v3: bool,
    /// 标记是否已清理旧版预填的自定义 AI 接口默认值（仅首次升级触发一次）
    #[serde(default)]
    pub custom_api_cleared_v4: bool,
    /// 标记是否已把旧版 Alt+S/A/V/D/N 默认快捷键迁移为 Alt+1~5（仅首次升级触发一次）
    #[serde(default)]
    pub hotkeys_migrated_v5: bool,
    /// 标记是否已把旧版深色界面迁移到黑白浅色主题（仅首次升级触发一次，之后完全尊重用户手动切换）
    #[serde(default)]
    pub mono_theme_migrated_v6: bool,
    /// 标记是否已把 Alt+1~5 的旧顺序（字幕/截图/词典/便签/录屏）迁移为工具箱新顺序（截图/便签/词典/字幕/录屏）
    #[serde(default)]
    pub hotkeys_migrated_v7: bool,
}

fn default_source_lang() -> String {
    "auto".into()
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Light,
            auto_start: false,
            close_action: CloseAction::MinimizeToTray,
            asr_engine: LocalAsrKind::SenseVoice,
            translator_engine: LocalTranslatorKind::OnlineFree,
            custom_api: CustomApiConfig::default(),
            source_lang: "auto".into(),
            vad_sensitivity: VadSensitivity::High,
            audio_device_id: None,
            screenshots_dir: None,
            recordings_dir: None,
            models_dir: None,
            overlay: OverlayStyleConfig::default(),
            hotkeys: HotkeyConfig::default(),
            recorder: RecorderSettingsConfig::default(),
            lightweight_migrated_v3: true,
            custom_api_cleared_v4: true,
            hotkeys_migrated_v5: true,
            mono_theme_migrated_v6: true,
            hotkeys_migrated_v7: true,
        }
    }
}

/// 窗口位置与尺寸记忆（单独保存在 `window_state.json`，避免拖拽窗口时污染用户业务配置）。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct WindowBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub maximized: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct OverlayPos {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WindowStateStore {
    #[serde(default)]
    pub settings: Option<WindowBounds>,
    #[serde(default)]
    pub overlay: Option<OverlayPos>,
}

/// 原子写入文本文件：先写同目录 `.tmp` 并 `sync_all()`，再原子替换目标文件，
/// 防止断电或异常退出时将配置文件写坏成半截或空文件。
pub fn atomic_write_string(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
    }
    let tmp_name = format!(
        ".{}.tmp.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("litekit"),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);

    {
        let mut f = File::create(&tmp_path).map_err(|e| format!("创建临时配置文件失败: {e}"))?;
        f.write_all(content.as_bytes())
            .map_err(|e| format!("写入临时配置文件失败: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("刷盘临时配置文件失败: {e}"))?;
    }

    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        };

        let src_w: Vec<u16> = OsStr::new(&tmp_path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let dst_w: Vec<u16> = OsStr::new(path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let ok = unsafe {
            MoveFileExW(
                src_w.as_ptr(),
                dst_w.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("原子替换配置文件失败: {err}"));
        }
    }

    #[cfg(not(windows))]
    {
        fs::rename(&tmp_path, path).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            format!("替换配置文件失败: {e}")
        })?;
    }

    Ok(())
}

fn settings_file_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|e| format!("无法获取配置目录: {e}"))?;
    fs::create_dir_all(&dir).map_err(|e| format!("创建配置目录失败: {e}"))?;
    Ok(dir.join("settings_v2_local.json"))
}

fn window_state_file_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|e| format!("无法获取配置目录: {e}"))?;
    fs::create_dir_all(&dir).map_err(|e| format!("创建配置目录失败: {e}"))?;
    Ok(dir.join("window_state.json"))
}

pub fn load_window_state_from_disk(app: &AppHandle) -> WindowStateStore {
    let Ok(path) = window_state_file_path(app) else {
        return WindowStateStore::default();
    };
    if !path.exists() {
        return WindowStateStore::default();
    }
    fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<WindowStateStore>(&raw).ok())
        .unwrap_or_default()
}

pub fn save_window_state_to_disk(app: &AppHandle, state: &WindowStateStore) -> Result<(), String> {
    let path = window_state_file_path(app)?;
    let content =
        serde_json::to_string_pretty(state).map_err(|e| format!("序列化窗口状态失败: {e}"))?;
    atomic_write_string(&path, &content)
}

pub fn load_settings_from_disk(app: &AppHandle) -> AppSettings {
    let Ok(path) = settings_file_path(app) else {
        return AppSettings::default();
    };
    // 兼容从旧包名 com.litesub.toolbox 自动无缝迁移用户配置（保留主题、快捷键、目录与录屏设置）
    if !path.exists() {
        if let Some(legacy_path) = path
            .parent()
            .and_then(|d| d.parent())
            .map(|p| p.join("com.litesub.toolbox").join("settings_v2_local.json"))
        {
            if legacy_path.exists() {
                let _ = fs::copy(&legacy_path, &path);
            }
        }
    }
    if !path.exists() {
        return AppSettings::default();
    }
    match fs::read_to_string(&path) {
        Ok(content) => {
            let mut s: AppSettings = match serde_json::from_str(&content) {
                Ok(parsed) => parsed,
                Err(e) => {
                    // 配置文件损坏时先备份，避免直接覆盖丢失用户排查依据
                    let backup = path.with_extension("json.corrupt.bak");
                    let _ = fs::copy(&path, &backup);
                    warn!(
                        "配置文件解析失败({e})，已备份损坏文件至 {} 并回退默认配置",
                        backup.display()
                    );
                    return AppSettings::default();
                }
            };
            let mut dirty = false;
            // Alt+R 与 NVIDIA / AMD 显卡性能统计热键冲突，自动迁移至新的默认录屏快捷键
            if s.hotkeys.recorder.eq_ignore_ascii_case("Alt+R") {
                s.hotkeys.recorder = default_recorder_hotkey();
                dirty = true;
            }
            // 首次升级至轻量架构时，默认将翻译切为免安装的「极速在线翻译」（立即砍掉 1.1GB 本地 LLM 独显发热）；
            // 若已下载 SenseVoice 则同步切为纯 CPU 识别，后续完全尊重用户手动切换。
            if !s.lightweight_migrated_v3 {
                s.translator_engine = LocalTranslatorKind::OnlineFree;
                let root = crate::core::local::manager::resolve_models_root();
                if crate::core::local::manager::is_sense_voice_installed(&root) {
                    s.asr_engine = LocalAsrKind::SenseVoice;
                }
                s.lightweight_migrated_v3 = true;
                dirty = true;
            }
            // 清理旧版本默认预填的自定义 AI 接口地址与模型名，全部留空交由用户自行填写
            if !s.custom_api_cleared_v4 {
                if s.custom_api.api_key.trim().is_empty() {
                    s.custom_api = CustomApiConfig::default();
                }
                s.custom_api_cleared_v4 = true;
                dirty = true;
            }
            // 旧版 Alt+S/A/D/N/V 迁移为 Alt+1~5（上一版默认顺序，后续由 v7 统一重排为工具箱新顺序）
            if !s.hotkeys_migrated_v5 {
                let legacy = [
                    (&mut s.hotkeys.toggle_subtitle, "Alt+S", "Alt+1"),
                    (&mut s.hotkeys.screenshot, "Alt+A", "Alt+2"),
                    (&mut s.hotkeys.dictionary, "Alt+D", "Alt+3"),
                    (&mut s.hotkeys.note, "Alt+N", "Alt+4"),
                    (&mut s.hotkeys.recorder, "Alt+V", "Alt+5"),
                ];
                for (slot, old, new) in legacy {
                    if slot.eq_ignore_ascii_case(old) {
                        *slot = new.into();
                    }
                }
                s.hotkeys_migrated_v5 = true;
                dirty = true;
            }
            // 2.0 黑白视觉改版：老用户首次升级时切到浅色主题，之后完全尊重手动切换
            if !s.mono_theme_migrated_v6 {
                s.theme = ThemeMode::Light;
                s.mono_theme_migrated_v6 = true;
                dirty = true;
            }
            // 工具箱快捷键顺序调整为 截图/便签/词典/字幕/录屏 = Alt+1~5：
            // 仅当五项仍全部保持上一版默认（字幕1/截图2/词典3/便签4/录屏5）时整体重排，自定义过的完全不动
            if !s.hotkeys_migrated_v7 {
                let untouched = s.hotkeys.toggle_subtitle.eq_ignore_ascii_case("Alt+1")
                    && s.hotkeys.screenshot.eq_ignore_ascii_case("Alt+2")
                    && s.hotkeys.dictionary.eq_ignore_ascii_case("Alt+3")
                    && s.hotkeys.note.eq_ignore_ascii_case("Alt+4")
                    && s.hotkeys.recorder.eq_ignore_ascii_case("Alt+5");
                if untouched {
                    s.hotkeys.toggle_subtitle = "Alt+4".into();
                    s.hotkeys.screenshot = "Alt+1".into();
                    s.hotkeys.note = "Alt+2".into();
                }
                s.hotkeys_migrated_v7 = true;
                dirty = true;
            }
            if dirty {
                let _ = save_settings_to_disk(app, &s);
            }
            s
        }
        Err(_) => AppSettings::default(),
    }
}

pub fn save_settings_to_disk(app: &AppHandle, settings: &AppSettings) -> Result<(), String> {
    let path = settings_file_path(app)?;
    let content =
        serde_json::to_string_pretty(settings).map_err(|e| format!("序列化配置失败: {e}"))?;
    atomic_write_string(&path, &content)
}

/// 同步 Windows 当前用户登录开机自启动项（HKCU\Software\Microsoft\Windows\CurrentVersion\Run -> LiteKit）。
#[cfg(windows)]
pub fn apply_windows_autostart(enabled: bool) -> Result<(), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyW, RegDeleteValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        REG_SZ,
    };

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    let subkey = to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let value_name = to_wide("LiteKit");
    let legacy_name = to_wide("LiteSub");

    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let status = RegCreateKeyW(HKEY_CURRENT_USER, subkey.as_ptr(), &mut hkey);
        if status != ERROR_SUCCESS {
            return Err(format!("打开 Windows 自启动注册表项失败 (code={status})"));
        }

        // 顺手清理可能残留的旧名称自启动项
        let _ = RegDeleteValueW(hkey, legacy_name.as_ptr());

        let result = if enabled {
            let exe = std::env::current_exe()
                .map_err(|e| format!("获取程序路径失败: {e}"))?;
            let cmd = format!("\"{}\" --autostart", exe.display());
            let cmd_w = to_wide(&cmd);
            let byte_len = (cmd_w.len() * std::mem::size_of::<u16>()) as u32;
            let set_status = RegSetValueExW(
                hkey,
                value_name.as_ptr(),
                0,
                REG_SZ,
                cmd_w.as_ptr() as *const u8,
                byte_len,
            );
            if set_status == ERROR_SUCCESS {
                Ok(())
            } else {
                Err(format!("写入开机自启动项失败 (code={set_status})"))
            }
        } else {
            let del_status = RegDeleteValueW(hkey, value_name.as_ptr());
            if del_status == ERROR_SUCCESS || del_status == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                Err(format!("移除开机自启动项失败 (code={del_status})"))
            }
        };

        let _ = RegCloseKey(hkey);
        result
    }
}

#[cfg(not(windows))]
pub fn apply_windows_autostart(_enabled: bool) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_overwrites_existing_file_cleanly() {
        let dir = std::env::temp_dir().join(format!(
            "litekit_atomic_write_test_{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("settings.json");

        atomic_write_string(&path, r#"{"v": 1}"#).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"v": 1}"#);

        atomic_write_string(&path, r#"{"v": 2, "ok": true}"#).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"v": 2, "ok": true}"#);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn window_state_store_roundtrip() {
        let state = WindowStateStore {
            settings: Some(WindowBounds {
                x: 120,
                y: 80,
                width: 960,
                height: 640,
                maximized: true,
            }),
            overlay: Some(OverlayPos { x: 400, y: 920 }),
        };
        let raw = serde_json::to_string(&state).unwrap();
        let parsed: WindowStateStore = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed, state);
    }
}
