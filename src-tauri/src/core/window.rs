use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::window::Color;
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, Position, Size, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder,
};

use crate::core::capture::{get_cursor_pos, CapturedScreenMeta};
use crate::core::dock::{
    is_dock_hidden, request_dock_expand, start_dock_controller, stop_dock_controller,
    DOCK_H_HEIGHT, DOCK_H_WIDTH,
};
use crate::core::settings::{save_window_state_to_disk, OverlayPos, WindowBounds};
use crate::modules::notes::{NoteBounds, NoteRecord};

pub const OVERLAY_LABEL: &str = "overlay";
pub const SETTINGS_LABEL: &str = "settings";
pub const SELECTOR_PREFIX: &str = "selector-";
pub const OCR_RESULT_LABEL: &str = "ocr-result";
pub const DICT_LABEL: &str = "dict";
pub const RECORDER_BAR_LABEL: &str = "recorder-bar";
pub const DOCK_LABEL: &str = "dock";
pub const TOAST_LABEL: &str = "toast";
pub const NOTE_PREFIX: &str = "note-";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToastPayload {
    pub id: u64,
    pub kind: String,
    pub message: String,
    pub duration_ms: u64,
}

static MAIN_THREAD_ID: AtomicU32 = AtomicU32::new(0);

/// 在 Tauri `setup()` 中记录 Win32 主 UI 线程 ID，用于防止 `wry`/`webview2-com`
/// 的 `wait_with_pump` 在 `GetMessageA` 中漏唤醒导致建窗卡死。
#[cfg(windows)]
pub fn record_main_thread_id() {
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    MAIN_THREAD_ID.store(unsafe { GetCurrentThreadId() }, Ordering::Release);
}

#[cfg(not(windows))]
pub fn record_main_thread_id() {}

/// RAII 守护：在创建 WebView2 窗口期间，每 8ms 向 Win32 主线程投递一条无副作用的 `WM_NULL`，
/// 彻底根治 `wry 0.58` + `webview2-com 0.39` 的 `wait_with_pump` (`GetMessageA`)
/// 在收到非队列 COM 回调后不返回、必须靠鼠标点击才能唤醒的底层 Bug。
pub struct MainThreadPumpKicker {
    stop: Arc<AtomicBool>,
}

impl MainThreadPumpKicker {
    #[cfg(windows)]
    pub fn start() -> Self {
        let tid = MAIN_THREAD_ID.load(Ordering::Acquire);
        let stop = Arc::new(AtomicBool::new(false));
        if tid != 0 {
            let stop_flag = stop.clone();
            std::thread::spawn(move || {
                use windows_sys::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_NULL};
                while !stop_flag.load(Ordering::Acquire) {
                    std::thread::sleep(std::time::Duration::from_millis(8));
                    if stop_flag.load(Ordering::Acquire) {
                        break;
                    }
                    unsafe {
                        let _ = PostThreadMessageW(tid, WM_NULL, 0, 0);
                    }
                }
            });
        }
        Self { stop }
    }

    #[cfg(not(windows))]
    pub fn start() -> Self {
        Self {
            stop: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl Drop for MainThreadPumpKicker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

pub fn selector_label(session_id: u64, monitor_idx: usize) -> String {
    format!("{SELECTOR_PREFIX}{session_id}-{monitor_idx}")
}

/// 动态切换 Windows 11 DWM 窗口过渡动画开关（按原始 HWND）。
/// 仅在自定义分层淡入/淡出或截屏瞬时最小化期间临时禁用，结束后立即恢复，
/// 避免长期禁用 DWM 过渡导致无边框可缩放窗口在最大化/还原时合成异常。
#[cfg(windows)]
fn set_dwm_transitions_disabled_raw(hwnd_raw: usize, disabled: bool) {
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED,
    };
    let flag: u32 = if disabled { 1 } else { 0 };
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd_raw as *mut core::ffi::c_void,
            DWMWA_TRANSITIONS_FORCEDISABLED as u32,
            &flag as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
    }
}

#[cfg(windows)]
pub(crate) fn set_dwm_transitions_disabled(win: &WebviewWindow, disabled: bool) {
    if let Ok(hwnd) = win.hwnd() {
        set_dwm_transitions_disabled_raw(hwnd.0 as usize, disabled);
    }
}

#[cfg(not(windows))]
pub(crate) fn set_dwm_transitions_disabled(_win: &WebviewWindow, _disabled: bool) {}

