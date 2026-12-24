use std::time::{Duration, Instant};

use tracing::{info, warn};

/// 划词结果状态：
/// - `Text`：确实读到选中文本；
/// - `Empty`：所有方案均未读到选中文本 → 打开空白词典。
#[derive(Debug, PartialEq, Eq)]
pub enum SelectionCapture {
    Text(String),
    Empty,
}

/// UI Automation 内部探测结果：区分「读到文本」「焦点支持选区但为空」「不支持或失败」，
/// 用于在日志中清晰定位分支；无论 Empty 还是 Unsupported 都会回落到 Ctrl+C 兜底，
/// 避免虚拟编辑器（VS Code/飞书/Notion 等隐藏 textarea）、焦点与划词区分离（聊天/网页输入框）
/// 或 Chromium 懒加载无障碍树导致误判空选区而漏抓。
#[cfg(windows)]
#[derive(Debug)]
enum UiaProbe {
    Text(String),
    Empty,
    Unsupported,
}

/// 无全局钩子安全划词读取。
///
/// 1. 优先走 **UI Automation**（独立 MTA 线程 + 限时等待，支持焦点元素、`TextChildPattern`
///    文本容器及同进程祖先节点回溯）：直接读取选区，不碰键盘与剪贴板；
/// 2. UIA 未取到非空文本时，统一回落到 **安全模拟 `Ctrl+C` + 剪贴板重试读取** 方案，
///    注入前先用 `Ctrl` 屏蔽 `Alt`/`Win` 释放引发的目标窗口菜单栏激活，读取时对剪贴板锁与
///    `EmptyClipboard` 瞬态空窗做短退避重试，并在读取后尽量还原原剪贴板文本。
#[cfg(windows)]
pub fn capture_selection() -> SelectionCapture {
    let started = Instant::now();
    match uia_selection_with_timeout(Duration::from_millis(320)) {
        UiaProbe::Text(text) => {
            info!(
                "划词成功：UI Automation 读到 {} 个字符（{}ms）",
                text.chars().count(),
                started.elapsed().as_millis()
            );
            SelectionCapture::Text(text)
        }
        UiaProbe::Empty => {
            info!(
                "划词：UI Automation 返回空选区（{}ms），回落到 Ctrl+C 方案复核",
                started.elapsed().as_millis()
            );
            capture_selection_via_clipboard()
        }
        UiaProbe::Unsupported => {
            info!(
                "划词：UI Automation 未取到选区（{}ms），改用 Ctrl+C 方案",
                started.elapsed().as_millis()
            );
            capture_selection_via_clipboard()
        }
    }
}

/// RAII 守护：仅在当前线程由本次调用成功初始化 COM 时执行 `CoUninitialize`，
/// 且必须声明在所有 COM 接口对象之前，确保 COM 对象先于 `CoUninitialize` 释放。
#[cfg(windows)]
struct ComMtaGuard {
    initialized: bool,
}

#[cfg(windows)]
impl ComMtaGuard {
    unsafe fn enter() -> Self {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        Self {
            initialized: hr.is_ok(),
        }
    }
}

#[cfg(windows)]
impl Drop for ComMtaGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

/// 尝试从单个 UIA 元素的 `TextPattern` 读取选中文本（限制最大读取字符数以防大文档跨进程卡顿）。
#[cfg(windows)]
unsafe fn read_element_text_pattern(
    element: &windows::Win32::UI::Accessibility::IUIAutomationElement,
) -> Option<Result<String, ()>> {
    use windows::Win32::UI::Accessibility::{IUIAutomationTextPattern, UIA_TextPatternId};

    const MAX_UIA_CHARS: i32 = 2048;

    let Ok(pattern) = element.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
    else {
        return None;
    };
    let Ok(ranges) = pattern.GetSelection() else {
        return None;
    };
    let count = ranges.Length().unwrap_or(0);
    if count == 0 {
        return Some(Err(()));
    }

    let mut collected = String::new();
    for index in 0..count {
        if let Ok(range) = ranges.GetElement(index) {
            if let Ok(text) = range.GetText(MAX_UIA_CHARS) {
                collected.push_str(&text.to_string());
                if collected.chars().count() >= MAX_UIA_CHARS as usize {
                    break;
                }
            }
        }
    }

    let cleaned = sanitize_selection(&collected);
    if cleaned.is_empty() {
        Some(Err(()))
    } else {
        Some(Ok(cleaned))
    }
}

