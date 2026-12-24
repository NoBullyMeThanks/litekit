use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_global_shortcut::GlobalShortcutExt;

use crate::core::audio::loopback::list_output_devices;
use crate::core::audio::AudioDeviceInfo;
use crate::core::local::manager::{
    download_model_package, has_legacy_whisper_onnx, is_qwen_installed, is_sense_voice_installed,
    is_whisper_turbo_installed, list_model_packages, remove_model_package, resolve_models_root,
    set_custom_models_root, ModelPackageStatus, PKG_ASR_SENSE_VOICE, PKG_ASR_WHISPER_TURBO,
    PKG_TRANSLATOR_QWEN,
};
use crate::core::local::online_translator::{CustomApiTranslator, OnlineFreeTranslator};
use crate::core::module::{builtin_toolbox_descriptors, ToolDescriptor};
use crate::core::settings::{
    apply_windows_autostart, save_settings_to_disk, AppSettings, CloseAction, CustomApiConfig,
    LocalAsrKind, LocalTranslatorKind, ThemeMode,
};
use crate::core::window::{
    apply_dwm_theme, close_overlay_window, ensure_overlay_window, ensure_settings_window,
    resize_overlay_window_anchored_bottom, reveal_settings_window, set_overlay_click_through,
    show_toast_popup, theme_background_color, ToastPayload, SETTINGS_LABEL,
};
use crate::modules::subtitle::pipeline::{
    start_local_pipeline, LocalPipelineConfig, SubtitleEventSink, SubtitleLine, SubtitleStatusEvent,
};
use crate::{reload_global_hotkeys, AppState};

struct TauriSubtitleSink {
    app: AppHandle,
}

impl SubtitleEventSink for TauriSubtitleSink {
    fn on_subtitle(&self, line: SubtitleLine) {
        let _ = self.app.emit("subtitle:line", line);
    }

    fn on_audio_level(&self, rms: f32) {
        let _ = self.app.emit("subtitle:audio-level", rms);
    }