/// 无边框可缩放窗口在最大化/还原切换时同步 Windows 11 圆角与 DWM 非客户区帧缓冲：
/// 最大化时切为直角贴边，还原时恢复原生圆角，并触发 SWP_FRAMECHANGED + RedrawWindow + DwmFlush。
#[cfg(windows)]
pub(crate) fn sync_maximized_frame(win: &WebviewWindow, is_maximized: bool) {
    use windows_sys::Win32::Graphics::Dwm::{
        DwmFlush, DwmSetWindowAttribute, DWMWCP_DONOTROUND, DWMWCP_ROUND,
        DWMWA_WINDOW_CORNER_PREFERENCE,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        RedrawWindow, RDW_ALLCHILDREN, RDW_FRAME, RDW_INVALIDATE, RDW_UPDATENOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    };

    if let Ok(hwnd) = win.hwnd() {
        let corner: u32 = if is_maximized {
            DWMWCP_DONOTROUND as u32
        } else {
            DWMWCP_ROUND as u32
        };
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd.0,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                &corner as *const u32 as *const _,
                std::mem::size_of::<u32>() as u32,
            );
            let _ = SetWindowPos(
                hwnd.0,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            let _ = RedrawWindow(
                hwnd.0,
                std::ptr::null(),
                std::ptr::null_mut(),
                RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN | RDW_UPDATENOW,
            );
            let _ = DwmFlush();
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn sync_maximized_frame(_win: &WebviewWindow, _is_maximized: bool) {}

/// 通过 Win32 分层窗口 Alpha（DWM GPU 合成，零 WebView2 重绘开销）对普通窗口做高帧率丝滑淡出并隐藏。
#[cfg(windows)]
pub async fn fade_out_and_hide_settings(app: &AppHandle) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW, SetLayeredWindowAttributes, SetWindowLongW, SetWindowPos, GWL_EXSTYLE,
        LWA_ALPHA, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        WS_EX_LAYERED,
    };

    let Some(win) = app.get_webview_window(SETTINGS_LABEL) else {
        return;
    };
    if !win.is_visible().unwrap_or(false) {
        return;
    }
    let Ok(hwnd) = win.hwnd() else {
        let _ = win.hide();
        return;
    };
    let hwnd_raw = hwnd.0 as usize;

    let (prep_tx, prep_rx) = tokio::sync::oneshot::channel::<bool>();
    let _ = app.run_on_main_thread(move || {
        set_dwm_transitions_disabled_raw(hwnd_raw, true);
        let had_layered = unsafe {
            let ex = GetWindowLongW(hwnd_raw as *mut core::ffi::c_void, GWL_EXSTYLE);
            let layered = (ex & WS_EX_LAYERED as i32) != 0;
            if !layered {
                SetWindowLongW(
                    hwnd_raw as *mut core::ffi::c_void,
                    GWL_EXSTYLE,
                    ex | WS_EX_LAYERED as i32,
                );
            }
            let _ = SetLayeredWindowAttributes(hwnd_raw as *mut core::ffi::c_void, 0, 255, LWA_ALPHA);
            layered
        };
        let _ = prep_tx.send(had_layered);
    });
    let Ok(had_layered) = prep_rx.await else {
        return;
    };

    let duration = Duration::from_millis(95);
    let started = std::time::Instant::now();
    let mut last_alpha: u8 = 255;
    loop {
        let t = (started.elapsed().as_secs_f64() / duration.as_secs_f64()).min(1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        let alpha = ((1.0 - eased) * 255.0).round().clamp(0.0, 255.0) as u8;
        if alpha != last_alpha {
            last_alpha = alpha;
            unsafe {
                let _ = SetLayeredWindowAttributes(
                    hwnd_raw as *mut core::ffi::c_void,
                    0,
                    alpha,
                    LWA_ALPHA,
                );
            }
        }
        if t >= 1.0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(6)).await;
    }

    let app_main = app.clone();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let _ = app.run_on_main_thread(move || {
        if let Some(win) = app_main.get_webview_window(SETTINGS_LABEL) {
            hide_window_safely(&win);
        }
        unsafe {
            let _ = SetLayeredWindowAttributes(hwnd_raw as *mut core::ffi::c_void, 0, 255, LWA_ALPHA);
            if !had_layered {
                let ex = GetWindowLongW(hwnd_raw as *mut core::ffi::c_void, GWL_EXSTYLE);
                SetWindowLongW(
                    hwnd_raw as *mut core::ffi::c_void,
                    GWL_EXSTYLE,
                    ex & !(WS_EX_LAYERED as i32),
                );
                let _ = SetWindowPos(
                    hwnd_raw as *mut core::ffi::c_void,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }
        set_dwm_transitions_disabled_raw(hwnd_raw, false);
        let _ = tx.send(());
    });
    let _ = rx.await;
}

#[cfg(not(windows))]
pub async fn fade_out_and_hide_settings(app: &AppHandle) {
    close_settings_window(app);
}

/// 若主窗口已在后台保活，通过 Win32 GPU 分层 Alpha 丝滑淡入并提到前台（零 WebView2 重建卡顿）。
#[cfg(windows)]
pub async fn fade_in_settings_window(app: &AppHandle) -> Result<(), String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW, SetLayeredWindowAttributes, SetWindowLongW, SetWindowPos, GWL_EXSTYLE,
        LWA_ALPHA, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        WS_EX_LAYERED,
    };

    let state = app.state::<crate::AppState>();
    let warm_hwnd: Option<usize> = app
        .get_webview_window(SETTINGS_LABEL)
        .filter(|w| state.settings_ready.load(Ordering::SeqCst) && !w.is_visible().unwrap_or(false))
        .and_then(|w| w.hwnd().ok().map(|h| h.0 as usize));

    let Some(hwnd_raw) = warm_hwnd else {
        let app_main = app.clone();
        let (tx, rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
        app.run_on_main_thread(move || {
            let res = ensure_settings_window(&app_main);
            let _ = tx.send(res);
        })
        .map_err(|e| format!("展开主界面失败: {e}"))?;
        return rx.await.map_err(|_| "展开主界面中断".to_string())?;
    };

    let app_main = app.clone();
    let (prep_tx, prep_rx) = tokio::sync::oneshot::channel::<bool>();
    let _ = app.run_on_main_thread(move || {
        set_dwm_transitions_disabled_raw(hwnd_raw, true);
        let had_layered = unsafe {
            let ex = GetWindowLongW(hwnd_raw as *mut core::ffi::c_void, GWL_EXSTYLE);
            let layered = (ex & WS_EX_LAYERED as i32) != 0;
            if !layered {
                SetWindowLongW(
                    hwnd_raw as *mut core::ffi::c_void,
                    GWL_EXSTYLE,
                    ex | WS_EX_LAYERED as i32,
                );
            }
            let _ = SetLayeredWindowAttributes(hwnd_raw as *mut core::ffi::c_void, 0, 0, LWA_ALPHA);
            layered
        };
        if let Some(win) = app_main.get_webview_window(SETTINGS_LABEL) {
            bring_normal_window_to_front_raw(&win);
        }
        let _ = prep_tx.send(had_layered);
    });
    let had_layered = prep_rx.await.unwrap_or(false);

    let duration = Duration::from_millis(110);
    let started = std::time::Instant::now();
    let mut last_alpha: u8 = 0;
    loop {
        let t = (started.elapsed().as_secs_f64() / duration.as_secs_f64()).min(1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        let alpha = (eased * 255.0).round().clamp(0.0, 255.0) as u8;
        if alpha != last_alpha {
            last_alpha = alpha;
            unsafe {
                let _ = SetLayeredWindowAttributes(
                    hwnd_raw as *mut core::ffi::c_void,
                    0,
                    alpha,
                    LWA_ALPHA,
                );
            }
        }
        if t >= 1.0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(6)).await;
    }

    let app_finish = app.clone();
    let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
    let _ = app.run_on_main_thread(move || {
        unsafe {
            let _ = SetLayeredWindowAttributes(hwnd_raw as *mut core::ffi::c_void, 0, 255, LWA_ALPHA);
            if !had_layered {
                let ex = GetWindowLongW(hwnd_raw as *mut core::ffi::c_void, GWL_EXSTYLE);
                SetWindowLongW(
                    hwnd_raw as *mut core::ffi::c_void,
                    GWL_EXSTYLE,
                    ex & !(WS_EX_LAYERED as i32),
                );
                let _ = SetWindowPos(
                    hwnd_raw as *mut core::ffi::c_void,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }
        set_dwm_transitions_disabled_raw(hwnd_raw, false);
        // 淡入结束且移除 WS_EX_LAYERED 后再由 Tauri 同步内部 WindowFlags::VISIBLE = true，
        // 既避免淡入期间被 tao 清掉 WS_EX_LAYERED，也保证后续最大化/还原不会与 tao 状态脱节。
        if let Some(win) = app_finish.get_webview_window(SETTINGS_LABEL) {
            let _ = win.show();
        }
        let _ = done_tx.send(());
    });
    let _ = done_rx.await;
    Ok(())
}

#[cfg(not(windows))]
pub async fn fade_in_settings_window(app: &AppHandle) -> Result<(), String> {
    let app_main = app.clone();
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
    app.run_on_main_thread(move || {
        let res = ensure_settings_window(&app_main);
        let _ = tx.send(res);
    })
    .map_err(|e| format!("展开主界面失败: {e}"))?;
    rx.await.map_err(|_| "展开主界面中断".to_string())?
}

/// 禁用 Windows 11 DWM 的窗口打开/关闭缩放动画与圆角，彻底消除按 Alt+A 时屏幕缩放抖动一下的现象。
#[cfg(windows)]
fn disable_dwm_transitions(win: &WebviewWindow) {
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_WINDOW_CORNER_PREFERENCE,
        DWMWCP_DONOTROUND,
    };
    if let Ok(hwnd) = win.hwnd() {
        let disable: u32 = 1;
        let corner: u32 = DWMWCP_DONOTROUND as u32;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd.0,
                DWMWA_TRANSITIONS_FORCEDISABLED as u32,
                &disable as *const u32 as *const _,
                std::mem::size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd.0,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                &corner as *const u32 as *const _,
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
}

#[cfg(not(windows))]
fn disable_dwm_transitions(_win: &WebviewWindow) {}

/// 便签首次打开时的默认逻辑尺寸，与轻量词典浮窗（420×380）保持一致。
const NOTE_DEFAULT_SIZE: (f64, f64) = (420.0, 380.0);
const NOTE_MIN_SIZE: (f64, f64) = (280.0, 210.0);

fn place_note(
    area: NoteBounds,
    scale: f64,
    stored: Option<NoteBounds>,
    cursor: Option<(i32, i32)>,
    reset_size: bool,
) -> NoteBounds {
    let scaled = |value: f64| (value * scale).round() as u32;
    // 历史便签只沿用保存的位置，尺寸在首次打开时重置为新的默认值。
    let (width, height) = match stored {
        Some(bounds) if !reset_size => (bounds.width, bounds.height),
        _ => (scaled(NOTE_DEFAULT_SIZE.0), scaled(NOTE_DEFAULT_SIZE.1)),
    };
    let width = width.max(scaled(NOTE_MIN_SIZE.0)).min(area.width);
    let height = height.max(scaled(NOTE_MIN_SIZE.1)).min(area.height);
    let right = area.x + area.width as i32;
    let bottom = area.y + area.height as i32;
    let (x, y) = if let Some(bounds) = stored {
        (bounds.x, bounds.y)
    } else if let Some((x, y)) = cursor {
        let gap = scaled(12.0) as i32;
        let position = |point, end, size: u32| {
            if point + gap + (size as i32) <= end {
                point + gap
            } else {
                point - gap - size as i32
            }
        };
        (position(x, right, width), position(y, bottom, height))
    } else {
        (area.x + (area.width - width) as i32 / 2, area.y + (area.height - height) as i32 / 2)
    };
    NoteBounds {
        x: x.clamp(area.x, right - width as i32),
        y: y.clamp(area.y, bottom - height as i32),
        width,
        height,
    }
}

pub fn open_note_window(
    app: &AppHandle,
    note: &NoteRecord,
    cursor: Option<(i32, i32)>,
) -> Result<(), String> {
    let show_and_focus = |win: &WebviewWindow, pinned| {
        // 先由 Tauri 同步可见状态，置顶切换时 Windows 后端才会继续显示窗口。
        win.show().map_err(|error| format!("显示便签窗口失败：{error}"))?;
        if pinned {
            focus_window_safely(win);
        } else {
            bring_normal_window_to_front(win);
        }
        Ok(())
    };
    let label = format!("{NOTE_PREFIX}{}", note.id);
    if let Some(win) = app.get_webview_window(&label) {
        return show_and_focus(&win, win.is_always_on_top().unwrap_or(note.pinned));
    }

    let monitors = app.available_monitors().unwrap_or_default();
    let monitor_at = |(x, y)| {
        monitors.iter().find(|monitor| {
            let area = monitor.work_area();
            x >= area.position.x && x < area.position.x + area.size.width as i32
                && y >= area.position.y && y < area.position.y + area.size.height as i32
        })
    };
    let restored = note.bounds.and_then(|bounds| {
        monitor_at((bounds.x, bounds.y)).map(|monitor| (monitor, Some(bounds)))
    });
    let layout = restored
        .or_else(|| cursor.and_then(monitor_at).map(|monitor| (monitor, None)))
        .or_else(|| monitors.first().map(|monitor| (monitor, None)))
        .map(|(monitor, stored)| {
            let area = monitor.work_area();
            place_note(NoteBounds {
                x: area.position.x,
                y: area.position.y,
                width: area.size.width,
                height: area.size.height,
            }, monitor.scale_factor(), stored, cursor, note.needs_default_size())
        });

    let theme = if app.state::<crate::AppState>().is_light_theme.load(Ordering::Acquire) {
        "light"
    } else {
        "dark"
    };
    let _kicker = MainThreadPumpKicker::start();
    let win = WebviewWindowBuilder::new(app, label, WebviewUrl::App(format!("note.html?theme={theme}").into()))
        .title("LiteKit 便签")
        .inner_size(NOTE_DEFAULT_SIZE.0, NOTE_DEFAULT_SIZE.1)
        .min_inner_size(NOTE_MIN_SIZE.0, NOTE_MIN_SIZE.1)
        .visible(false)
        .decorations(false)
        .shadow(false)
        .transparent(true)
        .always_on_top(note.pinned)
        .skip_taskbar(true)
        .maximizable(false)
        .disable_drag_drop_handler()
        .build()
        .map_err(|error| format!("创建便签窗口失败：{error}"))?;
    drop(_kicker);
    disable_dwm_transitions(&win);
    disable_alt_menu_loop(app, &win);
    if let Some(bounds) = layout {
        let position = Position::Physical(PhysicalPosition::new(bounds.x, bounds.y));
        let size = Size::Physical(PhysicalSize::new(bounds.width, bounds.height));
        let _ = win.set_position(position);
        let _ = win.set_size(size);
        let _ = win.set_position(position);
    }
    show_and_focus(&win, note.pinned)
}

/// 拦截 Win32 `WM_SYSCOMMAND(SC_KEYMENU)`（保留 `Alt+Space` 系统菜单）：
/// 当用户聚焦在 LiteKit 主界面时按 `Alt+A / Alt+S / Alt+L`，Windows `RegisterHotKey` 会吞掉字母键，
/// 导致主界面窗口只收到 `Alt` 按下和抬起，进而被 `DefWindowProcW` 拉进同步的 `SC_KEYMENU` 模态菜单循环，
/// 卡死整个 UI 主线程（直到左键点击才退出）。子类化直接拦截该消息即可彻底根治！
#[cfg(windows)]
fn attach_alt_menu_guard_raw(hwnd: *mut core::ffi::c_void) {
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{SC_KEYMENU, WM_NCDESTROY, WM_SYSCOMMAND};

    const ALT_MENU_SUBCLASS_ID: usize = 0x4C53_4D4E; // "LSMN"

    unsafe extern "system" fn alt_menu_guard_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        uid: usize,
        _ref_data: usize,
    ) -> LRESULT {
        match msg {
            WM_SYSCOMMAND if (wparam & 0xFFF0) == SC_KEYMENU as usize && lparam != 0x20 => 0,
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(hwnd, Some(alt_menu_guard_proc), uid);
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            _ => DefSubclassProc(hwnd, msg, wparam, lparam),
        }
    }

    unsafe {
        let _ = SetWindowSubclass(hwnd as HWND, Some(alt_menu_guard_proc), ALT_MENU_SUBCLASS_ID, 0);
    }
}

#[cfg(windows)]
pub fn disable_alt_menu_loop(app: &AppHandle, win: &WebviewWindow) {
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    if let Ok(hwnd) = win.hwnd() {
        let hwnd_raw = hwnd.0 as usize;
        let main_tid = MAIN_THREAD_ID.load(Ordering::Acquire);
        let cur_tid = unsafe { GetCurrentThreadId() };
        if main_tid == 0 || cur_tid == main_tid {
            attach_alt_menu_guard_raw(hwnd_raw as *mut core::ffi::c_void);
        } else {
            let _ = app.run_on_main_thread(move || {
                attach_alt_menu_guard_raw(hwnd_raw as *mut core::ffi::c_void);
            });
        }
    }
}

#[cfg(not(windows))]
pub fn disable_alt_menu_loop(_app: &AppHandle, _win: &WebviewWindow) {}

/// 触发全局热键时向已打开的设置窗口发送 `WM_CANCELMODE`，确保不会残留任何菜单/捕获模态状态。
#[cfg(windows)]
pub fn cancel_active_menu_mode(app: &AppHandle) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CANCELMODE};
    if let Some(win) = app.get_webview_window(SETTINGS_LABEL) {
        if let Ok(hwnd) = win.hwnd() {
            unsafe {
                let _ = PostMessageW(hwnd.0, WM_CANCELMODE, 0, 0);
            }
        }
    }
}

