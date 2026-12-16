use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use arboard::{Clipboard, ImageData};
use chrono::Local;
use serde::{Deserialize, Serialize};
use tracing::info;
use xcap::Monitor;

use crate::core::local::manager::preferred_data_root;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectedWindowRect {
    /// 相对当前显示器左上角的物理像素坐标
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapturedScreenMeta {
    pub monitor_idx: usize,
    pub width: u32,
    pub height: u32,
    pub monitor_x: i32,
    pub monitor_y: i32,
    pub scale_factor: f32,
    pub is_cursor_monitor: bool,
    pub initial_cursor_x: Option<i32>,
    pub initial_cursor_y: Option<i32>,
    pub windows: Vec<DetectedWindowRect>,
}

pub struct CapturedScreen {
    pub meta: CapturedScreenMeta,
    pub rgba_bytes: Vec<u8>,
}

impl CapturedScreen {
    /// 从冻结画面读取物理像素。取整越过右边或下边时保留透明边缘，与画布裁切一致。
    pub fn crop_rgba(
        &self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Result<Cow<'_, [u8]>, String> {
        let frame_width = self.meta.width as usize;
        let frame_height = self.meta.height as usize;
        let (x, y, width, height) = (x as usize, y as usize, width as usize, height as usize);
        if x >= frame_width
            || y >= frame_height
            || width == 0
            || height == 0
            || width > frame_width
            || height > frame_height
        {
            return Err("截图选区超出冻结画面的范围".into());
        }

        let stride = frame_width * 4;
        if frame_height.checked_mul(stride) != Some(self.rgba_bytes.len()) {
            return Err("冻结画面的像素数据不完整".into());
        }
        let valid_rows = height.min(frame_height - y);
        if x == 0 && width == frame_width && valid_rows == height {
            return Ok(Cow::Borrowed(
                &self.rgba_bytes[y * stride..(y + height) * stride],
            ));
        }

        let row_bytes = width * 4;
        let valid_bytes = width.min(frame_width - x) * 4;
        let mut cropped = vec![0; row_bytes * height];
        for (row, dst) in cropped
            .chunks_exact_mut(row_bytes)
            .take(valid_rows)
            .enumerate()
        {
            let start = (y + row) * stride + x * 4;
            dst[..valid_bytes].copy_from_slice(&self.rgba_bytes[start..start + valid_bytes]);
        }
        Ok(Cow::Owned(cropped))
    }
}

#[cfg(windows)]
pub fn get_cursor_pos() -> Option<(i32, i32)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

    let mut pt = POINT { x: 0, y: 0 };
    let ok = unsafe { GetCursorPos(&mut pt) };
    if ok != 0 {
        Some((pt.x, pt.y))
    } else {
        None
    }
}

#[cfg(not(windows))]
pub fn get_cursor_pos() -> Option<(i32, i32)> {
    None
}

/// 按 Z 轴顺序（从最前到最后）枚举当前屏幕上所有真实可见的软件顶层窗口物理边界。
/// 使用 `DWMWA_EXTENDED_FRAME_BOUNDS` 剔除 Windows 10/11 不可见阴影边框，并过滤 DWM 隐匿（Cloaked）窗口与桌面宿主窗口。
#[cfg(windows)]
fn enumerate_visible_window_rects() -> Vec<(i32, i32, i32, i32)> {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Dwm::{
        DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetLayeredWindowAttributes, GetWindowLongW, GetWindowRect,
        GetWindowTextLengthW, IsIconic, IsWindowVisible, GWL_EXSTYLE, LWA_ALPHA, WS_EX_LAYERED,
        WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
    };

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let out = &mut *(lparam as *mut Vec<(i32, i32, i32, i32)>);

        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return 1;
        }

        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex_style & WS_EX_TOOLWINDOW) != 0 || (ex_style & WS_EX_TRANSPARENT) != 0 {
            return 1;
        }

        // 跳过全透明的隐形分层窗口
        if (ex_style & WS_EX_LAYERED) != 0 {
            let mut alpha: u8 = 255;
            let mut flags: u32 = 0;
            if GetLayeredWindowAttributes(hwnd, std::ptr::null_mut(), &mut alpha, &mut flags) != 0
                && (flags & LWA_ALPHA) != 0
                && alpha == 0
            {
                return 1;
            }
        }

        // 跳过 Windows 10/11 DWM Cloaked 窗口（其他虚拟桌面、挂起的 UWP 窗口等）
        let mut cloaked: u32 = 0;
        let hr_cloak = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            &mut cloaked as *mut u32 as *mut _,
            std::mem::size_of::<u32>() as u32,
        );
        if hr_cloak == 0 && cloaked != 0 {
            return 1;
        }

        // 过滤桌面宿主与系统壳层透明宿主窗口
        let mut class_buf = [0u16; 128];
        let class_len = GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32);
        if class_len > 0 {
            let class_name = String::from_utf16_lossy(&class_buf[..class_len as usize]);
            if matches!(
                class_name.as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "DummyDWMListenerWindow"
                    | "EdgeUiInputTopWndClass"
                    | "ForegroundStaging"
                    | "NativeHWNDHost"
                    | "MSCTFIME UI"
                    | "IME"
                    | "tooltips_class32"
            ) {
                return 1;
            }
            if class_name == "Windows.UI.Core.CoreWindow" && GetWindowTextLengthW(hwnd) == 0 {
                return 1;
            }
        }

        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let hr_rect = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            &mut rect as *mut RECT as *mut _,
            std::mem::size_of::<RECT>() as u32,
        );
        if hr_rect != 0 && GetWindowRect(hwnd, &mut rect) == 0 {
            return 1;
        }

        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        if w >= 32 && h >= 32 {
            out.push((rect.left, rect.top, rect.right, rect.bottom));
        }

        1
    }

    let mut rects: Vec<(i32, i32, i32, i32)> = Vec::with_capacity(64);
    unsafe {
        let _ = EnumWindows(Some(enum_proc), &mut rects as *mut _ as LPARAM);
    }
    rects
}