    fn on_error(&self, message: String) {
        let _ = self.app.emit("subtitle:error", &message);
        show_toast_popup(&self.app, "err", message, 3200);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranslationTestResult {
    pub translated_text: String,
    pub provider_label: String,
    pub elapsed_ms: u64,
}

fn engine_label(settings: &AppSettings) -> String {
    let asr = match settings.asr_engine {
        LocalAsrKind::SenseVoice => "SenseVoice CPU",
        LocalAsrKind::WhisperTurbo => "Whisper Turbo",
    };
    let trans = match settings.translator_engine {
        LocalTranslatorKind::OnlineFree => "极速在线翻译",
        LocalTranslatorKind::CustomApi => "AI 在线翻译",
        LocalTranslatorKind::Qwen25Local => "Qwen2.5",
    };
    format!("{asr} · {trans}")
}

struct StartingFlagGuard<'a>(&'a std::sync::atomic::AtomicBool);

impl Drop for StartingFlagGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

pub async fn start_subtitle_internal(app: &AppHandle) -> Result<SubtitleStatusEvent, String> {
    let state = app.state::<AppState>();
    let my_epoch = state.subtitle_epoch.fetch_add(1, Ordering::SeqCst) + 1;
    state.subtitle_starting.store(true, Ordering::SeqCst);
    let _starting_guard = StartingFlagGuard(&state.subtitle_starting);

    let settings = state.settings.lock().await.clone();
    let root = resolve_models_root();

    // 1. 启动前按当前选中的识别与翻译引擎校验所需资源是否就绪
    match settings.asr_engine {
        LocalAsrKind::SenseVoice => {
            if !is_sense_voice_installed(&root) {
                return Err(
                    "尚未下载「SenseVoice」语音模型（230 MB），请先在「模型管理」页一键下载"
                        .into(),
                );
            }
        }
        LocalAsrKind::WhisperTurbo => {
            if !is_whisper_turbo_installed(&root) {
                if has_legacy_whisper_onnx(&root) {
                    return Err(
                        "「Whisper Turbo」已升级，请先在「模型管理」页下载，或切换为「SenseVoice」"
                            .into(),
                    );
                }
                return Err(
                    "尚未下载「Whisper Turbo」语音模型，请先在「模型管理」页下载或切换为「SenseVoice」"
                        .into(),
                );
            }
        }
    }

    match settings.translator_engine {
        LocalTranslatorKind::OnlineFree => {}
        LocalTranslatorKind::CustomApi => {
            if settings.custom_api.api_base.trim().is_empty() {
                return Err(
                    "尚未填写「自定义 AI 翻译」的接口地址 (Base URL)，请先在设置页填写或切换为「在线翻译」"
                        .into(),
                );
            }
            if settings.custom_api.model.trim().is_empty() {
                return Err(
                    "尚未填写「自定义 AI 翻译」的模型名称 (Model)，请先在设置页填写或切换为「在线翻译」"
                        .into(),
                );
            }
            if settings.custom_api.api_key.trim().is_empty() {
                return Err(
                    "尚未填写「自定义 AI 翻译」的 API Key，请先填写密钥或切换为免 Key「在线翻译」"
                        .into(),
                );
            }
        }
        LocalTranslatorKind::Qwen25Local => {
            if !is_qwen_installed(&root) {
                return Err(
                    "尚未安装「Qwen2.5-1.5B」本地翻译模型，请先下载或切换为免安装的「极速在线翻译」"
                        .into(),
                );
            }
        }
    }

    // 2. 停止旧流水线与硬字幕追踪（释放旧引擎内存与子进程）
    {
        let mut guard = state.pipeline.lock().await;
        if let Some(old) = guard.take() {
            old.stop();
        }
    }
    {
        let mut guard = state.ocr_tracker.lock().await;
        if let Some(old) = guard.take() {
            old.stop();
        }
    }

    // 3. 打开透明悬浮单句字幕条
    ensure_overlay_window(app, &settings.overlay)?;

    // 4. 启动实时字幕流水线
    let handle = match start_local_pipeline(
        LocalPipelineConfig {
            asr_kind: settings.asr_engine,
            translator_kind: settings.translator_engine,
            custom_api: settings.custom_api.clone(),
            audio_device_id: settings.audio_device_id.clone(),
            source_lang: settings.source_lang.clone(),
            vad_sensitivity: settings.vad_sensitivity,
        },
        state.history.clone(),
        Arc::new(TauriSubtitleSink { app: app.clone() }),
    )
    .await
    {
        Ok(h) => h,
        Err(e) => {
            if state.subtitle_epoch.load(Ordering::SeqCst) == my_epoch {
                close_overlay_window(app);
            }
            return Err(e);
        }
    };

    // 若在模型加载期间用户已点击停止按钮（或发起了新启动），立即销毁刚建好的流水线，防止状态错乱与进程泄漏
    if state.subtitle_epoch.load(Ordering::SeqCst) != my_epoch {
        handle.stop();
        close_overlay_window(app);
        let cancelled_status = SubtitleStatusEvent {
            running: false,
            click_through: settings.overlay.click_through,
            active_engine_label: engine_label(&settings),
            error: None,
        };
        let _ = app.emit("subtitle:status", &cancelled_status);
        return Ok(cancelled_status);
    }

    {
        let mut guard = state.pipeline.lock().await;
        *guard = Some(handle);
    }

    let status = SubtitleStatusEvent {
        running: true,
        click_through: settings.overlay.click_through,
        active_engine_label: engine_label(&settings),
        error: None,
    };
    let _ = app.emit("subtitle:status", &status);
    Ok(status)
}

pub async fn stop_subtitle_internal(app: &AppHandle) -> Result<SubtitleStatusEvent, String> {
    let state = app.state::<AppState>();
    // 递增代际号，立即使正在加载中的 start_subtitle / start_ocr_tracking 失效并自动回滚清理
    state.subtitle_epoch.fetch_add(1, Ordering::SeqCst);
    state.subtitle_starting.store(false, Ordering::SeqCst);
    {
        let mut guard = state.pipeline.lock().await;
        if let Some(handle) = guard.take() {
            handle.stop();
        }
    }
    {
        let mut guard = state.ocr_tracker.lock().await;
        if let Some(handle) = guard.take() {
            handle.stop();
        }
    }
    close_overlay_window(app);

    let settings = state.settings.lock().await.clone();
    let status = SubtitleStatusEvent {
        running: false,
        click_through: settings.overlay.click_through,
        active_engine_label: engine_label(&settings),
        error: None,
    };
    let _ = app.emit("subtitle:status", &status);
    Ok(status)
}

pub async fn toggle_subtitle_internal(app: &AppHandle) -> Result<SubtitleStatusEvent, String> {
    let state = app.state::<AppState>();
    let is_running = state.pipeline.lock().await.is_some()
        || state.ocr_tracker.lock().await.is_some()
        || state.subtitle_starting.load(Ordering::SeqCst);
    if is_running {
        stop_subtitle_internal(app).await
    } else {
        match start_subtitle_internal(app).await {
            Ok(status) => Ok(status),
            Err(err) => {
                let _ = ensure_settings_window(app);
                let _ = app.emit("subtitle:error", &err);
                show_toast_popup(app, "err", &err, 3200);
                Err(err)
            }
        }
    }
}

pub async fn toggle_click_through_internal(app: &AppHandle) -> Result<bool, String> {
    let state = app.state::<AppState>();
    let new_val = {
        let mut settings = state.settings.lock().await;
        settings.overlay.click_through = !settings.overlay.click_through;
        let _ = save_settings_to_disk(app, &settings);
        settings.overlay.click_through
    };
    set_overlay_click_through(app, new_val)?;
    Ok(new_val)
}

#[tauri::command]
pub async fn get_settings(state: State<'_, AppState>) -> Result<AppSettings, String> {
    Ok(state.settings.lock().await.clone())
}

#[tauri::command]
pub async fn save_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    mut new_settings: AppSettings,
) -> Result<(), String> {
    new_settings.lightweight_migrated_v3 = true;
    new_settings.custom_api_cleared_v4 = true;
    new_settings.hotkeys_migrated_v5 = true;
    new_settings.mono_theme_migrated_v6 = true;
    new_settings.hotkeys_migrated_v7 = true;
    let old_settings = state.settings.lock().await.clone();
    let hotkeys_changed = new_settings.hotkeys != old_settings.hotkeys;
    let was_suspended = state.hotkeys_suspended.load(Ordering::SeqCst);

    if hotkeys_changed || was_suspended {
        if let Err(e) = reload_global_hotkeys(&app, &new_settings.hotkeys) {
            let _ = reload_global_hotkeys(&app, &old_settings.hotkeys);
            state.hotkeys_suspended.store(false, Ordering::SeqCst);
            return Err(e);
        }
        state.hotkeys_suspended.store(false, Ordering::SeqCst);
    }

    if new_settings.auto_start != old_settings.auto_start {
        apply_windows_autostart(new_settings.auto_start)?;
    }

    save_settings_to_disk(&app, &new_settings)?;
    state.close_action_exit.store(
        new_settings.close_action == CloseAction::Exit,
        Ordering::SeqCst,
    );
    let is_light = new_settings.theme == ThemeMode::Light;
    state.is_light_theme.store(is_light, Ordering::SeqCst);
    if new_settings.theme != old_settings.theme {
        let app_theme = app.clone();
        let _ = app.run_on_main_thread(move || {
            if let Some(win) = app_theme.get_webview_window(SETTINGS_LABEL) {
                let _ = win.set_background_color(Some(theme_background_color(is_light)));
                apply_dwm_theme(&win, is_light);
            }
        });
    }

    if new_settings.models_dir != old_settings.models_dir {
        set_custom_models_root(new_settings.models_dir.as_deref());
        *state.ocr_engine.lock().await = None;
        *state.dict_ecdict.lock().await = None;
    }

    let click_through = new_settings.overlay.click_through;
    {
        let mut guard = state.settings.lock().await;
        *guard = new_settings.clone();
    }
    let _ = set_overlay_click_through(&app, click_through);
    let _ = app.emit("settings:updated", &new_settings);
    Ok(())
}

