//! Real bridge backend: finds the ESP32, keeps the serial link open while the
//! bridge is started (reconnecting every 2 s after unplug or failure), and
//! derives the UI snapshot from firmware statuses and audio activity.
//! Audio playback itself arrives in Phase 5.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::diagnostics;
use crate::model::{BridgeState, EngineError, ErrorKind, PhoneCommand, PhoneError, Snapshot};
use crate::phones::PhoneManager;
use crate::transport::{self, Link, LinkEvent, SendError};

/// Delay between attempts to find/open the device.
const RETRY: Duration = Duration::from_secs(2);
/// Audio is "active" if a frame arrived within this window (Python: 0.5 s).
const AUDIO_ACTIVE: Duration = Duration::from_millis(500);

/// Receives link events tagged with the link generation, so events from a
/// closed link can never affect a newer one.
pub type Notify = Arc<dyn Fn(u64, LinkEvent) + Send + Sync>;

pub struct Bridge {
    saved_port: String,
    notify: Notify,
    started: bool,
    link: Option<Link>,
    generation: u64,
    error: Option<EngineError>,
    next_attempt: Option<Instant>,
    phones: PhoneManager,
    last_call: Option<Instant>,
    last_media: Option<Instant>,
}

impl Bridge {
    pub fn new(saved_port: String, notify: Notify) -> Self {
        Self {
            saved_port,
            notify,
            started: false,
            link: None,
            generation: 0,
            error: None,
            next_attempt: None,
            phones: PhoneManager::new(),
            last_call: None,
            last_media: None,
        }
    }

    pub fn start(&mut self, now: Instant) {
        if self.started && self.error.is_none() {
            return;
        }
        // Start while in error = retry now.
        self.started = true;
        self.next_attempt = Some(now);
    }

    /// Normal close: the link cancels pairing before closing the port.
    pub fn stop(&mut self) {
        self.started = false;
        self.error = None;
        self.next_attempt = None;
        self.close_link();
    }

    fn close_link(&mut self) {
        if let Some(link) = self.link.take() {
            link.close();
        }
        self.phones.reset();
        self.last_call = None;
        self.last_media = None;
    }

    pub fn tick(&mut self, now: Instant) {
        if !self.started || self.link.is_some() || self.next_attempt.is_some_and(|t| now < t) {
            return;
        }
        self.next_attempt = Some(now + RETRY);
        let Some(port) = transport::choose_port(&transport::list_ports(), &self.saved_port) else {
            // Ask Windows why: driver problem, failed USB connection, or nothing.
            self.fail(diagnostics::missing_device_error(&diagnostics::scan()));
            return;
        };
        self.generation += 1;
        let generation = self.generation;
        let notify = Arc::clone(&self.notify);
        match Link::open(&port, move |event| notify(generation, event)) {
            Ok(link) => {
                self.error = None;
                self.link = Some(link);
            }
            Err(err) => self.fail(err),
        }
    }

    fn fail(&mut self, err: EngineError) {
        if self.error.as_ref() != Some(&err) {
            tracing::warn!(kind = ?err.kind, message = %err.message, "bridge error");
        }
        self.error = Some(err);
    }

    pub fn on_link_event(&mut self, generation: u64, event: LinkEvent, now: Instant) {
        if generation != self.generation || self.link.is_none() {
            return; // from a link that is already closed
        }
        match event {
            LinkEvent::Opened { .. } => {}
            LinkEvent::Status(status) => self.phones.on_status(status, now),
            LinkEvent::Activity { call: true } => self.last_call = Some(now),
            LinkEvent::Activity { call: false } => self.last_media = Some(now),
            LinkEvent::Closed(err) => {
                // The thread has ended; dropping the handle only joins it.
                self.link = None;
                self.phones.reset();
                self.last_call = None;
                self.last_media = None;
                self.next_attempt = Some(now + RETRY);
                self.fail(err.unwrap_or_else(|| EngineError {
                    kind: ErrorKind::Disconnected,
                    message: "Serial link closed".into(),
                }));
            }
        }
    }

    pub fn command(&self, command: PhoneCommand, now: Instant) -> Result<(), PhoneError> {
        let link = self.link.as_ref().ok_or(PhoneError::Unavailable)?;
        let frame = self.phones.command(&command, now)?;
        link.send(frame).map_err(|e| match e {
            SendError::Full => PhoneError::Busy,
            SendError::Closed => PhoneError::Unavailable,
        })
    }

    pub fn snapshot(&self, now: Instant) -> Snapshot {
        let mut s = Snapshot::default();
        if !self.started {
            return s;
        }
        if let Some(err) = &self.error {
            s.state = BridgeState::Error;
            s.error = Some(err.clone());
            return s;
        }
        self.phones.fill(&mut s, now);
        let recent = |t: Option<Instant>| t.is_some_and(|t| now.duration_since(t) < AUDIO_ACTIVE);
        s.state = if self.link.is_none() {
            BridgeState::Connecting
        } else if recent(self.last_call) {
            BridgeState::CallActive
        } else if recent(self.last_media) {
            BridgeState::MediaActive
        } else if s.controls_available && (s.hfp || s.a2dp) {
            BridgeState::ConnectedIdle
        } else {
            // Port open, but no fresh status or no phone linked yet.
            BridgeState::Connecting
        };
        s
    }

    pub fn port(&self) -> Option<&str> {
        self.link.as_ref().map(|l| l.port.as_str())
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Status, StatusPhone};

    fn bridge() -> Bridge {
        Bridge::new(String::new(), Arc::new(|_, _| {}))
    }

    #[test]
    fn stopped_and_error_states() {
        let t0 = Instant::now();
        let mut b = bridge();
        assert_eq!(b.snapshot(t0).state, BridgeState::Stopped);
        b.started = true;
        b.fail(EngineError {
            kind: ErrorKind::DeviceNotFound,
            message: "x".into(),
        });
        let s = b.snapshot(t0);
        assert_eq!(s.state, BridgeState::Error);
        assert_eq!(s.error.unwrap().kind, ErrorKind::DeviceNotFound);
        assert_eq!(
            b.command(PhoneCommand::Cancel, t0),
            Err(PhoneError::Unavailable)
        );
        b.stop();
        assert_eq!(b.snapshot(t0).state, BridgeState::Stopped);
    }

    #[test]
    fn events_from_an_old_link_are_ignored() {
        let t0 = Instant::now();
        let mut b = bridge();
        b.started = true;
        b.generation = 2;
        // No link open: even a matching generation is ignored.
        b.on_link_event(
            2,
            LinkEvent::Status(Status {
                ready: true,
                selected: None,
                hfp: true,
                a2dp: false,
                call: false,
                pairing: 0,
                message: String::new(),
                phones: vec![StatusPhone {
                    address: "AA:BB:CC:DD:EE:FF".into(),
                    name: "x".into(),
                }],
                pending: None,
                signal: None,
                battery: None,
            }),
            t0,
        );
        b.on_link_event(1, LinkEvent::Activity { call: true }, t0);
        let s = b.snapshot(t0);
        assert_eq!(s.state, BridgeState::Connecting);
        assert!(s.phones.is_empty());
    }
}
