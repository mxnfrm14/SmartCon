//! SmartCon tray shell: single instance, tray icon, popup window, IPC.
//! All bridge logic lives in `smartcon-engine`.

mod accent;
mod autostart;
mod commands;
mod diagnostics;
mod instance;
mod popup;
mod settings;
mod tray;

use std::sync::Mutex;

use smartcon_engine::simulator::SimOptions;
use smartcon_engine::{AudioOptions, Engine, Mode, Snapshot};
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
            diagnostics::get_diagnostics,
            diagnostics::open_log_folder,
            diagnostics::open_device_manager,
            diagnostics::open_driver_page,
            diagnostics::install_driver,
            diagnostics::take_driver_result,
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
            let current = settings.get();
            let auto_bridge = current.auto_bridge;
            let audio = current.audio_options();
            let engine = Engine::spawn(engine_mode(current.port, current.windows_ducking, audio), move |snapshot| {
                on_snapshot(&handle, snapshot)
            });
            app.manage(AppState {
                engine: Mutex::new(Some(engine)),
                settings,
            });
            app.manage(diagnostics::DriverState::default());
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

/// Real ESP32 by default. `SMARTCON_SIM=1` uses the simulator instead;
/// `SMARTCON_SIM=error` makes the simulated "Start" fail (error UI).
fn engine_mode(saved_port: String, ducking: bool, audio: AudioOptions) -> Mode {
    match std::env::var("SMARTCON_SIM") {
        Ok(v) if !v.is_empty() && v != "0" => {
            tracing::info!("using the simulator (SMARTCON_SIM={v})");
            Mode::Simulated(SimOptions {
                fail_start: v == "error",
            })
        }
        _ => Mode::Device {
            saved_port,
            ducking,
            audio,
        },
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