#[tauri::command]
pub fn list_audio_devices() -> Result<Vec<AudioDeviceInfo>, String> {
    list_output_devices()
}

#[tauri::command]
pub fn get_model_packages() -> Vec<ModelPackageStatus> {
    list_model_packages()
}

#[tauri::command]
pub fn get_models_dir() -> String {
    resolve_models_root().display().to_string()
}

#[tauri::command]
pub async fn install_model_package(
    app: AppHandle,
    state: State<'_, AppState>,
    package_id: String,
) -> Result<Vec<ModelPackageStatus>, String> {
    let app_clone = app.clone();
    download_model_package(&package_id, move |progress| {
        let _ = app_clone.emit("model:download-progress", progress);
    })
    .await?;

    // 下载完成后智能激活对应模型（如用户下载了 SenseVoice 轻量静音版，自动切换为当前使用，无需二次手点）
    let mut updated_settings: Option<AppSettings> = None;
    {
        let mut guard = state.settings.lock().await;
        if package_id == PKG_ASR_SENSE_VOICE && guard.asr_engine != LocalAsrKind::SenseVoice {
            guard.asr_engine = LocalAsrKind::SenseVoice;
            let _ = save_settings_to_disk(&app, &guard);
            updated_settings = Some(guard.clone());
        } else if package_id == PKG_ASR_WHISPER_TURBO
            && !is_sense_voice_installed(&resolve_models_root())
            && guard.asr_engine != LocalAsrKind::WhisperTurbo
        {
            guard.asr_engine = LocalAsrKind::WhisperTurbo;
            let _ = save_settings_to_disk(&app, &guard);
            updated_settings = Some(guard.clone());
        }
    }
    if let Some(s) = updated_settings {
        let _ = app.emit("settings:updated", &s);
    }

    Ok(list_model_packages())
}