#[cfg(not(windows))]
fn enumerate_visible_window_rects() -> Vec<(i32, i32, i32, i32)> {
    Vec::new()
}

/// 单块显示器的几何信息。`xcap::Monitor` 句柄不跨线程，抓图线程内用中心点重新获取。
struct MonitorInfo {
    idx: usize,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    scale_factor: f32,
    is_primary: bool,
}

fn capture_monitor_screen(
    monitor_info: &MonitorInfo,
    global_windows: &[(i32, i32, i32, i32)],
    cursor_pos: Option<(i32, i32)>,
) -> Result<CapturedScreen, String> {
    let capture_started = Instant::now();
    let center_x = monitor_info.x + monitor_info.width as i32 / 2;
    let center_y = monitor_info.y + monitor_info.height as i32 / 2;
    let monitor = Monitor::from_point(center_x, center_y)
        .map_err(|e| format!("定位显示器 #{} 失败: {e}", monitor_info.idx))?;
    let rgba = monitor
        .capture_image()
        .map_err(|e| format!("捕获显示器 #{} 画面失败: {e}", monitor_info.idx))?;
    let capture_ms = capture_started.elapsed().as_millis();
    let width = rgba.width();
    let height = rgba.height();
    info!(
        "抓屏：显示器 #{} {width}×{height} 像素抓取 {capture_ms}ms",
        monitor_info.idx
    );

    let monitor_x = monitor_info.x;
    let monitor_y = monitor_info.y;
    let mon_right = monitor_x + width as i32;
    let mon_bottom = monitor_y + height as i32;

    let is_cursor_monitor = cursor_pos
        .map(|(cx, cy)| cx >= monitor_x && cx < mon_right && cy >= monitor_y && cy < mon_bottom)
        .unwrap_or(monitor_info.is_primary);

    let (initial_cursor_x, initial_cursor_y) = if is_cursor_monitor {
        cursor_pos
            .map(|(cx, cy)| (Some(cx - monitor_x), Some(cy - monitor_y)))
            .unwrap_or((None, None))
    } else {
        (None, None)
    };

    // 将与当前显示器相交的可见窗口裁剪并转换为本屏局部物理坐标（保留 Z 轴先后顺序）
    let mut local_windows = Vec::new();
    for &(l, t, r, b) in global_windows {
        let il = l.max(monitor_x);
        let it = t.max(monitor_y);
        let ir = r.min(mon_right);
        let ib = b.min(mon_bottom);
        if ir - il >= 32 && ib - it >= 32 {
            local_windows.push(DetectedWindowRect {
                x: il - monitor_x,
                y: it - monitor_y,
                w: (ir - il) as u32,
                h: (ib - it) as u32,
            });
        }
    }
    // 兜底：将当前整个显示器作为最底层候选区域，悬停在桌面/任务栏/空白处时自动高亮并支持单击选中全屏
    if width >= 32 && height >= 32 {
        let already_has_full = local_windows
            .last()
            .is_some_and(|w| w.x == 0 && w.y == 0 && w.w == width && w.h == height);
        if !already_has_full {
            local_windows.push(DetectedWindowRect {
                x: 0,
                y: 0,
                w: width,
                h: height,
            });
        }
    }

    // 直接保留原生 RGBA8 像素帧，省去双屏 20MB+ PNG 编码与前端解码/GPU回读耗时
    Ok(CapturedScreen {
        meta: CapturedScreenMeta {
            monitor_idx: monitor_info.idx,
            width,
            height,
            monitor_x,
            monitor_y,
            scale_factor: monitor_info.scale_factor,
            is_cursor_monitor,
            initial_cursor_x,
            initial_cursor_y,
            windows: local_windows,
        },
        rgba_bytes: rgba.into_raw(),
    })
}

