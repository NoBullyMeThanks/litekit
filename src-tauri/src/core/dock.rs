use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
#[cfg(not(windows))]
use tauri::{PhysicalPosition, PhysicalSize, Position, Size};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use tokio::sync::Notify;

use crate::core::capture::get_cursor_pos;
use crate::core::window::DOCK_LABEL;

pub const DOCK_H_WIDTH: f64 = 350.0;
pub const DOCK_H_HEIGHT: f64 = 46.0;
pub const DOCK_V_WIDTH: f64 = 46.0;
pub const DOCK_V_HEIGHT: f64 = 350.0;

const SNAP_WINDOW_MARGIN_LOGICAL: f64 = 18.0;
const SNAP_CURSOR_MARGIN_LOGICAL: f64 = 12.0;
const PEEK_LOGICAL: f64 = 7.0;
/// 缩进边缘后可见椭圆触控条的逻辑长度（与前端 DockApp.tsx 中 w-20=80px / h-16=64px 严格对齐）
const PILL_H_LENGTH_LOGICAL: f64 = 80.0;
const PILL_V_LENGTH_LOGICAL: f64 = 64.0;
const PILL_HIT_SLOP_LOGICAL: f64 = 2.0;
const TRIGGER_BAND_LOGICAL: f64 = 7.0;
const KEEP_OPEN_MARGIN_LOGICAL: f64 = 14.0;

const POLL_INTERVAL_MS: u64 = 20;
const DRAG_POLL_INTERVAL_MS: u64 = 16;
const EXPAND_HOVER_DELAY_MS: u64 = 40;
const RETRACT_LEAVE_DELAY_MS: u64 = 320;
const ANIM_DURATION_MS: u64 = 150;
const SNAP_SLIDE_DURATION_MS: u64 = 135;
const MORPH_OUT_MS: u64 = 68;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockEdge {
    None,
    Top,
    Bottom,
    Left,
    Right,
}

impl DockEdge {
    pub fn is_vertical(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockStatePayload {
    pub edge: DockEdge,
    pub hidden: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub scale: f64,
}

impl MonitorRect {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhysRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl PhysRect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        }
    }

    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }

    pub fn overlaps(&self, other: &PhysRect) -> bool {
        self.left < other.right
            && self.right > other.left
            && self.top < other.bottom
            && self.bottom > other.top
    }

    pub fn contains_with_margin(&self, x: i32, y: i32, margin: i32) -> bool {
        x >= self.left - margin
            && x <= self.right + margin
            && y >= self.top - margin
            && y <= self.bottom + margin
    }
}

#[derive(Debug, Clone)]
struct DockRuntimeState {
    edge: DockEdge,
    hidden: bool,
    monitor: Option<MonitorRect>,
    expanded_rect: Option<PhysRect>,
    retracted_rect: Option<PhysRect>,
}

impl Default for DockRuntimeState {
    fn default() -> Self {
        Self {
            edge: DockEdge::None,
            hidden: false,
            monitor: None,
            expanded_rect: None,
            retracted_rect: None,
        }
    }
}

static DOCK_STATE: OnceLock<Mutex<DockRuntimeState>> = OnceLock::new();
static DOCK_SESSION_EPOCH: AtomicU64 = AtomicU64::new(0);
static DOCK_ANIM_EPOCH: AtomicU64 = AtomicU64::new(0);
static DOCK_DRAGGING: AtomicBool = AtomicBool::new(false);
static DOCK_SNAP_PENDING: AtomicBool = AtomicBool::new(false);
static DOCK_FORCE_EXPAND: AtomicBool = AtomicBool::new(false);
static DOCK_WAKE: OnceLock<Notify> = OnceLock::new();

fn runtime_state() -> &'static Mutex<DockRuntimeState> {
    DOCK_STATE.get_or_init(|| Mutex::new(DockRuntimeState::default()))
}

fn wake_notify() -> &'static Notify {
    DOCK_WAKE.get_or_init(Notify::new)
}

pub fn get_dock_state_snapshot() -> DockStatePayload {
    let guard = runtime_state().lock().unwrap_or_else(|e| e.into_inner());
    DockStatePayload {
        edge: guard.edge,
        hidden: guard.hidden,
    }
}

pub fn is_dock_hidden() -> bool {
    let guard = runtime_state().lock().unwrap_or_else(|e| e.into_inner());
    guard.edge != DockEdge::None && guard.hidden
}

pub fn request_dock_expand() {
    DOCK_FORCE_EXPAND.store(true, Ordering::SeqCst);
    wake_notify().notify_one();
}

pub fn stop_dock_controller() {
    DOCK_SESSION_EPOCH.fetch_add(1, Ordering::SeqCst);
    DOCK_ANIM_EPOCH.fetch_add(1, Ordering::SeqCst);
    DOCK_DRAGGING.store(false, Ordering::SeqCst);
    DOCK_SNAP_PENDING.store(false, Ordering::SeqCst);
    DOCK_FORCE_EXPAND.store(false, Ordering::SeqCst);
    if let Ok(mut guard) = runtime_state().lock() {
        *guard = DockRuntimeState::default();
    }
    wake_notify().notify_one();
}

#[cfg(windows)]
fn is_left_mouse_down() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    unsafe { (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0 }
}

#[cfg(not(windows))]
fn is_left_mouse_down() -> bool {
    false
}

