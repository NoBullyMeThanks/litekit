pub mod core;
pub mod modules;

use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use tauri::{Manager, RunEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::core::capture::CapturedScreen;
use crate::core::local::manager::{init_app_model_dirs, set_custom_models_root};
use crate::core::local::ocr::PpOcrV4Engine;
use crate::core::settings::{
    apply_windows_autostart, load_settings_from_disk, AppSettings, CloseAction, HotkeyConfig,
    ThemeMode,
};
use crate::core::tray::setup_tray;
use crate::core::window::{
    cancel_active_menu_mode, ensure_settings_window, record_main_thread_id, ToastPayload,
};
use crate::modules::dict::commands::{
    close_dict_window_cmd, dict_ai_explain, dict_lookup, dict_suggest, get_dict_history,
    get_dict_pinned, get_latest_dict_result, open_dict_hotkey_internal, open_dict_window_cmd,
    set_dict_pinned,
};
use crate::modules::dict::ecdict::EcdictEngine;
use crate::modules::dict::online_dict::OnlineDictClient;
use crate::modules::dict::types::DictLookupResult;
use crate::modules::ocr::commands::{
    close_ocr_result, copy_ocr_text, get_ocr_result, ocr_recognize_region, start_ocr_tracking,
    OcrResultPayload,
};
use crate::modules::ocr::tracker::OcrTrackerHandle;
use crate::modules::recorder::commands::{
    close_dock_mode, close_recorder_bar, copy_recording_path, get_dock_state, get_media_dirs,
    get_recorder_status, open_dock_mode, open_main_from_dock, open_media_dir,
    open_recording_folder, pick_directory, start_recorder_selector,
    start_recorder_selector_internal, start_screen_recording, stop_screen_recording,
    toggle_recording_pause,
};
use crate::modules::recorder::pipeline::{RecorderHandle, RecorderStatusEvent, RecordingFormat};
use crate::modules::screenshot::commands::{
    cancel_screenshot, close_pin, copy_pin_image, copy_screenshot, focus_selector_window,
    get_capture_image, get_capture_meta, get_pin_image, pin_screenshot, save_pin_image,
    save_screenshot, start_screenshot, start_screenshot_internal,
};
use crate::modules::subtitle::commands::{
    clear_subtitle_history, delete_model_package, get_latest_toast, get_model_packages,
    get_models_dir, get_settings, get_subtitle_history, get_subtitle_status, install_model_package,
    list_audio_devices, list_toolbox_modules, open_settings_window, save_settings,
    set_click_through, set_hotkeys_suspended, settings_window_ready, show_toast, start_subtitle,
    stop_subtitle, test_translation_engine, toggle_click_through_internal, toggle_subtitle,
    toggle_subtitle_internal,
};
use crate::modules::subtitle::pipeline::{SubtitleLine, SubtitlePipelineHandle};

pub struct AppState {
    pub settings: Mutex<AppSettings>,
    pub pipeline: Mutex<Option<SubtitlePipelineHandle>>,
    pub history: Arc<Mutex<Vec<SubtitleLine>>>,
    pub pending_captures: Mutex<HashMap<usize, CapturedScreen>>,
    pub capture_session: AtomicU64,
    pub capture_busy: AtomicBool,
    pub pins: Mutex<HashMap<String, Vec<u8>>>,
    pub pin_counter: AtomicU64,
    pub ocr_engine: Mutex<Option<Arc<PpOcrV4Engine>>>,
    pub ocr_result: Mutex<Option<OcrResultPayload>>,
    pub ocr_tracker: Mutex<Option<OcrTrackerHandle>>,
    pub dict_ecdict: Mutex<Option<Arc<EcdictEngine>>>,
    pub dict_online: Mutex<Option<Arc<OnlineDictClient>>>,
    pub dict_result: Mutex<DictLookupResult>,
    pub dict_history: Mutex<Vec<String>>,
    pub dict_epoch: AtomicU64,
    pub dict_pinned: AtomicBool,
    pub recorder: Mutex<Option<RecorderHandle>>,
    pub recorder_status: Mutex<RecorderStatusEvent>,
    pub subtitle_epoch: AtomicU64,
    pub subtitle_starting: AtomicBool,
    pub hotkeys_suspended: AtomicBool,
    pub close_action_exit: AtomicBool,
    pub is_light_theme: AtomicBool,
    pub settings_ready: AtomicBool,
    pub settings_show_epoch: AtomicU64,
    pub toast_epoch: AtomicU64,
    pub latest_toast: std::sync::Mutex<Option<ToastPayload>>,
    pub quitting: AtomicBool,
}

/// 重新注册全部全局快捷键（先校验语法与冲突，再原子重载）。
pub fn reload_global_hotkeys(app: &tauri::AppHandle, hotkeys: &HotkeyConfig) -> Result<(), String> {
    let entries = [
        ("开启 / 停止实时字幕", hotkeys.toggle_subtitle.trim()),
        ("切换字幕鼠标穿透", hotkeys.toggle_click_through.trim()),
        ("截图与识字", hotkeys.screenshot.trim()),
        ("轻量录屏 / 停止", hotkeys.recorder.trim()),
        ("划词查词 / 词典", hotkeys.dictionary.trim()),
    ];

    // 1. 校验非空热键语法合法性及内部冲突
    let mut seen: HashSet<String> = HashSet::new();
    for (label, key) in entries {
        if key.is_empty() {
            continue;
        }
        Shortcut::from_str(key).map_err(|_| format!("不支持的快捷键格式 `{key}`（{label}）"))?;
        let norm = key.to_ascii_lowercase();
        if !seen.insert(norm) {
            return Err(format!("快捷键 `{key}` 与其他功能重复，请更换组合"));
        }
    }

    // 2. 清空旧热键并注册新热键
    let _ = app.global_shortcut().unregister_all();

    let register = |key: &str,
                    label: &str,
                    handler: Box<dyn Fn(&tauri::AppHandle) + Send + Sync + 'static>|
     -> Result<(), String> {
        if key.is_empty() {
            return Ok(());
        }
        app.global_shortcut()
            .on_shortcut(key, move |app, _shortcut, event| {
                if event.state == ShortcutState::Pressed {
                    handler(app);
                }
            })
            .map_err(|e| format!("注册全局快捷键 `{key}`（{label}）失败，可能已被其他软件占用: {e}"))?;
        info!("已注册全局快捷键 `{key}` -> {label}");
        Ok(())
    };

    let mut first_err: Option<String> = None;
    let mut record_res = |res: Result<(), String>| {
        if let Err(e) = res {
            warn!("{e}");
            if first_err.is_none() {
                first_err = Some(e);
            }
        }
    };

    record_res(register(
        hotkeys.toggle_subtitle.trim(),
        "开关实时字幕",
        Box::new(|app| {
            let handle = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = toggle_subtitle_internal(&handle).await;
            });
        }),
    ));

    record_res(register(
        hotkeys.toggle_click_through.trim(),
        "切换字幕鼠标穿透",
        Box::new(|app| {
            let handle = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = toggle_click_through_internal(&handle).await;
            });
        }),
    ));

    record_res(register(
        hotkeys.screenshot.trim(),
        "截图与识字",
        Box::new(|app| {
            cancel_active_menu_mode(app);
            let handle = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = start_screenshot_internal(&handle, false).await;
            });
        }),
    ));

    record_res(register(
        hotkeys.recorder.trim(),
        "轻量录屏",
        Box::new(|app| {
            cancel_active_menu_mode(app);
            let handle = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = start_recorder_selector_internal(&handle, false).await;
            });
        }),
    ));

    record_res(register(
        hotkeys.dictionary.trim(),
        "划词查词 / 词典",
        Box::new(|app| {
            cancel_active_menu_mode(app);
            let handle = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = open_dict_hotkey_internal(&handle).await;
            });
        }),
    ));

    if let Some(err) = first_err {
        return Err(err);
    }
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "litekit_lib=info,warn".into()),
        )
        .try_init();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_store::Builder::new().build())
        .setup(|app| {
            let bundled_models = app.path().resource_dir().ok().map(|d| d.join("models"));
            let fallback_writable = app.path().app_local_data_dir().ok().map(|d| d.join("models"));
            init_app_model_dirs(bundled_models, fallback_writable);

            let loaded_settings = load_settings_from_disk(app.handle());
            set_custom_models_root(loaded_settings.models_dir.as_deref());
            let initial_settings = loaded_settings.clone();

            app.manage(AppState {
                settings: Mutex::new(loaded_settings),
                pipeline: Mutex::new(None),
                history: Arc::new(Mutex::new(Vec::new())),
                pending_captures: Mutex::new(HashMap::new()),
                capture_session: AtomicU64::new(0),
                capture_busy: AtomicBool::new(false),
                pins: Mutex::new(HashMap::new()),
                pin_counter: AtomicU64::new(0),
                ocr_engine: Mutex::new(None),
                ocr_result: Mutex::new(None),
                ocr_tracker: Mutex::new(None),
                dict_ecdict: Mutex::new(None),
                dict_online: Mutex::new(None),
                dict_result: Mutex::new(DictLookupResult::idle()),
                dict_history: Mutex::new(Vec::new()),
                dict_epoch: AtomicU64::new(0),
                dict_pinned: AtomicBool::new(false),
                recorder: Mutex::new(None),
                recorder_status: Mutex::new(RecorderStatusEvent {
                    state: "idle".into(),
                    format: RecordingFormat::Mp4,
                    elapsed_sec: 0,
                    record_audio: true,
                    file_path: None,
                    error: None,
                }),
                subtitle_epoch: AtomicU64::new(0),
                subtitle_starting: AtomicBool::new(false),
                hotkeys_suspended: AtomicBool::new(false),
                close_action_exit: AtomicBool::new(
                    initial_settings.close_action == CloseAction::Exit,
                ),
                is_light_theme: AtomicBool::new(initial_settings.theme == ThemeMode::Light),
                settings_ready: AtomicBool::new(false),
                settings_show_epoch: AtomicU64::new(0),
                toast_epoch: AtomicU64::new(0),
                latest_toast: std::sync::Mutex::new(None),
                quitting: AtomicBool::new(false),
            });

            record_main_thread_id();
            setup_tray(app.handle())?;
            if let Err(e) = reload_global_hotkeys(app.handle(), &initial_settings.hotkeys) {
                warn!("初始化全局快捷键警告: {e}");
            }
            if initial_settings.auto_start {
                if let Err(e) = apply_windows_autostart(true) {
                    warn!("同步开机自启动注册表项失败: {e}");
                }
            }
            let silent_autostart = std::env::args().any(|arg| arg == "--autostart");
            if !silent_autostart {
                ensure_settings_window(app.handle())?;
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            list_audio_devices,
            get_model_packages,
            get_models_dir,
            install_model_package,
            delete_model_package,
            test_translation_engine,
            start_subtitle,
            stop_subtitle,
            toggle_subtitle,
            set_click_through,
            get_subtitle_status,
            get_subtitle_history,
            clear_subtitle_history,
            list_toolbox_modules,
            open_settings_window,
            settings_window_ready,
            start_screenshot,
            get_capture_meta,
            get_capture_image,
            cancel_screenshot,
            copy_screenshot,
            save_screenshot,
            pin_screenshot,
            get_pin_image,
            copy_pin_image,
            save_pin_image,
            close_pin,
            focus_selector_window,
            ocr_recognize_region,
            get_ocr_result,
            copy_ocr_text,
            close_ocr_result,
            start_ocr_tracking,
            start_recorder_selector,
            start_screen_recording,
            toggle_recording_pause,
            stop_screen_recording,
            get_recorder_status,
            open_recording_folder,
            get_media_dirs,
            open_media_dir,
            pick_directory,
            open_dock_mode,
            open_main_from_dock,
            close_dock_mode,
            get_dock_state,
            copy_recording_path,
            close_recorder_bar,
            set_hotkeys_suspended,
            show_toast,
            get_latest_toast,
            open_dict_window_cmd,
            dict_lookup,
            dict_suggest,
            dict_ai_explain,
            get_latest_dict_result,
            get_dict_history,
            set_dict_pinned,
            get_dict_pinned,
            close_dict_window_cmd,
        ])
        .build(tauri::generate_context!())
        .expect("构建 LiteKit Tauri 应用失败");

    app.run(|app_handle, event| {
        if let RunEvent::ExitRequested { api, .. } = event {
            let state = app_handle.state::<AppState>();
            if !state.quitting.load(Ordering::SeqCst) {
                api.prevent_exit();
            } else {
                if let Ok(mut guard) = state.pipeline.try_lock() {
                    if let Some(handle) = guard.take() {
                        handle.stop();
                    }
                }
                if let Ok(mut guard) = state.ocr_tracker.try_lock() {
                    if let Some(handle) = guard.take() {
                        handle.stop();
                    }
                }
                if let Ok(mut guard) = state.recorder.try_lock() {
                    if let Some(handle) = guard.take() {
                        let _ = handle.stop_and_finalize();
                    }
                }
            }
        }
    });
}