/// 通过 UI Automation 读取焦点元素（及其文本容器/同进程近邻祖先）的文本选区。
#[cfg(windows)]
fn uia_selection() -> UiaProbe {
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, CUIAutomation8, IUIAutomation, IUIAutomation2,
        IUIAutomationTextChildPattern, UIA_TextChildPatternId,
    };

    const MAX_ANCESTOR_HOPS: usize = 4;

    unsafe {
        let _com = ComMtaGuard::enter();

        // 优先使用 CUIAutomation8（支持设置跨进程超时，避免第三方无障碍提供者长时间挂起）
        let automation: IUIAutomation = if let Ok(auto2) =
            CoCreateInstance::<_, IUIAutomation2>(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
        {
            let _ = auto2.SetConnectionTimeout(200);
            let _ = auto2.SetTransactionTimeout(260);
            match windows::core::Interface::cast::<IUIAutomation>(&auto2) {
                Ok(auto) => auto,
                Err(_) => return UiaProbe::Unsupported,
            }
        } else if let Ok(auto) =
            CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
        {
            auto
        } else {
            return UiaProbe::Unsupported;
        };

        let Ok(focused) = automation.GetFocusedElement() else {
            return UiaProbe::Unsupported;
        };

        let mut saw_empty_pattern = false;

        // 1. 直接检查焦点元素自身的 TextPattern
        match read_element_text_pattern(&focused) {
            Some(Ok(text)) => return UiaProbe::Text(text),
            Some(Err(())) => saw_empty_pattern = true,
            None => {}
        }

        // 2. 若焦点位于文本子节点（如网页链接/span），通过 TextChildPattern 找回宿主文本容器
        if let Ok(child_pat) =
            focused.GetCurrentPatternAs::<IUIAutomationTextChildPattern>(UIA_TextChildPatternId)
        {
            if let Ok(container) = child_pat.TextContainer() {
                match read_element_text_pattern(&container) {
                    Some(Ok(text)) => return UiaProbe::Text(text),
                    Some(Err(())) => saw_empty_pattern = true,
                    None => {}
                }
            }
        }

        // 3. 沿同进程父链向上检查有限层级（兼容 Chromium/Edge/Firefox/WPF 中焦点落在子控件的场景）
        let focused_pid = focused.CurrentProcessId().unwrap_or(0);
        if focused_pid != 0 {
            if let Ok(walker) = automation.ControlViewWalker() {
                let mut current = focused;
                for _ in 0..MAX_ANCESTOR_HOPS {
                    let Ok(parent) = walker.GetParentElement(&current) else {
                        break;
                    };
                    if parent.CurrentProcessId().unwrap_or(0) != focused_pid {
                        break;
                    }
                    match read_element_text_pattern(&parent) {
                        Some(Ok(text)) => return UiaProbe::Text(text),
                        Some(Err(())) => saw_empty_pattern = true,
                        None => {}
                    }
                    current = parent;
                }
            }
        }

        if saw_empty_pattern {
            UiaProbe::Empty
        } else {
            UiaProbe::Unsupported
        }
    }
}

/// UIA 调用可能因第三方无障碍提供者卡住，放到独立线程并限时等待，超时即降级。
#[cfg(windows)]
fn uia_selection_with_timeout(timeout: Duration) -> UiaProbe {
    let (sender, receiver) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("litekit-uia".into())
        .spawn(move || {
            let _ = sender.send(uia_selection());
        });
    if spawned.is_err() {
        return UiaProbe::Unsupported;
    }
    match receiver.recv_timeout(timeout) {
        Ok(value) => value,
        Err(_) => {
            warn!(
                "划词：UI Automation 超过 {}ms 未返回，改用剪贴板方案",
                timeout.as_millis()
            );
            UiaProbe::Unsupported
        }
    }
}

#[cfg(not(windows))]
pub fn capture_selection() -> SelectionCapture {
    SelectionCapture::Empty
}

