use std::io::Cursor;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use qrcode::QrCode;
use serde::Serialize;
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use super::server::{self, Adapter, Session, Snapshot};
use crate::core::capture::default_app_data_root;
use crate::core::window::{
    apply_dwm_theme, bring_normal_window_to_front, disable_alt_menu_loop,
    enable_win11_round_corners, sync_maximized_frame, theme_background_color, MainThreadPumpKicker,
};
use crate::AppState;

const LABEL: &str = "file-transfer";

#[derive(Default)]
pub struct TransferManager {
    inner: Mutex<ManagerState>,
}

#[derive(Default)]
struct ManagerState {
    generation: u64,
    session: Option<Arc<Session>>,
    receive_dir: Option<PathBuf>,
    notice: Option<String>,
}

impl TransferManager {
    pub fn close(&self) {
        let mut state = self.inner.lock().unwrap();
        state.generation += 1;
        if let Some(session) = state.session.take() {
            session.close();
        }
    }

    fn current(&self) -> Result<Arc<Session>, String> {
        self.inner
            .lock()
            .unwrap()
            .session
            .clone()
            .filter(|session| !session.stopped())
            .ok_or_else(|| "请先开启互传".into())
    }
}

fn receive_dir(state: &ManagerState) -> PathBuf {
    static DEFAULT_DIR: OnceLock<PathBuf> = OnceLock::new();
    state.receive_dir.clone().unwrap_or_else(|| {
        DEFAULT_DIR
            .get_or_init(|| default_app_data_root().join("transfers"))
            .clone()
    })
}

fn transfer_window(window: &WebviewWindow) -> Result<(), String> {
    if window.label() == LABEL {
        Ok(())
    } else {
        Err("请在文件互传窗口操作".into())
    }
}

#[tauri::command]
pub async fn open_transfer_window(app: AppHandle) -> Result<(), String> {
    let dispatch = app.clone();
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let result = (|| {
            if let Some(window) = dispatch.get_webview_window(LABEL) {
                bring_normal_window_to_front(&window);
                return Ok(());
            }
            let light = dispatch
                .state::<AppState>()
                .is_light_theme
                .load(Ordering::Acquire);
            let theme = if light { "light" } else { "dark" };
            let kicker = MainThreadPumpKicker::start();
            let window = WebviewWindowBuilder::new(
                &dispatch,
                LABEL,
                WebviewUrl::App(format!("transfer.html?theme={theme}").into()),
            )
            .title("LiteKit 文件互传")
            .inner_size(740.0, 384.0)
            .min_inner_size(580.0, 370.0)
            .decorations(false)
            .shadow(true)
            .background_color(theme_background_color(light))
            .center()
            .visible(false)
            .build()
            .map_err(|e| format!("打开文件互传窗口失败：{e}"))?;
            drop(kicker);
            enable_win11_round_corners(&window);
            apply_dwm_theme(&window, light);
            disable_alt_menu_loop(&dispatch, &window);
            let app = dispatch.clone();
            let win_on_event = window.clone();
            let last_maximized = Arc::new(AtomicBool::new(false));
            window.on_window_event(move |event| match event {
                tauri::WindowEvent::Resized(_) => {
                    if win_on_event.is_minimized().unwrap_or(false) {
                        return;
                    }
                    let is_max = win_on_event.is_maximized().unwrap_or(false);
                    if last_maximized.swap(is_max, Ordering::AcqRel) != is_max {
                        sync_maximized_frame(&win_on_event, is_max);
                    }
                }
                tauri::WindowEvent::Destroyed => {
                    app.state::<AppState>().transfer.close();
                }
                _ => {}
            });
            bring_normal_window_to_front(&window);
            Ok(())
        })();
        let _ = sender.send(result);
    })
    .map_err(|e| format!("打开文件互传窗口失败：{e}"))?;
    receiver
        .await
        .map_err(|_| "文件互传窗口未打开".to_owned())?
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferStatus {
    session: Option<Snapshot>,
    receive_dir: String,
    notice: Option<String>,
}