#[cfg(not(windows))]
pub fn cancel_active_menu_mode(_app: &AppHandle) {}

/// 可靠隐藏窗口：先调用 Tauri `win.hide()` 同步内部状态，再强制 Win32 `ShowWindow(SW_HIDE)`。
/// 彻底避免窗口此前经由原生 Win32 `ShowWindow` 展示时，tao 内部仍认为 `is_visible == false` 导致 `win.hide()` 变成空操作的问题。
#[cfg(windows)]
pub(crate) fn hide_window_safely(win: &WebviewWindow) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
    let _ = win.hide();
    if let Ok(hwnd) = win.hwnd() {
        unsafe {
            let _ = ShowWindow(hwnd.0, SW_HIDE);
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn hide_window_safely(win: &WebviewWindow) {
    let _ = win.hide();
}

/// 以不抢焦点方式置顶显示副屏选区窗口（避免 `tao` 的 `win.show()` 误把焦点抢到非光标屏）。
#[cfg(windows)]
pub(crate) fn show_window_no_activate(win: &WebviewWindow) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, ShowWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_SHOWWINDOW, SW_SHOWNOACTIVATE,
    };
    if let Ok(hwnd) = win.hwnd() {
        unsafe {
            let _ = ShowWindow(hwnd.0, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(
                hwnd.0,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn show_window_no_activate(win: &WebviewWindow) {
    let _ = win.show();
}

/// 在 Win32 主 UI 线程安全置顶并聚焦窗口：
/// 先由 Tauri `win.show()` 同步内部 `WindowFlags::VISIBLE`，再用 `AttachThreadInput + SetForegroundWindow`
/// 替代 `tao` 会伪造 `VK_LMENU(Alt)` 按键的 `set_focus()`。
#[cfg(windows)]
pub fn focus_window_safely(win: &WebviewWindow) {
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
        SetWindowPos, ShowWindow, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_SHOW,
    };

    let _ = win.show();
    if let Ok(hwnd) = win.hwnd() {
        unsafe {
            let _ = ShowWindow(hwnd.0, SW_SHOW);
            let _ = SetWindowPos(
                hwnd.0,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
            let fg = GetForegroundWindow();
            if fg != hwnd.0 {
                let cur_tid = GetCurrentThreadId();
                let fg_tid = if !fg.is_null() {
                    GetWindowThreadProcessId(fg, std::ptr::null_mut())
                } else {
                    0
                };
                if fg_tid != 0 && fg_tid != cur_tid {
                    let _ = AttachThreadInput(cur_tid, fg_tid, 1);
                    let _ = BringWindowToTop(hwnd.0);
                    let _ = SetForegroundWindow(hwnd.0);
                    let _ = AttachThreadInput(cur_tid, fg_tid, 0);
                } else {
                    let _ = BringWindowToTop(hwnd.0);
                    let _ = SetForegroundWindow(hwnd.0);
                }
            }
        }
    }
}

#[cfg(not(windows))]
pub fn focus_window_safely(win: &WebviewWindow) {
    let _ = win.show();
    let _ = win.set_focus();
}

/// 仅通过原生 Win32 将普通窗口显示并提到前台，不调用 `win.show()`（仅供分层 Alpha 淡入期间使用，
/// 避免 `tao` 的 `SetWindowLongW(GWL_EXSTYLE)` 清掉临时挂载的 `WS_EX_LAYERED`）。
#[cfg(windows)]
fn bring_normal_window_to_front_raw(win: &WebviewWindow) {
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IsIconic,
        SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };

    if let Ok(hwnd) = win.hwnd() {
        unsafe {
            if IsIconic(hwnd.0) != 0 {
                let _ = ShowWindow(hwnd.0, SW_RESTORE);
            } else {
                let _ = ShowWindow(hwnd.0, SW_SHOW);
            }
            let fg = GetForegroundWindow();
            if fg != hwnd.0 {
                let cur_tid = GetCurrentThreadId();
                let fg_tid = if !fg.is_null() {
                    GetWindowThreadProcessId(fg, std::ptr::null_mut())
                } else {
                    0
                };
                if fg_tid != 0 && fg_tid != cur_tid {
                    let _ = AttachThreadInput(cur_tid, fg_tid, 1);
                    let _ = BringWindowToTop(hwnd.0);
                    let _ = SetForegroundWindow(hwnd.0);
                    let _ = AttachThreadInput(cur_tid, fg_tid, 0);
                } else {
                    let _ = BringWindowToTop(hwnd.0);
                    let _ = SetForegroundWindow(hwnd.0);
                }
            }
        }
    }
}

/// 将普通非置顶主窗口（如 LiteKit 设置/工具箱主窗、文件互传窗）可靠地还原并提到前台聚焦，
/// 必须先通过 Tauri `win.show()` / `win.unminimize()` 同步 `tao` 内部 `WindowFlags::VISIBLE` 状态，
/// 否则后续调用 `maximize()`/`toggleMaximize()` 时 `tao` 会认为窗口仍处于隐藏态、跳过 `ShowWindow(SW_MAXIMIZE)`
/// 却给窗口样式写入 `WS_MAXIMIZE`，导致外框尺寸不变而 WebView2 内部视口被撑到全屏。
#[cfg(windows)]
pub fn bring_normal_window_to_front(win: &WebviewWindow) {
    if win.is_minimized().unwrap_or(false) {
        let _ = win.unminimize();
    }
    let _ = win.show();
    bring_normal_window_to_front_raw(win);
}

#[cfg(not(windows))]
pub fn bring_normal_window_to_front(win: &WebviewWindow) {
    let _ = win.unminimize();
    let _ = win.show();
    let _ = win.set_focus();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

fn collect_monitor_bounds(app: &AppHandle) -> Vec<MonitorBounds> {
    app.available_monitors()
        .unwrap_or_default()
        .into_iter()
        .map(|m| {
            let p = m.position();
            let s = m.size();
            MonitorBounds {
                x: p.x,
                y: p.y,
                width: s.width as i32,
                height: s.height as i32,
            }
        })
        .collect()
}

/// 校验一个物理窗口矩形的顶部标题栏区域是否仍有足够面积落在当前任意已连接显示器内，
/// 防止外接显示器拔掉或分辨率变化后窗口恢复到屏幕外看不见。
pub fn is_rect_visible_on_monitors(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    monitors: &[MonitorBounds],
) -> bool {
    if width < 100 || height < 60 || monitors.is_empty() {
        return false;
    }
    let min_visible_w = width.min(120);
    let titlebar_h = height.min(48);
    let r_right = x + width;
    let r_title_bottom = y + titlebar_h;

    monitors.iter().any(|m| {
        let m_right = m.x + m.width;
        let m_bottom = m.y + m.height;
        let overlap_w = (r_right.min(m_right) - x.max(m.x)).max(0);
        let overlap_h = (r_title_bottom.min(m_bottom) - y.max(m.y)).max(0);
        overlap_w >= min_visible_w && overlap_h >= 24
    })
}

/// 将记忆的窗口状态立即安全落盘到 `window_state.json`。
pub fn flush_window_state(app: &AppHandle) {
    let state = app.state::<crate::AppState>();
    let snap = state
        .window_state
        .lock()
        .ok()
        .map(|g| g.clone());
    if let Some(ws) = snap {
        let _ = save_window_state_to_disk(app, &ws);
    }
}

/// 为无边框主窗口开启 Windows 11 原生圆角（与柔和阴影配合，顶栏与正文融为一体）。
#[cfg(windows)]
pub(crate) fn enable_win11_round_corners(win: &WebviewWindow) {
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };
    if let Ok(hwnd) = win.hwnd() {
        let corner: u32 = DWMWCP_ROUND as u32;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd.0,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                &corner as *const u32 as *const _,
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn enable_win11_round_corners(_win: &WebviewWindow) {}

/// 同步 Windows DWM 深色/浅色沉浸式边框属性，避免窗口初次显示或切换主题时闪烁白边。
#[cfg(windows)]
pub fn apply_dwm_theme(win: &WebviewWindow, is_light: bool) {
    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
    if let Ok(hwnd) = win.hwnd() {
        let use_dark: u32 = if is_light { 0 } else { 1 };
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd.0,
                DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                &use_dark as *const u32 as *const _,
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
}

#[cfg(not(windows))]
pub fn apply_dwm_theme(_win: &WebviewWindow, _is_light: bool) {}

pub fn theme_background_color(is_light: bool) -> Color {
    if is_light {
        Color(250, 250, 249, 255) // #fafaf9
    } else {
        Color(10, 10, 9, 255) // #0a0a09
    }
}

/// 在前端首帧渲染完成后再显示主窗口并关闭迷你栏，彻底消除「由迷你栏切换主界面时闪烁白屏」现象。
pub fn reveal_settings_window(app: &AppHandle) {
    let state = app.state::<crate::AppState>();
    let should_maximize = state
        .window_state
        .lock()
        .ok()
        .and_then(|g| g.settings.map(|b| b.maximized))
        .unwrap_or(false);

    if let Some(win) = app.get_webview_window(SETTINGS_LABEL) {
        bring_normal_window_to_front(&win);
        if should_maximize {
            let _ = win.maximize();
            sync_maximized_frame(&win, true);
        }
    }
    state.settings_ready.store(true, Ordering::SeqCst);
    close_dock_window(app);

    // 主界面就绪后异步预热隐藏态迷你栏 WebView2，首次切换至迷你栏时可实现零建窗延迟秒开
    let app_prewarm = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(900)).await;
        let app_main = app_prewarm.clone();
        let _ = app_prewarm.run_on_main_thread(move || {
            let _ = prewarm_dock_window(&app_main);
        });
    });

    // 若启动时存在全局快捷键冲突，在主界面就绪后弹出可见提示，避免用户无感知
    let pending_warn = state
        .startup_hotkey_warning
        .lock()
        .ok()
        .and_then(|mut g| g.take());
    if let Some(msg) = pending_warn {
        let app_toast = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(320)).await;
            show_toast_popup(&app_toast, "err", msg, 4500);
        });
    }
}

/// 按需打开主窗口（无边框一体化顶栏 + 原生阴影圆角）；关闭时自动销毁释放 WebView2 内存，
/// 同时记忆位置/尺寸/最大化状态并在多屏环境下做可见性校验。
pub fn ensure_settings_window(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<crate::AppState>();
    if let Some(win) = app.get_webview_window(SETTINGS_LABEL) {
        if state.settings_ready.load(Ordering::SeqCst) {
            bring_normal_window_to_front(&win);
            close_dock_window(app);
        }
        return Ok(());
    }

    let is_light = state.is_light_theme.load(Ordering::SeqCst);
    let theme_str = if is_light { "light" } else { "dark" };
    let url = format!("settings.html?theme={theme_str}");

    let saved_bounds = state.window_state.lock().ok().and_then(|g| g.settings);
    let monitors = collect_monitor_bounds(app);
    let valid_saved = saved_bounds.filter(|b| {
        b.width >= 760
            && b.height >= 480
            && is_rect_visible_on_monitors(b.x, b.y, b.width as i32, b.height as i32, &monitors)
    });

    state.settings_ready.store(false, Ordering::SeqCst);
    let epoch = state.settings_show_epoch.fetch_add(1, Ordering::SeqCst) + 1;

    let mut builder = WebviewWindowBuilder::new(app, SETTINGS_LABEL, WebviewUrl::App(url.into()))
        .title("LiteKit")
        .visible(false)
        .background_color(theme_background_color(is_light))
        .inner_size(840.0, 540.0)
        .min_inner_size(760.0, 480.0)
        .decorations(false)
        .shadow(true)
        .resizable(true);

    if valid_saved.is_none() {
        builder = builder.center();
    }

    let _kicker = MainThreadPumpKicker::start();
    let win = builder
        .build()
        .map_err(|e| format!("创建主窗口失败: {e}"))?;
    drop(_kicker);

    if let Some(b) = valid_saved {
        let pos = Position::Physical(PhysicalPosition::new(b.x, b.y));
        let size = Size::Physical(PhysicalSize::new(b.width, b.height));
        let _ = win.set_position(pos);
        let _ = win.set_size(size);
        let _ = win.set_position(pos);
        let _ = win.set_size(size);
    }

    enable_win11_round_corners(&win);
    apply_dwm_theme(&win, is_light);
    disable_alt_menu_loop(app, &win);

    // 监听窗口移动/缩放/关闭：
    // 1) 实时记录正常态位置、尺寸与最大化状态，并在最大化/还原切换时同步 Windows 11 圆角与 DWM 帧缓冲；
    // 2) 关闭按钮 / Alt+F4 按配置决定最小化至托盘或直接退出程序；
    // 3) 窗口销毁时确保落盘窗口状态，并恢复可能处于挂起状态的全局热键（防热键录入中途关窗导致热键永久失效）。
    let app_on_event = app.clone();
    let win_on_event = win.clone();
    let last_maximized = Arc::new(AtomicBool::new(false));
    win.on_window_event(move |event| match event {
        tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) => {
            let state = app_on_event.state::<crate::AppState>();
            if !state.settings_ready.load(Ordering::SeqCst) {
                return;
            }
            if win_on_event.is_minimized().unwrap_or(false) {
                return;
            }
            let is_max = win_on_event.is_maximized().unwrap_or(false);
            if matches!(event, tauri::WindowEvent::Resized(_)) {
                let prev_max = last_maximized.swap(is_max, Ordering::AcqRel);
                if prev_max != is_max {
                    sync_maximized_frame(&win_on_event, is_max);
                }
            }
            if let Ok(mut ws) = state.window_state.lock() {
                if is_max {
                    if let Some(ref mut b) = ws.settings {
                        b.maximized = true;
                    } else if let (Ok(pos), Ok(size)) =
                        (win_on_event.outer_position(), win_on_event.inner_size())
                    {
                        ws.settings = Some(WindowBounds {
                            x: pos.x,
                            y: pos.y,
                            width: size.width.max(760),
                            height: size.height.max(480),
                            maximized: true,
                        });
                    }
                } else if let (Ok(pos), Ok(size)) =
                    (win_on_event.outer_position(), win_on_event.inner_size())
                {
                    if size.width >= 760 && size.height >= 480 {
                        ws.settings = Some(WindowBounds {
                            x: pos.x,
                            y: pos.y,
                            width: size.width,
                            height: size.height,
                            maximized: false,
                        });
                    }
                }
            };
        }
        tauri::WindowEvent::CloseRequested { .. } => {
            flush_window_state(&app_on_event);
            let state = app_on_event.state::<crate::AppState>();
            if state.close_action_exit.load(Ordering::SeqCst) {
                state.quitting.store(true, Ordering::SeqCst);
                app_on_event.exit(0);
            }
        }
        tauri::WindowEvent::Destroyed => {
            let state = app_on_event.state::<crate::AppState>();
            state.settings_ready.store(false, Ordering::SeqCst);
            flush_window_state(&app_on_event);

            if state.hotkeys_suspended.swap(false, Ordering::SeqCst) {
                let app_restore = app_on_event.clone();
                tauri::async_runtime::spawn(async move {
                    let st = app_restore.state::<crate::AppState>();
                    let hotkeys = st.settings.lock().await.hotkeys.clone();
                    let _ = crate::reload_global_hotkeys(&app_restore, &hotkeys);
                });
            }
        }
        _ => {}
    });

    // 兜底保底显示定时器：防止极端情况下前端就绪通知未到达导致主窗口长期不可见
    let app_fallback = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(850)).await;
        let st = app_fallback.state::<crate::AppState>();
        if st.settings_show_epoch.load(Ordering::SeqCst) == epoch
            && !st.settings_ready.load(Ordering::SeqCst)
        {
            let app_main = app_fallback.clone();
            let _ = app_fallback.run_on_main_thread(move || {
                reveal_settings_window(&app_main);
            });
        }
    });

    Ok(())
}

