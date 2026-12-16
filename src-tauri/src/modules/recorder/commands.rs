use std::time::Instant;

use tauri::{AppHandle, Emitter, Manager, State};
use tracing::info;

use crate::core::capture::{
    copy_text_to_clipboard, pick_folder_dialog, resolve_recordings_dir_with,
    resolve_screenshots_dir_with,
};
use crate::core::dock::{get_dock_state_snapshot, DockStatePayload};
use crate::core::local::manager::resolve_models_root;
use crate::core::window::{
    close_all_selector_windows, close_dock_window, close_recorder_bar_window,
    fade_in_settings_window, fade_out_and_hide_settings, open_dock_window,
    open_recorder_bar_window, show_toast_popup,
};
use crate::modules::recorder::pipeline::{
    start_recording, RecorderStatusEvent, RecordingConfig, RecordingFormat,
};
use crate::modules::screenshot::commands::start_selector_with_mode;
use crate::AppState;

pub async fn start_recorder_selector_internal(
    app: &AppHandle,
    hide_settings: bool,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    // 若当前正在录屏，再按 Alt+R 直接停止并保存，操作极度顺手
    let is_recording = state.recorder.lock().await.is_some();
    if is_recording {
        return stop_screen_recording_internal(app).await.map(|_| ());
    }
    start_selector_with_mode(app, hide_settings, "record").await
}

#[tauri::command]
pub async fn start_recorder_selector(
    app: AppHandle,
    hide_settings: Option<bool>,
) -> Result<(), String> {
    start_recorder_selector_internal(&app, hide_settings.unwrap_or(false)).await
}

#[tauri::command]
pub async fn start_screen_recording(
    app: AppHandle,
    state: State<'_, AppState>,
    phys_x: i32,
    phys_y: i32,
    phys_w: u32,
    phys_h: u32,
    format: RecordingFormat,
    record_audio: bool,
) -> Result<(), String> {
    {
        let mut guard = state.pending_captures.lock().await;
        guard.clear();
    }
    close_all_selector_windows(&app);

    // 若之前有残留录屏任务先安全停止
    if let Some(old) = state.recorder.lock().await.take() {
        let _ = tokio::task::spawn_blocking(move || old.stop_and_finalize()).await;
    }

    let (audio_device_id, output_dir, rec_cfg) = {
        let s = state.settings.lock().await;
        (
            s.audio_device_id.clone(),
            s.recordings_dir.clone(),
            s.recorder.clone(),
        )
    };
    let initial_status = RecorderStatusEvent {
        state: "recording".into(),
        format,
        elapsed_sec: 0,
        record_audio: record_audio && format == RecordingFormat::Mp4,
        file_path: None,
        error: None,
    };
    {
        *state.recorder_status.lock().await = initial_status.clone();
    }

    // 在录屏选区外侧打开极简悬浮录制胶囊条（避免被录进画面里）
    let bar_started = Instant::now();
    let app_main = app.clone();
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
    app.run_on_main_thread(move || {
        let r = open_recorder_bar_window(&app_main, phys_x, phys_y, phys_w, phys_h);
        let _ = tx.send(r);
    })
    .map_err(|e| format!("调度打开录屏控制条失败: {e}"))?;
    rx.await
        .map_err(|_| "打开录屏控制条中断".to_string())??;
    info!("录屏：控制条就绪 {}ms", bar_started.elapsed().as_millis());

    let worker_started = Instant::now();
    let app_cb = app.clone();
    let handle = start_recording(
        RecordingConfig {
            phys_x,
            phys_y,
            phys_w: phys_w.max(64),
            phys_h: phys_h.max(64),
            format,
            record_audio,
            audio_device_id,
            output_dir,
            resolution: rec_cfg.resolution,
            mp4_fps: rec_cfg.mp4_fps,
            mp4_bitrate_mbps: rec_cfg.mp4_bitrate_mbps,
            gif_fps: rec_cfg.gif_fps,
            gif_max_width: rec_cfg.gif_max_width,
            show_cursor: rec_cfg.show_cursor,
        },
        move |ev| {
            let app_inner = app_cb.clone();
            let ev_clone = ev.clone();
            tauri::async_runtime::spawn(async move {
                let st = app_inner.state::<AppState>();
                *st.recorder_status.lock().await = ev_clone;
            });
            let _ = app_cb.emit("recorder:status", &ev);
        },
    )?;
    info!("录屏：采集线程已启动 {}ms", worker_started.elapsed().as_millis());

    {
        *state.recorder.lock().await = Some(handle);
    }
    let _ = app.emit("recorder:status", &initial_status);
    Ok(())
}