/// 捕获全部已连接显示器的原生分辨率定格帧，并同步快照当前屏幕上的可见软件窗口边界（供截图悬停智能识别）。
///
/// 每块显示器各起一个抓图线程并发执行：抓图是 BitBlt + GetDIBits + 像素转换的纯 CPU/回读工作，
/// 多屏并行后总耗时从「各屏相加」变为「取最慢一屏」。
pub fn capture_all_monitors() -> Result<Vec<CapturedScreen>, String> {
    let started = Instant::now();
    let monitors = Monitor::all().map_err(|e| format!("枚举显示器失败: {e}"))?;
    if monitors.is_empty() {
        return Err("未检测到可用显示器".into());
    }

    let infos: Vec<MonitorInfo> = monitors
        .iter()
        .enumerate()
        .map(|(idx, monitor)| MonitorInfo {
            idx,
            x: monitor.x().unwrap_or(0),
            y: monitor.y().unwrap_or(0),
            width: monitor.width().unwrap_or(0),
            height: monitor.height().unwrap_or(0),
            scale_factor: monitor.scale_factor().unwrap_or(1.0).max(0.5),
            is_primary: monitor.is_primary().unwrap_or(idx == 0),
        })
        .collect();

    let cursor_pos = get_cursor_pos();
    let windows_started = Instant::now();
    let global_windows = enumerate_visible_window_rects();
    info!(
        "抓屏：枚举显示器 {} 块 / 可见窗口 {} 个，{}ms",
        infos.len(),
        global_windows.len(),
        windows_started.elapsed().as_millis()
    );

    let parallel_started = Instant::now();
    let captured: Vec<Result<CapturedScreen, String>> = std::thread::scope(|scope| {
        let handles: Vec<_> = infos
            .iter()
            .map(|monitor_info| {
                let windows = &global_windows;
                scope.spawn(move || capture_monitor_screen(monitor_info, windows, cursor_pos))
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap_or_else(|_| Err("抓屏线程异常退出".to_string())))
            .collect()
    });
    let mut results = captured.into_iter().collect::<Result<Vec<_>, _>>()?;
    info!(
        "抓屏：{} 块屏并行抓取完成 {}ms",
        results.len(),
        parallel_started.elapsed().as_millis()
    );

    // 确保至少有一块屏幕标记为初始聚焦屏
    if !results.iter().any(|r| r.meta.is_cursor_monitor) {
        if let Some(first) = results.first_mut() {
            first.meta.is_cursor_monitor = true;
        }
    }

    let total_bytes: usize = results.iter().map(|r| r.rgba_bytes.len()).sum();
    info!(
        "抓屏完成：{} 块屏 / {} MB / {}ms",
        results.len(),
        total_bytes / (1024 * 1024),
        started.elapsed().as_millis()
    );
    Ok(results)
}

/// 将 PNG 图像直接写入 Windows 系统剪贴板（微信/QQ/文档可直接 Ctrl+V 粘贴）。
pub fn copy_png_to_clipboard(png_bytes: &[u8]) -> Result<(), String> {
    let img = image::load_from_memory(png_bytes)
        .map_err(|e| format!("解码截图 PNG 失败: {e}"))?
        .to_rgba8();
    copy_rgba_to_clipboard(img.width(), img.height(), img.as_raw())
}

pub fn copy_rgba_to_clipboard(width: u32, height: u32, bytes: &[u8]) -> Result<(), String> {
    let mut clipboard = Clipboard::new().map_err(|e| format!("打开系统剪贴板失败: {e}"))?;
    clipboard
        .set_image(ImageData {
            width: width as usize,
            height: height as usize,
            bytes: Cow::Borrowed(bytes),
        })
        .map_err(|e| format!("写入剪贴板图像失败: {e}"))?;
    Ok(())
}

/// 将纯文本写入 Windows 系统剪贴板（用于 OCR 原文 / 译文一键复制）。
pub fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    let mut clipboard = Clipboard::new().map_err(|e| format!("打开系统剪贴板失败: {e}"))?;
    clipboard
        .set_text(text.to_string())
        .map_err(|e| format!("写入剪贴板文本失败: {e}"))?;
    Ok(())
}

