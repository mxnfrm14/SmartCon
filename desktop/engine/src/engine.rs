//! Engine handle: owns a worker thread that runs the bridge (the simulator
//! in Phase 2) independently of any window, and publishes snapshots.

use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::model::{PhoneCommand, Snapshot};
use crate::simulator::{SimOptions, Simulator};

const TICK: Duration = Duration::from_millis(250);

enum Message {
    Start,
    Stop,
    Phone(PhoneCommand, Sender<Result<(), String>>),
    Shutdown,
}

pub struct Engine {
    tx: Sender<Message>,
    snapshot: Arc<Mutex<Snapshot>>,
    worker: Option<JoinHandle<()>>,
}

impl Engine {
    /// Starts the worker. `on_change` is called from the worker thread each
    /// time the snapshot changes (at most once per tick, i.e. ≤ 4 Hz).
    pub fn spawn(options: SimOptions, on_change: impl Fn(&Snapshot) + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        let snapshot = Arc::new(Mutex::new(Snapshot {
            simulated: true,
            ..Snapshot::default()
        }));
        let shared = Arc::clone(&snapshot);
        let worker = std::thread::Builder::new()
            .name("engine".into())
            .spawn(move || {
                let mut sim = Simulator::new(options);
                loop {
                    let now = Instant::now();
                    // Replies are sent after the snapshot is published, so a caller
                    // reading `snapshot()` right after a command sees its effect.
                    let mut reply_after = None;
                    match rx.recv_timeout(TICK) {
                        Ok(Message::Start) => {
                            tracing::info!("bridge start (simulated)");
                            sim.start(now);
                        }
                        Ok(Message::Stop) => {
                            tracing::info!("bridge stop (simulated)");
                            sim.stop();
                        }
                        Ok(Message::Phone(command, reply)) => {
                            tracing::info!(?command, "phone command");
                            let result = sim.command(command, now);
                            if let Err(err) = &result {
                                tracing::warn!(%err, "phone command refused");
                            }
                            reply_after = Some((reply, result));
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

    pub fn phone_command(&self, command: PhoneCommand) -> Result<(), String> {
        let (reply, result) = mpsc::channel();
        self.tx
            .send(Message::Phone(command, reply))
            .map_err(|_| "Engine stopped".to_string())?;
        result
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| "Engine did not answer".to_string())?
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
        let mut engine = Engine::spawn(SimOptions::default(), move |s| {
            let _ = tx.send(s.state);
        });
        engine.start();
        let first = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(first, BridgeState::Connecting);
        assert!(
            engine.phone_command(PhoneCommand::Pair).is_err(),
            "not connected yet"
        );
        let connected = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(connected, BridgeState::ConnectedIdle);
        engine.phone_command(PhoneCommand::Pair).unwrap();
        assert!(engine.snapshot().pairing > 0);
        engine.stop();
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(engine.snapshot().state, BridgeState::Stopped);
        engine.shutdown();
    }
}
