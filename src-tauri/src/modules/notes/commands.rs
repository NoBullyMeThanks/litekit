use std::fs;

use rusqlite::Connection;
use serde::Deserialize;
use serde_json::Value;
use tauri::ipc::{InvokeBody, Request, Response};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

use crate::core::capture::get_cursor_pos;
use crate::core::window::{open_note_window, NOTE_PREFIX};
use crate::modules::screenshot::commands::{cancel_screenshot, screenshot_png};
use crate::AppState;

use super::storage::{self, NoteBounds, NoteImage, NoteRecord, NoteSummary};

async fn with_notes<T: Send + 'static>(
    app: &AppHandle,
    operation: impl FnOnce(&mut Connection) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let path = app.path().app_local_data_dir()
        .map_err(|error| format!("读取便签数据目录失败：{error}"))?
        .join("notes");
    tauri::async_runtime::spawn_blocking(move || {
        fs::create_dir_all(&path).map_err(|error| format!("创建便签目录失败：{error}"))?;
        let mut connection = storage::open(&path.join("notes.sqlite3"))?;
        operation(&mut connection)
    }).await.map_err(|error| format!("便签任务中断：{error}"))?
}

fn note_id(window: &WebviewWindow) -> Result<i64, String> {
    window.label().strip_prefix(NOTE_PREFIX).and_then(|id| id.parse().ok())
        .ok_or_else(|| "当前窗口不是便签窗口".into())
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
pub async fn note_list(app: AppHandle, query: String, deleted: bool) -> Result<Vec<NoteSummary>, String> {
    with_notes(&app, move |connection| storage::list(connection, &query, deleted)).await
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
    let bounds = match (window.outer_position(), window.inner_size()) {
        (Ok(position), Ok(size)) => Some(NoteBounds {
            x: position.x,
            y: position.y,
            width: size.width,
            height: size.height,
        }),
        _ => None,
    };
    with_notes(&app, move |connection| {
        storage::save(connection, id, &document, pinned, opacity, bounds)
    }).await?;
    let _ = app.emit("notes:changed", ());
    Ok(())
}

#[tauri::command]
pub async fn note_close(app: AppHandle, window: WebviewWindow) -> Result<(), String> {
    let id = note_id(&window)?;
    with_notes(&app, move |connection| storage::discard_empty(connection, id)).await?;
    window.destroy().map_err(|error| format!("无法收起便签：{error}"))
}

#[tauri::command]
pub async fn note_set_deleted(app: AppHandle, id: i64, deleted: bool) -> Result<(), String> {
    if deleted && app.get_webview_window(&format!("{NOTE_PREFIX}{id}")).is_some() {
        return Err("请先收起这张便签，再将它删除".into());
    }
    with_notes(&app, move |connection| storage::set_deleted(connection, id, deleted)).await?;
    let _ = app.emit("notes:changed", ());
    Ok(())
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
