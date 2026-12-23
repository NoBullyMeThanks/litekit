use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use tauri::ipc::{InvokeBody, Request, Response};
use tauri::{AppHandle, Manager, State, WebviewWindow};
use tracing::info;

use crate::core::capture::{
    capture_all_monitors, copy_png_to_clipboard, copy_rgba_to_clipboard, save_png_to_disk,
    CapturedScreenMeta,
};
use crate::core::window::{
    close_all_selector_windows, close_pin_window_by_label, focus_window_safely,
    has_open_selector_windows, open_pin_window_physical, open_selector_window,
    set_dwm_transitions_disabled, show_toast_popup, show_window_no_activate, SELECTOR_PREFIX,
    SETTINGS_LABEL,
};
use crate::AppState;

struct CaptureBusyGuard<'a>(&'a std::sync::atomic::AtomicBool);

impl Drop for CaptureBusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[derive(Deserialize)]
pub struct CaptureCrop {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

#[derive(Deserialize)]
pub(crate) struct ScreenshotRegion {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) w: u32,
    pub(crate) h: u32,
}

pub(crate) fn screenshot_png(body: &InvokeBody) -> Result<Vec<u8>, String> {
    let bytes = match body {
        InvokeBody::Raw(bytes) => bytes.clone(),
        // 自定义协议不可用时，Tauri 会回退到 JSON 消息。
        InvokeBody::Json(body) => Vec::<u8>::deserialize(body.get("pngBytes").unwrap_or(body))
            .map_err(|e| format!("读取截图数据失败: {e}"))?,
    };
    if bytes.is_empty() {
        return Err("截图数据为空".into());
    }
    Ok(bytes)
}

pub(crate) fn screenshot_region(request: &Request<'_>) -> Result<ScreenshotRegion, String> {
    let region = request
        .headers()
        .get("x-litekit-screenshot-region")
        .and_then(|header| header.to_str().ok())
        .ok_or("缺少截图区域坐标")?;
    serde_json::from_str(region).map_err(|e| format!("读取截图区域坐标失败: {e}"))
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
    let trigger_at = Instant::now();
    let trigger_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let state = app.state::<AppState>();
    info!("选区触发：mode={mode} hide_settings={hide_settings}");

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
            // 仅在抓屏前最小化瞬间临时禁用 DWM 缩放动画，等待 40ms 合成一帧后立即恢复
            let minimized_at = Instant::now();
            set_dwm_transitions_disabled(&win, true);
            let _ = win.minimize();
            tokio::time::sleep(Duration::from_millis(40)).await;
            set_dwm_transitions_disabled(&win, false);
            info!("选区：主界面最小化等待 {}ms", minimized_at.elapsed().as_millis());
        }
    }

    // 同步冻结全部显示器的原生 RGBA 画面（零 PNG 编码开销）
    let capture_started = Instant::now();
    let captures = tokio::task::spawn_blocking(capture_all_monitors)
        .await
        .map_err(|e| format!("抓屏线程异常: {e}"))??;
    let capture_ms = capture_started.elapsed().as_millis();
    let capture_bytes: usize = captures.iter().map(|c| c.rgba_bytes.len()).sum();
    info!(
        "选区：抓屏完成 {} 块屏 / {} MB / {}ms（距触发 {}ms）",
        captures.len(),
        capture_bytes / (1024 * 1024),
        capture_ms,
        trigger_at.elapsed().as_millis()
    );

    let metas: Vec<CapturedScreenMeta> = captures.iter().map(|c| c.meta.clone()).collect();
    let session_id = state.capture_session.fetch_add(1, Ordering::SeqCst) + 1;
    {
        let mut guard = state.pending_captures.lock().await;
        guard.clear();
        for cap in captures {
            guard.insert(cap.meta.monitor_idx, Arc::new(cap));
        }
    }

    // 优先创建并显示光标所在屏（最快首帧响应），再逐屏独立调度主线程创建其余副屏（避免长时间占用 tao 事件缓冲锁）
    let mut ordered_metas = metas;
    ordered_metas.sort_by_key(|m| !m.is_cursor_monitor);
    let mode_owned = mode.to_string();

    for meta in ordered_metas {
        let app_main = app.clone();
        let mode_cur = mode_owned.clone();
        let (monitor_idx, monitor_w, monitor_h) = (meta.monitor_idx, meta.width, meta.height);
        let window_started = Instant::now();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
        app.run_on_main_thread(move || {
            let res = if app_main
                .state::<AppState>()
                .capture_session
                .load(Ordering::Acquire)
                == session_id
            {
                open_selector_window(&app_main, session_id, &meta, &mode_cur, trigger_ms)
            } else {
                Ok(())
            };
            let _ = done_tx.send(res);
        })
        .map_err(|e| format!("调度主线程创建选区窗口失败: {e}"))?;

        done_rx
            .await
            .map_err(|_| "等待选区窗口创建中断".to_string())??;
        info!(
            "选区：显示器 #{monitor_idx} {monitor_w}×{monitor_h} 建窗 {}ms（距触发 {}ms）",
            window_started.elapsed().as_millis(),
            trigger_at.elapsed().as_millis()
        );
    }

    info!(
        "选区：全部窗口显示完成，总 {}ms",
        trigger_at.elapsed().as_millis()
    );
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

