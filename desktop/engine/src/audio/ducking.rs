//! Windows ducking controller (Phase 5 step 6), a port of `pc/listen.py`
//! `DesktopOutput.control` / `tick`.
//!
//! While the phone reports a call, a silent render stream in the
//! Communications category is kept open so Windows applies the user's
//! "Communications" setting (lower other apps). Our own playback stream has
//! `SetDuckingPreference(TRUE)` and is never ducked. A fresh session (new
//! GUID) is opened for each call and released at hangup.
//!
//! Rules (same as Python):
//! - [`Ducking::control`] is fed only with validated status snapshots.
//! - Wanted = setting enabled && `ready && hfp && call` && the last status
//!   is less than 5 s old. [`Ducking::tick`] runs every serial loop turn: it
//!   opens and pumps the session when wanted, closes it otherwise.
//! - Any failure closes the session and makes ducking unavailable for the
//!   rest of the bridge run (playback continues).
//! - The setting can change while the bridge runs ([`Ducking::set_enabled`]):
//!   off closes the session at once; on waits for the next status snapshot.
//!   When the render endpoint changes, [`Ducking::endpoint_changed`] closes
//!   the session so the next tick reopens it on the new endpoint.
//!
//! Runs on the serial I/O thread (COM MTA), like Python's bridge thread.
//! The controller itself is platform-independent; the WASAPI session is
//! behind [`CommunicationSession`].

use std::time::{Duration, Instant};

use crate::model::DuckingState;

/// A status older than this no longer keeps the call signalled (Python: 5 s).
pub const STATUS_FRESH: Duration = Duration::from_secs(5);

/// The silent Communications stream signalled to Windows during a call.
/// Dropping it stops the stream, then releases it.
pub trait CommunicationSession {
    /// Session GUID (lowercase, for logs and tests).
    fn id(&self) -> &str;
    /// Fills the free part of the buffer with silence.
    fn pump(&mut self) -> Result<(), String>;
}

/// Opens a new session (fresh GUID) on the playback endpoint.
pub type Opener = Box<dyn FnMut() -> Result<Box<dyn CommunicationSession>, String>>;

pub struct Ducking {
    open: Opener,
    /// "Windows ducking during calls" (live setting).
    enabled: bool,
    /// Set on the first failure; never cleared during this run.
    unavailable: bool,
    /// `ready && hfp && call` from the last validated status.
    call: bool,
    control_at: Option<Instant>,
    session: Option<Box<dyn CommunicationSession>>,
}

impl Ducking {
    pub fn new(enabled: bool, open: Opener) -> Self {
        Self {
            open,
            enabled,
            unavailable: false,
            call: false,
            control_at: None,
            session: None,
        }
    }

    /// The setting changed while the bridge runs. Off releases the session
    /// at once (other apps get their volume back); on opens one at the next
    /// validated status snapshot that reports a call. A previous failure
    /// keeps ducking unavailable for the run.
    pub fn set_enabled(&mut self, enabled: bool) {
        if enabled == self.enabled {
            return;
        }
        self.enabled = enabled;
        if enabled {
            // Wait for a status received after the change.
            self.control_at = None;
        } else {
            self.close();
        }
    }

    /// The render endpoint changed: the session (always on the render
    /// endpoint) is released and reopened on the new one by the next
    /// [`Ducking::tick`] if a call is still signalled.
    pub fn endpoint_changed(&mut self) {
        self.close();
    }

    /// Records a validated status snapshot (never audio activity).
    pub fn control(&mut self, ready: bool, hfp: bool, call: bool, now: Instant) {
        self.control_at = Some(now);
        self.call = ready && hfp && call;
    }

    /// Opens/pumps or closes the session. Call regularly (the session
    /// buffer holds 200 ms), including when no serial data arrives.
    pub fn tick(&mut self, now: Instant) {
        let fresh = self
            .control_at
            .is_some_and(|t| now.saturating_duration_since(t) < STATUS_FRESH);
        let wanted = self.enabled && !self.unavailable && self.call && fresh;
        if !wanted {
            self.close();
            return;
        }
        if self.session.is_none() {
            match (self.open)() {
                Ok(session) => {
                    tracing::info!(session = session.id(), "call signalled to Windows (ducking)");
                    self.session = Some(session);
                }
                Err(reason) => return self.fail(&reason),
            }
        }
        if let Some(Err(reason)) = self.session.as_mut().map(|s| s.pump()) {
            self.fail(&reason);
        }
    }

