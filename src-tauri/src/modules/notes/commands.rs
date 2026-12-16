use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use rusqlite::Connection;
use serde::Deserialize;
use serde_json::Value;
use tauri::ipc::{InvokeBody, Request, Response};
use tauri::{AppHandle, Emitter, LogicalSize, Manager, PhysicalSize, State, WebviewWindow};

use crate::core::capture::get_cursor_pos;
use crate::core::window::{open_note_window, NOTE_PREFIX};
use crate::modules::screenshot::commands::{cancel_screenshot, screenshot_png};
use crate::AppState;

use super::storage::{self, NoteBounds, NoteImage, NoteRecord};

static NOTES_CONN: OnceLock<Mutex<Option<(PathBuf, Connection)>>> = OnceLock::new();

async fn with_notes<T: Send + 'static>(
    app: &AppHandle,
    operation: impl FnOnce(&mut Connection) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let dir = app.path().app_local_data_dir()
        .map_err(|error| format!("读取便签数据目录失败：{error}"))?
        .join("notes");
    tauri::async_runtime::spawn_blocking(move || {
        let db_path = dir.join("notes.sqlite3");
        let cell = NOTES_CONN.get_or_init(|| Mutex::new(None));
        let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
        let needs_open = match guard.as_ref() {
            Some((cached_path, _)) => cached_path != &db_path,
            None => true,
        };
        if needs_open {
            fs::create_dir_all(&dir).map_err(|error| format!("创建便签目录失败：{error}"))?;
            let conn = storage::open(&db_path)?;
            *guard = Some((db_path, conn));
        }
        let (_, conn) = guard.as_mut().expect("notes connection initialized");
        operation(conn)
    }).await.map_err(|error| format!("便签任务中断：{error}"))?
}

fn note_id(window: &WebviewWindow) -> Result<i64, String> {
    window.label().strip_prefix(NOTE_PREFIX).and_then(|id| id.parse().ok())
        .ok_or_else(|| "当前窗口不是便签窗口".into())
}

fn current_bounds(window: &WebviewWindow) -> Option<NoteBounds> {
    match (window.outer_position(), window.inner_size()) {
        (Ok(position), Ok(size)) => Some(NoteBounds {
            x: position.x,
            y: position.y,
            width: size.width,
            height: size.height,
        }),
        _ => None,
    }
}

async fn show_note(app: &AppHandle, note: NoteRecord, cursor: Option<(i32, i32)>) -> Result<(), String> {
    let handle = app.clone();
    let (done, ready) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let _ = done.send(open_note_window(&handle, &note, cursor));
    }).map_err(|error| format!("无法打开便签窗口：{error}"))?;
    ready.await.map_err(|_| "打开便签窗口的任务中断了".to_string())?
}

#[tauri::command]
pub async fn note_create(app: AppHandle) -> Result<(), String> {
    let cursor = get_cursor_pos();
    let note = with_notes(&app, |connection| storage::create(connection)).await?;
    show_note(&app, note, cursor).await
}

#[tauri::command]
pub async fn note_open(app: AppHandle, id: i64) -> Result<(), String> {
    let cursor = get_cursor_pos();
    let note = with_notes(&app, move |connection| storage::get(connection, id)).await?;
    show_note(&app, note, cursor).await
}

#[tauri::command]
pub async fn note_get(app: AppHandle, window: WebviewWindow) -> Result<NoteRecord, String> {
    let id = note_id(&window)?;
    with_notes(&app, move |connection| storage::get(connection, id)).await
}

#[tauri::command]
pub async fn note_save(
    app: AppHandle,
    window: WebviewWindow,
    document: Value,
    pinned: bool,
    opacity: u8,
) -> Result<(), String> {
    let id = note_id(&window)?;
    let bounds = current_bounds(&window);
    with_notes(&app, move |connection| {
        storage::save(connection, id, &document, pinned, opacity, bounds)
    }).await?;
    let _ = app.emit("notes:changed", ());
    Ok(())
}

/// 拖动 / 缩放 / 置顶 / 调透明度时只保存窗口偏好，不触发正文保存与「保存中」状态。
#[tauri::command]
pub async fn note_save_prefs(
    app: AppHandle,
    window: WebviewWindow,
    pinned: bool,
    opacity: u8,
    save_bounds: bool,
) -> Result<(), String> {
    let id = note_id(&window)?;
    let bounds = if save_bounds { current_bounds(&window) } else { None };
    with_notes(&app, move |connection| {
        storage::save_prefs(connection, id, pinned, opacity, bounds)
    }).await
}