/// 取色器：复用「冻结全屏抓屏 + 每屏一个全屏窗口」的既有管线，只把页面换成 picker。
pub async fn start_color_picker_internal(
    app: &AppHandle,
    hide_settings: bool,
) -> Result<(), String> {
    start_selector_with_mode(app, hide_settings, "picker").await
}

#[tauri::command]
pub async fn start_color_picker(
    app: AppHandle,
    hide_settings: Option<bool>,
) -> Result<(), String> {
    start_color_picker_internal(&app, hide_settings.unwrap_or(false)).await
}

/// 把取到的色值（或其他文本）写入系统剪贴板。
#[tauri::command]
pub fn copy_clipboard_text(text: String) -> Result<(), String> {
    crate::core::capture::copy_text_to_clipboard(&text)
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
    let started = Instant::now();
    // 拿到 Arc 引用后立刻释放锁，多显示器并行取图不再串行阻塞
    let frame = {
        let guard = state.pending_captures.lock().await;
        guard
            .get(&monitor_idx)
            .cloned()
            .ok_or_else(|| format!("显示器 #{monitor_idx} 没有待处理的截图图像"))?
    };
    let bytes = frame.rgba_bytes.clone();
    info!(
        "选区取图：显示器 #{} {} MB / 拷贝 {}ms",
        monitor_idx,
        bytes.len() / (1024 * 1024),
        started.elapsed().as_millis()
    );
    Ok(Response::new(bytes))
}

/// 选区页面首帧就绪打点：用于定位「按热键 → 冻结画面真正可见」的耗时分布。
#[tauri::command]
pub fn report_selector_ready(
    window: WebviewWindow,
    monitor_idx: usize,
    since_trigger_ms: u64,
    page_ms: u64,
    bitmap_ms: u64,
) {
    info!(
        "选区首帧：{} 显示器 #{} 距触发 {}ms（页面启动 {}ms / 拉图+解码 {}ms）",
        window.label(),
        monitor_idx,
        since_trigger_ms,
        page_ms,
        bitmap_ms
    );
}

#[tauri::command]
pub async fn cancel_screenshot(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    {
        let mut guard = state.pending_captures.lock().await;
        state.capture_session.fetch_add(1, Ordering::AcqRel);
        guard.clear();
    }
    close_all_selector_windows(&app);
    Ok(())
}

fn selector_monitor(window: &WebviewWindow, session: u64) -> Result<usize, String> {
    window
        .label()
        .strip_prefix(&format!("{SELECTOR_PREFIX}{session}-"))
        .and_then(|index| index.parse().ok())
        .ok_or_else(|| "此截图选区已关闭".into())
}