/// 读取剪贴板文本并在遇到短暂占用锁或 `EmptyClipboard` 空窗时做短退避重试。
#[cfg(windows)]
fn read_clipboard_text_with_retry(
    clipboard: &mut arboard::Clipboard,
    max_attempts: usize,
    require_non_empty: bool,
) -> Result<String, String> {
    let mut last_err = String::new();
    for idx in 0..max_attempts {
        match clipboard.get_text() {
            Ok(raw) => {
                if !require_non_empty || !sanitize_selection(&raw).is_empty() {
                    return Ok(raw);
                }
                last_err = "剪贴板文本暂为空".into();
            }
            Err(error) => {
                last_err = error.to_string();
            }
        }
        if idx + 1 < max_attempts {
            let delay_ms = 10 + (idx as u64) * 8;
            std::thread::sleep(Duration::from_millis(delay_ms.min(35)));
        }
    }
    Err(last_err)
}

/// 兜底方案：安全模拟 `Ctrl+C` 后轮询并重试读取剪贴板（兼容不支持 UIA 或虚拟选区的程序）。
#[cfg(windows)]
fn capture_selection_via_clipboard() -> SelectionCapture {
    use arboard::Clipboard;
    use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
        KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, VK_CONTROL, VK_LCONTROL,
        VK_LMENU, VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN,
    };

    const VK_C: u16 = 0x43;
    const ATTEMPTS: usize = 2;
    const WAIT_AFTER_MOD_MS: u64 = 28;
    const WAIT_C_HOLD_MS: u64 = 12;
    const WAIT_FOR_CLIPBOARD_MS: [u64; ATTEMPTS] = [220, 160];
    const RETRY_DELAY_MS: u64 = 55;

    let mut clipboard = match Clipboard::new() {
        Ok(clipboard) => clipboard,
        Err(error) => {
            warn!("划词失败：无法打开剪贴板（可能被其它程序占用）: {error}");
            return SelectionCapture::Empty;
        }
    };
    let prev_text = read_clipboard_text_with_retry(&mut clipboard, 2, false).ok();

    let make_key = |vk: u16, extra_flags: u32| {
        let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) as u16 };
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: extra_flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    };

    let is_down = |vk: u16| unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 };

    let send_events = |events: &[INPUT]| -> bool {
        if events.is_empty() {
            return true;
        }
        let sent = unsafe {
            SendInput(
                events.len() as u32,
                events.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            )
        };
        sent as usize == events.len()
    };

    for attempt in 1..=ATTEMPTS {
        let seq_before = unsafe { GetClipboardSequenceNumber() };

        // 1. 先按下 Left Ctrl，再释放当前实际处于按下态的 Alt/Shift/Win：
        //    - 按 Alt+3 触发热键时，RegisterHotKey 会吞掉 '3'，若直接单独抬起 Alt 会触发目标软件菜单栏（SC_KEYMENU）；
        //    - 先注入 Ctrl 按下再释放 Alt/Win（MenuMask 技巧）可屏蔽菜单栏/开始菜单弹出，同时直接进入 Ctrl 组合态。
        let alt_l = is_down(VK_LMENU);
        let alt_r = is_down(VK_RMENU);
        let shift_l = is_down(VK_LSHIFT);
        let shift_r = is_down(VK_RSHIFT);
        let win_l = is_down(VK_LWIN);
        let win_r = is_down(VK_RWIN);
        let ctrl_held = is_down(VK_LCONTROL) || is_down(VK_RCONTROL);

        let mut prep: Vec<INPUT> = Vec::with_capacity(8);
        let mut injected_lctrl = false;
        if !ctrl_held {
            prep.push(make_key(VK_LCONTROL, 0));
            injected_lctrl = true;
        }
        if alt_l {
            prep.push(make_key(VK_LMENU, KEYEVENTF_KEYUP));
        }
        if alt_r {
            prep.push(make_key(VK_RMENU, KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY));
        }
        if shift_l {
            prep.push(make_key(VK_LSHIFT, KEYEVENTF_KEYUP));
        }
        if shift_r {
            prep.push(make_key(VK_RSHIFT, KEYEVENTF_KEYUP));
        }
        if win_l {
            prep.push(make_key(VK_LWIN, KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY));
        }
        if win_r {
            prep.push(make_key(VK_RWIN, KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY));
        }

        if !send_events(&prep) {
            warn!("划词失败：修饰键状态切换被系统拦截");
            if injected_lctrl {
                let _ = send_events(&[make_key(VK_LCONTROL, KEYEVENTF_KEYUP)]);
            }
            return SelectionCapture::Empty;
        }
        std::thread::sleep(Duration::from_millis(WAIT_AFTER_MOD_MS));

        // 2. 若在等待间隙用户松开了原本按住的 Ctrl，补按一次 Left Ctrl 确保形成完整 Ctrl+C
        let mut press_c: Vec<INPUT> = Vec::with_capacity(2);
        if !is_down(VK_CONTROL) {
            press_c.push(make_key(VK_LCONTROL, 0));
            injected_lctrl = true;
        }
        press_c.push(make_key(VK_C, 0));

        if !send_events(&press_c) {
            warn!("划词失败：Ctrl+C 按下注入被系统拦截");
            if injected_lctrl {
                let _ = send_events(&[make_key(VK_LCONTROL, KEYEVENTF_KEYUP)]);
            }
            return SelectionCapture::Empty;
        }
        std::thread::sleep(Duration::from_millis(WAIT_C_HOLD_MS));

        let mut release_c: Vec<INPUT> = Vec::with_capacity(2);
        release_c.push(make_key(VK_C, KEYEVENTF_KEYUP));
        if injected_lctrl {
            release_c.push(make_key(VK_LCONTROL, KEYEVENTF_KEYUP));
        }
        let _ = send_events(&release_c);

        // 3. 轮询剪贴板序列号变化
        let wait_ms = WAIT_FOR_CLIPBOARD_MS[attempt - 1];
        let started = Instant::now();
        let mut changed = false;
        while started.elapsed() < Duration::from_millis(wait_ms) {
            std::thread::sleep(Duration::from_millis(10));
            if unsafe { GetClipboardSequenceNumber() } != seq_before {
                changed = true;
                break;
            }
        }

        if !changed {
            if attempt < ATTEMPTS {
                std::thread::sleep(Duration::from_millis(RETRY_DELAY_MS));
                continue;
            }
            warn!(
                "划词失败：{} 次注入 Ctrl+C 后剪贴板序列号均未变化（前台程序未响应复制、已提权或当前无选中文本）",
                ATTEMPTS
            );
            return SelectionCapture::Empty;
        }

        // 4. 序列号已变化：对方可能刚调用 EmptyClipboard 尚未写完 CF_UNICODETEXT，
        //    或剪贴板历史工具短暂占用剪贴板锁，进行短退避重试读取。
        std::thread::sleep(Duration::from_millis(10));
        let selected = match read_clipboard_text_with_retry(&mut clipboard, 8, true) {
            Ok(raw) => {
                let cleaned = sanitize_selection(&raw);
                if cleaned.is_empty() {
                    warn!("划词失败：剪贴板已更新但重试后仍为空文本");
                    SelectionCapture::Empty
                } else {
                    info!(
                        "划词成功：Ctrl+C 兜底（第 {} 次）读到 {} 个字符",
                        attempt,
                        cleaned.chars().count()
                    );
                    SelectionCapture::Text(cleaned)
                }
            }
            Err(error) => {
                warn!("划词失败：剪贴板已更新但读取文本失败: {error}");
                SelectionCapture::Empty
            }
        };

        // 5. 尽量还原用户原有的纯文本剪贴板内容
        if let Some(old) = prev_text {
            for retry in 0..3 {
                if clipboard.set_text(old.clone()).is_ok() {
                    break;
                }
                if retry < 2 {
                    std::thread::sleep(Duration::from_millis(12));
                }
            }
        }
        return selected;
    }

    SelectionCapture::Empty
}

fn sanitize_selection(raw: &str) -> String {
    let normalized = raw
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim()
        .to_string();
    if normalized.chars().count() > 500 {
        normalized.chars().take(500).collect()
    } else {
        normalized
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_selection_normalizes_newlines_and_trims() {
        assert_eq!(sanitize_selection("  hello\r\nworld \r "), "hello\nworld");
        assert_eq!(sanitize_selection(" \t\r\n "), "");
    }

    #[test]
    fn sanitize_selection_truncates_by_char_count_safely() {
        let long = "汉".repeat(600);
        let cleaned = sanitize_selection(&long);
        assert_eq!(cleaned.chars().count(), 500);
    }
}
