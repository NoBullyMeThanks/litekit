use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tauri::ipc::Response;
use tauri::{AppHandle, Manager, State, WebviewWindow};

use crate::core::capture::{
    capture_all_monitors, copy_png_to_clipboard, save_png_to_disk, CapturedScreenMeta,
};
use crate::core::window::{
    close_all_selector_windows, close_pin_window_by_label, focus_window_safely,
    has_open_selector_windows, open_pin_window_physical, open_selector_window, show_toast_popup,
    SETTINGS_LABEL,
};
use crate::AppState;

struct CaptureBusyGuard<'a>(&'a std::sync::atomic::AtomicBool);

impl Drop for CaptureBusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub async fn start_screenshot_internal(
    app: &AppHandle,
    hide_settings: bool,
) -> Result<(), String> {
    start_selector_with_mode(app, hide_settings, "screenshot").await
}

pub async fn start_selector_with_mode(
    app: &AppHandle,
    hide_settings: bool,
    mode: &str,
) -> Result<(), String> {
    let state = app.state::<AppState>();

    // 防重入与按键连击保护：防止多个热键并发建窗导致 WebView2 UI 线程死锁
    if state
        .capture_busy
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Ok(());
    }
    let _guard = CaptureBusyGuard(&state.capture_busy);

    // 若当前已经在截屏/OCR选区状态中，不再重复叠加创建窗口
    if has_open_selector_windows(app) {
        return Ok(());
    }

    if hide_settings {
        if let Some(win) = app.get_webview_window(SETTINGS_LABEL) {
            // 最小化而非隐藏，确保软件始终保留在 Windows 任务栏中，用户可随时从任务栏一键切回
            let _ = win.minimize();
            tokio::time::sleep(Duration::from_millis(220)).await;
        }
    }

    // 同步冻结全部显示器的原生 RGBA 画面（零 PNG 编码开销）
    let captures = tokio::task::spawn_blocking(capture_all_monitors)
        .await
        .map_err(|e| format!("抓屏线程异常: {e}"))??;

    let metas: Vec<CapturedScreenMeta> = captures.iter().map(|c| c.meta.clone()).collect();
    let session_id = state.capture_session.fetch_add(1, Ordering::SeqCst) + 1;
    {
        let mut guard = state.pending_captures.lock().await;
        guard.clear();
        for cap in captures {
            guard.insert(cap.meta.monitor_idx, cap);
        }
    }

    // 优先创建并显示光标所在屏（最快首帧响应），再逐屏独立调度主线程创建其余副屏（避免长时间占用 tao 事件缓冲锁）
    let mut ordered_metas = metas;
    ordered_metas.sort_by_key(|m| !m.is_cursor_monitor);
    let mode_owned = mode.to_string();

    for meta in ordered_metas {
        let app_main = app.clone();
        let mode_cur = mode_owned.clone();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
        app.run_on_main_thread(move || {
            let res = open_selector_window(&app_main, session_id, &meta, &mode_cur);
            let _ = done_tx.send(res);
        })
        .map_err(|e| format!("调度主线程创建选区窗口失败: {e}"))?;

        done_rx
            .await
            .map_err(|_| "等待选区窗口创建中断".to_string())??;
    }

    Ok(())
}

#[tauri::command]
pub async fn focus_selector_window(window: WebviewWindow) -> Result<(), String> {
    let win_main = window.clone();
    window
        .app_handle()
        .run_on_main_thread(move || {
            focus_window_safely(&win_main);
        })
        .map_err(|e| format!("调度聚焦截图窗口失败: {e}"))?;
    Ok(())
}

#[tauri::command]
pub async fn start_screenshot(
    app: AppHandle,
    hide_settings: Option<bool>,
) -> Result<(), String> {
    start_screenshot_internal(&app, hide_settings.unwrap_or(false)).await
}

#[tauri::command]
pub async fn get_capture_meta(
    state: State<'_, AppState>,
    monitor_idx: usize,
) -> Result<CapturedScreenMeta, String> {
    let guard = state.pending_captures.lock().await;
    guard
        .get(&monitor_idx)
        .map(|c| c.meta.clone())
        .ok_or_else(|| format!("显示器 #{monitor_idx} 没有待处理的截图帧"))
}

#[tauri::command]
pub async fn get_capture_image(
    state: State<'_, AppState>,
    monitor_idx: usize,
) -> Result<Response, String> {
    let guard = state.pending_captures.lock().await;
    let bytes = guard
        .get(&monitor_idx)
        .map(|c| c.rgba_bytes.clone())
        .ok_or_else(|| format!("显示器 #{monitor_idx} 没有待处理的截图图像"))?;
    Ok(Response::new(bytes))
}

#[tauri::command]
pub async fn cancel_screenshot(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    {
        let mut guard = state.pending_captures.lock().await;
        guard.clear();
    }
    close_all_selector_windows(&app);
    Ok(())
}