fn create_dock_webview(app: &AppHandle) -> Result<WebviewWindow, String> {
    let dock_w = DOCK_H_WIDTH;
    let dock_h = DOCK_H_HEIGHT;
    let is_light = app
        .state::<crate::AppState>()
        .is_light_theme
        .load(Ordering::SeqCst);
    let url = format!("dock.html?theme={}", if is_light { "light" } else { "dark" });

    let mut builder = WebviewWindowBuilder::new(app, DOCK_LABEL, WebviewUrl::App(url.into()))
        .title("LiteKit 迷你工具栏")
        .visible(false)
        .inner_size(dock_w, dock_h)
        .decorations(false)
        .shadow(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focused(false);

    if let Ok(Some(monitor)) = app.primary_monitor() {
        let scale = monitor.scale_factor();
        let screen_w = monitor.size().width as f64 / scale;
        let x = ((screen_w - dock_w) / 2.0).max(20.0);
        builder = builder.position(x, 22.0);
    }

    let _kicker = MainThreadPumpKicker::start();
    let win = builder
        .build()
        .map_err(|e| format!("创建迷你工具栏失败: {e}"))?;
    drop(_kicker);

    disable_dwm_transitions(&win);
    disable_alt_menu_loop(app, &win);
    Ok(win)
}

/// 后台静默预热隐藏态迷你工具栏窗口（不显示、不启动轮询），切换迷你栏时零建窗延迟。
pub fn prewarm_dock_window(app: &AppHandle) -> Result<(), String> {
    if app.get_webview_window(DOCK_LABEL).is_some() {
        return Ok(());
    }
    let _ = create_dock_webview(app)?;
    Ok(())
}

/// 打开极简悬浮迷你工具栏（Mini-Dock）：优先复用后台保活的 WebView2 实现毫秒级丝滑出场。
pub fn open_dock_window(app: &AppHandle) -> Result<(), String> {
    if let Some(win) = app.get_webview_window(DOCK_LABEL) {
        if win.is_visible().unwrap_or(false) {
            let _ = app.emit("dock:appear", "in");
            request_dock_expand();
            focus_window_safely(&win);
            return Ok(());
        }
        // 复用已预热/隐藏的窗口：确保恢复标准横向尺寸并定位在主屏顶部居中
        if let Ok(Some(monitor)) = app.primary_monitor() {
            let scale = monitor.scale_factor().max(1.0);
            let phys_w = (DOCK_H_WIDTH * scale).round() as u32;
            let phys_h = (DOCK_H_HEIGHT * scale).round() as u32;
            let mon_pos = monitor.position();
            let mon_size = monitor.size();
            let x = mon_pos.x + ((mon_size.width as i32 - phys_w as i32) / 2).max(20);
            let y = mon_pos.y + (22.0 * scale).round() as i32;
            let _ = win.set_size(Size::Physical(PhysicalSize::new(phys_w, phys_h)));
            let _ = win.set_position(Position::Physical(PhysicalPosition::new(x, y)));
        }
        let _ = app.emit("dock:appear", "in");
        start_dock_controller(app, &win);
        show_window_no_activate(&win);
        return Ok(());
    }

    let win = create_dock_webview(app)?;
    let _ = app.emit("dock:appear", "in");
    start_dock_controller(app, &win);
    show_window_no_activate(&win);
    Ok(())
}

pub fn close_dock_window(app: &AppHandle) {
    stop_dock_controller();
    if let Some(win) = app.get_webview_window(DOCK_LABEL) {
        hide_window_safely(&win);
    }
}

pub fn close_settings_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window(SETTINGS_LABEL) {
        // 隐藏保活而非销毁 WebView2，切换回桌面主界面时零卡顿秒开
        hide_window_safely(&win);
    }
}