/// 极速局部区域抓取（直接 Win32 GDI BitBlt 仅拷贝目标小矩形，单次耗时约 1~2ms，适合硬字幕实时追踪）。
#[cfg(windows)]
pub fn capture_region_rgba(x: i32, y: i32, width: u32, height: u32) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits,
        GetWindowDC, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
        SRCCOPY,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::GetDesktopWindow;

    if width == 0 || height == 0 {
        return Err("抓屏区域宽高无效".into());
    }
    let w = width as i32;
    let h = height as i32;

    unsafe {
        let hwnd = GetDesktopWindow();
        let hdc_screen = GetWindowDC(hwnd);
        if hdc_screen.is_null() {
            return Err("获取桌面 DC 失败".into());
        }
        let hdc_mem = CreateCompatibleDC(hdc_screen);
        if hdc_mem.is_null() {
            ReleaseDC(hwnd, hdc_screen);
            return Err("创建内存 DC 失败".into());
        }
        let h_bmp = CreateCompatibleBitmap(hdc_screen, w, h);
        if h_bmp.is_null() {
            DeleteDC(hdc_mem);
            ReleaseDC(hwnd, hdc_screen);
            return Err("创建兼容位图失败".into());
        }

        let prev = SelectObject(hdc_mem, h_bmp);
        let ok = BitBlt(hdc_mem, 0, 0, w, h, hdc_screen, x, y, SRCCOPY);
        if ok == 0 {
            SelectObject(hdc_mem, prev);
            DeleteObject(h_bmp);
            DeleteDC(hdc_mem);
            ReleaseDC(hwnd, hdc_screen);
            return Err("BitBlt 局部抓屏失败".into());
        }

        let buf_len = (width as usize) * (height as usize) * 4;
        let mut buf = vec![0u8; buf_len];
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0, // BI_RGB
            biSizeImage: buf_len as u32,
            ..std::mem::zeroed()
        };

        let scan_lines = GetDIBits(
            hdc_mem,
            h_bmp,
            0,
            height,
            buf.as_mut_ptr() as *mut _,
            &mut bmi,
            DIB_RGB_COLORS,
        );

        SelectObject(hdc_mem, prev);
        DeleteObject(h_bmp);
        DeleteDC(hdc_mem);
        ReleaseDC(hwnd, hdc_screen);

        if scan_lines == 0 {
            return Err("GetDIBits 读取局部像素失败".into());
        }

        // GDI 输出为 BGRA，原地转换为 RGBA8
        for px in buf.chunks_exact_mut(4) {
            px.swap(0, 2);
            px[3] = 255;
        }
        Ok(buf)
    }
}

#[cfg(not(windows))]
pub fn capture_region_rgba(_x: i32, _y: i32, _width: u32, _height: u32) -> Result<Vec<u8>, String> {
    Err("当前平台暂不支持局部快速抓屏".into())
}

/// 录屏专用局部区域抓取（可选合成系统鼠标光标、可选硬件 GDI `HALFTONE` 缩放到目标分辨率，零句柄泄漏）：
/// - `bottom_up = true`：输出原生底向上 BGRA32，直接零拷贝喂给 Windows Media Foundation `RGB32` 编码器；
/// - `bottom_up = false`：输出顶向下 RGBA8，供 GIF 编码器直接使用。
#[cfg(windows)]
pub fn capture_region_for_recording(
    x: i32,
    y: i32,
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    show_cursor: bool,
    bottom_up: bool,
) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits,
        GetWindowDC, ReleaseDC, SelectObject, SetBrushOrgEx, SetStretchBltMode, StretchBlt,
        BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HALFTONE, SRCCOPY,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DrawIconEx, GetCursorInfo, GetDesktopWindow, GetIconInfo, CURSORINFO, CURSOR_SHOWING,
        DI_NORMAL, ICONINFO,
    };

    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return Err("录屏区域宽高无效".into());
    }
    let sw = src_w as i32;
    let sh = src_h as i32;
    let dw = dst_w as i32;
    let dh = dst_h as i32;
    let needs_scale = src_w != dst_w || src_h != dst_h;

    unsafe {
        let hwnd = GetDesktopWindow();
        let hdc_screen = GetWindowDC(hwnd);
        if hdc_screen.is_null() {
            return Err("获取桌面 DC 失败".into());
        }
        let hdc_src = CreateCompatibleDC(hdc_screen);
        if hdc_src.is_null() {
            ReleaseDC(hwnd, hdc_screen);
            return Err("创建内存 DC 失败".into());
        }
        let h_bmp_src = CreateCompatibleBitmap(hdc_screen, sw, sh);
        if h_bmp_src.is_null() {
            DeleteDC(hdc_src);
            ReleaseDC(hwnd, hdc_screen);
            return Err("创建兼容位图失败".into());
        }

        let prev_src = SelectObject(hdc_src, h_bmp_src);
        let ok = BitBlt(hdc_src, 0, 0, sw, sh, hdc_screen, x, y, SRCCOPY);
        if ok == 0 {
            SelectObject(hdc_src, prev_src);
            DeleteObject(h_bmp_src);
            DeleteDC(hdc_src);
            ReleaseDC(hwnd, hdc_screen);
            return Err("BitBlt 录屏抓帧失败".into());
        }

        // 将当前可见系统鼠标光标精准合成到录屏帧中（自动释放 GetIconInfo 分配的位图句柄）
        if show_cursor {
            let mut ci: CURSORINFO = std::mem::zeroed();
            ci.cbSize = std::mem::size_of::<CURSORINFO>() as u32;
            if GetCursorInfo(&mut ci) != 0
                && (ci.flags & CURSOR_SHOWING) != 0
                && !ci.hCursor.is_null()
            {
                let mut ii: ICONINFO = std::mem::zeroed();
                let (hx, hy) = if GetIconInfo(ci.hCursor, &mut ii) != 0 {
                    if !ii.hbmMask.is_null() {
                        DeleteObject(ii.hbmMask);
                    }
                    if !ii.hbmColor.is_null() {
                        DeleteObject(ii.hbmColor);
                    }
                    (ii.xHotspot as i32, ii.yHotspot as i32)
                } else {
                    (0, 0)
                };
                let cx = ci.ptScreenPos.x - x - hx;
                let cy = ci.ptScreenPos.y - y - hy;
                if cx > -64 && cx < sw + 64 && cy > -64 && cy < sh + 64 {
                    let _ = DrawIconEx(
                        hdc_src,
                        cx,
                        cy,
                        ci.hCursor,
                        0,
                        0,
                        0,
                        std::ptr::null_mut(),
                        DI_NORMAL,
                    );
                }
            }
        }

        let buf_len = (dst_w as usize) * (dst_h as usize) * 4;
        let mut buf = vec![0u8; buf_len];
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: dw,
            biHeight: if bottom_up { dh } else { -dh },
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0,
            biSizeImage: buf_len as u32,
            ..std::mem::zeroed()
        };

        let scan_lines = if needs_scale {
            let hdc_dst = CreateCompatibleDC(hdc_screen);
            let h_bmp_dst = if !hdc_dst.is_null() {
                CreateCompatibleBitmap(hdc_screen, dw, dh)
            } else {
                std::ptr::null_mut()
            };
            let lines = if !hdc_dst.is_null() && !h_bmp_dst.is_null() {
                let prev_dst = SelectObject(hdc_dst, h_bmp_dst);
                SetStretchBltMode(hdc_dst, HALFTONE as i32);
                SetBrushOrgEx(hdc_dst, 0, 0, std::ptr::null_mut());
                let stretched = StretchBlt(hdc_dst, 0, 0, dw, dh, hdc_src, 0, 0, sw, sh, SRCCOPY);
                let res = if stretched != 0 {
                    GetDIBits(
                        hdc_dst,
                        h_bmp_dst,
                        0,
                        dst_h,
                        buf.as_mut_ptr() as *mut _,
                        &mut bmi,
                        DIB_RGB_COLORS,
                    )
                } else {
                    0
                };
                SelectObject(hdc_dst, prev_dst);
                res
            } else {
                0
            };
            if !h_bmp_dst.is_null() {
                DeleteObject(h_bmp_dst);
            }
            if !hdc_dst.is_null() {
                DeleteDC(hdc_dst);
            }
            lines
        } else {
            GetDIBits(
                hdc_src,
                h_bmp_src,
                0,
                dst_h,
                buf.as_mut_ptr() as *mut _,
                &mut bmi,
                DIB_RGB_COLORS,
            )
        };

        SelectObject(hdc_src, prev_src);
        DeleteObject(h_bmp_src);
        DeleteDC(hdc_src);
        ReleaseDC(hwnd, hdc_screen);

        if scan_lines == 0 {
            return Err("GetDIBits 读取录屏像素失败".into());
        }

        if !bottom_up {
            for px in buf.chunks_exact_mut(4) {
                px.swap(0, 2);
                px[3] = 255;
            }
        }
        Ok(buf)
    }
}