#[cfg(windows)]
fn set_window_pos_topmost(win: &WebviewWindow, x: i32, y: i32) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOSIZE,
    };
    if let Ok(hwnd) = win.hwnd() {
        unsafe {
            let _ = SetWindowPos(
                hwnd.0,
                HWND_TOPMOST,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

#[cfg(not(windows))]
fn set_window_pos_topmost(win: &WebviewWindow, x: i32, y: i32) {
    let _ = win.set_position(Position::Physical(PhysicalPosition::new(x, y)));
}

#[cfg(windows)]
fn set_window_rect_topmost(win: &WebviewWindow, rect: PhysRect) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE,
    };
    if let Ok(hwnd) = win.hwnd() {
        unsafe {
            let _ = SetWindowPos(
                hwnd.0,
                HWND_TOPMOST,
                rect.left,
                rect.top,
                rect.width().max(1),
                rect.height().max(1),
                SWP_NOACTIVATE,
            );
        }
    }
}

#[cfg(not(windows))]
fn set_window_rect_topmost(win: &WebviewWindow, rect: PhysRect) {
    let _ = win.set_position(Position::Physical(PhysicalPosition::new(rect.left, rect.top)));
    let _ = win.set_size(Size::Physical(PhysicalSize::new(
        rect.width().max(1) as u32,
        rect.height().max(1) as u32,
    )));
}

#[cfg(windows)]
fn attach_dock_drag_subclass_raw(hwnd: *mut core::ffi::c_void) {
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_NCDESTROY,
    };

    const DOCK_DRAG_SUBCLASS_ID: usize = 0x4C53_444B; // "LSDK"

    unsafe extern "system" fn dock_drag_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        uid: usize,
        _ref_data: usize,
    ) -> LRESULT {
        match msg {
            WM_ENTERSIZEMOVE => {
                DOCK_DRAGGING.store(true, Ordering::SeqCst);
                DOCK_SNAP_PENDING.store(false, Ordering::SeqCst);
                DOCK_ANIM_EPOCH.fetch_add(1, Ordering::SeqCst);
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            WM_EXITSIZEMOVE => {
                DOCK_DRAGGING.store(false, Ordering::SeqCst);
                DOCK_SNAP_PENDING.store(true, Ordering::SeqCst);
                wake_notify().notify_one();
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            WM_NCDESTROY => {
                DOCK_DRAGGING.store(false, Ordering::SeqCst);
                let _ = RemoveWindowSubclass(hwnd, Some(dock_drag_proc), uid);
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            _ => DefSubclassProc(hwnd, msg, wparam, lparam),
        }
    }

    unsafe {
        let _ = SetWindowSubclass(hwnd as HWND, Some(dock_drag_proc), DOCK_DRAG_SUBCLASS_ID, 0);
    }
}

#[cfg(not(windows))]
fn attach_dock_drag_subclass_raw(_hwnd: *mut core::ffi::c_void) {}

/// 检测指定显示器的某条边缘在目标停靠位置上是否为「真正的桌面外边界」：
/// - 只要边缘外侧沿工具栏跨度存在其他显示器，或缩进隐藏后的矩形与任意其他显示器重叠，
///   就说明这里是多显示器过渡空间，严禁触发边缘吸附与隐藏。
pub fn is_true_outer_boundary(
    monitors: &[MonitorRect],
    mon_idx: usize,
    edge: DockEdge,
    expanded_rect: PhysRect,
    retracted_rect: PhysRect,
) -> bool {
    let Some(mon) = monitors.get(mon_idx) else {
        return false;
    };
    if edge == DockEdge::None {
        return false;
    }

    // 1. 隐藏后伸出到屏幕外的部分不得与任何其他显示器相交
    for (idx, other) in monitors.iter().enumerate() {
        if idx == mon_idx {
            continue;
        }
        let other_rect = PhysRect {
            left: other.left,
            top: other.top,
            right: other.right,
            bottom: other.bottom,
        };
        if retracted_rect.overlaps(&other_rect) {
            return false;
        }
    }

    // 2. 沿停靠边缘的 5 个采样点向外探测（2 / 12 / 32 px），若命中任一其他显示器则属于多屏过渡区
    const PROBE_OFFSETS: [i32; 3] = [2, 12, 32];
    const SAMPLES: i32 = 5;

    let sample_coords = |start: i32, end: i32, min_bound: i32, max_bound: i32| -> [i32; 5] {
        let s = start.clamp(min_bound, max_bound);
        let e = end.clamp(s, max_bound);
        let mut out = [s; 5];
        for i in 0..SAMPLES {
            out[i as usize] = if SAMPLES > 1 {
                s + ((e - s) * i) / (SAMPLES - 1)
            } else {
                s
            };
        }
        out
    };

    let hits_other_monitor = |px: i32, py: i32| -> bool {
        monitors
            .iter()
            .enumerate()
            .any(|(idx, o)| idx != mon_idx && o.contains(px, py))
    };

    match edge {
        DockEdge::Top => {
            let xs = sample_coords(
                expanded_rect.left + 2,
                expanded_rect.right - 2,
                mon.left,
                mon.right - 1,
            );
            for &x in &xs {
                for &d in &PROBE_OFFSETS {
                    if hits_other_monitor(x, mon.top - d) {
                        return false;
                    }
                }
            }
        }
        DockEdge::Bottom => {
            let xs = sample_coords(
                expanded_rect.left + 2,
                expanded_rect.right - 2,
                mon.left,
                mon.right - 1,
            );
            for &x in &xs {
                for &d in &PROBE_OFFSETS {
                    if hits_other_monitor(x, mon.bottom + d - 1) {
                        return false;
                    }
                }
            }
        }
        DockEdge::Left => {
            let ys = sample_coords(
                expanded_rect.top + 2,
                expanded_rect.bottom - 2,
                mon.top,
                mon.bottom - 1,
            );
            for &y in &ys {
                for &d in &PROBE_OFFSETS {
                    if hits_other_monitor(mon.left - d, y) {
                        return false;
                    }
                }
            }
        }
        DockEdge::Right => {
            let ys = sample_coords(
                expanded_rect.top + 2,
                expanded_rect.bottom - 2,
                mon.top,
                mon.bottom - 1,
            );
            for &y in &ys {
                for &d in &PROBE_OFFSETS {
                    if hits_other_monitor(mon.right + d - 1, y) {
                        return false;
                    }
                }
            }
        }
        DockEdge::None => return false,
    }

    true
}

#[derive(Debug, Clone, PartialEq)]
pub enum DockSnapDecision {
    Docked {
        edge: DockEdge,
        monitor: MonitorRect,
        expanded_rect: PhysRect,
        retracted_rect: PhysRect,
    },
    Floating {
        /// 当从左右纵向模式拖离边缘时，恢复为横向尺寸与位置
        resize_rect: Option<PhysRect>,
    },
}

fn compute_docked_rects(
    mon: &MonitorRect,
    edge: DockEdge,
    win_rect: PhysRect,
    cursor: Option<(i32, i32)>,
    prev_edge: DockEdge,
) -> (PhysRect, PhysRect) {
    let scale = mon.scale.max(1.0);
    let h_w = (DOCK_H_WIDTH * scale).round() as i32;
    let h_h = (DOCK_H_HEIGHT * scale).round() as i32;
    let v_w = (DOCK_V_WIDTH * scale).round() as i32;
    let v_h = (DOCK_V_HEIGHT * scale).round() as i32;
    let peek = (PEEK_LOGICAL * scale).round().max(5.0) as i32;
    let end_pad = (8.0 * scale).round() as i32;

    let cx = (win_rect.left + win_rect.right) / 2;
    let cy = (win_rect.top + win_rect.bottom) / 2;

    match edge {
        DockEdge::Top | DockEdge::Bottom => {
            let raw_x = if prev_edge.is_vertical() {
                cursor.map(|c| c.0).unwrap_or(cx) - h_w / 2
            } else {
                win_rect.left
            };
            let min_x = mon.left + end_pad;
            let max_x = (mon.right - h_w - end_pad).max(min_x);
            let x = raw_x.clamp(min_x, max_x);
            if edge == DockEdge::Top {
                let expanded = PhysRect::new(x, mon.top, h_w, h_h);
                let retracted = PhysRect::new(x, mon.top - h_h + peek, h_w, h_h);
                (expanded, retracted)
            } else {
                let expanded = PhysRect::new(x, mon.bottom - h_h, h_w, h_h);
                let retracted = PhysRect::new(x, mon.bottom - peek, h_w, h_h);
                (expanded, retracted)
            }
        }
        DockEdge::Left | DockEdge::Right => {
            let raw_y = if !prev_edge.is_vertical() {
                cursor.map(|c| c.1).unwrap_or(cy) - v_h / 2
            } else {
                win_rect.top
            };
            let min_y = mon.top + end_pad;
            let max_y = (mon.bottom - v_h - end_pad).max(min_y);
            let y = raw_y.clamp(min_y, max_y);
            if edge == DockEdge::Left {
                let expanded = PhysRect::new(mon.left, y, v_w, v_h);
                let retracted = PhysRect::new(mon.left - v_w + peek, y, v_w, v_h);
                (expanded, retracted)
            } else {
                let expanded = PhysRect::new(mon.right - v_w, y, v_w, v_h);
                let retracted = PhysRect::new(mon.right - peek, y, v_w, v_h);
                (expanded, retracted)
            }
        }
        DockEdge::None => (win_rect, win_rect),
    }
}

fn find_active_monitor_idx(
    monitors: &[MonitorRect],
    win_rect: PhysRect,
    cursor: Option<(i32, i32)>,
) -> Option<usize> {
    if monitors.is_empty() {
        return None;
    }
    if let Some((cx, cy)) = cursor {
        if let Some(idx) = monitors.iter().position(|m| m.contains(cx, cy)) {
            return Some(idx);
        }
    }
    let wcx = (win_rect.left + win_rect.right) / 2;
    let wcy = (win_rect.top + win_rect.bottom) / 2;
    if let Some(idx) = monitors.iter().position(|m| m.contains(wcx, wcy)) {
        return Some(idx);
    }
    // 回退：寻找与窗口重叠面积最大的显示器
    monitors
        .iter()
        .enumerate()
        .max_by_key(|(_, m)| {
            let ox = (win_rect.right.min(m.right) - win_rect.left.max(m.left)).max(0) as i64;
            let oy = (win_rect.bottom.min(m.bottom) - win_rect.top.max(m.top)).max(0) as i64;
            ox * oy
        })
        .map(|(idx, _)| idx)
}

/// 根据拖拽松手后的窗口矩形、鼠标坐标和多显示器布局，判定是否触发真实外边界吸附与横/纵向切换。
pub fn evaluate_dock_snap(
    monitors: &[MonitorRect],
    win_rect: PhysRect,
    cursor: Option<(i32, i32)>,
    prev_edge: DockEdge,
) -> DockSnapDecision {
    let Some(mon_idx) = find_active_monitor_idx(monitors, win_rect, cursor) else {
        return DockSnapDecision::Floating { resize_rect: None };
    };
    let mon = monitors[mon_idx];
    let scale = mon.scale.max(1.0);
    let snap_win = (SNAP_WINDOW_MARGIN_LOGICAL * scale).round() as i32;
    let snap_cur = (SNAP_CURSOR_MARGIN_LOGICAL * scale).round() as i32;

    let candidates = [
        DockEdge::Top,
        DockEdge::Bottom,
        DockEdge::Left,
        DockEdge::Right,
    ];

    let mut best: Option<(i32, DockEdge, PhysRect, PhysRect)> = None;

    for edge in candidates {
        let (d_win, d_cur) = match edge {
            DockEdge::Top => (win_rect.top - mon.top, cursor.map(|c| c.1 - mon.top)),
            DockEdge::Bottom => (mon.bottom - win_rect.bottom, cursor.map(|c| mon.bottom - c.1)),
            DockEdge::Left => (win_rect.left - mon.left, cursor.map(|c| c.0 - mon.left)),
            DockEdge::Right => (mon.right - win_rect.right, cursor.map(|c| mon.right - c.0)),
            DockEdge::None => continue,
        };

        let near_edge = d_win <= snap_win || d_cur.map_or(false, |d| d <= snap_cur);
        if !near_edge {
            continue;
        }

        let (expanded_rect, retracted_rect) =
            compute_docked_rects(&mon, edge, win_rect, cursor, prev_edge);

        if !is_true_outer_boundary(monitors, mon_idx, edge, expanded_rect, retracted_rect) {
            continue;
        }

        // 角落同时贴近两条外边界时，优先以鼠标更贴近的边界为准
        let score = d_cur.unwrap_or(d_win).max(0);
        if best.map_or(true, |(best_score, _, _, _)| score < best_score) {
            best = Some((score, edge, expanded_rect, retracted_rect));
        }
    }

    if let Some((_, edge, expanded_rect, retracted_rect)) = best {
        return DockSnapDecision::Docked {
            edge,
            monitor: mon,
            expanded_rect,
            retracted_rect,
        };
    }

    // 未吸附到任何真实外边界：如果此前是左右纵向形态，恢复为横向悬浮胶囊
    if prev_edge.is_vertical() {
        let h_w = (DOCK_H_WIDTH * scale).round() as i32;
        let h_h = (DOCK_H_HEIGHT * scale).round() as i32;
        let safe_pad = (28.0 * scale).round() as i32;
        let cy = (win_rect.top + win_rect.bottom) / 2;

        let raw_x = match prev_edge {
            DockEdge::Left => win_rect.left.max(mon.left + safe_pad),
            DockEdge::Right => (win_rect.right - h_w).min(mon.right - h_w - safe_pad),
            _ => (win_rect.left + win_rect.right) / 2 - h_w / 2,
        };
        let min_x = mon.left + safe_pad;
        let max_x = (mon.right - h_w - safe_pad).max(min_x);
        let fx = raw_x.clamp(min_x, max_x);

        let raw_y = cursor.map(|c| c.1 - h_h / 2).unwrap_or(cy - h_h / 2);
        let min_y = mon.top + safe_pad;
        let max_y = (mon.bottom - h_h - safe_pad).max(min_y);
        let fy = raw_y.clamp(min_y, max_y);

        return DockSnapDecision::Floating {
            resize_rect: Some(PhysRect::new(fx, fy, h_w, h_h)),
        };
    }

    DockSnapDecision::Floating { resize_rect: None }
}

fn collect_monitors(app: &AppHandle) -> Vec<MonitorRect> {
    app.available_monitors()
        .unwrap_or_default()
        .into_iter()
        .map(|m| {
            let p = m.position();
            let s = m.size();
            MonitorRect {
                left: p.x,
                top: p.y,
                right: p.x + s.width as i32,
                bottom: p.y + s.height as i32,
                scale: m.scale_factor().max(1.0),
            }
        })
        .collect()
}

#[cfg(windows)]
fn read_window_phys_rect(win: &WebviewWindow) -> Option<PhysRect> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;
    let hwnd = win.hwnd().ok()?;
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let ok = unsafe { GetWindowRect(hwnd.0, &mut r) };
    if ok != 0 {
        Some(PhysRect {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        })
    } else {
        None
    }
}

#[cfg(not(windows))]
fn read_window_phys_rect(win: &WebviewWindow) -> Option<PhysRect> {
    let pos = win.outer_position().ok()?;
    let size = win.outer_size().ok()?;
    Some(PhysRect::new(
        pos.x,
        pos.y,
        size.width as i32,
        size.height as i32,
    ))
}

fn emit_dock_state(app: &AppHandle, edge: DockEdge, hidden: bool) {
    let payload = DockStatePayload { edge, hidden };
    let _ = app.emit("dock:state", payload);
}

fn emit_dock_preview(app: &AppHandle, edge: DockEdge) {
    let _ = app.emit("dock:preview", edge);
}

fn emit_dock_morph(app: &AppHandle, phase: &str) {
    let _ = app.emit("dock:morph", phase);
}

/// 横纵形态切换（尺寸改变）：绝不在动画中反复 resize WebView2（避免 DXGI SwapChain 重建卡顿），
/// 改为：GPU 轻盈淡缩（68ms）→ 隐身状态下原子单次 SetWindowPos 改尺寸 → 切换新方向并 GPU 弹性展开！
async fn animate_dock_morph(
    app: &AppHandle,
    session_epoch: u64,
    to: PhysRect,
    next_edge: DockEdge,
) -> bool {
    let anim_id = DOCK_ANIM_EPOCH.fetch_add(1, Ordering::SeqCst) + 1;
    emit_dock_morph(app, "out");
    tokio::time::sleep(Duration::from_millis(MORPH_OUT_MS)).await;

    if DOCK_SESSION_EPOCH.load(Ordering::SeqCst) != session_epoch
        || DOCK_ANIM_EPOCH.load(Ordering::SeqCst) != anim_id
        || DOCK_DRAGGING.load(Ordering::SeqCst)
    {
        emit_dock_morph(app, "idle");
        return false;
    }

    let app_main = app.clone();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let _ = app.run_on_main_thread(move || {
        if let Some(win) = app_main.get_webview_window(DOCK_LABEL) {
            set_window_rect_topmost(&win, to);
        }
        let _ = tx.send(());
    });
    let _ = rx.await;

    emit_dock_state(app, next_edge, false);
    emit_dock_morph(app, "in");
    true
}

fn cursor_in_trigger_zone(
    cx: i32,
    cy: i32,
    edge: DockEdge,
    mon: &MonitorRect,
    expanded: &PhysRect,
) -> bool {
    let scale = mon.scale.max(1.0);
    let band = (TRIGGER_BAND_LOGICAL * scale).round().max(5.0) as i32;
    let half_h = ((PILL_H_LENGTH_LOGICAL * 0.5 + PILL_HIT_SLOP_LOGICAL) * scale).round() as i32;
    let half_v = ((PILL_V_LENGTH_LOGICAL * 0.5 + PILL_HIT_SLOP_LOGICAL) * scale).round() as i32;
    let center_x = (expanded.left + expanded.right) / 2;
    let center_y = (expanded.top + expanded.bottom) / 2;
    match edge {
        DockEdge::Top => {
            cx >= center_x - half_h
                && cx <= center_x + half_h
                && cy >= mon.top
                && cy <= mon.top + band
        }
        DockEdge::Bottom => {
            cx >= center_x - half_h
                && cx <= center_x + half_h
                && cy >= mon.bottom - band
                && cy <= mon.bottom
        }
        DockEdge::Left => {
            cy >= center_y - half_v
                && cy <= center_y + half_v
                && cx >= mon.left
                && cx <= mon.left + band
        }
        DockEdge::Right => {
            cy >= center_y - half_v
                && cy <= center_y + half_v
                && cx >= mon.right - band
                && cx <= mon.right
        }
        DockEdge::None => false,
    }
}

/// 基于真实耗时的高帧率纯位移滑动动画（SWP_NOSIZE，零 WebView2 重绘开销，适配 60~144Hz 屏幕）。
async fn animate_dock_slide_with_duration(
    app: &AppHandle,
    session_epoch: u64,
    from: PhysRect,
    to: PhysRect,
    duration_ms: u64,
    abort_on_cursor_in: Option<(PhysRect, i32)>,
) -> bool {
    if from.left == to.left && from.top == to.top {
        return true;
    }
    let anim_id = DOCK_ANIM_EPOCH.fetch_add(1, Ordering::SeqCst) + 1;
    let duration = Duration::from_millis(duration_ms.max(16));
    let started = Instant::now();
    let mut last_x = from.left;
    let mut last_y = from.top;

    loop {
        if DOCK_SESSION_EPOCH.load(Ordering::SeqCst) != session_epoch
            || DOCK_ANIM_EPOCH.load(Ordering::SeqCst) != anim_id
            || DOCK_DRAGGING.load(Ordering::SeqCst)
        {
            return false;
        }
        if let Some((keep_rect, keep_margin)) = abort_on_cursor_in {
            if let Some((cx, cy)) = get_cursor_pos() {
                if keep_rect.contains_with_margin(cx, cy, keep_margin) {
                    return false;
                }
            }
        }
        let t = (started.elapsed().as_secs_f64() / duration.as_secs_f64()).min(1.0);
        // cubic ease-out
        let eased = 1.0 - (1.0 - t).powi(3);
        let x = (from.left as f64 + (to.left - from.left) as f64 * eased).round() as i32;
        let y = (from.top as f64 + (to.top - from.top) as f64 * eased).round() as i32;

        if x != last_x || y != last_y {
            last_x = x;
            last_y = y;
            let app_main = app.clone();
            let _ = app.run_on_main_thread(move || {
                if let Some(win) = app_main.get_webview_window(DOCK_LABEL) {
                    set_window_pos_topmost(&win, x, y);
                }
            });
        }
        if t >= 1.0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(6)).await;
    }

    DOCK_SESSION_EPOCH.load(Ordering::SeqCst) == session_epoch
        && DOCK_ANIM_EPOCH.load(Ordering::SeqCst) == anim_id
        && !DOCK_DRAGGING.load(Ordering::SeqCst)
}

