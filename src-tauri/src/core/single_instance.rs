use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::OnceLock;

use tauri::AppHandle;

use crate::core::window::ensure_settings_window;

/// 进程级单实例互斥锁守卫（必须在整个进程存活期间保持不释放）。
pub struct SingleInstanceGuard {
    #[cfg(windows)]
    handle: isize,
}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if self.handle != 0 {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(
                    self.handle as *mut core::ffi::c_void,
                );
            }
        }
    }
}

pub enum SingleInstanceOutcome {
    /// 当前进程成功取得单实例锁，可以继续启动。
    Primary(SingleInstanceGuard),
    /// 已有实例正在运行（已完成前景唤起通知或静默跳过），当前进程应立即退出。
    AlreadyRunning,
}

#[cfg(windows)]
const MUTEX_NAME: &str = if cfg!(debug_assertions) {
    "Local\\LiteKit_SingleInstance_com.litekit.toolbox_debug"
} else {
    "Local\\LiteKit_SingleInstance_com.litekit.toolbox"
};

#[cfg(windows)]
const IPC_CLASS_NAME: &str = if cfg!(debug_assertions) {
    "LiteKit_SingleInstance_IPC_Class_Debug"
} else {
    "LiteKit_SingleInstance_IPC_Class"
};

#[cfg(windows)]
const IPC_WINDOW_TITLE: &str = "LiteKitSingleInstanceIPC";

#[cfg(windows)]
const WM_LITEKIT_ACTIVATE: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_APP + 0x101;

#[cfg(windows)]
static IPC_HWND: AtomicIsize = AtomicIsize::new(0);

#[cfg(windows)]
static ACTIVATE_APP: OnceLock<AppHandle> = OnceLock::new();

#[cfg(windows)]
fn to_wide(s: &str) -> Vec<u16> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// 在 Tauri / WebView2 初始化之前抢占单实例互斥锁。
/// - 若为首个实例，返回 `SingleInstanceOutcome::Primary(guard)`；
/// - 若已有实例运行：
///   - 携带 `--autostart` 时静默退出，避免打扰；
///   - 否则授权已有实例获取前台焦点（`AllowSetForegroundWindow`），发送唤起消息并立即返回 `AlreadyRunning`。
#[cfg(windows)]
pub fn acquire_single_instance(silent_autostart: bool) -> SingleInstanceOutcome {
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ALREADY_EXISTS,
    };
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, PostMessageW,
    };

    let mutex_w = to_wide(MUTEX_NAME);
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, mutex_w.as_ptr());
        if handle.is_null() {
            // 极端情况下互斥量创建失败，不阻塞启动
            return SingleInstanceOutcome::Primary(SingleInstanceGuard { handle: 0 });
        }

        if GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(handle);

            if !silent_autostart {
                let class_w = to_wide(IPC_CLASS_NAME);
                let title_w = to_wide(IPC_WINDOW_TITLE);

                // 若主实例正在初始化中，短暂轮询等待其消息窗创建就绪（最多约 900ms）
                for _ in 0..15 {
                    let hwnd = FindWindowW(class_w.as_ptr(), title_w.as_ptr());
                    if !hwnd.is_null() {
                        let mut primary_pid: u32 = 0;
                        GetWindowThreadProcessId(hwnd, &mut primary_pid);
                        if primary_pid != 0 {
                            let _ = AllowSetForegroundWindow(primary_pid);
                        }
                        let _ = PostMessageW(hwnd, WM_LITEKIT_ACTIVATE, 0, 0);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(60));
                }
            }

            return SingleInstanceOutcome::AlreadyRunning;
        }

        SingleInstanceOutcome::Primary(SingleInstanceGuard {
            handle: handle as isize,
        })
    }
}

#[cfg(not(windows))]
pub fn acquire_single_instance(_silent_autostart: bool) -> SingleInstanceOutcome {
    SingleInstanceOutcome::Primary(SingleInstanceGuard {})
}

/// 在主实例启动后创建轻量 Win32 隐藏消息窗（`HWND_MESSAGE`），接收二次启动发来的唤起消息。
#[cfg(windows)]
pub fn start_activation_listener(app: AppHandle) {
    let _ = ACTIVATE_APP.set(app);

    std::thread::Builder::new()
        .name("litekit-single-instance".into())
        .spawn(|| {
            use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
            use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
                PostQuitMessage, RegisterClassW, HWND_MESSAGE, MSG, WM_CLOSE, WM_DESTROY,
                WNDCLASSW,
            };

            unsafe extern "system" fn wnd_proc(
                hwnd: HWND,
                msg: u32,
                wparam: WPARAM,
                lparam: LPARAM,
            ) -> LRESULT {
                match msg {
                    WM_LITEKIT_ACTIVATE => {
                        if let Some(app) = ACTIVATE_APP.get() {
                            let app_main = app.clone();
                            let _ = app.run_on_main_thread(move || {
                                let _ = ensure_settings_window(&app_main);
                            });
                        }
                        0
                    }
                    WM_CLOSE => {
                        let _ = DestroyWindow(hwnd);
                        0
                    }
                    WM_DESTROY => {
                        IPC_HWND.store(0, Ordering::SeqCst);
                        PostQuitMessage(0);
                        0
                    }
                    _ => DefWindowProcW(hwnd, msg, wparam, lparam),
                }
            }

            unsafe {
                let hinstance = GetModuleHandleW(std::ptr::null());
                let class_w = to_wide(IPC_CLASS_NAME);
                let title_w = to_wide(IPC_WINDOW_TITLE);

                let wc = WNDCLASSW {
                    lpfnWndProc: Some(wnd_proc),
                    hInstance: hinstance,
                    lpszClassName: class_w.as_ptr(),
                    ..std::mem::zeroed()
                };
                let _ = RegisterClassW(&wc);

                let hwnd = CreateWindowExW(
                    0,
                    class_w.as_ptr(),
                    title_w.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    std::ptr::null_mut(),
                    hinstance,
                    std::ptr::null(),
                );
                if hwnd.is_null() {
                    return;
                }
                IPC_HWND.store(hwnd as isize, Ordering::SeqCst);

                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    DispatchMessageW(&msg);
                }
            }
        })
        .ok();
}

#[cfg(not(windows))]
pub fn start_activation_listener(_app: AppHandle) {}

/// 优雅退出时关闭隐藏 IPC 窗口并结束监听线程。
#[cfg(windows)]
pub fn stop_activation_listener() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
    let raw = IPC_HWND.swap(0, Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(raw as *mut core::ffi::c_void, WM_CLOSE, 0, 0);
        }
    }
}

#[cfg(not(windows))]
pub fn stop_activation_listener() {}
