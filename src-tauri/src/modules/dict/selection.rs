use std::time::{Duration, Instant};

use tracing::{info, warn};

/// 划词结果分三态，用于避免「当前窗口根本不支持文本选区」时的无谓等待：
/// - `Text`：确实读到选中文本；
/// - `Empty`：焦点元素支持文本选区，但当前没有选中任何内容 → 直接开空白词典，不再模拟 Ctrl+C；
/// - `Unsupported`：焦点元素不支持 UI Automation 文本选区（自绘/老式控件）→ 才退回剪贴板方案。
#[derive(Debug)]
pub enum SelectionCapture {
    Text(String),
    Empty,
    Unsupported,
}

/// 无全局钩子安全划词读取。
///
/// 优先走 **UI Automation**：直接向当前焦点元素索取文本选区，完全不依赖模拟按键与剪贴板，
/// 因此不会被输入法、键盘防护或 UIPI 拦下。
///
/// UIA 拿不到时（少数自绘界面/老式控件）退回旧方案：
/// 1. 备份当前剪贴板文本，记录剪贴板序列号；
/// 2. 释放 Alt/Shift 并通过 `SendInput` 注入 `Ctrl+C`；
/// 3. 轮询序列号变化，有变化则读取并还原旧文本；第一次没反应时隔 60ms 重试一次。
#[cfg(windows)]
pub fn capture_selection() -> SelectionCapture {
    let started = Instant::now();
    match uia_selection_with_timeout(Duration::from_millis(500)) {
        SelectionCapture::Text(text) => {
            info!(
                "划词成功：UI Automation 读到 {} 个字符（{}ms）",
                text.chars().count(),
                started.elapsed().as_millis()
            );
            SelectionCapture::Text(text)
        }
        SelectionCapture::Empty => {
            info!(
                "划词：当前焦点支持文本选区但没有选中内容（{}ms），直接打开空白词典",
                started.elapsed().as_millis()
            );
            SelectionCapture::Empty
        }
        SelectionCapture::Unsupported => {
            info!(
                "划词：UI Automation 未取到选区（{}ms），改用 Ctrl+C 方案",
                started.elapsed().as_millis()
            );
            capture_selection_via_clipboard()
        }
    }
}

/// 通过 UI Automation 读取焦点元素的文本选区。
#[cfg(windows)]
fn uia_selection() -> SelectionCapture {
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationTextPattern, UIA_TextPatternId,
    };

    unsafe {
        // 该线程可能已被初始化为 MTA（返回 RPC_E_CHANGED_MODE），忽略即可继续使用 COM
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let Ok(automation) = CoCreateInstance::<_, IUIAutomation>(
            &CUIAutomation,
            None,
            CLSCTX_INPROC_SERVER,
        ) else {
            return SelectionCapture::Unsupported;
        };
        let Ok(focused) = automation.GetFocusedElement() else {
            return SelectionCapture::Unsupported;
        };
        let Ok(pattern) = focused.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
        else {
            // 焦点元素不支持 TextPattern，可能是自绘界面，才值得退回剪贴板方案
            return SelectionCapture::Unsupported;
        };
        let Ok(ranges) = pattern.GetSelection() else {
            return SelectionCapture::Unsupported;
        };
        let count = ranges.Length().unwrap_or(0);
        if count == 0 {
            return SelectionCapture::Empty;
        }

        let mut collected = String::new();
        for index in 0..count {
            if let Ok(range) = ranges.GetElement(index) {
                if let Ok(text) = range.GetText(-1) {
                    collected.push_str(&text.to_string());
                }
            }
        }

        let cleaned = sanitize_selection(&collected);
        if cleaned.is_empty() {
            SelectionCapture::Empty
        } else {
            SelectionCapture::Text(cleaned)
        }
    }
}

/// UIA 调用可能因第三方无障碍提供者卡住，放到独立线程并限时等待，超时即降级。
#[cfg(windows)]
fn uia_selection_with_timeout(timeout: Duration) -> SelectionCapture {
    let (sender, receiver) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("litekit-uia".into())
        .spawn(move || {
            let _ = sender.send(uia_selection());
        });
    if spawned.is_err() {
        return SelectionCapture::Unsupported;
    }
    match receiver.recv_timeout(timeout) {
        Ok(value) => value,
        Err(_) => {
            warn!(
                "划词：UI Automation 超过 {}ms 未返回，改用剪贴板方案",
                timeout.as_millis()
            );
            SelectionCapture::Unsupported
        }
    }
}