    fn fail(&mut self, reason: &str) {
        self.close();
        self.unavailable = true;
        tracing::warn!(%reason, "Windows ducking unavailable for this bridge run");
    }

    /// Releases the session (hangup, stop, link failure). Playback is not
    /// affected.
    pub fn close(&mut self) {
        if let Some(session) = self.session.take() {
            tracing::info!(session = session.id(), "call no longer signalled to Windows");
        }
    }

    pub fn state(&self) -> DuckingState {
        if self.unavailable {
            DuckingState::Unavailable
        } else if !self.enabled {
            DuckingState::Disabled
        } else if self.session.is_some() {
            DuckingState::Active
        } else {
            DuckingState::Waiting
        }
    }

    /// Current session GUID, if a call is signalled.
    pub fn session_id(&self) -> Option<&str> {
        self.session.as_deref().map(|s| s.id())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Default)]
    struct Log {
        opened: Vec<String>,
        closed: Vec<String>,
        pumps: usize,
        fail_open: bool,
        fail_pump: bool,
    }

    struct Fake {
        id: String,
        log: Rc<RefCell<Log>>,
    }

    impl CommunicationSession for Fake {
        fn id(&self) -> &str {
            &self.id
        }
        fn pump(&mut self) -> Result<(), String> {
            let mut log = self.log.borrow_mut();
            log.pumps += 1;
            if log.fail_pump { Err("pump failed".into()) } else { Ok(()) }
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            self.log.borrow_mut().closed.push(self.id.clone());
        }
    }

    fn controller(enabled: bool) -> (Ducking, Rc<RefCell<Log>>) {
        let log = Rc::new(RefCell::new(Log::default()));
        let shared = Rc::clone(&log);
        let open: Opener = Box::new(move || {
            let mut l = shared.borrow_mut();
            if l.fail_open {
                return Err("open failed".into());
            }
            let id = format!("guid-{}", l.opened.len());
            l.opened.push(id.clone());
            Ok(Box::new(Fake { id, log: Rc::clone(&shared) }) as Box<dyn CommunicationSession>)
        });
        (Ducking::new(enabled, open), log)
    }

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn call_opens_one_session_and_hangup_releases_it() {
        let t0 = Instant::now();
        let (mut d, log) = controller(true);
        d.tick(t0);
        assert_eq!(d.state(), DuckingState::Waiting);
        assert!(log.borrow().opened.is_empty(), "no status yet");
        d.control(true, true, true, t0);
        d.tick(t0);
        assert_eq!(d.state(), DuckingState::Active);
        for i in 1..=10 {
            d.tick(t0 + i * 50 * MS);
        }
        assert_eq!(log.borrow().opened, ["guid-0"], "one session per call");
        assert_eq!(log.borrow().pumps, 11, "pumped every tick");
        d.control(true, true, false, t0 + 600 * MS);
        d.tick(t0 + 600 * MS);
        assert_eq!(d.state(), DuckingState::Waiting);
        assert_eq!(log.borrow().closed, ["guid-0"]);
    }

    #[test]
    fn every_flag_is_required() {
        let t0 = Instant::now();
        for (ready, hfp, call) in [(false, true, true), (true, false, true), (true, true, false)] {
            let (mut d, log) = controller(true);
            d.control(ready, hfp, call, t0);
            d.tick(t0);
            assert_eq!(d.state(), DuckingState::Waiting);
            assert!(log.borrow().opened.is_empty());
        }
    }

    #[test]
    fn a_stale_status_closes_the_session() {
        let t0 = Instant::now();
        let (mut d, log) = controller(true);
        d.control(true, true, true, t0);
        d.tick(t0 + 4999 * MS);
        assert_eq!(d.state(), DuckingState::Active);
        d.tick(t0 + STATUS_FRESH);
        assert_eq!(d.state(), DuckingState::Waiting);
        assert_eq!(log.borrow().closed, ["guid-0"]);
        // A fresh status reopens a new session.
        d.control(true, true, true, t0 + 6000 * MS);
        d.tick(t0 + 6000 * MS);
        assert_eq!(log.borrow().opened, ["guid-0", "guid-1"]);
    }

    #[test]
    fn setting_off_never_opens() {
        let t0 = Instant::now();
        let (mut d, log) = controller(false);
        d.control(true, true, true, t0);
        d.tick(t0);
        assert_eq!(d.state(), DuckingState::Disabled);
        assert!(log.borrow().opened.is_empty());
    }

    #[test]
    fn open_failure_makes_ducking_unavailable_for_the_run() {
        let t0 = Instant::now();
        let (mut d, log) = controller(true);
        log.borrow_mut().fail_open = true;
        d.control(true, true, true, t0);
        d.tick(t0);
        assert_eq!(d.state(), DuckingState::Unavailable);
        log.borrow_mut().fail_open = false;
        d.tick(t0 + 50 * MS);
        d.control(true, true, true, t0 + 2000 * MS);
        d.tick(t0 + 2000 * MS);
        assert_eq!(d.state(), DuckingState::Unavailable);
        assert!(log.borrow().opened.is_empty(), "never retried this run");
    }

    #[test]
    fn pump_failure_closes_and_makes_ducking_unavailable() {
        let t0 = Instant::now();
        let (mut d, log) = controller(true);
        d.control(true, true, true, t0);
        d.tick(t0);
        log.borrow_mut().fail_pump = true;
        d.tick(t0 + 50 * MS);
        assert_eq!(d.state(), DuckingState::Unavailable);
        assert_eq!(log.borrow().closed, ["guid-0"]);
        assert_eq!(d.session_id(), None);
    }

    #[test]
    fn fresh_session_for_each_call() {
        let t0 = Instant::now();
        let (mut d, log) = controller(true);
        for call in 0..2u32 {
            let t = t0 + call * 3000 * MS;
            d.control(true, true, true, t);
            d.tick(t);
            assert_eq!(d.session_id(), Some(format!("guid-{call}").as_str()));
            d.control(true, true, false, t + 1000 * MS);
            d.tick(t + 1000 * MS);
        }
        assert_eq!(log.borrow().opened, ["guid-0", "guid-1"]);
        assert_eq!(log.borrow().closed, ["guid-0", "guid-1"]);
    }

    #[test]
    fn turning_the_setting_off_closes_the_session_at_once() {
        let t0 = Instant::now();
        let (mut d, log) = controller(true);
        d.control(true, true, true, t0);
        d.tick(t0);
        assert_eq!(d.state(), DuckingState::Active);
        d.set_enabled(false);
        // Released before any tick: other apps' volume is restored at once.
        assert_eq!(log.borrow().closed, ["guid-0"]);
        assert_eq!(d.state(), DuckingState::Disabled);
        d.tick(t0 + 50 * MS);
        assert_eq!(log.borrow().opened, ["guid-0"]);
        // Back on during the same call: waits for the next status.
        d.set_enabled(true);
        d.tick(t0 + 100 * MS);
        assert_eq!(d.state(), DuckingState::Waiting);
        d.control(true, true, true, t0 + 2000 * MS);
        d.tick(t0 + 2000 * MS);
        assert_eq!(d.session_id(), Some("guid-1"));
    }

    #[test]
    fn setting_on_while_disabled_from_the_start() {
        let t0 = Instant::now();
        let (mut d, log) = controller(false);
        d.control(true, true, true, t0);
        d.tick(t0);
        d.set_enabled(true);
        d.control(true, true, true, t0 + 2000 * MS);
        d.tick(t0 + 2000 * MS);
        assert_eq!(d.state(), DuckingState::Active);
        assert_eq!(log.borrow().opened, ["guid-0"]);
    }

    #[test]
    fn endpoint_change_reopens_the_session_on_the_next_tick() {
        let t0 = Instant::now();
        let (mut d, log) = controller(true);
        d.control(true, true, true, t0);
        d.tick(t0);
        d.endpoint_changed();
        assert_eq!(log.borrow().closed, ["guid-0"]);
        d.tick(t0 + 50 * MS); // same call, same status: no new status needed
        assert_eq!(d.session_id(), Some("guid-1"));
    }

    #[test]
    fn close_and_drop_release_the_session() {
        let t0 = Instant::now();
        let (mut d, log) = controller(true);
        d.control(true, true, true, t0);
        d.tick(t0);
        d.close();
        assert_eq!(log.borrow().closed, ["guid-0"]);
        d.tick(t0 + 50 * MS); // still a call: reopened on the next tick
        drop(d); // link closed (stop, quit, serial failure)
        assert_eq!(log.borrow().closed, ["guid-0", "guid-1"]);
    }
}
