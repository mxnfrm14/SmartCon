//! Tray icon and its context menu (Open, Start, Stop, Quit).

mod icons;
pub mod locale;

use std::sync::Mutex;

use smartcon_engine::{BridgeState, Engine, Snapshot};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

use crate::{AppState, popup};
use locale::text;

struct TrayHandles {
    icon: TrayIcon,
    status: MenuItem<Wry>,
    start: MenuItem<Wry>,
    stop: MenuItem<Wry>,
    last: Mutex<Option<BridgeState>>,
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let status = MenuItem::with_id(app, "status", text("stateStopped"), false, None::<&str>)?;
    let open = MenuItem::with_id(app, "open", text("open"), true, None::<&str>)?;
    let start = MenuItem::with_id(app, "start", text("start"), true, None::<&str>)?;
    let stop = MenuItem::with_id(app, "stop", text("stop"), false, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", text("quit"), true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &status,
            &PredefinedMenuItem::separator(app)?,
            &open,
            &start,
            &stop,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;

    let icon = TrayIconBuilder::with_id("main")
        .icon(icons::for_state(BridgeState::Stopped))
        .tooltip(format!("SmartCon — {}", text("stateStopped")))
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => popup::show_default(app),
            "start" => {
                app.state::<AppState>().with_engine(Engine::start);
            }
            "stop" => {
                app.state::<AppState>().with_engine(Engine::stop);
            }
            "quit" => {
                crate::shutdown_engine(app);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                rect,
                ..
            } = event
            {
                popup::toggle(tray.app_handle(), Some(rect));
            }
        })
        .build(app)?;

    app.manage(TrayHandles {
        icon,
        status,
        start,
        stop,
        last: Mutex::new(None),
    });
    Ok(())
}

fn state_text(state: BridgeState) -> &'static str {
    match state {
        BridgeState::Stopped => text("stateStopped"),
        BridgeState::Connecting => text("stateConnecting"),
        BridgeState::ConnectedIdle => text("stateConnected"),
        BridgeState::CallActive => text("stateCall"),
        BridgeState::MediaActive => text("stateMedia"),
        BridgeState::Error => text("stateError"),
    }
}

/// Called on every snapshot; only touches the tray when the state changes.
pub fn update(app: &AppHandle, snapshot: &Snapshot) {
    let Some(tray) = app.try_state::<TrayHandles>() else {
        return;
    };
    let mut last = tray.last.lock().unwrap_or_else(|e| e.into_inner());
    if *last == Some(snapshot.state) {
        return;
    }
    *last = Some(snapshot.state);
    let label = state_text(snapshot.state);
    let _ = tray.icon.set_icon(Some(icons::for_state(snapshot.state)));
    let _ = tray.icon.set_tooltip(Some(format!("SmartCon — {label}")));
    let _ = tray.status.set_text(label);
    let running = snapshot.state.is_running();
    let _ = tray.start.set_enabled(!running);
    let _ = tray
        .stop
        .set_enabled(running || snapshot.state == BridgeState::Error);
}
