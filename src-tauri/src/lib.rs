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
use crate::core::dock::stop_dock_controller;
use crate::core::local::manager::{
    init_app_model_dirs, migrate_legacy_models_if_needed, set_custom_models_root,
};
use crate::core::local::ocr::PpOcrV4Engine;
use crate::core::logging::init_logging_and_panic_hook;
use crate::core::settings::{
    apply_windows_autostart, load_settings_from_disk, load_window_state_from_disk, AppSettings,
    CloseAction, HotkeyConfig, ThemeMode, WindowStateStore,
};
use crate::core::single_instance::{
    acquire_single_instance, start_activation_listener, stop_activation_listener,
    SingleInstanceOutcome,
};
use crate::core::tray::setup_tray;
use crate::core::window::{
    cancel_active_menu_mode, ensure_settings_window, flush_window_state, litekit_window_focused,
    record_main_thread_id, show_toast_popup, ToastPayload,
};
use crate::modules::dict::commands::{
    close_dict_window_cmd, dict_ai_explain, dict_lookup, dict_suggest, get_dict_history,
    get_dict_pinned, get_latest_dict_result, open_dict_hotkey_internal, open_dict_window_cmd,
    set_dict_pinned,
};
use crate::modules::dict::ecdict::EcdictEngine;
use crate::modules::dict::online_dict::OnlineDictClient;
use crate::modules::dict::types::DictLookupResult;
use crate::modules::notes::commands::{
    note_add_image, note_close, note_create, note_from_screenshot, note_get, note_menu_expand,
    note_menu_restore, note_open, note_open_link, note_read_clipboard_text, note_read_image,
    note_save, note_save_prefs,
};
use crate::modules::ocr::commands::{
    close_ocr_result, copy_ocr_text, get_ocr_result, ocr_recognize_region, start_ocr_selector,
    start_ocr_tracking, OcrResultPayload,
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
    cancel_screenshot, close_pin, copy_clipboard_text, copy_pin_image, copy_screenshot,
    copy_screenshot_pixels, focus_selector_window, get_capture_image, get_capture_meta,
    get_pin_image, pin_screenshot, report_selector_ready, save_pin_image, save_screenshot,
    start_color_picker, start_color_picker_internal, start_screenshot, start_screenshot_internal,
};
use crate::modules::subtitle::commands::{
    clear_subtitle_history, delete_model_package, get_latest_toast, get_model_packages,
    get_models_dir, get_settings, get_subtitle_history, get_subtitle_status, install_model_package,
    list_audio_devices, list_toolbox_modules, open_settings_window, resize_overlay_anchor_bottom,
    save_settings, set_click_through, set_hotkeys_suspended, settings_window_ready, show_toast,
    start_subtitle, stop_subtitle, test_translation_engine, toggle_click_through_internal,
    toggle_subtitle, toggle_subtitle_internal,
};
use crate::modules::subtitle::pipeline::{SubtitleLine, SubtitlePipelineHandle};
use crate::modules::transfer::commands::{
    open_transfer_window, transfer_adapters, transfer_add_files, transfer_cancel,
    transfer_choose_files, transfer_open_directory, transfer_pair, transfer_qr,
    transfer_refresh_code, transfer_set_directory, transfer_start, transfer_status,
    transfer_stop, TransferManager,
};

pub struct AppState {
    pub transfer: TransferManager,
    pub settings: Mutex<AppSettings>,
    pub pipeline: Mutex<Option<SubtitlePipelineHandle>>,
    pub history: Arc<Mutex<Vec<SubtitleLine>>>,
    pub pending_captures: Mutex<HashMap<usize, Arc<CapturedScreen>>>,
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
    pub dict_hotkey_busy: AtomicBool,
    pub dict_last_hotkey_ms: AtomicU64,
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
    pub window_state: std::sync::Mutex<WindowStateStore>,
    pub startup_hotkey_warning: std::sync::Mutex<Option<String>>,
    pub quitting: AtomicBool,
    pub shutdown_done: AtomicBool,
}

/// 重新注册全部全局快捷键（先校验语法与冲突，再原子重载）。
pub fn reload_global_hotkeys(app: &tauri::AppHandle, hotkeys: &HotkeyConfig) -> Result<(), String> {
    let entries = [
        ("开启 / 停止实时字幕", hotkeys.toggle_subtitle.trim()),
        ("切换字幕鼠标穿透", hotkeys.toggle_click_through.trim()),
        ("截图与识字", hotkeys.screenshot.trim()),
        ("轻量录屏 / 停止", hotkeys.recorder.trim()),
        ("划词查词 / 词典", hotkeys.dictionary.trim()),
        ("新建桌面便签", hotkeys.note.trim()),
        ("取色器", hotkeys.color_picker.trim()),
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

    record_res(register(
        hotkeys.note.trim(),
        "新建桌面便签",
        Box::new(|app| {
            cancel_active_menu_mode(app);
            let handle = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(error) = note_create(handle.clone()).await {
                    show_toast_popup(&handle, "err", error, 3200);
                }
            });
        }),
    ));

    record_res(register(
        hotkeys.color_picker.trim(),
        "取色器",
        Box::new(|app| {
            cancel_active_menu_mode(app);
            let handle = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = start_color_picker_internal(&handle, false).await;
            });
        }),
    ));

    if let Some(err) = first_err {
        return Err(err);
    }
    Ok(())
}