/// 计算单句电影字幕条的紧凑高度：只预留「顶部控制条 + 少量留白 + 一行原文 + 一行译文」，
/// 实际高度由前端按真实文本行数二次校正（见 overlay 的 ResizeObserver 逻辑）。
pub fn compute_overlay_height(font_size: u16, bilingual: bool) -> f64 {
    const CHROME: f64 = 36.0;
    let fs = (font_size as f64).clamp(14.0, 36.0);
    let content = if bilingual {
        fs * 0.72 * 1.35 + fs * 1.3 + 2.0
    } else {
        fs * 1.3
    };
    (content.max(26.0) + CHROME).round().clamp(54.0, 240.0)
}

/// 按需创建透明、无边框、置顶、固定单句紧凑尺寸的悬浮字幕条窗口（支持拖动位置与鼠标穿透，禁用缩放）。
pub fn ensure_overlay_window(
    app: &AppHandle,
    overlay: &crate::core::settings::OverlayStyleConfig,
) -> Result<(), String> {
    if let Some(win) = app.get_webview_window(OVERLAY_LABEL) {
        let _ = win.show();
        let _ = win.set_ignore_cursor_events(overlay.click_through);
        return Ok(());
    }

    let overlay_w = 780.0;
    let overlay_h = compute_overlay_height(overlay.font_size, overlay.bilingual);

    let mut builder = WebviewWindowBuilder::new(
        app,
        OVERLAY_LABEL,
        WebviewUrl::App("overlay.html".into()),
    )
    .title("LiteKit 字幕")
    .inner_size(overlay_w, overlay_h)
    .transparent(true)
    .decorations(false)
    .shadow(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .resizable(false)
    .focused(false);

    let saved_overlay_pos = app
        .state::<crate::AppState>()
        .window_state
        .lock()
        .ok()
        .and_then(|g| g.overlay);
    let monitors = collect_monitor_bounds(app);
    let valid_overlay_pos = saved_overlay_pos.filter(|p| {
        is_rect_visible_on_monitors(p.x, p.y, overlay_w as i32, overlay_h as i32, &monitors)
    });

    if valid_overlay_pos.is_none() {
        if let Ok(Some(monitor)) = app.primary_monitor() {
            let scale = monitor.scale_factor();
            let screen_w = monitor.size().width as f64 / scale;
            let screen_h = monitor.size().height as f64 / scale;
            let x = ((screen_w - overlay_w) / 2.0).max(20.0);
            let y = (screen_h - overlay_h - 68.0).max(40.0);
            builder = builder.position(x, y);
        }
    }

    let _kicker = MainThreadPumpKicker::start();
    let win = builder
        .build()
        .map_err(|e| format!("创建悬浮字幕窗口失败: {e}"))?;
    drop(_kicker);

    if let Some(pos) = valid_overlay_pos {
        let _ = win.set_position(Position::Physical(PhysicalPosition::new(pos.x, pos.y)));
    }

    disable_dwm_transitions(&win);
    disable_alt_menu_loop(app, &win);

    if overlay.click_through {
        let _ = win.set_ignore_cursor_events(true);
    }

    let app_overlay = app.clone();
    win.on_window_event(move |event| match event {
        tauri::WindowEvent::Moved(pos) => {
            let state = app_overlay.state::<crate::AppState>();
            if let Ok(mut ws) = state.window_state.lock() {
                ws.overlay = Some(OverlayPos { x: pos.x, y: pos.y });
            };
        }
        tauri::WindowEvent::Destroyed => {
            flush_window_state(&app_overlay);
        }
        _ => {}
    });

    Ok(())
}

pub fn close_overlay_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window(OVERLAY_LABEL) {
        let _ = win.close();
    }
}

