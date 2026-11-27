//! Simulated ESP32 + phone, used until the real transport lands (Phase 3).
//!
//! Time is passed in explicitly so the behaviour is deterministic in tests.
//! Once started, the bridge cycles: connecting → idle → media → call → media → …

use std::time::{Duration, Instant};

use crate::model::{
    BridgeState, EngineError, ErrorKind, Pending, Phone, PhoneCommand, PhoneError, Snapshot,
};

const CONNECT_DELAY: Duration = Duration::from_millis(1500);
const PAIRING_WINDOW: Duration = Duration::from_secs(60);
const COMPARISON_DELAY: Duration = Duration::from_secs(3);
const CYCLE_SECS: u64 = 24;

#[derive(Clone, Debug, Default)]
pub struct SimOptions {
    /// Starting the bridge fails with "device not found" (to test the error UI).
    pub fail_start: bool,
}

#[derive(Debug)]
pub struct Simulator {
    options: SimOptions,
    running_since: Option<Instant>,
    error: Option<EngineError>,
    phones: Vec<Phone>,
    selected: Option<String>,
    linked: bool,
    pairing: Option<(Instant, Instant)>, // (started, until)
    pending: Option<Pending>,
}

/// Audio phase within the simulated cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    Media,
    Call,
}

impl Simulator {
    pub fn new(options: SimOptions) -> Self {
        Self {
            options,
            running_since: None,
            error: None,
            phones: vec![
                Phone {
                    address: "A4:83:E7:12:34:56".into(),
                    name: "iPhone".into(),
                },
                Phone {
                    address: "F0:99:B6:65:43:21".into(),
                    name: "Work iPhone".into(),
                },
            ],
            selected: Some("A4:83:E7:12:34:56".into()),
            linked: true,
            pairing: None,
            pending: None,
        }
    }

    pub fn start(&mut self, now: Instant) {
        if self.running_since.is_some() {
            return;
        }
        if self.options.fail_start {
            self.error = Some(EngineError {
                kind: ErrorKind::DeviceNotFound,
                message: "No SmartCon device found (simulated)".into(),
            });
            return;
        }
        self.error = None;
        self.linked = self.selected.is_some();
        self.running_since = Some(now);
    }

    /// Normal close also cancels pairing, like the Python app.
    pub fn stop(&mut self) {
        self.running_since = None;
        self.error = None;
        self.pairing = None;
        self.pending = None;
    }

    fn connected(&self, now: Instant) -> bool {
        self.running_since
            .is_some_and(|t| now.duration_since(t) >= CONNECT_DELAY)
    }

    fn phase(&self, now: Instant) -> Option<Phase> {
        let since = self.running_since?;
        if !self.connected(now) || !self.linked {
            return None;
        }
        let elapsed = now.duration_since(since) - CONNECT_DELAY;
        Some(match elapsed.as_secs() % CYCLE_SECS {
            0..5 => Phase::Idle,
            5..11 | 17.. => Phase::Media,
            _ => Phase::Call,
        })
    }

    /// Advances timers: pairing expiry and the simulated comparison request.
    pub fn tick(&mut self, now: Instant) {
        if let Some((started, until)) = self.pairing {
            if now >= until {
                self.pairing = None;
                self.pending = None;
            } else if self.pending.is_none() && now.duration_since(started) >= COMPARISON_DELAY {
                self.pending = Some(Pending {
                    address: "5C:F7:E6:AB:CD:EF".into(),
                    number: 482_913,
                    challenge: 0x5EED_0001,
                    confirmed: false,
                });
            }
        }
    }

    pub fn command(&mut self, command: PhoneCommand, now: Instant) -> Result<(), PhoneError> {
        if !self.connected(now) {
            return Err(PhoneError::Unavailable);
        }
        let in_call = self.phase(now) == Some(Phase::Call);
        match command {
            PhoneCommand::Pair { force } => {
                if in_call && !force {
                    return Err(PhoneError::CallInProgress);
                }
                self.pairing = Some((now, now + PAIRING_WINDOW));
            }
            PhoneCommand::Cancel | PhoneCommand::Reject => {
                self.pairing = None;
                self.pending = None;
            }
            PhoneCommand::Approve => {
                let pending = self.pending.take().ok_or(PhoneError::NoPairingRequest)?;
                if self.phones.len() >= 6 {
                    return Err(PhoneError::ListFull);
                }
                self.phones.push(Phone {
                    address: pending.address.clone(),
                    name: "New iPhone".into(),
                });
                self.selected = Some(pending.address);
                self.linked = true;
                self.pairing = None;
            }
            PhoneCommand::Select { address, force } => {
                if in_call && !force {
                    return Err(PhoneError::CallInProgress);
                }
                if !self.phones.iter().any(|p| p.address == address) {
                    return Err(PhoneError::UnknownPhone);
                }
                self.selected = Some(address);
                self.linked = true;
            }
            PhoneCommand::Disconnect { force } => {
                if in_call && !force {
                    return Err(PhoneError::CallInProgress);
                }
                self.linked = false;
            }
            PhoneCommand::Forget { address, force } => {
                if in_call && !force && self.selected.as_deref() == Some(address.as_str()) {
                    return Err(PhoneError::CallInProgress);
                }
                self.phones.retain(|p| p.address != address);
                if self.selected.as_deref() == Some(address.as_str()) {
                    self.selected = None;
                    self.linked = false;
                }
            }
        }
        Ok(())
    }