#[cfg(not(windows))]
pub fn capture_region_for_recording(
    _x: i32,
    _y: i32,
    _src_w: u32,
    _src_h: u32,
    _dst_w: u32,
    _dst_h: u32,
    _show_cursor: bool,
    _bottom_up: bool,
) -> Result<Vec<u8>, String> {
    Err("当前平台暂不支持局部录屏抓帧".into())
}

/// 持久化零拷贝 GDI 局部抓帧器（基于 `CreateDIBSection` 内存映射位图）：
/// 整个录屏 / 硬字幕追踪会话期间只创建一次 DC 与 DIB，每帧零 GDI 句柄分配、零 `GetDIBits` 二次拷贝、零多 MB 堆分配。
#[cfg(windows)]
pub struct RegionCapturer {
    src_w: i32,
    src_h: i32,
    dst_w: i32,
    dst_h: i32,
    needs_scale: bool,
    hdc_screen: *mut core::ffi::c_void,
    hdc_src: *mut core::ffi::c_void,
    h_bmp_src: *mut core::ffi::c_void,
    prev_src: *mut core::ffi::c_void,
    hdc_dst: *mut core::ffi::c_void,
    h_dib: *mut core::ffi::c_void,
    prev_dst: *mut core::ffi::c_void,
    bits_ptr: *mut u8,
    byte_len: usize,
}

#[cfg(windows)]
unsafe impl Send for RegionCapturer {}

