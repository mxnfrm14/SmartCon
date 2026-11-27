//! Engine handle: owns a worker thread that runs the bridge (real ESP32 link
//! or simulator) independently of any window, and publishes snapshots.

use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::bridge::Bridge;
use crate::diagnostics::{self, Report};
use crate::model::{AudioOptions, PhoneCommand, PhoneError, Snapshot};
use crate::simulator::{SimOptions, Simulator};
use crate::transport::LinkEvent;

const TICK: Duration = Duration::from_millis(250);

/// Which backend the engine drives.
#[derive(Clone, Debug)]
pub enum Mode {
    /// Real ESP32 over USB serial; `saved_port` is tried first.
    /// `ducking`: "Windows ducking during calls" at launch; `audio`: device
    /// selection and listen-only at launch.
    Device {
        saved_port: String,
        ducking: bool,
        audio: AudioOptions,
    },
    Simulated(SimOptions),
}

enum Message {
    Start,
    Stop,
    SetDucking(bool),
    SetAudio(AudioOptions),
    Phone(PhoneCommand, Sender<Result<(), PhoneError>>),
    Link(u64, LinkEvent),
    Diagnose(Sender<Report>),
    Shutdown,
}

enum Backend {
    Device(Box<Bridge>),
    Sim(Simulator),
}

impl Backend {
    fn start(&mut self, now: Instant) {
        match self {
            Self::Device(b) => b.start(now),
            Self::Sim(s) => s.start(now),
        }
    }
    fn stop(&mut self) {
        match self {
            Self::Device(b) => b.stop(),
            Self::Sim(s) => s.stop(),
        }
    }
    fn tick(&mut self, now: Instant) {
        match self {
            Self::Device(b) => b.tick(now),
            Self::Sim(s) => s.tick(now),
        }
    }
    fn command(&mut self, command: PhoneCommand, now: Instant) -> Result<(), PhoneError> {
        match self {
            Self::Device(b) => b.command(command, now),
            Self::Sim(s) => s.command(command, now),
        }
    }
    fn snapshot(&self, now: Instant) -> Snapshot {
        match self {
            Self::Device(b) => b.snapshot(now),
            Self::Sim(s) => s.snapshot(now),
        }
    }
    /// Port held open by the bridge (never probed by diagnostics).
    fn port(&self) -> Option<&str> {
        match self {
            Self::Device(b) => b.port(),
            Self::Sim(_) => None,
        }
    }
}

pub struct Engine {
    tx: Sender<Message>,
    snapshot: Arc<Mutex<Snapshot>>,
    worker: Option<JoinHandle<()>>,
}