async fn finish_screenshot<T: Send + 'static>(
    app: &AppHandle,
    state: &AppState,
    window: &WebviewWindow,
    session: u64,
    write: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    selector_monitor(window, session)?;
    if state.capture_session.load(Ordering::Acquire) != session {
        return Err("此截图选区已关闭".into());
    }
    let prefix = format!("{SELECTOR_PREFIX}{session}-");
    let windows: Vec<_> = app
        .webview_windows()
        .into_values()
        .filter(|window| window.label().starts_with(&prefix))
        .collect();
    for selector in &windows {
        let _ = selector.hide();
    }

    match tokio::task::spawn_blocking(write)
        .await
        .map_err(|e| format!("写入截图线程异常: {e}"))
        .and_then(|result| result)
    {
        Ok(result) => {
            {
                let mut captures = state.pending_captures.lock().await;
                if state
                    .capture_session
                    .compare_exchange(session, session + 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    captures.clear();
                }
            }
            for selector in app.webview_windows().into_values() {
                if selector.label().starts_with(&prefix) {
                    let _ = selector.close();
                }
            }
            Ok(result)
        }
        Err(error) => {
            let app_main = app.clone();
            let origin = window.clone();
            let _ = app.run_on_main_thread(move || {
                if app_main.state::<AppState>().capture_session.load(Ordering::Acquire) == session {
                    for selector in &windows {
                        if selector.label() != origin.label() {
                            show_window_no_activate(selector);
                        }
                    }
                    focus_window_safely(&origin);
                }
            });
            Err(error)
        }
    }
}

#[tauri::command]
pub async fn copy_screenshot(
    app: AppHandle,
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: Request<'_>,
) -> Result<(), String> {
    let png_bytes = screenshot_png(request.body())?;
    let session = state.capture_session.load(Ordering::Acquire);
    finish_screenshot(&app, &state, &window, session, move || {
        copy_png_to_clipboard(&png_bytes)
    })
    .await?;
    show_toast_popup(&app, "ok", "已复制到剪贴板", 1600);
    Ok(())
}

#[tauri::command]
pub async fn copy_screenshot_pixels(
    app: AppHandle,
    state: State<'_, AppState>,
    window: WebviewWindow,
    crop: CaptureCrop,
) -> Result<(), String> {
    let session = state.capture_session.load(Ordering::Acquire);
    let monitor = selector_monitor(&window, session)?;
    let frame = state
        .pending_captures
        .lock()
        .await
        .get(&monitor)
        .cloned()
        .ok_or("找不到已冻结的截图画面")?;

    finish_screenshot(&app, &state, &window, session, move || {
        let pixels = frame.crop_rgba(crop.x, crop.y, crop.w, crop.h)?;
        copy_rgba_to_clipboard(crop.w, crop.h, &pixels)
    })
    .await?;
    show_toast_popup(&app, "ok", "已复制到剪贴板", 1600);
    Ok(())
}

#[tauri::command]
pub async fn save_screenshot(
    app: AppHandle,
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: Request<'_>,
) -> Result<String, String> {
    let png_bytes = screenshot_png(request.body())?;
    let session = state.capture_session.load(Ordering::Acquire);
    let custom_dir = state.settings.lock().await.screenshots_dir.clone();
    let saved_path = finish_screenshot(&app, &state, &window, session, move || {
        save_png_to_disk(&png_bytes, custom_dir.as_deref())
    })
    .await?;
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
    request: Request<'_>,
) -> Result<String, String> {
    let png_bytes = screenshot_png(request.body())?;
    let region = screenshot_region(&request)?;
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
        let res = open_pin_window_physical(
            &app_main,
            &pin_id_main,
            region.x,
            region.y,
            region.w,
            region.h,
        );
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_ipc_reads_binary_and_json_fallback() {
        let bytes = vec![137, 80, 78, 71];
        assert_eq!(screenshot_png(&InvokeBody::Raw(bytes.clone())).unwrap(), bytes);
        assert_eq!(
            screenshot_png(&InvokeBody::Json(serde_json::json!([137, 80, 78, 71]))).unwrap(),
            bytes
        );
        assert!(screenshot_png(&InvokeBody::Raw(Vec::new())).is_err());
        assert!(screenshot_png(&InvokeBody::Json(serde_json::json!([256]))).is_err());
    }
}