pub fn set_overlay_click_through(app: &AppHandle, enabled: bool) -> Result<(), String> {
    if let Some(win) = app.get_webview_window(OVERLAY_LABEL) {
        win.set_ignore_cursor_events(enabled)
            .map_err(|e| format!("切换鼠标穿透失败: {e}"))?;
    }
    let _ = app.emit("overlay:click-through", enabled);
    Ok(())
}

/// 原子调整悬浮字幕窗高度并锁死底边不动（单次 Win32 `SetWindowPos` 同步更新坐标与尺寸），
/// 彻底消除前端先 `setSize` 再 `setPosition` 造成的双帧上下跳闪。
#[cfg(windows)]
pub fn resize_overlay_window_anchored_bottom(
    app: &AppHandle,
    logical_width: f64,
    logical_height: f64,
) -> Result<(), String> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowRect, SetWindowPos, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER,
    };

    let Some(win) = app.get_webview_window(OVERLAY_LABEL) else {
        return Ok(());
    };
    let Ok(hwnd) = win.hwnd() else {
        return Ok(());
    };
    let scale = win.scale_factor().unwrap_or(1.0).max(1.0);
    let new_w = (logical_width * scale).round().max(120.0) as i32;
    let new_h = (logical_height * scale).round().max(40.0) as i32;

    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let ok = unsafe { GetWindowRect(hwnd.0, &mut rect) };
    if ok == 0 {
        return Ok(());
    }

    let cur_x = rect.left;
    let cur_w = rect.right - rect.left;
    let cur_h = rect.bottom - rect.top;
    let cur_bottom = rect.bottom;

    // 约束在当前显示器顶部安全区内，避免长字幕向上扩高越出屏幕顶端
    let mut min_top = 8;
    let cx = cur_x + cur_w / 2;
    let cy = rect.top + cur_h / 2;
    if let Ok(monitors) = app.available_monitors() {
        if let Some(mon) = monitors.into_iter().find(|m| {
            let p = m.position();
            let s = m.size();
            cx >= p.x && cx < p.x + s.width as i32 && cy >= p.y && cy < p.y + s.height as i32
        }) {
            min_top = mon.position().y + (12.0 * scale).round() as i32;
        }
    }

    let new_y = (cur_bottom - new_h).max(min_top);
    if cur_w == new_w && cur_h == new_h && rect.top == new_y {
        return Ok(());
    }

    unsafe {
        let _ = SetWindowPos(
            hwnd.0,
            std::ptr::null_mut(),
            cur_x,
            new_y,
            new_w,
            new_h,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn resize_overlay_window_anchored_bottom(
    app: &AppHandle,
    logical_width: f64,
    logical_height: f64,
) -> Result<(), String> {
    if let Some(win) = app.get_webview_window(OVERLAY_LABEL) {
        let _ = win.set_size(Size::Logical(tauri::LogicalSize::new(
            logical_width,
            logical_height,
        )));
    }
    Ok(())
}

/// 为指定显示器创建全屏选区窗口：
/// 1) 创建期间由 `MainThreadPumpKicker` 定时投递 `WM_NULL` 唤醒 `wry/webview2-com` 的 `GetMessageA`，
///    彻底消除按 Alt+A 后卡死或必须点击鼠标左键才唤醒的问题；
/// 2) 先在隐藏态禁用 DWM 缩放动画并锁死物理像素位置/尺寸；
/// 3) 光标屏用安全 Win32 聚焦（不注入假 Alt 键），非光标屏用 `SW_SHOWNOACTIVATE` 不抢焦点。
pub fn open_selector_window(
    app: &AppHandle,
    session_id: u64,
    meta: &CapturedScreenMeta,
    mode: &str,
    trigger_ms: u64,
) -> Result<(), String> {
    let label = selector_label(session_id, meta.monitor_idx);
    let active_flag = if meta.is_cursor_monitor { 1 } else { 0 };
    // 取色器与截图共用同一套全屏冻结抓屏管线，仅页面不同（取色页只取像素、不画标注）
    let page = if mode == "picker" { "picker.html" } else { "selector.html" };
    let url = format!(
        "{page}?sid={session_id}&mid={}&active={active_flag}&mode={mode}&t={trigger_ms}",
        meta.monitor_idx
    );

    let _kicker = MainThreadPumpKicker::start();
    let win = WebviewWindowBuilder::new(app, &label, WebviewUrl::App(url.into()))
        .title(if mode == "picker" { "LiteKit 取色" } else { "LiteKit 截图" })
        .visible(false)
        .decorations(false)
        .shadow(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focused(meta.is_cursor_monitor)
        .build()
        .map_err(|e| format!("创建显示器 #{} 选区窗口失败: {e}", meta.monitor_idx))?;
    drop(_kicker);

    disable_dwm_transitions(&win);
    disable_alt_menu_loop(app, &win);

    // Per-Monitor-DPI-V2 标准序列：先移动到目标屏同步 DPI，再精确锁定物理像素宽高
    let pos = Position::Physical(PhysicalPosition::new(meta.monitor_x, meta.monitor_y));
    let size = Size::Physical(PhysicalSize::new(meta.width, meta.height));
    let _ = win.set_position(pos);
    let _ = win.set_size(size);
    let _ = win.set_position(pos);
    let _ = win.set_size(size);

    if meta.is_cursor_monitor {
        focus_window_safely(&win);
    } else {
        show_window_no_activate(&win);
    }

    Ok(())
}

pub fn has_open_selector_windows(app: &AppHandle) -> bool {
    app.webview_windows()
        .keys()
        .any(|k| k.starts_with(SELECTOR_PREFIX))
}

/// 统一关闭并销毁所有显示器上的选区窗口，彻底释放 WebView 内存。
pub fn close_all_selector_windows(app: &AppHandle) {
    let labels: Vec<String> = app
        .webview_windows()
        .keys()
        .filter(|k| k.starts_with(SELECTOR_PREFIX))
        .cloned()
        .collect();
    for label in labels {
        if let Some(win) = app.get_webview_window(&label) {
            let _ = win.hide();
            let _ = win.close();
        }
    }
}

/// 在用户截图选区的原物理屏幕坐标创建一个极简置顶桌面贴图（Pin）浮窗（禁用 DWM 弹跳动画）。
pub fn open_pin_window_physical(
    app: &AppHandle,
    pin_id: &str,
    phys_x: i32,
    phys_y: i32,
    phys_w: u32,
    phys_h: u32,
) -> Result<(), String> {
    let label = format!("pin-{pin_id}");
    let url = format!("pin.html?id={pin_id}");
    let w = phys_w.clamp(80, 3840);
    let h = phys_h.clamp(60, 2160);

    let _kicker = MainThreadPumpKicker::start();
    let win = WebviewWindowBuilder::new(app, label, WebviewUrl::App(url.into()))
        .title("LiteKit 贴图")
        .visible(false)
        .min_inner_size(64.0, 48.0)
        .decorations(false)
        .shadow(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(true)
        .focused(true)
        .build()
        .map_err(|e| format!("创建桌面贴图窗口失败: {e}"))?;
    drop(_kicker);

    disable_dwm_transitions(&win);
    let pos = Position::Physical(PhysicalPosition::new(phys_x, phys_y));
    let size = Size::Physical(PhysicalSize::new(w, h));
    let _ = win.set_position(pos);
    let _ = win.set_size(size);
    let _ = win.set_position(pos);
    let _ = win.set_size(size);
    focus_window_safely(&win);
    Ok(())
}

pub fn close_pin_window_by_label(app: &AppHandle, label: &str) {
    if let Some(win) = app.get_webview_window(label) {
        let _ = win.close();
    }
}

/// 在用户 OCR 选区附近打开或复定位极简结果浮窗（支持拖拽、缩放、一键复制，关闭即销毁零驻留内存）。
pub fn open_ocr_result_window(
    app: &AppHandle,
    anchor_x: i32,
    anchor_y: i32,
    anchor_w: u32,
    anchor_h: u32,
) -> Result<(), String> {
    let win_w: u32 = 460;
    let win_h: u32 = 296;

    // 优先贴在选区下方，避免遮挡原文；若底部越界则自动翻到选区上方或偏内侧
    let mut target_x = anchor_x;
    let mut target_y = anchor_y + anchor_h as i32 + 12;

    if let Ok(monitors) = app.available_monitors() {
        let cx = anchor_x + (anchor_w as i32) / 2;
        let cy = anchor_y + (anchor_h as i32) / 2;
        if let Some(mon) = monitors.into_iter().find(|m| {
            let p = m.position();
            let s = m.size();
            cx >= p.x && cx < p.x + s.width as i32 && cy >= p.y && cy < p.y + s.height as i32
        }) {
            let scale = mon.scale_factor().max(1.0);
            let phys_w = (win_w as f64 * scale).round() as i32;
            let phys_h = (win_h as f64 * scale).round() as i32;
            let mp = mon.position();
            let ms = mon.size();
            let max_x = mp.x + ms.width as i32 - phys_w - 16;
            let max_y = mp.y + ms.height as i32 - phys_h - 16;
            target_x = target_x.clamp(mp.x + 16, max_x.max(mp.x + 16));
            if target_y > max_y {
                let above_y = anchor_y - phys_h - 12;
                target_y = if above_y >= mp.y + 16 {
                    above_y
                } else {
                    max_y.max(mp.y + 16)
                };
            }
        }
    }

    if let Some(win) = app.get_webview_window(OCR_RESULT_LABEL) {
        let _ = win.set_position(Position::Physical(PhysicalPosition::new(target_x, target_y)));
        focus_window_safely(&win);
        return Ok(());
    }

    let is_light = app
        .state::<crate::AppState>()
        .is_light_theme
        .load(Ordering::Acquire);
    let ocr_url = format!(
        "ocr-result.html?theme={}",
        if is_light { "light" } else { "dark" }
    );
    let _kicker = MainThreadPumpKicker::start();
    let win = WebviewWindowBuilder::new(
        app,
        OCR_RESULT_LABEL,
        WebviewUrl::App(ocr_url.into()),
    )
    .title("LiteKit OCR")
    .visible(false)
    .inner_size(win_w as f64, win_h as f64)
    .min_inner_size(340.0, 200.0)
    .decorations(false)
    .shadow(false)
    .transparent(true)
    .always_on_top(true)
    .skip_taskbar(true)
    .resizable(true)
    .focused(true)
    .build()
    .map_err(|e| format!("创建 OCR 结果浮窗失败: {e}"))?;
    drop(_kicker);

    disable_dwm_transitions(&win);
    disable_alt_menu_loop(app, &win);
    let _ = win.set_position(Position::Physical(PhysicalPosition::new(target_x, target_y)));
    focus_window_safely(&win);
    Ok(())
}

pub fn close_ocr_result_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window(OCR_RESULT_LABEL) {
        hide_window_safely(&win);
    }
}

/// 创建（或复定位）悬浮词典浮窗，但不显示/不抢焦点；供热键划词路径与建窗并行执行。
pub fn create_dict_window(
    app: &AppHandle,
    near_cursor: bool,
    initial_theme: &str,
) -> Result<WebviewWindow, String> {
    let win_w: f64 = 420.0;
    let win_h: f64 = 380.0;

    let cursor = if near_cursor { get_cursor_pos() } else { None };
    let monitors = app.available_monitors().unwrap_or_default();

    let target_pos: Option<(i32, i32)> = if let Some((cx, cy)) = cursor {
        monitors
            .into_iter()
            .find(|m| {
                let p = m.position();
                let s = m.size();
                cx >= p.x && cx < p.x + s.width as i32 && cy >= p.y && cy < p.y + s.height as i32
            })
            .map(|mon| {
                let scale = mon.scale_factor().max(1.0);
                let phys_w = (win_w * scale).round() as i32;
                let phys_h = (win_h * scale).round() as i32;
                let mp = mon.position();
                let ms = mon.size();
                let max_x = (mp.x + ms.width as i32 - phys_w - 16).max(mp.x + 16);
                let max_y = (mp.y + ms.height as i32 - phys_h - 16).max(mp.y + 16);
                let x = (cx + 14).clamp(mp.x + 16, max_x);
                let mut y = cy + 18;
                if y > max_y {
                    let above = cy - phys_h - 14;
                    y = if above >= mp.y + 16 { above } else { max_y };
                }
                (x, y)
            })
    } else {
        app.primary_monitor().ok().flatten().map(|mon| {
            let scale = mon.scale_factor().max(1.0);
            let phys_w = (win_w * scale).round() as i32;
            let phys_h = (win_h * scale).round() as i32;
            let mp = mon.position();
            let ms = mon.size();
            let x = mp.x + ((ms.width as i32 - phys_w) / 2).max(16);
            let y = mp.y + ((ms.height as i32 - phys_h) / 3).max(24);
            (x, y)
        })
    };

    if let Some(win) = app.get_webview_window(DICT_LABEL) {
        if let Some((tx, ty)) = target_pos {
            let _ = win.set_position(Position::Physical(PhysicalPosition::new(tx, ty)));
        }
        return Ok(win);
    }

    let url = format!("dict.html?theme={initial_theme}");
    let _kicker = MainThreadPumpKicker::start();
    let win = WebviewWindowBuilder::new(app, DICT_LABEL, WebviewUrl::App(url.into()))
        .title("LiteKit 轻量词典")
        .visible(false)
        .inner_size(win_w, win_h)
        .min_inner_size(340.0, 260.0)
        .decorations(false)
        .shadow(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(true)
        .focused(false)
        .build()
        .map_err(|e| format!("创建词典浮窗失败: {e}"))?;
    drop(_kicker);

    disable_dwm_transitions(&win);
    disable_alt_menu_loop(app, &win);
    if let Some((tx, ty)) = target_pos {
        let _ = win.set_position(Position::Physical(PhysicalPosition::new(tx, ty)));
    }
    Ok(win)
}

/// 显示词典浮窗并获取焦点（必须在主线程调用）。
pub fn present_dict_window(win: &WebviewWindow) {
    focus_window_safely(win);
}

/// 当前焦点是否仍在 LiteKit 自己的任意窗口上（便签、主界面、迷你栏等）。
#[tauri::command]
pub fn litekit_window_focused(app: AppHandle) -> bool {
    app.webview_windows()
        .values()
        .any(|win| win.is_focused().unwrap_or(false))
}

pub fn close_dict_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window(DICT_LABEL) {
        hide_window_safely(&win);
    }
}

/// 打开极简悬浮录屏控制胶囊条（启用 `content_protected(true)` -> Win32 `WDA_EXCLUDEFROMCAPTURE`，
/// 即使全屏录屏或拖动到录屏区上方也不会被录进 MP4 / GIF 画面中）。
pub fn open_recorder_bar_window(
    app: &AppHandle,
    anchor_x: i32,
    anchor_y: i32,
    anchor_w: u32,
    anchor_h: u32,
) -> Result<(), String> {
    let win_w: u32 = 310;
    let win_h: u32 = 52;

    let mut target_x = anchor_x + (anchor_w as i32 - win_w as i32) / 2;
    let mut target_y = anchor_y + anchor_h as i32 + 12;

    if let Ok(monitors) = app.available_monitors() {
        let cx = anchor_x + (anchor_w as i32) / 2;
        let cy = anchor_y + (anchor_h as i32) / 2;
        if let Some(mon) = monitors.into_iter().find(|m| {
            let p = m.position();
            let s = m.size();
            cx >= p.x && cx < p.x + s.width as i32 && cy >= p.y && cy < p.y + s.height as i32
        }) {
            let scale = mon.scale_factor().max(1.0);
            let phys_w = (win_w as f64 * scale).round() as i32;
            let phys_h = (win_h as f64 * scale).round() as i32;
            let mp = mon.position();
            let ms = mon.size();
            target_x = (anchor_x + (anchor_w as i32 - phys_w) / 2)
                .clamp(mp.x + 16, (mp.x + ms.width as i32 - phys_w - 16).max(mp.x + 16));
            let max_y = mp.y + ms.height as i32 - phys_h - 16;
            if target_y > max_y {
                let above_y = anchor_y - phys_h - 12;
                target_y = if above_y >= mp.y + 16 {
                    above_y
                } else {
                    mp.y + 20
                };
            }
        }
    }

    if let Some(win) = app.get_webview_window(RECORDER_BAR_LABEL) {
        let _ = win.set_position(Position::Physical(PhysicalPosition::new(target_x, target_y)));
        show_window_no_activate(&win);
        return Ok(());
    }

    let is_light = app
        .state::<crate::AppState>()
        .is_light_theme
        .load(Ordering::Acquire);
    let rec_url = format!(
        "recorder.html?theme={}",
        if is_light { "light" } else { "dark" }
    );
    let _kicker = MainThreadPumpKicker::start();
    let win = WebviewWindowBuilder::new(
        app,
        RECORDER_BAR_LABEL,
        WebviewUrl::App(rec_url.into()),
    )
    .title("LiteKit 录屏")
    .visible(false)
    .inner_size(win_w as f64, win_h as f64)
    .decorations(false)
    .shadow(false)
    .transparent(true)
    .always_on_top(true)
    .skip_taskbar(true)
    .resizable(false)
    .focused(false)
    .content_protected(true)
    .build()
    .map_err(|e| format!("创建录屏控制条失败: {e}"))?;
    drop(_kicker);

    disable_dwm_transitions(&win);
    disable_alt_menu_loop(app, &win);
    let _ = win.set_position(Position::Physical(PhysicalPosition::new(target_x, target_y)));
    show_window_no_activate(&win);
    Ok(())
}

pub fn close_recorder_bar_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window(RECORDER_BAR_LABEL) {
        let _ = win.close();
    }
}

/// 当主窗口最小化/隐藏时，锚定在当前可见的 LiteKit 悬浮窗（迷你栏 / 字幕条）或鼠标光标旁弹出轻量提示胶囊（允许正常截图）。
fn open_or_update_toast_window(app: &AppHandle, payload: &ToastPayload) -> Result<(), String> {
    let win_w: f64 = 460.0;
    let win_h: f64 = 64.0;

    // 1. 优先锚定在已打开且未收边隐藏的迷你栏（dock）或悬浮字幕条（overlay）所在区域附近，绝不脱离软件乱飞到屏幕最上方
    let anchor_rect: Option<(i32, i32, u32, u32, f64, bool)> = app
        .get_webview_window(DOCK_LABEL)
        .filter(|w| w.is_visible().unwrap_or(false) && !is_dock_hidden())
        .and_then(|w| {
            Some((
                w.outer_position().ok()?.x,
                w.outer_position().ok()?.y,
                w.outer_size().ok()?.width,
                w.outer_size().ok()?.height,
                w.scale_factor().unwrap_or(1.0).max(1.0),
                true, // 迷你栏优先贴在下方
            ))
        })
        .or_else(|| {
            app.get_webview_window(OVERLAY_LABEL)
                .filter(|w| w.is_visible().unwrap_or(false))
                .and_then(|w| {
                    Some((
                        w.outer_position().ok()?.x,
                        w.outer_position().ok()?.y,
                        w.outer_size().ok()?.width,
                        w.outer_size().ok()?.height,
                        w.scale_factor().unwrap_or(1.0).max(1.0),
                        false, // 字幕条优先贴在上方
                    ))
                })
        });

    let cursor = get_cursor_pos();
    let monitors = app.available_monitors().unwrap_or_default();

    let target_pos = if let Some((ax, ay, aw, ah, scale, prefer_below)) = anchor_rect {
        let phys_w = (win_w * scale).round() as i32;
        let phys_h = (win_h * scale).round() as i32;
        let cx = ax + (aw as i32) / 2;
        let cy = ay + (ah as i32) / 2;
        let mut x = ax + (aw as i32 - phys_w) / 2;
        let mut y = if prefer_below {
            ay + ah as i32 + (8.0 * scale).round() as i32
        } else {
            ay - phys_h - (8.0 * scale).round() as i32
        };

        if let Some(mon) = monitors.iter().find(|m| {
            let p = m.position();
            let s = m.size();
            cx >= p.x && cx < p.x + s.width as i32 && cy >= p.y && cy < p.y + s.height as i32
        }) {
            let mp = mon.position();
            let ms = mon.size();
            x = x.clamp(mp.x + 12, (mp.x + ms.width as i32 - phys_w - 12).max(mp.x + 12));
            y = y.clamp(mp.y + 12, (mp.y + ms.height as i32 - phys_h - 12).max(mp.y + 12));
        }
        Some(PhysicalPosition::new(x, y))
    } else {
        // 无任何可见软件窗口时（例如最小化到托盘后使用快捷键完成截图复制），紧贴当前鼠标光标旁提示
        let target_mon = cursor
            .and_then(|(cx, cy)| {
                monitors
                    .iter()
                    .find(|m| {
                        let p = m.position();
                        let s = m.size();
                        cx >= p.x
                            && cx < p.x + s.width as i32
                            && cy >= p.y
                            && cy < p.y + s.height as i32
                    })
                    .cloned()
            })
            .or_else(|| app.primary_monitor().ok().flatten())
            .or_else(|| monitors.into_iter().next());

        target_mon.map(|mon| {
            let scale = mon.scale_factor().max(1.0);
            let phys_w = (win_w * scale).round() as i32;
            let phys_h = (win_h * scale).round() as i32;
            let mp = mon.position();
            let ms = mon.size();
            let (raw_x, raw_y) = if let Some((cx, cy)) = cursor {
                (cx - phys_w / 2, cy + (20.0 * scale).round() as i32)
            } else {
                (
                    mp.x + (ms.width as i32 - phys_w) / 2,
                    mp.y + ms.height as i32 - phys_h - (64.0 * scale).round() as i32,
                )
            };
            let x = raw_x.clamp(mp.x + 12, (mp.x + ms.width as i32 - phys_w - 12).max(mp.x + 12));
            let y = raw_y.clamp(mp.y + 12, (mp.y + ms.height as i32 - phys_h - 12).max(mp.y + 12));
            PhysicalPosition::new(x, y)
        })
    };

    if let Some(win) = app.get_webview_window(TOAST_LABEL) {
        if let Some(pos) = target_pos {
            let _ = win.set_position(Position::Physical(pos));
        }
        let _ = win.set_ignore_cursor_events(true);
        show_window_no_activate(&win);
        let _ = app.emit("toast:show", payload);
        return Ok(());
    }

    let is_light = app
        .state::<crate::AppState>()
        .is_light_theme
        .load(Ordering::Acquire);
    let toast_url = format!(
        "toast.html?theme={}",
        if is_light { "light" } else { "dark" }
    );
    let _kicker = MainThreadPumpKicker::start();
    let win = WebviewWindowBuilder::new(app, TOAST_LABEL, WebviewUrl::App(toast_url.into()))
        .title("LiteKit 提示")
        .visible(false)
        .inner_size(win_w, win_h)
        .decorations(false)
        .shadow(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focused(false)
        .build()
        .map_err(|e| format!("创建提示浮窗失败: {e}"))?;
    drop(_kicker);

    disable_dwm_transitions(&win);
    let _ = win.set_ignore_cursor_events(true);
    if let Some(pos) = target_pos {
        let _ = win.set_position(Position::Physical(pos));
    }
    show_window_no_activate(&win);
    let _ = app.emit("toast:show", payload);
    Ok(())
}

pub fn close_toast_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window(TOAST_LABEL) {
        hide_window_safely(&win);
    }
}

/// 弹出轻量自动消失提示：
/// - 若 LiteKit 主界面处于可见未最小化状态，直接在主界面内部区域展示内嵌提示条（跟随窗口、可正常截图）；
/// - 仅在主界面已最小化或收起至托盘/迷你栏时，才在迷你栏或光标旁弹出轻量浮窗。
pub fn show_toast_popup(
    app: &AppHandle,
    kind: &str,
    message: impl Into<String>,
    duration_ms: u64,
) {
    let msg = message.into();
    if msg.trim().is_empty() {
        return;
    }
    let state = app.state::<crate::AppState>();
    let id = state.toast_epoch.fetch_add(1, Ordering::SeqCst) + 1;
    let payload = ToastPayload {
        id,
        kind: kind.to_string(),
        message: msg,
        duration_ms,
    };
    if let Ok(mut guard) = state.latest_toast.lock() {
        *guard = Some(payload.clone());
    }

    let settings_visible = app
        .get_webview_window(SETTINGS_LABEL)
        .map(|w| w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false))
        .unwrap_or(false);

    if settings_visible {
        let _ = app.emit("toast:in-app", &payload);
        let app_clean = app.clone();
        let _ = app.run_on_main_thread(move || {
            close_toast_window(&app_clean);
        });
        return;
    }

    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let app_main = app_handle.clone();
        let payload_main = payload.clone();
        let _ = app_handle.run_on_main_thread(move || {
            let _ = open_or_update_toast_window(&app_main, &payload_main);
        });

        tokio::time::sleep(Duration::from_millis(duration_ms.saturating_add(280))).await;

        let cur_epoch = app_handle
            .state::<crate::AppState>()
            .toast_epoch
            .load(Ordering::SeqCst);
        if cur_epoch == id {
            let app_close = app_handle.clone();
            let _ = app_handle.run_on_main_thread(move || {
                close_toast_window(&app_close);
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_placement_keeps_secondary_monitor_work_area_and_dpi() {
        let area = NoteBounds { x: -1600, y: -120, width: 1600, height: 920 };
        let fresh = place_note(area, 1.25, None, Some((-5, 798)), false);
        // 420×380 逻辑尺寸在 125% 缩放下是 525×475 物理像素。
        assert_eq!((fresh.width, fresh.height), (525, 475));
        assert_eq!((fresh.x, fresh.y), (-545, 308));
        assert!(fresh.x >= area.x);
        assert!(fresh.x + fresh.width as i32 <= area.x + area.width as i32);
        assert!(fresh.y >= area.y);
        assert!(fresh.y + fresh.height as i32 <= area.y + area.height as i32);

        let saved = NoteBounds { x: -15, y: 790, width: 430, height: 270 };
        let restored = place_note(area, 1.0, Some(saved), None, false);
        assert_eq!((restored.x, restored.y), (-430, 530));
        assert_eq!((restored.width, restored.height), (430, 270));

        // 历史便签首次打开时沿用保存的位置，但尺寸统一重置为 420×380。
        let reset = place_note(area, 1.0, Some(saved), None, true);
        assert_eq!((reset.x, reset.y), (-420, 420));
        assert_eq!((reset.width, reset.height), (420, 380));
    }

    #[test]
    fn validates_window_visibility_across_monitors_and_disconnected_displays() {
        let single = vec![MonitorBounds {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        }];
        // 正常落在主屏内
        assert!(is_rect_visible_on_monitors(200, 150, 840, 540, &single));
        // 之前在右侧外接屏（拔掉后应判定不可见）
        assert!(!is_rect_visible_on_monitors(2100, 150, 840, 540, &single));
        // 之前在上方/左侧负坐标副屏（拔掉后应判定不可见）
        assert!(!is_rect_visible_on_monitors(-1200, 100, 840, 540, &single));
        // 仍连接负坐标左侧副屏时应判定可见
        let dual = vec![
            MonitorBounds {
                x: -1920,
                y: 0,
                width: 1920,
                height: 1080,
            },
            MonitorBounds {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
        ];
        assert!(is_rect_visible_on_monitors(-1200, 100, 840, 540, &dual));
    }
}