#[cfg(windows)]
impl RegionCapturer {
    pub fn new(
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
        bottom_up: bool,
    ) -> Result<Self, String> {
        use windows_sys::Win32::Graphics::Gdi::{
            CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject,
            GetWindowDC, ReleaseDC, SelectObject, SetBrushOrgEx, SetStretchBltMode, BITMAPINFO,
            BITMAPINFOHEADER, DIB_RGB_COLORS, HALFTONE,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::GetDesktopWindow;

        if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
            return Err("抓帧区域宽高无效".into());
        }
        let sw = src_w as i32;
        let sh = src_h as i32;
        let dw = dst_w as i32;
        let dh = dst_h as i32;
        let needs_scale = src_w != dst_w || src_h != dst_h;
        let byte_len = (dst_w as usize) * (dst_h as usize) * 4;

        unsafe {
            let hwnd = GetDesktopWindow();
            let hdc_screen = GetWindowDC(hwnd);
            if hdc_screen.is_null() {
                return Err("获取桌面 DC 失败".into());
            }

            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: dw,
                biHeight: if bottom_up { dh } else { -dh },
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0, // BI_RGB
                biSizeImage: byte_len as u32,
                ..std::mem::zeroed()
            };

            let mut bits_raw: *mut core::ffi::c_void = std::ptr::null_mut();
            let h_dib = CreateDIBSection(
                hdc_screen,
                &bmi,
                DIB_RGB_COLORS,
                &mut bits_raw,
                std::ptr::null_mut(),
                0,
            );
            if h_dib.is_null() || bits_raw.is_null() {
                if !h_dib.is_null() {
                    DeleteObject(h_dib);
                }
                ReleaseDC(hwnd, hdc_screen);
                return Err("创建持久化 DIB 缓冲区失败".into());
            }

            let hdc_src = CreateCompatibleDC(hdc_screen);
            if hdc_src.is_null() {
                DeleteObject(h_dib);
                ReleaseDC(hwnd, hdc_screen);
                return Err("创建源内存 DC 失败".into());
            }

            if !needs_scale {
                // 无缩放时直接把 DIB 选入 hdc_src，BitBlt 直写内存映射像素，彻底省去 GetDIBits 拷贝
                let prev_src = SelectObject(hdc_src, h_dib);
                Ok(Self {
                    src_w: sw,
                    src_h: sh,
                    dst_w: dw,
                    dst_h: dh,
                    needs_scale: false,
                    hdc_screen,
                    hdc_src,
                    h_bmp_src: std::ptr::null_mut(),
                    prev_src,
                    hdc_dst: std::ptr::null_mut(),
                    h_dib,
                    prev_dst: std::ptr::null_mut(),
                    bits_ptr: bits_raw as *mut u8,
                    byte_len,
                })
            } else {
                let h_bmp_src = CreateCompatibleBitmap(hdc_screen, sw, sh);
                let hdc_dst = CreateCompatibleDC(hdc_screen);
                if h_bmp_src.is_null() || hdc_dst.is_null() {
                    if !h_bmp_src.is_null() {
                        DeleteObject(h_bmp_src);
                    }
                    if !hdc_dst.is_null() {
                        DeleteDC(hdc_dst);
                    }
                    DeleteDC(hdc_src);
                    DeleteObject(h_dib);
                    ReleaseDC(hwnd, hdc_screen);
                    return Err("创建缩放抓帧资源失败".into());
                }
                let prev_src = SelectObject(hdc_src, h_bmp_src);
                let prev_dst = SelectObject(hdc_dst, h_dib);
                SetStretchBltMode(hdc_dst, HALFTONE as i32);
                SetBrushOrgEx(hdc_dst, 0, 0, std::ptr::null_mut());
                Ok(Self {
                    src_w: sw,
                    src_h: sh,
                    dst_w: dw,
                    dst_h: dh,
                    needs_scale: true,
                    hdc_screen,
                    hdc_src,
                    h_bmp_src,
                    prev_src,
                    hdc_dst,
                    h_dib,
                    prev_dst,
                    bits_ptr: bits_raw as *mut u8,
                    byte_len,
                })
            }
        }
    }

    /// 抓取一帧原生 BGRA32 像素并返回零拷贝切片（指向持久化 DIB 缓冲区）。
    pub fn capture_bgra_slice(&mut self, x: i32, y: i32, show_cursor: bool) -> Result<&[u8], String> {
        use windows_sys::Win32::Graphics::Gdi::{BitBlt, DeleteObject, GdiFlush, StretchBlt, SRCCOPY};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            DrawIconEx, GetCursorInfo, GetIconInfo, CURSORINFO, CURSOR_SHOWING, DI_NORMAL, ICONINFO,
        };

        unsafe {
            let ok = BitBlt(
                self.hdc_src,
                0,
                0,
                self.src_w,
                self.src_h,
                self.hdc_screen,
                x,
                y,
                SRCCOPY,
            );
            if ok == 0 {
                return Err("BitBlt 抓帧失败".into());
            }

            if show_cursor {
                let mut ci: CURSORINFO = std::mem::zeroed();
                ci.cbSize = std::mem::size_of::<CURSORINFO>() as u32;
                if GetCursorInfo(&mut ci) != 0
                    && (ci.flags & CURSOR_SHOWING) != 0
                    && !ci.hCursor.is_null()
                {
                    let mut ii: ICONINFO = std::mem::zeroed();
                    let (hx, hy) = if GetIconInfo(ci.hCursor, &mut ii) != 0 {
                        if !ii.hbmMask.is_null() {
                            DeleteObject(ii.hbmMask);
                        }
                        if !ii.hbmColor.is_null() {
                            DeleteObject(ii.hbmColor);
                        }
                        (ii.xHotspot as i32, ii.yHotspot as i32)
                    } else {
                        (0, 0)
                    };
                    let cx = ci.ptScreenPos.x - x - hx;
                    let cy = ci.ptScreenPos.y - y - hy;
                    if cx > -64 && cx < self.src_w + 64 && cy > -64 && cy < self.src_h + 64 {
                        let _ = DrawIconEx(
                            self.hdc_src,
                            cx,
                            cy,
                            ci.hCursor,
                            0,
                            0,
                            0,
                            std::ptr::null_mut(),
                            DI_NORMAL,
                        );
                    }
                }
            }

            if self.needs_scale {
                let stretched = StretchBlt(
                    self.hdc_dst,
                    0,
                    0,
                    self.dst_w,
                    self.dst_h,
                    self.hdc_src,
                    0,
                    0,
                    self.src_w,
                    self.src_h,
                    SRCCOPY,
                );
                if stretched == 0 {
                    return Err("StretchBlt 缩放抓帧失败".into());
                }
            }

            let _ = GdiFlush();
            Ok(std::slice::from_raw_parts(self.bits_ptr, self.byte_len))
        }
    }

    /// 抓取一帧并原地转换写入可复用的 RGBA8 缓冲区（避免每帧堆分配）。
    pub fn capture_rgba_into(
        &mut self,
        x: i32,
        y: i32,
        show_cursor: bool,
        out: &mut Vec<u8>,
    ) -> Result<(), String> {
        let bgra = self.capture_bgra_slice(x, y, show_cursor)?;
        out.resize(bgra.len(), 0);
        for (src, dst) in bgra.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = 255;
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for RegionCapturer {
    fn drop(&mut self) {
        use windows_sys::Win32::Graphics::Gdi::{DeleteDC, DeleteObject, ReleaseDC, SelectObject};
        use windows_sys::Win32::UI::WindowsAndMessaging::GetDesktopWindow;

        unsafe {
            if !self.hdc_dst.is_null() {
                if !self.prev_dst.is_null() {
                    SelectObject(self.hdc_dst, self.prev_dst);
                }
                DeleteDC(self.hdc_dst);
            }
            if !self.hdc_src.is_null() {
                if !self.prev_src.is_null() {
                    SelectObject(self.hdc_src, self.prev_src);
                }
                DeleteDC(self.hdc_src);
            }
            if !self.h_bmp_src.is_null() {
                DeleteObject(self.h_bmp_src);
            }
            if !self.h_dib.is_null() {
                DeleteObject(self.h_dib);
            }
            if !self.hdc_screen.is_null() {
                ReleaseDC(GetDesktopWindow(), self.hdc_screen);
            }
        }
    }
}

/// 默认数据根目录（截图 / 录屏）：与模型共用同一个「程序数据根目录」——
/// 发行版是安装目录，开发态是仓库根目录（自动避开 `target/`），都不占用 C 盘。
pub fn default_app_data_root() -> PathBuf {
    preferred_data_root()
}

pub fn resolve_screenshots_dir_with(custom: Option<&str>) -> Result<PathBuf, String> {
    let dir = custom
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_app_data_root().join("screenshots"));
    fs::create_dir_all(&dir).map_err(|e| format!("创建截图目录失败: {e}"))?;
    Ok(dir)
}