#[tauri::command]
pub async fn delete_model_package(
    app: AppHandle,
    state: State<'_, AppState>,
    package_id: String,
) -> Result<Vec<ModelPackageStatus>, String> {
    // 删除模型前若正在运行字幕或 OCR 追踪，先安全停止并清空常驻缓存，避免文件句柄占用
    if state.pipeline.lock().await.is_some() || state.ocr_tracker.lock().await.is_some() {
        let _ = stop_subtitle_internal(&app).await;
    }
    {
        *state.ocr_engine.lock().await = None;
        *state.dict_ecdict.lock().await = None;
    }
    remove_model_package(&package_id)?;

    // 若删除的是当前选中的本地引擎，自动平滑回退至可用轻量引擎
    let root = resolve_models_root();
    let mut updated_settings: Option<AppSettings> = None;
    {
        let mut guard = state.settings.lock().await;
        if package_id == PKG_ASR_WHISPER_TURBO && guard.asr_engine == LocalAsrKind::WhisperTurbo {
            guard.asr_engine = LocalAsrKind::SenseVoice;
            let _ = save_settings_to_disk(&app, &guard);
            updated_settings = Some(guard.clone());
        } else if package_id == PKG_ASR_SENSE_VOICE
            && guard.asr_engine == LocalAsrKind::SenseVoice
            && is_whisper_turbo_installed(&root)
        {
            guard.asr_engine = LocalAsrKind::WhisperTurbo;
            let _ = save_settings_to_disk(&app, &guard);
            updated_settings = Some(guard.clone());
        } else if package_id == PKG_TRANSLATOR_QWEN
            && guard.translator_engine == LocalTranslatorKind::Qwen25Local
        {
            guard.translator_engine = LocalTranslatorKind::OnlineFree;
            let _ = save_settings_to_disk(&app, &guard);
            updated_settings = Some(guard.clone());
        }
    }
    if let Some(s) = updated_settings {
        let _ = app.emit("settings:updated", &s);
    }

    Ok(list_model_packages())
}

#[tauri::command]
pub async fn test_translation_engine(
    kind: LocalTranslatorKind,
    custom_api: CustomApiConfig,
) -> Result<TranslationTestResult, String> {
    let sample = "Real-time subtitle translation is fast and quiet.";
    let t0 = Instant::now();
    match kind {
        LocalTranslatorKind::OnlineFree => {
            let engine = OnlineFreeTranslator::new()?;
            let (zh, provider) = engine.translate_with_source(sample).await?;
            Ok(TranslationTestResult {
                translated_text: zh,
                provider_label: provider.to_string(),
                elapsed_ms: t0.elapsed().as_millis() as u64,
            })
        }
        LocalTranslatorKind::CustomApi => {
            let engine = CustomApiTranslator::new(&custom_api)?;
            let zh = engine.translate(sample).await?;
            Ok(TranslationTestResult {
                translated_text: zh,
                provider_label: custom_api.model,
                elapsed_ms: t0.elapsed().as_millis() as u64,
            })
        }
        LocalTranslatorKind::Qwen25Local => {
            let root = resolve_models_root();
            let engine = crate::core::local::online_translator::UnifiedTranslator::start(
                LocalTranslatorKind::Qwen25Local,
                &custom_api,
                &root,
            )
            .await?;
            let zh = engine.translate(sample).await?;
            engine.shutdown();
            Ok(TranslationTestResult {
                translated_text: zh,
                provider_label: "Qwen2.5-1.5B".into(),
                elapsed_ms: t0.elapsed().as_millis() as u64,
            })
        }
    }
}

