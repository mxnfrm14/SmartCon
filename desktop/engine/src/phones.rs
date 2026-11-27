//! Phone management from firmware statuses: list, selection, pairing
//! countdown, numeric comparison and command validation.
//! Rules follow `pc/tray_app.py` (`control_available`, `phone_action`,
//! `render_phones`).

use std::time::{Duration, Instant};

use crate::model::{Pending, Phone, PhoneCommand, PhoneError, Snapshot};
use crate::protocol::{ControlCommand, Opcode, Status, message_key, parse_address};

/// Controls are disabled when the last valid status is older than this.
pub const STATUS_FRESH: Duration = Duration::from_secs(5);

#[derive(Debug, Default)]
pub struct PhoneManager {
    last: Option<(Status, Instant)>,
}

impl PhoneManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn on_status(&mut self, status: Status, now: Instant) {
        if let Some((previous, _)) = &self.last {
            let changed = previous.selected != status.selected
                || previous.hfp != status.hfp
                || previous.a2dp != status.a2dp
                || previous.call != status.call
                || previous.message != status.message
                || previous.pending != status.pending;
            if changed {
                tracing::info!(
                    selected = ?status.selected, hfp = status.hfp, a2dp = status.a2dp,
                    call = status.call, message = %status.message,
                    pending = status.pending.is_some(), "bluetooth state"
                );
            }
        }
        self.last = Some((status, now));
    }

    pub fn reset(&mut self) {
        self.last = None;
    }

    pub fn status(&self) -> Option<&Status> {
        self.last.as_ref().map(|(s, _)| s)
    }

    /// The latest status if it is fresh enough to act on.
    fn fresh(&self, now: Instant) -> Option<&Status> {
        self.last
            .as_ref()
            .filter(|(s, at)| s.ready && now.duration_since(*at) < STATUS_FRESH)
            .map(|(s, _)| s)
    }

    pub fn controls_available(&self, now: Instant) -> bool {
        self.fresh(now).is_some()
    }

    /// Turns a UI request into a firmware command, or refuses it.
    pub fn command(
        &self,
        command: &PhoneCommand,
        now: Instant,
    ) -> Result<ControlCommand, PhoneError> {
        let status = self.fresh(now).ok_or(PhoneError::Unavailable)?;
        let known = |address: &str| {
            status
                .phones
                .iter()
                .any(|p| p.address == address)
                .then(|| parse_address(address))
                .flatten()
                .ok_or(PhoneError::UnknownPhone)
        };
        // Pair/select/disconnect/forget during a call cut its audio: the UI
        // must confirm and resend with `force`.
        let guard = |force: bool| {
            if status.call && !force {
                Err(PhoneError::CallInProgress)
            } else {
                Ok(force)
            }
        };
        let mut out = ControlCommand::simple(Opcode::Status);
        match command {
            PhoneCommand::Pair { force } => {
                out.opcode = Opcode::Pair;
                out.force = guard(*force)?;
            }
            PhoneCommand::Cancel => out.opcode = Opcode::Cancel,
            PhoneCommand::Approve | PhoneCommand::Reject => {
                // Bound to the request the user is looking at.
                let pending = status
                    .pending
                    .as_ref()
                    .filter(|p| !p.confirmed)
                    .ok_or(PhoneError::NoPairingRequest)?;
                out.opcode = if *command == PhoneCommand::Approve {
                    Opcode::Approve
                } else {
                    Opcode::Reject
                };
                out.address = parse_address(&pending.address).ok_or(PhoneError::NoPairingRequest)?;
                out.challenge = pending.challenge;
            }
            PhoneCommand::Select { address, force } => {
                out.opcode = Opcode::Select;
                out.address = known(address)?;
                out.force = guard(*force)?;
            }
            PhoneCommand::Disconnect { force } => {
                out.opcode = Opcode::Disconnect;
                out.force = guard(*force)?;
            }
            PhoneCommand::Forget { address, force } => {
                out.opcode = Opcode::Forget;
                out.address = known(address)?;
                out.force = guard(*force)?;
            }
        }
        Ok(out)
    }

    /// Fills the phone part of the snapshot. Phones stay listed when the
    /// status goes stale, but controls are disabled and timers stop.
    pub fn fill(&self, snapshot: &mut Snapshot, now: Instant) {
        let Some((status, at)) = &self.last else {
            return;
        };
        let fresh = self.controls_available(now);
        snapshot.phones = status
            .phones
            .iter()
            .map(|p| Phone {
                address: p.address.clone(),
                name: p.name.clone(),
            })
            .collect();
        snapshot.selected = status.selected.clone();
        snapshot.controls_available = fresh;
        snapshot.message = Some(status.message.clone());
        snapshot.message_key = message_key(&status.message).map(str::to_owned);
        if !fresh {
            return;
        }
        snapshot.hfp = status.hfp;
        snapshot.a2dp = status.a2dp;
        snapshot.call = status.call;
        snapshot.signal = status.signal.filter(|_| status.hfp);
        snapshot.battery = status.battery.filter(|_| status.hfp);
        let elapsed = now.duration_since(*at).as_secs() as u32;
        snapshot.pairing = status.pairing.saturating_sub(elapsed);
        snapshot.pending = status.pending.as_ref().map(|p| Pending {
            address: p.address.clone(),
            number: p.number,
            challenge: p.challenge,
            confirmed: p.confirmed,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{StatusPending, StatusPhone};

    const A: &str = "AA:BB:CC:DD:EE:FF";
    const B: &str = "11:22:33:44:55:66";

    fn status() -> Status {
        Status {
            ready: true,
            selected: Some(A.into()),
            hfp: true,
            a2dp: true,
            call: false,
            pairing: 0,
            message: "Calls and media connected".into(),
            phones: vec![
                StatusPhone {
                    address: A.into(),
                    name: "iPhone".into(),
                },
                StatusPhone {
                    address: B.into(),
                    name: "Work".into(),
                },
            ],
            pending: None,
            signal: Some(4),
            battery: Some(3),
        }
    }

    fn manager(status: Status, at: Instant) -> PhoneManager {
        let mut m = PhoneManager::new();
        m.on_status(status, at);
        m
    }

    #[test]
    fn controls_need_a_fresh_ready_status() {
        let t0 = Instant::now();
        assert!(!PhoneManager::new().controls_available(t0));
        assert_eq!(
            PhoneManager::new().command(&PhoneCommand::Cancel, t0),
            Err(PhoneError::Unavailable)
        );
        let m = manager(status(), t0);
        assert!(m.controls_available(t0 + Duration::from_millis(4_900)));
        assert!(!m.controls_available(t0 + Duration::from_secs(5)));
        let not_ready = manager(
            Status {
                ready: false,
                ..status()
            },
            t0,
        );
        assert!(!not_ready.controls_available(t0));
    }

    #[test]
    fn stale_status_keeps_phones_but_disables_controls() {
        let t0 = Instant::now();
        let m = manager(
            Status {
                pairing: 30,
                ..status()
            },
            t0,
        );
        let mut s = Snapshot::default();
        m.fill(&mut s, t0 + Duration::from_secs(6));
        assert_eq!(s.phones.len(), 2);
        assert!(!s.controls_available);
        assert_eq!((s.pairing, s.signal, s.hfp), (0, None, false));
        assert_eq!(s.message_key.as_deref(), Some("fw.callsMedia"));
    }

    #[test]
    fn pairing_countdown_runs_between_statuses() {
        let t0 = Instant::now();
        let m = manager(
            Status {
                pairing: 60,
                ..status()
            },
            t0,
        );
        let mut s = Snapshot::default();
        m.fill(&mut s, t0 + Duration::from_millis(2_500));
        assert_eq!(s.pairing, 58);
        assert_eq!((s.signal, s.battery), (Some(4), Some(3)));
    }

    #[test]
    fn approve_uses_the_current_request() {
        let t0 = Instant::now();
        assert_eq!(
            manager(status(), t0).command(&PhoneCommand::Approve, t0),
            Err(PhoneError::NoPairingRequest)
        );
        let pending = StatusPending {
            address: B.into(),
            number: 123_456,
            challenge: 0xDEAD_BEEF,
            confirmed: false,
        };
        let m = manager(
            Status {
                pending: Some(pending.clone()),
                ..status()
            },
            t0,
        );
        let cmd = m.command(&PhoneCommand::Approve, t0).unwrap();
        assert_eq!(cmd.opcode, Opcode::Approve);
        assert_eq!(cmd.address, parse_address(B).unwrap());
        assert_eq!(cmd.challenge, 0xDEAD_BEEF);
        assert_eq!(
            m.command(&PhoneCommand::Reject, t0).unwrap().opcode,
            Opcode::Reject
        );
        // Already confirmed: nothing left to approve.
        let confirmed = manager(
            Status {
                pending: Some(StatusPending {
                    confirmed: true,
                    ..pending
                }),
                ..status()
            },
            t0,
        );
        assert_eq!(
            confirmed.command(&PhoneCommand::Approve, t0),
            Err(PhoneError::NoPairingRequest)
        );
    }

    #[test]
    fn call_requires_force() {
        let t0 = Instant::now();
        let m = manager(
            Status {
                call: true,
                ..status()
            },
            t0,
        );
        for command in [
            PhoneCommand::Pair { force: false },
            PhoneCommand::Disconnect { force: false },
            PhoneCommand::Select {
                address: B.into(),
                force: false,
            },
            PhoneCommand::Forget {
                address: B.into(),
                force: false,
            },
        ] {
            assert_eq!(m.command(&command, t0), Err(PhoneError::CallInProgress));
        }
        let forced = m
            .command(
                &PhoneCommand::Select {
                    address: B.into(),
                    force: true,
                },
                t0,
            )
            .unwrap();
        assert!(forced.force);
        // Cancel never needs confirmation.
        assert!(m.command(&PhoneCommand::Cancel, t0).is_ok());
    }

    #[test]
    fn select_and_forget_only_listed_phones() {
        let t0 = Instant::now();
        let m = manager(status(), t0);
        let unknown = PhoneCommand::Forget {
            address: "00:00:00:00:00:01".into(),
            force: false,
        };
        assert_eq!(m.command(&unknown, t0), Err(PhoneError::UnknownPhone));
        let forget = m
            .command(
                &PhoneCommand::Forget {
                    address: B.into(),
                    force: false,
                },
                t0,
            )
            .unwrap();
        assert_eq!(
            forget.payload(),
            [8, 0, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0, 0, 0, 0]
        );
    }
}