    pub fn snapshot(&self, now: Instant) -> Snapshot {
        let connected = self.connected(now);
        let phase = self.phase(now);
        let state = match (&self.error, self.running_since, phase) {
            (Some(_), _, _) => BridgeState::Error,
            (None, None, _) => BridgeState::Stopped,
            (None, Some(_), None) => BridgeState::Connecting,
            (None, Some(_), Some(Phase::Idle)) => BridgeState::ConnectedIdle,
            (None, Some(_), Some(Phase::Media)) => BridgeState::MediaActive,
            (None, Some(_), Some(Phase::Call)) => BridgeState::CallActive,
        };
        let hfp = phase.is_some();
        let secs = self
            .running_since
            .map_or(0, |t| now.duration_since(t).as_secs());
        Snapshot {
            state,
            error: self.error.clone(),
            hfp,
            a2dp: hfp,
            call: phase == Some(Phase::Call),
            phones: if connected {
                self.phones.clone()
            } else {
                Vec::new()
            },
            selected: if connected {
                self.selected.clone()
            } else {
                None
            },
            signal: hfp.then(|| [4, 5, 3, 5, 4][(secs / 5 % 5) as usize]),
            battery: hfp.then(|| 5 - (secs / 120 % 4) as u8),
            pairing: self.pairing.map_or(0, |(_, until)| {
                until.saturating_duration_since(now).as_secs_f64().ceil() as u32
            }),
            pending: self.pending.clone(),
            controls_available: connected,
            message: None,
            message_key: None,
            ducking: None,
            audio: None,
            simulated: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    #[test]
    fn cycles_through_states() {
        let t0 = Instant::now();
        let mut sim = Simulator::new(SimOptions::default());
        assert_eq!(sim.snapshot(t0).state, BridgeState::Stopped);
        sim.start(t0);
        assert_eq!(sim.snapshot(at(t0, 500)).state, BridgeState::Connecting);
        let idle = sim.snapshot(at(t0, 2_000));
        assert_eq!(idle.state, BridgeState::ConnectedIdle);
        assert!(idle.hfp && idle.signal.is_some() && idle.battery.is_some());
        assert_eq!(idle.selected_phone().unwrap().name, "iPhone");
        assert_eq!(
            sim.snapshot(at(t0, 1_500 + 6_000)).state,
            BridgeState::MediaActive
        );
        let call = sim.snapshot(at(t0, 1_500 + 12_000));
        assert_eq!(call.state, BridgeState::CallActive);
        assert!(call.call);
        assert_eq!(
            sim.snapshot(at(t0, 1_500 + 20_000)).state,
            BridgeState::MediaActive
        );
        assert_eq!(
            sim.snapshot(at(t0, 1_500 + 24_000)).state,
            BridgeState::ConnectedIdle
        );
        sim.stop();
        let stopped = sim.snapshot(at(t0, 30_000));
        assert_eq!(stopped.state, BridgeState::Stopped);
        assert!(stopped.signal.is_none() && stopped.phones.is_empty());
    }

    #[test]
    fn failing_start_reports_error() {
        let t0 = Instant::now();
        let mut sim = Simulator::new(SimOptions { fail_start: true });
        sim.start(t0);
        let s = sim.snapshot(t0);
        assert_eq!(s.state, BridgeState::Error);
        assert_eq!(s.error.unwrap().kind, ErrorKind::DeviceNotFound);
        sim.stop();
        assert_eq!(sim.snapshot(t0).state, BridgeState::Stopped);
    }

    #[test]
    fn pairing_flow_and_expiry() {
        let t0 = Instant::now();
        let mut sim = Simulator::new(SimOptions::default());
        assert!(
            sim.command(PhoneCommand::Pair { force: false }, t0).is_err(),
            "stopped bridge refuses commands"
        );
        sim.start(t0);
        let t = at(t0, 2_000);
        sim.command(PhoneCommand::Pair { force: false }, t).unwrap();
        assert_eq!(sim.snapshot(t).pairing, 60);
        sim.tick(at(t0, 5_100));
        let s = sim.snapshot(at(t0, 5_100));
        assert_eq!(s.pending.as_ref().unwrap().number, 482_913);
        sim.command(PhoneCommand::Approve, at(t0, 5_200)).unwrap();
        let s = sim.snapshot(at(t0, 5_200));
        assert_eq!(s.phones.len(), 3);
        assert_eq!(s.pairing, 0);
        assert_eq!(s.selected.as_deref(), Some("5C:F7:E6:AB:CD:EF"));

        sim.command(PhoneCommand::Pair { force: false }, at(t0, 6_000)).unwrap();
        sim.tick(at(t0, 66_000));
        let s = sim.snapshot(at(t0, 66_000));
        assert_eq!(s.pairing, 0);
        assert!(s.pending.is_none());
    }

    #[test]
    fn call_protection_requires_force() {
        let t0 = Instant::now();
        let mut sim = Simulator::new(SimOptions::default());
        sim.start(t0);
        let in_call = at(t0, 1_500 + 12_000);
        assert!(
            sim.command(PhoneCommand::Disconnect { force: false }, in_call)
                .is_err()
        );
        sim.command(PhoneCommand::Disconnect { force: true }, in_call)
            .unwrap();
        assert_eq!(sim.snapshot(in_call).state, BridgeState::Connecting);
        let address = "F0:99:B6:65:43:21".to_string();
        sim.command(
            PhoneCommand::Forget {
                address: address.clone(),
                force: false,
            },
            in_call,
        )
        .unwrap();
        assert!(
            sim.snapshot(in_call)
                .phones
                .iter()
                .all(|p| p.address != address)
        );
    }

    #[test]
    fn stop_cancels_pairing() {
        let t0 = Instant::now();
        let mut sim = Simulator::new(SimOptions::default());
        sim.start(t0);
        sim.command(PhoneCommand::Pair { force: false }, at(t0, 2_000)).unwrap();
        sim.stop();
        sim.start(at(t0, 3_000));
        assert_eq!(sim.snapshot(at(t0, 5_000)).pairing, 0);
    }
}