pub fn resolve_recordings_dir_with(custom: Option<&str>) -> Result<PathBuf, String> {
    let dir = custom
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_app_data_root().join("recordings"));
    fs::create_dir_all(&dir).map_err(|e| format!("创建录屏目录失败: {e}"))?;
    Ok(dir)
}

/// 定位录屏输出目录（默认与 models 同级的 `recordings/`，支持用户自定义目录）。
pub fn resolve_recordings_dir() -> Result<PathBuf, String> {
    resolve_recordings_dir_with(None)
}

/// 生成防重名时间戳输出路径（若同秒内已存在同名文件，自动顺延为 `_2`、`_3`...，绝不覆盖旧文件）。
pub fn unique_timestamped_path(dir: &Path, prefix: &str, ext: &str) -> PathBuf {
    let ts = Local::now().format("%Y%m%d_%H%M%S");
    let base = format!("{prefix}_{ts}");
    let first = dir.join(format!("{base}.{ext}"));
    if !first.exists() {
        return first;
    }
    for idx in 2..=9999u32 {
        let candidate = dir.join(format!("{base}_{idx}.{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{base}_{}.{ext}", Local::now().timestamp_millis()))
}

/// 将 PNG 截图保存到目标截图目录（支持用户自定义路径，默认不占用 C 盘），返回完整文件路径。
pub fn save_png_to_disk(png_bytes: &[u8], custom_dir: Option<&str>) -> Result<String, String> {
    let save_dir = resolve_screenshots_dir_with(custom_dir)?;
    let full_path = unique_timestamped_path(&save_dir, "LiteKit", "png");
    fs::write(&full_path, png_bytes).map_err(|e| format!("保存截图文件失败: {e}"))?;
    Ok(full_path.display().to_string())
}

static PICKER_OPEN: AtomicBool = AtomicBool::new(false);

struct PickerOpenGuard;

impl Drop for PickerOpenGuard {
    fn drop(&mut self) {
        PICKER_OPEN.store(false, Ordering::Release);
    }
}

/// 调用 Windows 11 原生现代文件夹选择对话框（`IFileOpenDialog + FOS_PICKFOLDERS`），零外部依赖。
/// 绑定父窗口句柄避免被主窗遮挡，并防止重复连点弹出多个模态框。
#[cfg(windows)]
pub fn pick_folder_dialog(title: &str, owner_hwnd: Option<isize>) -> Result<Option<String>, String> {
    pick_filesystem_dialog(title, owner_hwnd, true).map(|paths| paths.into_iter().next())
}

#[cfg(windows)]
pub fn pick_files_dialog(owner_hwnd: Option<isize>) -> Result<Vec<String>, String> {
    pick_filesystem_dialog("选择要发送的文件", owner_hwnd, false)
}

#[cfg(windows)]
fn pick_filesystem_dialog(
    title: &str,
    owner_hwnd: Option<isize>,
    folder: bool,
) -> Result<Vec<String>, String> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS,
        SIGDN_FILESYSPATH,
    };

    if PICKER_OPEN
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Ok(Vec::new());
    }
    let _picker_guard = PickerOpenGuard;

    unsafe {
        let com_inited = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let res = (|| -> Result<Vec<String>, String> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("打开目录选择器失败: {e}"))?;
            let opts = dialog
                .GetOptions()
                .map_err(|e| format!("读取目录选择器选项失败: {e}"))?;
            let mode = if folder { FOS_PICKFOLDERS } else { FOS_ALLOWMULTISELECT };
            dialog
                .SetOptions(opts | mode | FOS_FORCEFILESYSTEM)
                .map_err(|e| format!("设置目录选择器选项失败: {e}"))?;
            if !title.is_empty() {
                let title_h = HSTRING::from(title);
                let _ = dialog.SetTitle(&title_h);
            }
            let owner = owner_hwnd
                .filter(|&raw| raw != 0)
                .map(|raw| HWND(raw as *mut core::ffi::c_void));
            match dialog.Show(owner) {
                Ok(()) => {
                    let items = dialog.GetResults().map_err(|e| format!("读取所选路径失败：{e}"))?;
                    let count = items.GetCount().map_err(|e| format!("读取所选项目数量失败：{e}"))?;
                    let mut paths = Vec::with_capacity(count as usize);
                    for index in 0..count {
                        let item = items.GetItemAt(index).map_err(|e| format!("读取所选项目失败：{e}"))?;
                        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH)
                            .map_err(|e| format!("解析所选路径失败：{e}"))?;
                        let path = pwstr.to_string();
                        CoTaskMemFree(Some(pwstr.0 as *const _));
                        paths.push(path.map_err(|e| format!("转换路径失败：{e}"))?);
                    }
                    Ok(paths)
                }
                Err(_) => Ok(Vec::new()), // 用户取消选择
            }
        })();
        if com_inited {
            CoUninitialize();
        }
        res
    }
}