#[tauri::command]
pub async fn toggle_recording_pause(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    let guard = state.recorder.lock().await;
    if let Some(handle) = guard.as_ref() {
        let paused = handle.toggle_pause();
        let mut cur = state.recorder_status.lock().await.clone();
        cur.state = if paused { "paused" } else { "recording" }.into();
        *state.recorder_status.lock().await = cur.clone();
        let _ = app.emit("recorder:status", &cur);
        Ok(paused)
    } else {
        Ok(false)
    }
}

pub async fn stop_screen_recording_internal(app: &AppHandle) -> Result<Option<String>, String> {
    let state = app.state::<AppState>();
    let handle = state.recorder.lock().await.take();
    let Some(handle) = handle else {
        return Ok(None);
    };
    let format = handle.format();
    let record_audio = handle.record_audio();

    let saving = RecorderStatusEvent {
        state: "saving".into(),
        format,
        elapsed_sec: state.recorder_status.lock().await.elapsed_sec,
        record_audio,
        file_path: None,
        error: None,
    };
    *state.recorder_status.lock().await = saving.clone();
    let _ = app.emit("recorder:status", &saving);

    let saved = tokio::task::spawn_blocking(move || handle.stop_and_finalize())
        .await
        .map_err(|e| format!("封装录屏文件线程异常: {e}"))??;
    let saved_str = saved.display().to_string();

    let done = RecorderStatusEvent {
        state: "done".into(),
        format,
        elapsed_sec: state.recorder_status.lock().await.elapsed_sec,
        record_audio,
        file_path: Some(saved_str.clone()),
        error: None,
    };
    *state.recorder_status.lock().await = done.clone();
    let _ = app.emit("recorder:status", &done);
    let file_label = saved
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&saved_str);
    show_toast_popup(app, "ok", format!("录屏已保存: {file_label}"), 2200);
    Ok(Some(saved_str))
}

#[tauri::command]
pub async fn stop_screen_recording(app: AppHandle) -> Result<Option<String>, String> {
    stop_screen_recording_internal(&app).await
}

#[tauri::command]
pub async fn get_recorder_status(
    state: State<'_, AppState>,
) -> Result<RecorderStatusEvent, String> {
    Ok(state.recorder_status.lock().await.clone())
}

#[tauri::command]
pub async fn open_recording_folder(file_path: String) -> Result<(), String> {
    #[cfg(windows)]
    {
        std::process::Command::new("explorer.exe")
            .arg(format!("/select,{file_path}"))
            .spawn()
            .map_err(|e| format!("打开文件管理器失败: {e}"))?;
    }
    Ok(())
}

#[tauri::command]
pub async fn get_media_dirs(state: State<'_, AppState>) -> Result<(String, String), String> {
    let s = state.settings.lock().await.clone();
    let screenshots = resolve_screenshots_dir_with(s.screenshots_dir.as_deref())?;
    let recordings = resolve_recordings_dir_with(s.recordings_dir.as_deref())?;
    Ok((
        screenshots.display().to_string(),
        recordings.display().to_string(),
    ))
}