impl Engine {
    /// Starts the worker. `on_change` is called from the worker thread each
    /// time the snapshot changes (at most once per tick, i.e. ≤ 4 Hz).
    pub fn spawn(mode: Mode, on_change: impl Fn(&Snapshot) + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        let snapshot = Arc::new(Mutex::new(Snapshot {
            simulated: matches!(mode, Mode::Simulated(_)),
            ..Snapshot::default()
        }));
        let shared = Arc::clone(&snapshot);
        let link_tx = tx.clone();
        let worker = std::thread::Builder::new()
            .name("engine".into())
            .spawn(move || {
                let mut sim = match mode {
                    Mode::Device {
                        saved_port,
                        ducking,
                        audio,
                    } => {
                        let notify = move |generation, event| {
                            let _ = link_tx.send(Message::Link(generation, event));
                        };
                        Backend::Device(Box::new(Bridge::new(saved_port, ducking, audio, Arc::new(notify))))
                    }
                    Mode::Simulated(options) => Backend::Sim(Simulator::new(options)),
                };
                loop {
                    let now = Instant::now();
                    // Replies are sent after the snapshot is published, so a caller
                    // reading `snapshot()` right after a command sees its effect.
                    let mut reply_after = None;
                    match rx.recv_timeout(TICK) {
                        Ok(Message::Start) => {
                            tracing::info!("bridge start");
                            sim.start(now);
                        }
                        Ok(Message::Stop) => {
                            tracing::info!("bridge stop");
                            sim.stop();
                        }
                        Ok(Message::SetDucking(enabled)) => {
                            if let Backend::Device(bridge) = &mut sim {
                                bridge.set_ducking(enabled);
                            }
                        }
                        Ok(Message::SetAudio(options)) => {
                            if let Backend::Device(bridge) = &mut sim {
                                bridge.set_audio(options, now);
                            }
                        }
                        Ok(Message::Phone(command, reply)) => {
                            tracing::info!(?command, "phone command");
                            let result = sim.command(command, now);
                            if let Err(err) = &result {
                                tracing::warn!(%err, "phone command refused");
                            }
                            reply_after = Some((reply, result));
                        }
                        Ok(Message::Link(generation, event)) => {
                            if let Backend::Device(bridge) = &mut sim {
                                bridge.on_link_event(generation, event, Instant::now());
                            }
                        }
                        // Runs on this thread so the probe never races the bridge
                        // opening the same port.
                        Ok(Message::Diagnose(reply)) => {
                            let report = diagnostics::collect(sim.port(), &sim.snapshot(now));
                            let _ = reply.send(report);
                        }
                        Ok(Message::Shutdown) | Err(RecvTimeoutError::Disconnected) => {
                            sim.stop();
                            break;
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                    }
                    let now = Instant::now();
                    sim.tick(now);
                    let next = sim.snapshot(now);
                    let changed = {
                        let mut current = shared.lock().unwrap_or_else(|e| e.into_inner());
                        let changed = *current != next;
                        if changed {
                            if current.state != next.state {
                                tracing::info!(from = ?current.state, to = ?next.state, "state");
                            }
                            *current = next.clone();
                        }
                        changed
                    };
                    if changed {
                        on_change(&next);
                    }
                    if let Some((reply, result)) = reply_after {
                        let _ = reply.send(result);
                    }
                }
            })
            .expect("spawn engine thread");
        Self {
            tx,
            snapshot,
            worker: Some(worker),
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        self.snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn start(&self) {
        let _ = self.tx.send(Message::Start);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(Message::Stop);
    }

    /// "Windows ducking during calls" changed; applied at once if the bridge
    /// runs (no serial restart), else at the next start.
    pub fn set_ducking(&self, enabled: bool) {
        let _ = self.tx.send(Message::SetDucking(enabled));
    }

    /// Device selection or listen-only changed; applied live if the bridge
    /// runs (only the affected audio stream is reopened, rapid changes are
    /// coalesced), else at the next start.
    pub fn set_audio(&self, options: AudioOptions) {
        let _ = self.tx.send(Message::SetAudio(options));
    }

    pub fn phone_command(&self, command: PhoneCommand) -> Result<(), PhoneError> {
        let (reply, result) = mpsc::channel();
        self.tx
            .send(Message::Phone(command, reply))
            .map_err(|_| PhoneError::Unavailable)?;
        result
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| PhoneError::Busy)?
    }

    /// USB/driver diagnostics (scan + port probe), run on the engine thread.
    pub fn diagnose(&self) -> Option<Report> {
        let (reply, result) = mpsc::channel();
        self.tx.send(Message::Diagnose(reply)).ok()?;
        result.recv_timeout(Duration::from_secs(10)).ok()
    }

    /// Stops the bridge and joins the worker. Also done on drop.
    pub fn shutdown(&mut self) {
        let _ = self.tx.send(Message::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::BridgeState;

    #[test]
    fn publishes_changes_and_shuts_down() {
        let (tx, rx) = mpsc::channel();
        let mut engine = Engine::spawn(Mode::Simulated(SimOptions::default()), move |s| {
            let _ = tx.send(s.state);
        });
        engine.start();
        let first = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(first, BridgeState::Connecting);
        assert!(
            engine.phone_command(PhoneCommand::Pair { force: false }).is_err(),
            "not connected yet"
        );
        let connected = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(connected, BridgeState::ConnectedIdle);
        engine.phone_command(PhoneCommand::Pair { force: false }).unwrap();
        assert!(engine.snapshot().pairing > 0);
        engine.stop();
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(engine.snapshot().state, BridgeState::Stopped);
        engine.shutdown();
    }
}
