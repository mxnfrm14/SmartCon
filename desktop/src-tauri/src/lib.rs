//! SmartCon tray shell: single instance, tray icon, popup window, IPC.
//! All bridge logic lives in `smartcon-engine`.

mod accent;
mod autostart;
mod commands;
mod instance;
mod popup;
mod settings;
mod tray;

use std::sync::Mutex;

use smartcon_engine::simulator::SimOptions;
use smartcon_engine::{Engine, Snapshot};
use tauri::{AppHandle, Emitter, Manager, RunEvent};

pub const STATE_EVENT: &str = "engine://state";

/// Shared application state (Tauri managed).
pub struct AppState {
    /// `None` once the app is quitting.
    pub engine: Mutex<Option<Engine>>,
    pub settings: settings::SettingsState,
}

impl AppState {
    pub fn with_engine<R>(&self, f: impl FnOnce(&Engine) -> R) -> Option<R> {
        self.engine
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(f)
    }

    pub fn snapshot(&self) -> Snapshot {
        self.with_engine(Engine::snapshot).unwrap_or_default()
    }
}

pub fn run() {
    let _log_guard = smartcon_engine::logging::init(smartcon_engine::logging::default_dir());
    let startup = std::env::args().any(|a| a == "--startup");
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        startup,
        "SmartCon starting"
    );

    let app = tauri::Builder::default()
        // Must be the first plugin: a second Rust instance exits here and
        // opens the popup of the running one.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            popup::show_default(app);
        }))
        .invoke_handler(tauri::generate_handler![
            commands::get_snapshot,
            commands::start_bridge,
            commands::stop_bridge,
            commands::phone_command,
            commands::get_settings,
            commands::update_settings,
            commands::set_start_with_windows,
            commands::list_devices,
            commands::get_app_info,
            commands::get_appearance,
            commands::open_windows_communications,
            commands::hide_popup,
            commands::quit,
        ])
        .setup(move |app| {
            // Same mutex as the Python app: the two must never run together.
            if !instance::acquire_legacy_mutex() {
                instance::show_already_running();
                std::process::exit(0);
            }
            let handle = app.handle().clone();
            let settings = settings::SettingsState::load();
            let auto_bridge = settings.get().auto_bridge;
            let engine = Engine::spawn(sim_options(), move |snapshot| {
                on_snapshot(&handle, snapshot)
            });
            app.manage(AppState {
                engine: Mutex::new(Some(engine)),
                settings,
            });
            tray::create(app.handle())?;
            popup::install(app.handle());
            if auto_bridge {
                app.state::<AppState>().with_engine(Engine::start);
            }
            if !startup {
                popup::show_default(app.handle());
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build SmartCon");

    app.run(|app, event| match event {
        // The popup is only ever hidden, but never exit because no window is visible.
        RunEvent::ExitRequested {
            code: None, api, ..
        } => api.prevent_exit(),
        RunEvent::Exit => shutdown_engine(app),
        _ => {}
    });
}

/// `SMARTCON_SIM=error` makes "Start" fail, to check the error UI.
fn sim_options() -> SimOptions {
    SimOptions {
        fail_start: std::env::var("SMARTCON_SIM").is_ok_and(|v| v == "error"),
    }
}

fn on_snapshot(app: &AppHandle, snapshot: &Snapshot) {
    tray::update(app, snapshot);
    let _ = app.emit_to("popup", STATE_EVENT, snapshot);
}

/// Stops the bridge (cancels pairing) and joins the engine thread.
pub fn shutdown_engine(app: &AppHandle) {
    let engine = app
        .try_state::<AppState>()
        .and_then(|s| s.engine.lock().unwrap_or_else(|e| e.into_inner()).take());
    if let Some(mut engine) = engine {
        tracing::info!("shutting down engine");
        engine.shutdown();
    }
}