#[tauri::command]
pub async fn open_media_dir(state: State<'_, AppState>, kind: String) -> Result<(), String> {
    let s = state.settings.lock().await.clone();
    let target = match kind.as_str() {
        "screenshots" => resolve_screenshots_dir_with(s.screenshots_dir.as_deref())?,
        "models" => {
            let root = resolve_models_root();
            let _ = std::fs::create_dir_all(&root);
            root
        }
        _ => resolve_recordings_dir_with(s.recordings_dir.as_deref())?,
    };

    #[cfg(windows)]
    {
        std::process::Command::new("explorer.exe")
            .arg(&target)
            .spawn()
            .map_err(|e| format!("打开目录失败: {e}"))?;
    }
    Ok(())
}

#[tauri::command]
pub async fn pick_directory(
    window: tauri::WebviewWindow,
    title: Option<String>,
) -> Result<Option<String>, String> {
    let title_str = title.unwrap_or_else(|| "选择保存目录".into());
    #[cfg(windows)]
    let owner_hwnd = window.hwnd().ok().map(|h| h.0 as isize);
    #[cfg(not(windows))]
    let owner_hwnd: Option<isize> = {
        let _ = &window;
        None
    };
    tokio::task::spawn_blocking(move || pick_folder_dialog(&title_str, owner_hwnd))
        .await
        .map_err(|e| format!("目录选择线程异常: {e}"))?
}

#[tauri::command]
pub async fn open_dock_mode(app: AppHandle) -> Result<(), String> {
    // 1. 先以 95ms Win32 GPU 分层 Alpha 丝滑淡出主界面并隐藏保活（零 WebView2 销毁卡顿）
    fade_out_and_hide_settings(&app).await;
    // 2. 立即在主线程毫秒级唤出预热好的迷你栏并触发 GPU 出场动效
    let app_main = app.clone();
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
    app.run_on_main_thread(move || {
        let res = open_dock_window(&app_main);
        let _ = tx.send(res);
    })
    .map_err(|e| format!("切换迷你工具栏失败: {e}"))?;
    rx.await
        .map_err(|_| "切换迷你工具栏中断".to_string())?
}

#[tauri::command]
pub async fn open_main_from_dock(app: AppHandle) -> Result<(), String> {
    // 1. 迷你栏先播 75ms 轻盈退场动效后在主线程可靠隐藏保活
    let _ = app.emit("dock:appear", "out");
    tokio::time::sleep(std::time::Duration::from_millis(75)).await;
    let app_hide = app.clone();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let _ = app.run_on_main_thread(move || {
        close_dock_window(&app_hide);
        let _ = tx.send(());
    });
    let _ = rx.await;
    // 2. 丝滑淡入已保活的桌面主界面
    fade_in_settings_window(&app).await
}

#[tauri::command]
pub async fn close_dock_mode(app: AppHandle) -> Result<(), String> {
    let _ = app.emit("dock:appear", "out");
    tokio::time::sleep(std::time::Duration::from_millis(75)).await;
    let app_hide = app.clone();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let _ = app.run_on_main_thread(move || {
        close_dock_window(&app_hide);
        let _ = tx.send(());
    });
    let _ = rx.await;
    Ok(())
}

#[tauri::command]
pub fn get_dock_state() -> DockStatePayload {
    get_dock_state_snapshot()
}

#[tauri::command]
pub async fn copy_recording_path(file_path: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || copy_text_to_clipboard(&file_path))
        .await
        .map_err(|e| format!("复制路径线程异常: {e}"))?
}

#[tauri::command]
pub async fn close_recorder_bar(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    if let Some(handle) = state.recorder.lock().await.take() {
        let _ = tokio::task::spawn_blocking(move || handle.stop_and_finalize()).await;
    }
    *state.recorder_status.lock().await = RecorderStatusEvent {
        state: "idle".into(),
        format: RecordingFormat::Mp4,
        elapsed_sec: 0,
        record_audio: false,
        file_path: None,
        error: None,
    };
    close_recorder_bar_window(&app);
    Ok(())
}