#[tauri::command]
pub async fn copy_screenshot(
    app: AppHandle,
    state: State<'_, AppState>,
    png_bytes: Vec<u8>,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || copy_png_to_clipboard(&png_bytes))
        .await
        .map_err(|e| format!("写入剪贴板线程异常: {e}"))??;
    {
        let mut guard = state.pending_captures.lock().await;
        guard.clear();
    }
    close_all_selector_windows(&app);
    show_toast_popup(&app, "ok", "已复制到剪贴板", 1600);
    Ok(())
}

#[tauri::command]
pub async fn save_screenshot(
    app: AppHandle,
    state: State<'_, AppState>,
    png_bytes: Vec<u8>,
) -> Result<String, String> {
    let custom_dir = state.settings.lock().await.screenshots_dir.clone();
    let saved_path =
        tokio::task::spawn_blocking(move || save_png_to_disk(&png_bytes, custom_dir.as_deref()))
            .await
            .map_err(|e| format!("保存截图线程异常: {e}"))??;
    {
        let mut guard = state.pending_captures.lock().await;
        guard.clear();
    }
    close_all_selector_windows(&app);
    let file_label = Path::new(&saved_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&saved_path);
    show_toast_popup(&app, "ok", format!("截图已保存: {file_label}"), 2000);
    Ok(saved_path)
}

#[tauri::command]
pub async fn pin_screenshot(
    app: AppHandle,
    state: State<'_, AppState>,
    png_bytes: Vec<u8>,
    phys_x: i32,
    phys_y: i32,
    phys_w: u32,
    phys_h: u32,
) -> Result<String, String> {
    let seq = state.pin_counter.fetch_add(1, Ordering::SeqCst) + 1;
    let pin_id = format!("{seq}");

    {
        let mut pins = state.pins.lock().await;
        pins.insert(pin_id.clone(), png_bytes);
    }
    {
        let mut guard = state.pending_captures.lock().await;
        guard.clear();
    }

    close_all_selector_windows(&app);
    let app_main = app.clone();
    let pin_id_main = pin_id.clone();
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
    app.run_on_main_thread(move || {
        let res = open_pin_window_physical(&app_main, &pin_id_main, phys_x, phys_y, phys_w, phys_h);
        let _ = tx.send(res);
    })
    .map_err(|e| format!("调度主线程创建贴图窗口失败: {e}"))?;
    rx.await
        .map_err(|_| "等待创建贴图窗口中断".to_string())??;
    Ok(pin_id)
}

#[tauri::command]
pub async fn get_pin_image(state: State<'_, AppState>, pin_id: String) -> Result<Response, String> {
    let pins = state.pins.lock().await;
    let bytes = pins
        .get(&pin_id)
        .cloned()
        .ok_or_else(|| format!("贴图 #{pin_id} 不存在"))?;
    Ok(Response::new(bytes))
}

#[tauri::command]
pub async fn copy_pin_image(
    app: AppHandle,
    state: State<'_, AppState>,
    pin_id: String,
) -> Result<(), String> {
    let bytes = {
        let pins = state.pins.lock().await;
        pins.get(&pin_id)
            .cloned()
            .ok_or_else(|| format!("贴图 #{pin_id} 不存在"))?
    };
    tokio::task::spawn_blocking(move || copy_png_to_clipboard(&bytes))
        .await
        .map_err(|e| format!("复制贴图线程异常: {e}"))??;
    show_toast_popup(&app, "ok", "已复制到剪贴板", 1600);
    Ok(())
}

#[tauri::command]
pub async fn save_pin_image(
    app: AppHandle,
    state: State<'_, AppState>,
    pin_id: String,
) -> Result<String, String> {
    let bytes = {
        let pins = state.pins.lock().await;
        pins.get(&pin_id)
            .cloned()
            .ok_or_else(|| format!("贴图 #{pin_id} 不存在"))?
    };
    let custom_dir = state.settings.lock().await.screenshots_dir.clone();
    let saved_path =
        tokio::task::spawn_blocking(move || save_png_to_disk(&bytes, custom_dir.as_deref()))
            .await
            .map_err(|e| format!("保存贴图线程异常: {e}"))??;
    let file_label = Path::new(&saved_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&saved_path);
    show_toast_popup(&app, "ok", format!("贴图已保存: {file_label}"), 2000);
    Ok(saved_path)
}

#[tauri::command]
pub async fn close_pin(
    app: AppHandle,
    state: State<'_, AppState>,
    pin_id: String,
) -> Result<(), String> {
    {
        let mut pins = state.pins.lock().await;
        pins.remove(&pin_id);
    }
    close_pin_window_by_label(&app, &format!("pin-{pin_id}"));
    Ok(())
}
