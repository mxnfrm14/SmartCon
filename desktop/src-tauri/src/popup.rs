//! Flyout popup: anchored above the tray icon, hidden on focus loss.
//!
//! The window is created on show (`"create": false` in tauri.conf.json) and
//! destroyed on hide: WebView2 then exits and the app idles at ~30 MB instead
//! of ~370 MB (docs/BASELINE.md, Phase 2 step 6). `SMARTCON_POPUP=hide`
//! keeps the window alive and only hides it.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, PhysicalPosition, Rect, WebviewWindow, WindowEvent};

pub const LABEL: &str = "popup";
/// Gap between the popup and the screen edge / taskbar, in physical pixels at 100 %.
const MARGIN: f64 = 12.0;
/// A tray click right after a blur-hide is the same click: don't reopen.
const REOPEN_GUARD: Duration = Duration::from_millis(300);
/// Focus can bounce while the window is being created/shown: ignore blur
/// for this long after showing, or the popup would hide itself immediately.
const BLUR_GUARD: Duration = Duration::from_millis(400);

#[derive(Default)]
struct PopupState {
    last_hidden: Mutex<Option<Instant>>,
    last_shown: Mutex<Option<Instant>>,
}

fn window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window(LABEL)
}

fn destroy_mode() -> bool {
    std::env::var("SMARTCON_POPUP").map_or(true, |v| v != "hide")
}

/// Existing window, or a new one from the `popup` entry of tauri.conf.json.
fn window_or_create(app: &AppHandle) -> Option<WebviewWindow> {
    if let Some(win) = window(app) {
        return Some(win);
    }
    let config = app.config().app.windows.iter().find(|w| w.label == LABEL)?;
    let started = Instant::now();
    let win = match tauri::WebviewWindowBuilder::from_config(app, config).and_then(|b| b.build()) {
        Ok(win) => win,
        Err(err) => {
            tracing::error!(%err, "cannot create popup window");
            return None;
        }
    };
    tracing::info!(
        ms = started.elapsed().as_millis() as u64,
        "popup window created"
    );
    let handle = app.clone();
    win.on_window_event(move |event| match event {
        WindowEvent::Focused(false) => {
            let just_shown = handle.try_state::<PopupState>().is_some_and(|s| {
                s.last_shown
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_some_and(|t| t.elapsed() < BLUR_GUARD)
            });
            if !just_shown {
                hide(&handle);
            }
        }
        // Closing (e.g. Alt+F4) only hides: the bridge keeps running.
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            hide(&handle);
        }
        _ => {}
    });
    Some(win)
}

pub fn install(app: &AppHandle) {
    app.manage(PopupState::default());
    tracing::info!(destroy = destroy_mode(), "popup mode");
}

pub fn hide(app: &AppHandle) {
    if let Some(win) = window(app)
        && win.is_visible().unwrap_or(false)
    {
        // Known issue (Phase 2): a direct destroy occasionally leaves the
        // window alive but invisible; it is reused and destroyed on the next
        // open/close. A deferred destroy via run_on_main_thread was worse
        // (main thread stalled), see docs/BASELINE.md.
        let result = if destroy_mode() {
            win.destroy()
        } else {
            win.hide()
        };
        if let Err(err) = result {
            tracing::warn!(%err, "cannot close popup");
        }
        if let Some(state) = app.try_state::<PopupState>() {
            *state.last_hidden.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        }
    }
}

/// Left click on the tray icon.
pub fn toggle(app: &AppHandle, icon: Option<Rect>) {
    if window(app).is_some_and(|w| w.is_visible().unwrap_or(false)) {
        hide(app);
        return;
    }
    let just_hidden = app.try_state::<PopupState>().is_some_and(|s| {
        s.last_hidden
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|t| t.elapsed() < REOPEN_GUARD)
    });
    if !just_hidden && let Some(win) = window_or_create(app) {
        show(&win, icon);
    }
}

/// Show without an icon position (menu "Open", second instance, first launch).
pub fn show_default(app: &AppHandle) {
    if let Some(win) = window_or_create(app) {
        show(&win, None);
    }
}

fn show(win: &WebviewWindow, icon: Option<Rect>) {
    if let Some(state) = win.app_handle().try_state::<PopupState>() {
        *state.last_shown.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }
    if let Some(pos) = position(win, icon) {
        let _ = win.set_position(pos);
    }
    let _ = win.show();
    let _ = win.set_focus();
}

/// Bottom-right of the work area (above the taskbar), horizontally centred
/// on the tray icon when its position is known.
fn position(win: &WebviewWindow, icon: Option<Rect>) -> Option<PhysicalPosition<i32>> {
    let scale = win.scale_factor().ok()?;
    let size = win.outer_size().ok()?;
    let (w, h) = (f64::from(size.width), f64::from(size.height));
    let icon = icon.map(|r| {
        let p = r.position.to_physical::<f64>(scale);
        let s = r.size.to_physical::<f64>(scale);
        (p.x, p.y, s.width, s.height)
    });
    let monitor = match icon {
        Some((x, y, _, _)) => win.monitor_from_point(x, y).ok().flatten(),
        None => None,
    }
    .or_else(|| win.primary_monitor().ok().flatten())?;
    let area = monitor.work_area();
    let (left, top) = (f64::from(area.position.x), f64::from(area.position.y));
    let (right, bottom) = (
        left + f64::from(area.size.width),
        top + f64::from(area.size.height),
    );
    let margin = MARGIN * scale;

    let x = match icon {
        Some((ix, _, iw, _)) => ix + iw / 2.0 - w / 2.0,
        None => right - w - margin,
    }
    .clamp(left + margin, (right - w - margin).max(left + margin));
    // Taskbar at the top: icon above the work area.
    let y = match icon {
        Some((_, iy, _, _)) if iy < top => top + margin,
        _ => bottom - h - margin,
    };
    Some(PhysicalPosition::new(x.round() as i32, y.round() as i32))
}