#[cfg(not(windows))]
pub fn capture_selection() -> SelectionCapture {
    SelectionCapture::Unsupported
}

/// 旧方案：模拟 Ctrl+C 后读剪贴板（兼容不支持 UI Automation 的程序）。
#[cfg(windows)]
fn capture_selection_via_clipboard() -> SelectionCapture {
    use arboard::Clipboard;
    use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VK_CONTROL,
        VK_LMENU, VK_LSHIFT, VK_MENU, VK_RMENU, VK_RSHIFT, VK_SHIFT,
    };

    const VK_C: u16 = 0x43;
    const ATTEMPTS: usize = 2;
    const WAIT_AFTER_RELEASE_MS: u64 = 40;
    const WAIT_FOR_CLIPBOARD_MS: u64 = 140;
    const RETRY_DELAY_MS: u64 = 60;

    let mut clipboard = match Clipboard::new() {
        Ok(clipboard) => clipboard,
        Err(error) => {
            warn!("划词失败：无法打开剪贴板（可能被其它程序占用）: {error}");
            return SelectionCapture::Unsupported;
        }
    };
    let prev_text = clipboard.get_text().ok();

    let make_key = |vk: u16, flags: u32| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };

    let release_mods = [
        make_key(VK_MENU, KEYEVENTF_KEYUP),
        make_key(VK_LMENU, KEYEVENTF_KEYUP),
        make_key(VK_RMENU, KEYEVENTF_KEYUP),
        make_key(VK_SHIFT, KEYEVENTF_KEYUP),
        make_key(VK_LSHIFT, KEYEVENTF_KEYUP),
        make_key(VK_RSHIFT, KEYEVENTF_KEYUP),
    ];
    let ctrl_c = [
        make_key(VK_CONTROL, 0),
        make_key(VK_C, 0),
        make_key(VK_C, KEYEVENTF_KEYUP),
        make_key(VK_CONTROL, KEYEVENTF_KEYUP),
    ];

    for attempt in 1..=ATTEMPTS {
        let seq_before = unsafe { GetClipboardSequenceNumber() };

        let released = unsafe {
            SendInput(
                release_mods.len() as u32,
                release_mods.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            )
        };
        if released as usize != release_mods.len() {
            warn!(
                "划词提示：释放修饰键只发出 {released}/{} 个事件",
                release_mods.len()
            );
        }
        std::thread::sleep(Duration::from_millis(WAIT_AFTER_RELEASE_MS));

        let injected = unsafe {
            SendInput(
                ctrl_c.len() as u32,
                ctrl_c.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            )
        };
        if injected as usize != ctrl_c.len() {
            warn!(
                "划词失败：Ctrl+C 注入被系统拦截（只发出 {injected}/{} 个事件）",
                ctrl_c.len()
            );
            return SelectionCapture::Unsupported;
        }

        let started = Instant::now();
        let mut changed = false;
        while started.elapsed() < Duration::from_millis(WAIT_FOR_CLIPBOARD_MS) {
            std::thread::sleep(Duration::from_millis(12));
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
                "划词失败：{} 次注入 Ctrl+C 后剪贴板序列号均未变化（前台程序忽略合成按键，或当前没有选中文本）",
                ATTEMPTS
            );
            return SelectionCapture::Unsupported;
        }

        std::thread::sleep(Duration::from_millis(8));
        let selected = match clipboard.get_text() {
            Ok(raw) => {
                let cleaned = sanitize_selection(&raw);
                if cleaned.is_empty() {
                    warn!("划词失败：剪贴板已更新但取到的文本为空");
                    SelectionCapture::Unsupported
                } else {
                    SelectionCapture::Text(cleaned)
                }
            }
            Err(error) => {
                warn!("划词失败：读取剪贴板文本失败: {error}");
                SelectionCapture::Unsupported
            }
        };

        if let Some(old) = prev_text {
            let _ = clipboard.set_text(old);
        }
        return selected;
    }

    SelectionCapture::Unsupported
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