#[cfg(not(windows))]
pub fn pick_folder_dialog(_title: &str, _owner_hwnd: Option<isize>) -> Result<Option<String>, String> {
    Ok(None)
}

#[cfg(not(windows))]
pub fn pick_files_dialog(_owner_hwnd: Option<isize>) -> Result<Vec<String>, String> {
    Err("当前平台暂不支持文件选择对话框".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_crop_keeps_pixel_order_and_pads_rounded_screen_edges() {
        let frame = CapturedScreen {
            meta: CapturedScreenMeta {
                monitor_idx: 0,
                width: 3,
                height: 2,
                monitor_x: -3,
                monitor_y: 0,
                scale_factor: 1.25,
                is_cursor_monitor: true,
                initial_cursor_x: None,
                initial_cursor_y: None,
                windows: Vec::new(),
            },
            rgba_bytes: (1..=6).flat_map(|red| [red, 0, 0, 255]).collect(),
        };
        let full_width = frame.crop_rgba(0, 1, 3, 1).unwrap();
        assert!(matches!(full_width, Cow::Borrowed(_)));
        assert_eq!(full_width.as_ref(), &frame.rgba_bytes[12..]);

        assert_eq!(
            frame.crop_rgba(1, 0, 2, 2).unwrap().as_ref(),
            &[2, 0, 0, 255, 3, 0, 0, 255, 5, 0, 0, 255, 6, 0, 0, 255]
        );
        assert_eq!(
            frame.crop_rgba(2, 1, 2, 2).unwrap().as_ref(),
            &[6, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert!(frame.crop_rgba(3, 0, 1, 1).is_err());
    }

    #[test]
    fn unique_timestamped_path_avoids_same_second_collision() {
        let dir = std::env::temp_dir().join(format!(
            "litekit_unique_path_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let p1 = unique_timestamped_path(&dir, "LiteKit", "png");
        fs::write(&p1, b"1").unwrap();
        let p2 = unique_timestamped_path(&dir, "LiteKit", "png");
        fs::write(&p2, b"2").unwrap();
        let p3 = unique_timestamped_path(&dir, "LiteKit", "png");

        assert_ne!(p1, p2);
        assert_ne!(p2, p3);
        assert_ne!(p1, p3);

        let _ = fs::remove_dir_all(&dir);
    }
}