async fn animate_dock_slide(
    app: &AppHandle,
    session_epoch: u64,
    from: PhysRect,
    to: PhysRect,
    abort_on_cursor_in: Option<(PhysRect, i32)>,
) -> bool {
    animate_dock_slide_with_duration(app, session_epoch, from, to, ANIM_DURATION_MS, abort_on_cursor_in).await
}

async fn handle_snap_evaluation(
    app: &AppHandle,
    session_epoch: u64,
    cached_monitors: Option<&[MonitorRect]>,
) {
    let Some(win) = app.get_webview_window(DOCK_LABEL) else {
        return;
    };
    let Some(win_rect) = read_window_phys_rect(&win) else {
        return;
    };
    let owned_monitors;
    let monitors: &[MonitorRect] = match cached_monitors {
        Some(m) => m,
        None => {
            owned_monitors = collect_monitors(app);
            &owned_monitors
        }
    };
    let cursor = get_cursor_pos();

    let prev_edge = {
        let guard = runtime_state().lock().unwrap_or_else(|e| e.into_inner());
        guard.edge
    };

    match evaluate_dock_snap(monitors, win_rect, cursor, prev_edge) {
        DockSnapDecision::Docked {
            edge,
            monitor,
            expanded_rect,
            retracted_rect,
        } => {
            let need_resize = win_rect.width() != expanded_rect.width()
                || win_rect.height() != expanded_rect.height();
            {
                let mut guard = runtime_state().lock().unwrap_or_else(|e| e.into_inner());
                guard.edge = edge;
                guard.hidden = false;
                guard.monitor = Some(monitor);
                guard.expanded_rect = Some(expanded_rect);
                guard.retracted_rect = Some(retracted_rect);
            }
            if need_resize {
                let _ = animate_dock_morph(app, session_epoch, expanded_rect, edge).await;
            } else {
                emit_dock_state(app, edge, false);
                let _ = animate_dock_slide_with_duration(
                    app,
                    session_epoch,
                    win_rect,
                    expanded_rect,
                    SNAP_SLIDE_DURATION_MS,
                    None,
                )
                .await;
                emit_dock_morph(app, "snap");
            }
        }
        DockSnapDecision::Floating { resize_rect } => {
            {
                let mut guard = runtime_state().lock().unwrap_or_else(|e| e.into_inner());
                guard.edge = DockEdge::None;
                guard.hidden = false;
                guard.monitor = None;
                guard.expanded_rect = None;
                guard.retracted_rect = None;
            }
            if let Some(rect) = resize_rect {
                let _ = animate_dock_morph(app, session_epoch, rect, DockEdge::None).await;
            } else {
                emit_dock_state(app, DockEdge::None, false);
            }
        }
    }
}