/// 右键菜单超出便签纸张时临时扩出透明画布；返回扩展后的逻辑视口尺寸（CSS 像素）。
#[tauri::command]
pub fn note_menu_expand(
    window: WebviewWindow,
    extra_width: f64,
    extra_height: f64,
) -> Result<(f64, f64), String> {
    let scale = window
        .scale_factor()
        .map_err(|error| format!("读取窗口缩放失败：{error}"))?
        .max(0.5);
    let size = window
        .inner_size()
        .map_err(|error| format!("读取便签窗口尺寸失败：{error}"))?;
    let position = window
        .outer_position()
        .map_err(|error| format!("读取便签窗口位置失败：{error}"))?;
    let monitors = window.available_monitors().unwrap_or_default();
    let center = (
        position.x + size.width as i32 / 2,
        position.y + size.height as i32 / 2,
    );
    let work_area = monitors.iter().find_map(|monitor| {
        let area = monitor.work_area();
        let inside = center.0 >= area.position.x
            && center.0 < area.position.x + area.size.width as i32
            && center.1 >= area.position.y
            && center.1 < area.position.y + area.size.height as i32;
        inside.then_some(area)
    });
    let (grant_w, grant_h) = work_area.map_or((0, 0), |area| {
        let right = (area.position.x + area.size.width as i32 - position.x - size.width as i32)
            .max(0) as u32;
        let bottom = (area.position.y + area.size.height as i32 - position.y - size.height as i32)
            .max(0) as u32;
        let want_w = (extra_width.max(0.0) * scale).round() as u32;
        let want_h = (extra_height.max(0.0) * scale).round() as u32;
        (want_w.min(right), want_h.min(bottom))
    });
    if grant_w > 0 || grant_h > 0 {
        window
            .set_size(PhysicalSize::new(size.width + grant_w, size.height + grant_h))
            .map_err(|error| format!("扩展便签窗口失败：{error}"))?;
    }
    Ok((
        (size.width + grant_w) as f64 / scale,
        (size.height + grant_h) as f64 / scale,
    ))
}

/// 菜单关闭后把便签窗口恢复到纸张尺寸。
#[tauri::command]
pub fn note_menu_restore(window: WebviewWindow, width: f64, height: f64) -> Result<(), String> {
    window
        .set_size(LogicalSize::new(width.max(120.0), height.max(120.0)))
        .map_err(|error| format!("恢复便签窗口尺寸失败：{error}"))
}

#[tauri::command]
pub async fn note_close(app: AppHandle, window: WebviewWindow) -> Result<(), String> {
    let id = note_id(&window)?;
    with_notes(&app, move |connection| storage::discard_empty(connection, id)).await?;
    window.destroy().map_err(|error| format!("无法收起便签：{error}"))
}

/// 右键菜单粘贴：读取系统剪贴板中的纯文本（图片仍走 Ctrl+V 的附件导入流程）。
#[tauri::command]
pub fn note_read_clipboard_text() -> Result<String, String> {
    let mut clipboard = arboard::Clipboard::new()
        .map_err(|error| format!("读取剪贴板失败：{error}"))?;
    clipboard
        .get_text()
        .map_err(|_| "剪贴板里没有可粘贴的文本".to_string())
}

#[tauri::command]
pub async fn note_add_image(
    app: AppHandle,
    window: WebviewWindow,
    request: Request<'_>,
) -> Result<NoteImage, String> {
    let id = note_id(&window)?;
    let bytes = match request.body() {
        InvokeBody::Raw(bytes) => bytes.clone(),
        // 自定义协议不可用时，Tauri 会回退到 JSON 数组。
        InvokeBody::Json(body) => Vec::<u8>::deserialize(body)
            .map_err(|error| format!("读取粘贴图片失败：{error}"))?,
    };
    with_notes(&app, move |connection| storage::add_image(connection, id, &bytes)).await
}

#[tauri::command]
pub async fn note_read_image(app: AppHandle, window: WebviewWindow, image_id: i64) -> Result<Response, String> {
    let id = note_id(&window)?;
    let bytes = with_notes(&app, move |connection| storage::read_image(connection, id, image_id)).await?;
    Ok(Response::new(bytes))
}

#[tauri::command]
pub async fn note_from_screenshot(
    app: AppHandle,
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<(), String> {
    let cursor = get_cursor_pos();
    let png = screenshot_png(request.body())?;
    let note = with_notes(&app, move |connection| storage::create_with_image(connection, &png)).await?;
    let _ = app.emit("notes:changed", ());
    cancel_screenshot(app.clone(), state).await?;
    show_note(&app, note, cursor).await
}

#[tauri::command]
pub fn note_open_link(url: String) -> Result<(), String> {
    let url = reqwest::Url::parse(&url).map_err(|_| "这不是有效的网址")?;
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
        return Err("只支持打开 HTTP 和 HTTPS 网页链接".into());
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let target: Vec<u16> = url.as_str().encode_utf16().chain([0]).collect();
        let action: Vec<u16> = "open".encode_utf16().chain([0]).collect();
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                action.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if result as isize <= 32 {
            return Err("系统无法打开默认浏览器".into());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Err("在浏览器中打开链接目前仅支持 Windows".into())
    }
}
