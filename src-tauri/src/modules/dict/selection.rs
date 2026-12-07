use std::time::{Duration, Instant};

/// 无全局钩子安全划词读取：
/// 1. 备份当前剪贴板文本（若原剪贴板为非文本如图片则不覆写），记录剪贴板序列号；
/// 2. 释放当前按下的 Alt/Shift 修饰键并通过 Win32 `SendInput` 注入 `Ctrl+C`；
/// 3. 在 140ms 内轮询序列号变化：有变化则读取新选中文本并立即还原旧文本，无变化返回 `None`。
#[cfg(windows)]
pub fn capture_selected_text() -> Option<String> {
    use arboard::Clipboard;
    use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VK_CONTROL,
        VK_LMENU, VK_LSHIFT, VK_MENU, VK_RMENU, VK_RSHIFT, VK_SHIFT,
    };

    const VK_C: u16 = 0x43;

    let mut clipboard = Clipboard::new().ok()?;
    let prev_text = clipboard.get_text().ok();
    let seq_before = unsafe { GetClipboardSequenceNumber() };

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

    // 先短暂释放可能仍按着的 Alt / Shift，防止触发 Ctrl+Alt+C
    let release_mods = [
        make_key(VK_MENU, KEYEVENTF_KEYUP),
        make_key(VK_LMENU, KEYEVENTF_KEYUP),
        make_key(VK_RMENU, KEYEVENTF_KEYUP),
        make_key(VK_SHIFT, KEYEVENTF_KEYUP),
        make_key(VK_LSHIFT, KEYEVENTF_KEYUP),
        make_key(VK_RSHIFT, KEYEVENTF_KEYUP),
    ];
    unsafe {
        SendInput(
            release_mods.len() as u32,
            release_mods.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        );
    }
    std::thread::sleep(Duration::from_millis(18));

    let ctrl_c = [
        make_key(VK_CONTROL, 0),
        make_key(VK_C, 0),
        make_key(VK_C, KEYEVENTF_KEYUP),
        make_key(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    unsafe {
        SendInput(
            ctrl_c.len() as u32,
            ctrl_c.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        );
    }

    let deadline = Instant::now() + Duration::from_millis(140);
    let mut changed = false;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(12));
        if unsafe { GetClipboardSequenceNumber() } != seq_before {
            changed = true;
            break;
        }
    }

    if !changed {
        return None;
    }

    // 极少数程序在序列号递增后 5~10ms 才完成剪贴板数据提交
    std::thread::sleep(Duration::from_millis(8));
    let selected = clipboard.get_text().ok().map(|s| sanitize_selection(&s));

    // 立即还原用户原先的剪贴板文本，做到无感划词
    if let Some(old) = prev_text {
        let _ = clipboard.set_text(old);
    }

    selected.filter(|s| !s.is_empty())
}

#[cfg(not(windows))]
pub fn capture_selected_text() -> Option<String> {
    None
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