#[tauri::command]
pub fn transfer_status(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<TransferStatus, String> {
    transfer_window(&window)?;
    let state = state.transfer.inner.lock().unwrap();
    Ok(TransferStatus {
        session: state
            .session
            .as_ref()
            .filter(|session| !session.stopped())
            .map(|session| session.snapshot()),
        receive_dir: receive_dir(&state).to_string_lossy().into_owned(),
        notice: state.notice.clone(),
    })
}

#[tauri::command]
pub fn transfer_adapters(window: WebviewWindow) -> Result<Vec<Adapter>, String> {
    transfer_window(&window)?;
    server::adapters()
}

#[tauri::command]
pub async fn transfer_start(
    window: WebviewWindow,
    app: AppHandle,
    state: State<'_, AppState>,
    ip: Ipv4Addr,
) -> Result<(), String> {
    transfer_window(&window)?;
    let adapter = server::adapters()?
        .into_iter()
        .find(|adapter| adapter.ip == ip)
        .ok_or("当前网卡地址不可用，请刷新网卡列表")?;
    let (generation, directory) = {
        let mut state = state.transfer.inner.lock().unwrap();
        if state
            .session
            .as_ref()
            .is_some_and(|session| !session.stopped() && session.ip() == ip)
        {
            return Ok(());
        }
        state.generation += 1;
        (state.generation, receive_dir(&state))
    };
    let session = Session::start(adapter.clone(), directory).await?;
    {
        let mut state = state.transfer.inner.lock().unwrap();
        if state.generation != generation {
            session.close();
            return Err("互传已取消".into());
        }
        if let Some(old) = state.session.replace(session.clone()) {
            old.close();
        }
        state.notice = None;
    }
    let selected_index = adapter.index;
    tauri::async_runtime::spawn(async move {
        let mut missing = false;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            if session.stopped() {
                break;
            }
            let available = server::adapters().is_ok_and(|adapters| {
                adapters
                    .iter()
                    .any(|adapter| adapter.ip == ip && adapter.index == selected_index)
            });
            if available {
                missing = false;
                continue;
            }
            if !missing {
                missing = true;
                continue;
            }
            session.close();
            let app_state = app.state::<AppState>();
            let mut state = app_state.transfer.inner.lock().unwrap();
            if state
                .session
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &session))
            {
                state.session = None;
                state.notice = Some("连接已断开，请重新连接设备并扫码".into());
            }
            break;
        }
    });
    Ok(())
}

#[tauri::command]
pub fn transfer_stop(window: WebviewWindow, state: State<'_, AppState>) -> Result<(), String> {
    transfer_window(&window)?;
    state.transfer.close();
    Ok(())
}

#[tauri::command]
pub fn transfer_refresh_code(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<(), String> {
    transfer_window(&window)?;
    state.transfer.current()?.refresh_code()
}

#[tauri::command]
pub fn transfer_pair(
    window: WebviewWindow,
    state: State<'_, AppState>,
    id: String,
    accept: bool,
) -> Result<(), String> {
    transfer_window(&window)?;
    state.transfer.current()?.decide(&id, accept)
}

#[tauri::command]
pub fn transfer_qr(window: WebviewWindow, url: String) -> Result<String, String> {
    use base64::Engine;
    transfer_window(&window)?;
    let code = QrCode::new(url).map_err(|e| format!("生成二维码失败：{e}"))?;
    let image = code
        .render::<image::Luma<u8>>()
        .min_dimensions(240, 240)
        .build();
    let mut buffer = Cursor::new(Vec::new());
    image
        .write_to(&mut buffer, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(buffer.into_inner())
    ))
}

#[tauri::command]
pub async fn transfer_add_files(
    window: WebviewWindow,
    state: State<'_, AppState>,
    paths: Vec<PathBuf>,
) -> Result<(), String> {
    transfer_window(&window)?;
    state.transfer.current()?.add_files(paths).await
}

#[tauri::command]
pub async fn transfer_cancel(
    window: WebviewWindow,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), String> {
    transfer_window(&window)?;
    state.transfer.current()?.cancel(&id, false).await
}

#[tauri::command]
pub async fn transfer_choose_files(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<(), String> {
    transfer_window(&window)?;
    let session = state.transfer.current()?;
    #[cfg(windows)]
    let owner = window.hwnd().ok().map(|handle| handle.0 as isize);
    #[cfg(not(windows))]
    let owner = None;
    let paths = tokio::task::spawn_blocking(move || crate::core::capture::pick_files_dialog(owner))
        .await
        .map_err(|e| e.to_string())??;
    session
        .add_files(paths.into_iter().map(PathBuf::from).collect())
        .await
}

#[tauri::command]
pub fn transfer_set_directory(
    window: WebviewWindow,
    state: State<'_, AppState>,
    path: PathBuf,
) -> Result<(), String> {
    transfer_window(&window)?;
    let mut state = state.transfer.inner.lock().unwrap();
    if state
        .session
        .as_ref()
        .is_some_and(|session| !session.stopped())
    {
        return Err("请先结束互传，再更改接收目录".into());
    }
    if !path.is_dir() {
        return Err("接收目录不存在".into());
    }
    state.generation += 1;
    state.receive_dir = Some(path);
    Ok(())
}

#[tauri::command]
pub async fn transfer_open_directory(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<(), String> {
    transfer_window(&window)?;
    let path = receive_dir(&state.transfer.inner.lock().unwrap());
    tokio::fs::create_dir_all(&path)
        .await
        .map_err(|e| format!("无法创建接收目录：{e}"))?;
    #[cfg(windows)]
    {
        std::process::Command::new("explorer.exe")
            .arg(path)
            .spawn()
            .map_err(|e| format!("打开接收目录失败：{e}"))?;
        Ok(())
    }
    #[cfg(not(windows))]
    Err("当前平台暂不支持打开接收目录".into())
}
