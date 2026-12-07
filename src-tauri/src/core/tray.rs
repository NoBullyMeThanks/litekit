use std::sync::atomic::Ordering;

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};

use crate::core::window::{close_settings_window, ensure_settings_window, open_dock_window};
use crate::AppState;

const MENU_OPEN_SETTINGS: &str = "open_settings";
const MENU_OPEN_DOCK: &str = "open_dock";
const MENU_QUIT: &str = "quit";

pub fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let open_settings = MenuItem::with_id(
        app,
        MENU_OPEN_SETTINGS,
        "打开主界面",
        true,
        None::<&str>,
    )?;
    let open_dock = MenuItem::with_id(
        app,
        MENU_OPEN_DOCK,
        "迷你悬浮工具栏",
        true,
        None::<&str>,
    )?;
    let sep = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, MENU_QUIT, "退出 LiteKit", true, None::<&str>)?;

    let menu = Menu::with_items(app, &[&open_settings, &open_dock, &sep, &quit])?;

    let mut builder = TrayIconBuilder::with_id("litekit-tray")
        .menu(&menu)
        .tooltip("LiteKit")
        .on_menu_event(|app, event| match event.id.as_ref() {
            MENU_OPEN_SETTINGS => {
                let _ = ensure_settings_window(app);
            }
            MENU_OPEN_DOCK => {
                close_settings_window(app);
                let _ = open_dock_window(app);
            }
            MENU_QUIT => {
                let state = app.state::<AppState>();
                state.quitting.store(true, Ordering::SeqCst);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = ensure_settings_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    builder.build(app)?;
    Ok(())
}