/// 统一、幂等的优雅退出清理：注销全局热键、移除托盘图标、停止单实例/迷你栏监听，
/// 并可靠停止字幕/OCR 与完整封装保存正在进行的录屏文件。
fn graceful_shutdown(app_handle: &tauri::AppHandle) {
    let state = app_handle.state::<AppState>();
    if state.shutdown_done.swap(true, Ordering::SeqCst) {
        return;
    }

    let _ = app_handle.global_shortcut().unregister_all();
    let _ = app_handle.remove_tray_by_id("litekit-tray");
    stop_activation_listener();
    stop_dock_controller();
    state.transfer.close();
    flush_window_state(app_handle);

    let pipeline = tauri::async_runtime::block_on(async { state.pipeline.lock().await.take() });
    if let Some(handle) = pipeline {
        handle.stop();
    }

    let tracker = tauri::async_runtime::block_on(async { state.ocr_tracker.lock().await.take() });
    if let Some(handle) = tracker {
        handle.stop();
    }

    let recorder = tauri::async_runtime::block_on(async { state.recorder.lock().await.take() });
    if let Some(handle) = recorder {
        let _ = handle.stop_and_finalize();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let silent_autostart = std::env::args().any(|arg| arg == "--autostart");

    // 必须在 Tauri / WebView2 初始化之前抢占单实例锁：
    // 若已有实例在运行，新进程立即授权前景唤起并退出（< 5ms），绝不多开托盘与进程。
    let _single_instance_guard = match acquire_single_instance(silent_autostart) {
        SingleInstanceOutcome::Primary(guard) => guard,
        SingleInstanceOutcome::AlreadyRunning => return,
    };

    init_logging_and_panic_hook();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_store::Builder::new().build())
        .setup(move |app| {
            let bundled_models = app.path().resource_dir().ok().map(|d| d.join("models"));
            let fallback_writable = app.path().app_local_data_dir().ok().map(|d| d.join("models"));
            init_app_model_dirs(bundled_models, fallback_writable);

            let loaded_settings = load_settings_from_disk(app.handle());
            let loaded_window_state = load_window_state_from_disk(app.handle());
            set_custom_models_root(loaded_settings.models_dir.as_deref());
            // 模型根固定在「程序数据根目录/models」（开发态为仓库根目录，不再落在 target/ 内）：
            // 首次启动把旧位置已下载的模型搬运过来，避免用户重新下载数百 MB 的模型。
            if loaded_settings.models_dir.is_none() {
                if let Some(legacy) = migrate_legacy_models_if_needed() {
                    info!("历史模型已从 {} 迁移到新的模型根目录", legacy.display());
                }
            }
            let initial_settings = loaded_settings.clone();

            app.manage(AppState {
                transfer: TransferManager::default(),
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
                dict_hotkey_busy: AtomicBool::new(false),
                dict_last_hotkey_ms: AtomicU64::new(0),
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
                window_state: std::sync::Mutex::new(loaded_window_state),
                startup_hotkey_warning: std::sync::Mutex::new(None),
                quitting: AtomicBool::new(false),
                shutdown_done: AtomicBool::new(false),
            });

            record_main_thread_id();
            start_activation_listener(app.handle().clone());
            setup_tray(app.handle())?;
            if let Err(e) = reload_global_hotkeys(app.handle(), &initial_settings.hotkeys) {
                warn!("初始化全局快捷键警告: {e}");
                if silent_autostart {
                    show_toast_popup(app.handle(), "err", &e, 4500);
                } else if let Ok(mut guard) = app.state::<AppState>().startup_hotkey_warning.lock()
                {
                    *guard = Some(e);
                }
            }
            if initial_settings.auto_start {
                if let Err(e) = apply_windows_autostart(true) {
                    warn!("同步开机自启动注册表项失败: {e}");
                }
            }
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
            resize_overlay_anchor_bottom,
            get_subtitle_status,
            get_subtitle_history,
            clear_subtitle_history,
            list_toolbox_modules,
            open_settings_window,
            settings_window_ready,
            start_screenshot,
            start_color_picker,
            copy_clipboard_text,
            get_capture_meta,
            get_capture_image,
            report_selector_ready,
            cancel_screenshot,
            copy_screenshot,
            copy_screenshot_pixels,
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
            start_ocr_selector,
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
            litekit_window_focused,
            note_create,
            note_open,
            note_get,
            note_save,
            note_save_prefs,
            note_menu_expand,
            note_menu_restore,
            note_close,
            note_add_image,
            note_read_image,
            note_read_clipboard_text,
            note_open_link,
            note_from_screenshot,
            open_transfer_window,
            transfer_adapters,
            transfer_status,
            transfer_start,
            transfer_stop,
            transfer_refresh_code,
            transfer_pair,
            transfer_qr,
            transfer_add_files,
            transfer_choose_files,
            transfer_cancel,
            transfer_set_directory,
            transfer_open_directory,
        ])
        .build(tauri::generate_context!())
        .expect("构建 LiteKit Tauri 应用失败");

    app.run(|app_handle, event| match event {
        RunEvent::ExitRequested { api, code, .. } => {
            let state = app_handle.state::<AppState>();
            // 仅当最后一个窗口关闭（code.is_none()）且用户未触发主动退出时阻止进程结束，保持托盘驻留；
            // 系统关机/注销或显式调用 app.exit(...)（code.is_some()）必须放行并执行彻底清理。
            if code.is_none() && !state.quitting.load(Ordering::SeqCst) {
                api.prevent_exit();
            } else {
                graceful_shutdown(app_handle);
            }
        }
        RunEvent::Exit => {
            graceful_shutdown(app_handle);
        }
        _ => {}
    });
}