#[tauri::command]
pub async fn start_subtitle(app: AppHandle) -> Result<SubtitleStatusEvent, String> {
    start_subtitle_internal(&app).await
}

#[tauri::command]
pub async fn stop_subtitle(app: AppHandle) -> Result<SubtitleStatusEvent, String> {
    stop_subtitle_internal(&app).await
}

#[tauri::command]
pub async fn toggle_subtitle(app: AppHandle) -> Result<SubtitleStatusEvent, String> {
    toggle_subtitle_internal(&app).await
}

#[tauri::command]
pub async fn set_click_through(
    app: AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<bool, String> {
    {
        let mut settings = state.settings.lock().await;
        settings.overlay.click_through = enabled;
        let _ = save_settings_to_disk(&app, &settings);
    }
    set_overlay_click_through(&app, enabled)?;
    Ok(enabled)
}

#[tauri::command]
pub async fn resize_overlay_anchor_bottom(
    app: AppHandle,
    logical_width: f64,
    logical_height: f64,
) -> Result<(), String> {
    let app_main = app.clone();
    app.run_on_main_thread(move || {
        let _ = resize_overlay_window_anchored_bottom(&app_main, logical_width, logical_height);
    })
    .map_err(|e| format!("调整字幕浮窗高度失败: {e}"))
}

#[tauri::command]
pub async fn get_subtitle_status(state: State<'_, AppState>) -> Result<SubtitleStatusEvent, String> {
    let audio_running = state.pipeline.lock().await.is_some();
    let ocr_running = state.ocr_tracker.lock().await.is_some();
    let settings = state.settings.lock().await.clone();
    let active_engine_label = if ocr_running {
        let trans = match settings.translator_engine {
            LocalTranslatorKind::OnlineFree => "极速在线翻译",
            LocalTranslatorKind::CustomApi => "AI 在线翻译",
            LocalTranslatorKind::Qwen25Local => "Qwen2.5",
        };
        format!("硬字幕 OCR · {trans}")
    } else {
        engine_label(&settings)
    };
    Ok(SubtitleStatusEvent {
        running: audio_running || ocr_running,
        click_through: settings.overlay.click_through,
        active_engine_label,
        error: None,
    })
}

#[tauri::command]
pub async fn get_subtitle_history(state: State<'_, AppState>) -> Result<Vec<SubtitleLine>, String> {
    Ok(state.history.lock().await.clone())
}

#[tauri::command]
pub async fn clear_subtitle_history(state: State<'_, AppState>) -> Result<(), String> {
    state.history.lock().await.clear();
    Ok(())
}

#[tauri::command]
pub fn list_toolbox_modules() -> Vec<ToolDescriptor> {
    builtin_toolbox_descriptors()
}

#[tauri::command]
pub fn open_settings_window(app: AppHandle) -> Result<(), String> {
    ensure_settings_window(&app)
}

#[tauri::command]
pub fn settings_window_ready(app: AppHandle) -> Result<(), String> {
    let app_main = app.clone();
    app.run_on_main_thread(move || {
        reveal_settings_window(&app_main);
    })
    .map_err(|e| format!("显示主窗口失败: {e}"))
}

/// 供前端在录入自定义快捷键期间临时挂起/恢复全局热键，避免按下原热键时被系统拦截触发功能。
#[tauri::command]
pub async fn set_hotkeys_suspended(
    app: AppHandle,
    state: State<'_, AppState>,
    suspended: bool,
) -> Result<(), String> {
    if suspended {
        state.hotkeys_suspended.store(true, Ordering::SeqCst);
        let _ = app.global_shortcut().unregister_all();
    } else {
        state.hotkeys_suspended.store(false, Ordering::SeqCst);
        let hotkeys = state.settings.lock().await.hotkeys.clone();
        let _ = reload_global_hotkeys(&app, &hotkeys);
    }
    Ok(())
}

#[tauri::command]
pub fn show_toast(
    app: AppHandle,
    kind: String,
    message: String,
    duration_ms: Option<u64>,
) {
    let dur = duration_ms.unwrap_or_else(|| if kind == "err" { 3000 } else { 1800 });
    show_toast_popup(&app, &kind, message, dur);
}

#[tauri::command]
pub fn get_latest_toast(state: State<'_, AppState>) -> Option<ToastPayload> {
    state.latest_toast.lock().ok().and_then(|g| g.clone())
}