/// 启动迷你工具栏的拖拽监听与桌边自动缩进/触边展开控制器（必须在创建 dock 窗口后调用）。
pub fn start_dock_controller(app: &AppHandle, win: &WebviewWindow) {
    let epoch = DOCK_SESSION_EPOCH.fetch_add(1, Ordering::SeqCst) + 1;
    DOCK_ANIM_EPOCH.fetch_add(1, Ordering::SeqCst);
    DOCK_DRAGGING.store(false, Ordering::SeqCst);
    DOCK_SNAP_PENDING.store(false, Ordering::SeqCst);
    DOCK_FORCE_EXPAND.store(false, Ordering::SeqCst);

    if let Ok(mut guard) = runtime_state().lock() {
        *guard = DockRuntimeState::default();
    }

    #[cfg(windows)]
    if let Ok(hwnd) = win.hwnd() {
        attach_dock_drag_subclass_raw(hwnd.0);
    }

    emit_dock_state(app, DockEdge::None, false);
    emit_dock_preview(app, DockEdge::None);

    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut hover_since: Option<Instant> = None;
        let mut leave_since: Option<Instant> = None;
        let mut last_preview_edge = DockEdge::None;
        let mut cached_drag_monitors: Option<Vec<MonitorRect>> = None;

        loop {
            if DOCK_SESSION_EPOCH.load(Ordering::SeqCst) != epoch {
                break;
            }
            if app_handle.get_webview_window(DOCK_LABEL).is_none() {
                break;
            }

            if DOCK_SNAP_PENDING.swap(false, Ordering::SeqCst) {
                hover_since = None;
                leave_since = None;
                if last_preview_edge != DockEdge::None {
                    last_preview_edge = DockEdge::None;
                    emit_dock_preview(&app_handle, DockEdge::None);
                }
                let cached = cached_drag_monitors.take();
                handle_snap_evaluation(&app_handle, epoch, cached.as_deref()).await;
            }

            if DOCK_DRAGGING.load(Ordering::SeqCst) {
                hover_since = None;
                leave_since = None;
                let monitors = cached_drag_monitors.get_or_insert_with(|| collect_monitors(&app_handle));
                if let Some(win) = app_handle.get_webview_window(DOCK_LABEL) {
                    if let Some(win_rect) = read_window_phys_rect(&win) {
                        let cursor = get_cursor_pos();
                        let prev_edge = {
                            let guard = runtime_state().lock().unwrap_or_else(|e| e.into_inner());
                            guard.edge
                        };
                        let preview_edge = match evaluate_dock_snap(monitors, win_rect, cursor, prev_edge) {
                            DockSnapDecision::Docked { edge, .. } => edge,
                            DockSnapDecision::Floating { .. } => DockEdge::None,
                        };
                        if preview_edge != last_preview_edge {
                            last_preview_edge = preview_edge;
                            emit_dock_preview(&app_handle, preview_edge);
                        }
                    }
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(DRAG_POLL_INTERVAL_MS)) => {}
                    _ = wake_notify().notified() => {}
                }
                continue;
            } else {
                cached_drag_monitors = None;
                if last_preview_edge != DockEdge::None {
                    last_preview_edge = DockEdge::None;
                    emit_dock_preview(&app_handle, DockEdge::None);
                }
            }

            let snapshot = {
                let guard = runtime_state().lock().unwrap_or_else(|e| e.into_inner());
                guard.clone()
            };

            if snapshot.edge != DockEdge::None {
                if let (Some(mon), Some(expanded), Some(retracted)) =
                    (snapshot.monitor, snapshot.expanded_rect, snapshot.retracted_rect)
                {
                    let force_expand = DOCK_FORCE_EXPAND.swap(false, Ordering::SeqCst);
                    let cursor = get_cursor_pos();
                    let lbutton = is_left_mouse_down();

                    if snapshot.hidden {
                        let in_trigger = cursor
                            .map(|(cx, cy)| cursor_in_trigger_zone(cx, cy, snapshot.edge, &mon, &expanded))
                            .unwrap_or(false);

                        let should_expand = if force_expand {
                            true
                        } else if in_trigger && !lbutton {
                            let since = hover_since.get_or_insert_with(Instant::now);
                            since.elapsed() >= Duration::from_millis(EXPAND_HOVER_DELAY_MS)
                        } else {
                            hover_since = None;
                            false
                        };

                        if should_expand {
                            hover_since = None;
                            leave_since = None;
                            if let Ok(mut guard) = runtime_state().lock() {
                                if guard.edge == snapshot.edge {
                                    guard.hidden = false;
                                }
                            }
                            emit_dock_state(&app_handle, snapshot.edge, false);
                            let cur_rect = app_handle
                                .get_webview_window(DOCK_LABEL)
                                .and_then(|w| read_window_phys_rect(&w))
                                .unwrap_or(retracted);
                            let _ = animate_dock_slide(&app_handle, epoch, cur_rect, expanded, None).await;
                        }
                    } else {
                        let keep_margin =
                            (KEEP_OPEN_MARGIN_LOGICAL * mon.scale.max(1.0)).round() as i32;
                        let in_expanded = cursor
                            .map(|(cx, cy)| expanded.contains_with_margin(cx, cy, keep_margin))
                            .unwrap_or(false);

                        if in_expanded || lbutton {
                            leave_since = None;
                        } else {
                            let since = leave_since.get_or_insert_with(Instant::now);
                            if since.elapsed() >= Duration::from_millis(RETRACT_LEAVE_DELAY_MS) {
                                leave_since = None;
                                if let Ok(mut guard) = runtime_state().lock() {
                                    if guard.edge == snapshot.edge {
                                        guard.hidden = true;
                                    }
                                }
                                emit_dock_state(&app_handle, snapshot.edge, true);
                                let cur_rect = app_handle
                                    .get_webview_window(DOCK_LABEL)
                                    .and_then(|w| read_window_phys_rect(&w))
                                    .unwrap_or(expanded);
                                let completed = animate_dock_slide(
                                    &app_handle,
                                    epoch,
                                    cur_rect,
                                    retracted,
                                    Some((expanded, keep_margin)),
                                )
                                .await;
                                // 若缩进动画中途被打断（例如用户开始拖动或光标重新移回），平滑恢复展开态
                                if !completed {
                                    if let Ok(mut guard) = runtime_state().lock() {
                                        if guard.edge == snapshot.edge {
                                            guard.hidden = false;
                                        }
                                    }
                                    emit_dock_state(&app_handle, snapshot.edge, false);
                                    if !DOCK_DRAGGING.load(Ordering::SeqCst) {
                                        let now_rect = app_handle
                                            .get_webview_window(DOCK_LABEL)
                                            .and_then(|w| read_window_phys_rect(&w))
                                            .unwrap_or(retracted);
                                        let _ = animate_dock_slide(
                                            &app_handle,
                                            epoch,
                                            now_rect,
                                            expanded,
                                            None,
                                        )
                                        .await;
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                DOCK_FORCE_EXPAND.store(false, Ordering::SeqCst);
                hover_since = None;
                leave_since = None;
            }

            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(POLL_INTERVAL_MS)) => {}
                _ = wake_notify().notified() => {}
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(left: i32, top: i32, w: i32, h: i32) -> MonitorRect {
        MonitorRect {
            left,
            top,
            right: left + w,
            bottom: top + h,
            scale: 1.0,
        }
    }

    #[test]
    fn single_monitor_all_four_edges_dock_with_correct_orientation() {
        let monitors = vec![mon(0, 0, 1920, 1080)];
        let hw = DOCK_H_WIDTH as i32;
        let hh = DOCK_H_HEIGHT as i32;
        let vw = DOCK_V_WIDTH as i32;
        let vh = DOCK_V_HEIGHT as i32;

        // Top -> Horizontal
        let top_res = evaluate_dock_snap(
            &monitors,
            PhysRect::new(700, 4, hw, hh),
            Some((850, 12)),
            DockEdge::None,
        );
        assert!(matches!(
            top_res,
            DockSnapDecision::Docked {
                edge: DockEdge::Top,
                expanded_rect,
                ..
            } if expanded_rect.width() == hw && expanded_rect.height() == hh && expanded_rect.top == 0
        ));

        // Bottom -> Horizontal
        let bottom_res = evaluate_dock_snap(
            &monitors,
            PhysRect::new(700, 1034, hw, hh),
            Some((850, 1072)),
            DockEdge::None,
        );
        assert!(matches!(
            bottom_res,
            DockSnapDecision::Docked {
                edge: DockEdge::Bottom,
                expanded_rect,
                ..
            } if expanded_rect.width() == hw && expanded_rect.height() == hh && expanded_rect.bottom == 1080
        ));

        // Left -> Vertical
        let left_res = evaluate_dock_snap(
            &monitors,
            PhysRect::new(5, 400, hw, hh),
            Some((10, 420)),
            DockEdge::None,
        );
        assert!(matches!(
            left_res,
            DockSnapDecision::Docked {
                edge: DockEdge::Left,
                expanded_rect,
                ..
            } if expanded_rect.width() == vw && expanded_rect.height() == vh && expanded_rect.left == 0
        ));

        // Right -> Vertical
        let right_res = evaluate_dock_snap(
            &monitors,
            PhysRect::new(1920 - hw - 6, 400, hw, hh),
            Some((1914, 420)),
            DockEdge::None,
        );
        assert!(matches!(
            right_res,
            DockSnapDecision::Docked {
                edge: DockEdge::Right,
                expanded_rect,
                ..
            } if expanded_rect.width() == vw && expanded_rect.height() == vh && expanded_rect.right == 1920
        ));
    }

    #[test]
    fn dual_side_by_side_monitors_ignore_shared_seam_and_dock_outer_edges() {
        let monitors = vec![mon(0, 0, 1920, 1080), mon(1920, 0, 1920, 1080)];

        // Right edge of left monitor (shared seam at x = 1920) -> MUST NOT dock
        let seam_left = evaluate_dock_snap(
            &monitors,
            PhysRect::new(1496, 400, 424, 42),
            Some((1916, 420)),
            DockEdge::None,
        );
        assert!(matches!(
            seam_left,
            DockSnapDecision::Floating { resize_rect: None }
        ));

        // Left edge of right monitor (shared seam at x = 1920) -> MUST NOT dock
        let seam_right = evaluate_dock_snap(
            &monitors,
            PhysRect::new(1922, 400, 424, 42),
            Some((1924, 420)),
            DockEdge::None,
        );
        assert!(matches!(
            seam_right,
            DockSnapDecision::Floating { resize_rect: None }
        ));

        // Outer left of left monitor -> Docks Left (Vertical)
        let outer_left = evaluate_dock_snap(
            &monitors,
            PhysRect::new(2, 400, 424, 42),
            Some((6, 420)),
            DockEdge::None,
        );
        assert!(matches!(
            outer_left,
            DockSnapDecision::Docked {
                edge: DockEdge::Left,
                ..
            }
        ));

        // Outer right of right monitor -> Docks Right (Vertical)
        let outer_right = evaluate_dock_snap(
            &monitors,
            PhysRect::new(3416, 400, 424, 42),
            Some((3835, 420)),
            DockEdge::None,
        );
        assert!(matches!(
            outer_right,
            DockSnapDecision::Docked {
                edge: DockEdge::Right,
                ..
            }
        ));
    }

    #[test]
    fn stacked_monitors_ignore_horizontal_seam() {
        let monitors = vec![mon(0, -1080, 1920, 1080), mon(0, 0, 1920, 1080)];

        // Bottom of top monitor (y = 0) -> shared seam, MUST NOT dock
        let seam_top = evaluate_dock_snap(
            &monitors,
            PhysRect::new(700, -44, 424, 42),
            Some((900, -4)),
            DockEdge::None,
        );
        assert!(matches!(
            seam_top,
            DockSnapDecision::Floating { resize_rect: None }
        ));

        // Top of bottom monitor (y = 0) -> shared seam, MUST NOT dock
        let seam_bottom = evaluate_dock_snap(
            &monitors,
            PhysRect::new(700, 2, 424, 42),
            Some((900, 5)),
            DockEdge::None,
        );
        assert!(matches!(
            seam_bottom,
            DockSnapDecision::Floating { resize_rect: None }
        ));

        // Outer top of top monitor (y = -1080) -> Docks Top
        let outer_top = evaluate_dock_snap(
            &monitors,
            PhysRect::new(700, -1078, 424, 42),
            Some((900, -1074)),
            DockEdge::None,
        );
        assert!(matches!(
            outer_top,
            DockSnapDecision::Docked {
                edge: DockEdge::Top,
                ..
            }
        ));
    }

    #[test]
    fn dragging_vertical_dock_away_restores_horizontal() {
        let monitors = vec![mon(0, 0, 1920, 1080)];
        let hw = DOCK_H_WIDTH as i32;
        let hh = DOCK_H_HEIGHT as i32;
        let vw = DOCK_V_WIDTH as i32;
        let vh = DOCK_V_HEIGHT as i32;
        let res = evaluate_dock_snap(
            &monitors,
            PhysRect::new(260, 300, vw, vh),
            Some((288, 420)),
            DockEdge::Left,
        );
        assert!(matches!(
            res,
            DockSnapDecision::Floating {
                resize_rect: Some(r)
            } if r.width() == hw && r.height() == hh
        ));
    }

    #[test]
    fn trigger_zone_matches_visible_edge_pill_not_full_dock_span() {
        let m = mon(0, 0, 1920, 1080);

        // Top edge: expanded dock spans x=800..1120 (center=960), visible pill is 80px centered (920..1000)
        let top_expanded = PhysRect::new(800, 0, 320, 40);
        assert!(cursor_in_trigger_zone(960, 3, DockEdge::Top, &m, &top_expanded));
        assert!(cursor_in_trigger_zone(920, 7, DockEdge::Top, &m, &top_expanded));
        assert!(!cursor_in_trigger_zone(850, 3, DockEdge::Top, &m, &top_expanded));
        assert!(!cursor_in_trigger_zone(1070, 3, DockEdge::Top, &m, &top_expanded));
        assert!(!cursor_in_trigger_zone(960, 10, DockEdge::Top, &m, &top_expanded));

        // Right edge: expanded dock spans y=380..700 (center=540), visible pill is 64px centered (508..572)
        let right_expanded = PhysRect::new(1880, 380, 40, 320);
        assert!(cursor_in_trigger_zone(1917, 540, DockEdge::Right, &m, &right_expanded));
        assert!(cursor_in_trigger_zone(1913, 508, DockEdge::Right, &m, &right_expanded));
        assert!(!cursor_in_trigger_zone(1917, 420, DockEdge::Right, &m, &right_expanded));
        assert!(!cursor_in_trigger_zone(1917, 660, DockEdge::Right, &m, &right_expanded));
        assert!(!cursor_in_trigger_zone(1908, 540, DockEdge::Right, &m, &right_expanded));
    }

    #[test]
    fn staggered_monitors_block_overlap_seam_but_allow_true_dead_end_wall() {
        // Left monitor 2560x1440, right monitor 1920x1080 aligned at bottom (y = 360..1440)
        let monitors = vec![mon(0, 0, 2560, 1440), mon(2560, 360, 1920, 1080)];

        // Right edge of left monitor at y = 700 (adjacent to right monitor) -> MUST NOT dock
        let shared = evaluate_dock_snap(
            &monitors,
            PhysRect::new(2136, 700, 424, 42),
            Some((2556, 720)),
            DockEdge::None,
        );
        assert!(matches!(
            shared,
            DockSnapDecision::Floating { resize_rect: None }
        ));

        // Right edge of left monitor at y = 260 (vertical dock would span 98..422, overlapping right monitor y>=360) -> MUST NOT dock
        let overlapping_corner = evaluate_dock_snap(
            &monitors,
            PhysRect::new(2136, 240, 424, 42),
            Some((2556, 260)),
            DockEdge::None,
        );
        assert!(matches!(
            overlapping_corner,
            DockSnapDecision::Floating { resize_rect: None }
        ));

        // Top-right dead-end wall of left monitor at y = 120 (vertical dock 8..332, strictly above right monitor y=360) -> Allowed
        let dead_end = evaluate_dock_snap(
            &monitors,
            PhysRect::new(2136, 100, 424, 42),
            Some((2556, 120)),
            DockEdge::None,
        );
        assert!(matches!(
            dead_end,
            DockSnapDecision::Docked {
                edge: DockEdge::Right,
                ..
            }
        ));
    }
}
