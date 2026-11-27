//! Real bridge backend: finds the ESP32, keeps the serial link open while the
//! bridge is started (reconnecting every 2 s after unplug or failure), and
//! derives the UI snapshot from firmware statuses and audio activity.
//! While the link is open, an audio output renders call voice and the
//! microphone is captured for calls (Phase 5); like Python, an audio output
//! or microphone failure stops the bridge with an error (then retry).
//! The serial thread signals calls to Windows (ducking) on the same render
//! endpoint. In listen-only mode (step 7) no capture stream is opened, so no
//! `PBMIC01!` frame is ever sent and a PC without a microphone works.
//!
//! Live audio settings: output device, microphone, listen-only and the
//! ducking setting apply while the bridge runs, without touching the serial
//! link. Device/listen-only changes are coalesced ([`SETTLE`]), then only
//! the affected stream is reopened on this (engine) thread; the serial
//! thread is told through [`AudioControl`]s (ducking session moved, render
//! ring and SBC decoder flushed, microphone queue dropped). A reopen failure
//! follows the usual audio policy (bridge error, retry in 2 s).

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::audio::{AudioInput, AudioOutput, Mic, Ring};
use crate::diagnostics;
use crate::model::{AudioOptions, BridgeState, DuckingState, EngineError, ErrorKind, PhoneCommand, PhoneError, Snapshot};
use crate::phones::PhoneManager;
use crate::transport::{self, AudioControl, Link, LinkEvent, SendError};

/// Delay between attempts to find/open the device.
const RETRY: Duration = Duration::from_secs(2);
/// Audio is "active" if a frame arrived within this window (Python: 0.5 s).
const AUDIO_ACTIVE: Duration = Duration::from_millis(500);
/// Device/listen-only changes are applied once no newer change arrived for
/// this long, so scrolling through a picker reopens the stream only once.
pub const SETTLE: Duration = Duration::from_millis(300);

/// An open audio stream (render or capture), closed when dropped.
pub(crate) trait Stream {
    /// The stream stopped on an error (device removed...).
    fn failed(&self) -> bool;
    /// Render endpoint ID (for the ducking session); `None` for capture.
    fn endpoint_id(&self) -> Option<&str> {
        None
    }
}

impl Stream for AudioOutput {
    fn failed(&self) -> bool {
        AudioOutput::failed(self)
    }
    fn endpoint_id(&self) -> Option<&str> {
        AudioOutput::endpoint_id(self)
    }
}

impl Stream for AudioInput {
    fn failed(&self) -> bool {
        AudioInput::failed(self)
    }
}

/// Opens the audio streams (WASAPI; fakes in tests).
pub(crate) trait AudioHost {
    fn open_output(&mut self, ring: Arc<Ring>, device: &str) -> Result<Box<dyn Stream>, EngineError>;
    fn open_input(&mut self, mic: Arc<Mic>, device: &str) -> Result<Box<dyn Stream>, EngineError>;
}

struct Wasapi;

impl AudioHost for Wasapi {
    fn open_output(&mut self, ring: Arc<Ring>, device: &str) -> Result<Box<dyn Stream>, EngineError> {
        Ok(Box::new(AudioOutput::open(ring, device)?))
    }
    fn open_input(&mut self, mic: Arc<Mic>, device: &str) -> Result<Box<dyn Stream>, EngineError> {
        Ok(Box::new(AudioInput::open(mic, device)?))
    }
}

/// What the capture stream must do for a live change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InputChange {
    /// Listen-only turned on: close it.
    Close,
    /// Open it (listen-only off) or reopen it on another microphone.
    Open,
}

/// Streams to reopen to go from the options in use to the wanted ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Reopen {
    output: bool,
    input: Option<InputChange>,
}

fn plan(applied: &AudioOptions, wanted: &AudioOptions) -> Reopen {
    let input = match (input_device(applied), input_device(wanted)) {
        (before, after) if before == after => None,
        (_, None) => Some(InputChange::Close),
        (_, Some(_)) => Some(InputChange::Open),
    };
    Reopen {
        output: applied.output != wanted.output,
        input,
    }
}

/// Receives link events tagged with the link generation, so events from a
/// closed link can never affect a newer one.
pub type Notify = Arc<dyn Fn(u64, LinkEvent) + Send + Sync>;

pub struct Bridge {
    saved_port: String,
    /// "Windows ducking during calls" (wanted).
    ducking: bool,
    /// Value last sent to the open link.
    link_ducking: Option<bool>,
    /// Reported by the serial thread for the current link.
    ducking_state: Option<DuckingState>,
    /// Devices and listen-only (wanted).
    audio_options: AudioOptions,
    /// When `audio_options` last changed and is not applied yet.
    audio_changed_at: Option<Instant>,
    /// Options in use on the open link.
    link_audio: Option<AudioOptions>,
    /// Render endpoint last sent to the open link (ducking session).
    link_endpoint: Option<String>,
    /// Flushes still to send to the open link after a live reopen.
    flush_output: bool,
    flush_mic: bool,
    host: Box<dyn AudioHost>,
    notify: Notify,
    started: bool,
    link: Option<Link>,
    /// Render ring shared by the serial thread (producer) and the output.
    audio: Arc<Ring>,
    /// Open while the link is open.
    output: Option<Box<dyn Stream>>,
    /// Microphone gate and queue shared by the capture and serial threads.
    mic: Arc<Mic>,
    /// Open while the link is open, unless listen-only.
    input: Option<Box<dyn Stream>>,
    generation: u64,
    error: Option<EngineError>,
    next_attempt: Option<Instant>,
    phones: PhoneManager,
    last_call: Option<Instant>,
    last_media: Option<Instant>,
}

impl Bridge {
    pub fn new(saved_port: String, ducking: bool, audio_options: AudioOptions, notify: Notify) -> Self {
        Self::with_host(saved_port, ducking, audio_options, notify, Box::new(Wasapi))
    }

    fn with_host(
        saved_port: String,
        ducking: bool,
        audio_options: AudioOptions,
        notify: Notify,
        host: Box<dyn AudioHost>,
    ) -> Self {
        Self {
            saved_port,
            ducking,
            link_ducking: None,
            ducking_state: None,
            audio_options,
            audio_changed_at: None,
            link_audio: None,
            link_endpoint: None,
            flush_output: false,
            flush_mic: false,
            host,
            notify,
            started: false,
            link: None,
            audio: Arc::new(Ring::default()),
            output: None,
            mic: Arc::new(Mic::new()),
            input: None,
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

    /// New "Windows ducking during calls" value: sent to the open link at
    /// once (off closes any Communications session), else used by the next.
    pub fn set_ducking(&mut self, enabled: bool) {
        self.ducking = enabled;
        self.sync_link();
    }

    /// New device selection / listen-only. With the bridge running it is
    /// applied live by [`Bridge::tick`] once no newer change arrived for
    /// [`SETTLE`]; otherwise when the next link opens.
    pub fn set_audio(&mut self, options: AudioOptions, now: Instant) {
        if options != self.audio_options {
            self.audio_options = options;
            self.audio_changed_at = Some(now);
        }
    }

    /// Normal close: the link cancels pairing before closing the port.
    pub fn stop(&mut self) {
        self.started = false;
        self.error = None;
        self.next_attempt = None;
        self.close_link();
    }

    fn close_link(&mut self) {
        // Dropping a stream stops and joins its thread.
        self.input = None;
        self.output = None;
        if let Some(link) = self.link.take() {
            link.close();
        }
        self.forget_link();
    }

    /// Clears the per-link state (the link is closed or gone).
    fn forget_link(&mut self) {
        self.phones.reset();
        self.last_call = None;
        self.last_media = None;
        self.ducking_state = None;
        self.link_audio = None;
        self.link_ducking = None;
        self.link_endpoint = None;
        self.flush_output = false;
        self.flush_mic = false;
    }

    pub fn tick(&mut self, now: Instant) {
        if self.output.as_ref().is_some_and(|o| o.failed()) {
            // Device removed or audio service restarted: stop and retry,
            // like a serial failure.
            self.close_link();
            self.next_attempt = Some(now + RETRY);
            self.fail(EngineError {
                kind: ErrorKind::AudioOutput,
                message: "Audio output stopped".into(),
            });
            return;
        }
        if self.input.as_ref().is_some_and(|i| i.failed()) {
            // Microphone removed: same policy as the output (Python stops
            // the bridge on any PortAudio error).
            self.close_link();
            self.next_attempt = Some(now + RETRY);
            self.fail(EngineError {
                kind: ErrorKind::AudioInput,
                message: "Microphone stopped".into(),
            });
            return;
        }
        if self.link.is_some() {
            if self
                .audio_changed_at
                .is_some_and(|t| now.saturating_duration_since(t) >= SETTLE)
            {
                self.apply_audio(now);
            }
            self.sync_link();
            return;
        }
        if !self.started || self.next_attempt.is_some_and(|t| now < t) {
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
        let audio = Arc::clone(&self.audio);
        let mic = Arc::clone(&self.mic);
        match Link::open(&port, audio, mic, self.ducking, move |event| notify(generation, event)) {
            Ok(link) => self.on_link_opened(link),
            Err(err) => self.fail(err),
        }
    }

    /// Opens the audio streams for a freshly opened link (closes it again
    /// on failure).
    fn on_link_opened(&mut self, link: Link) {
        self.link = Some(link);
        self.link_ducking = Some(self.ducking);
        // Pending live changes are part of these options.
        self.audio_changed_at = None;
        // Python opens the output right after the port, then the
        // microphone (not at all in listen-only mode).
        let options = self.audio_options.clone();
        let opened = self.host.open_output(Arc::clone(&self.audio), &options.output).and_then(|output| {
            self.output = Some(output);
            input_device(&options)
                .map(|device| self.host.open_input(Arc::clone(&self.mic), device))
                .transpose()
        });
        match opened {
            Ok(input) => {
                if input.is_none() {
                    tracing::info!("listen-only: microphone not opened");
                }
                self.error = None;
                self.input = input;
                self.link_audio = Some(options);
                // The ducking session must use the render endpoint.
                self.sync_link();
            }
            Err(err) => {
                self.close_link();
                self.fail(err);
            }
        }
    }

    /// Applies the wanted devices/listen-only to the running link: reopens
    /// only the affected streams, never the serial link. Failure → audio
    /// error policy (link closed, retry in 2 s).
    fn apply_audio(&mut self, now: Instant) {
        self.audio_changed_at = None;
        let Some(applied) = self.link_audio.clone() else {
            return;
        };
        let wanted = self.audio_options.clone();
        let reopen = plan(&applied, &wanted);
        if reopen != Reopen::default() {
            tracing::info!(?reopen, ?wanted, "applying audio settings live");
        }
        match self.reopen(reopen, &wanted) {
            Ok(()) => self.link_audio = Some(wanted),
            Err(err) => {
                self.close_link();
                self.next_attempt = Some(now + RETRY);
                self.fail(err);
            }
        }
    }

    fn reopen(&mut self, reopen: Reopen, wanted: &AudioOptions) -> Result<(), EngineError> {
        if reopen.output {
            // Release the old stream first (joins its render thread).
            self.output = None;
            self.flush_output = true;
            self.output = Some(self.host.open_output(Arc::clone(&self.audio), &wanted.output)?);
        }
        if let Some(change) = reopen.input {
            self.input = None;
            self.flush_mic = true;
            if change == InputChange::Open
                && let Some(device) = input_device(wanted)
            {
                self.input = Some(self.host.open_input(Arc::clone(&self.mic), device)?);
            } else {
                tracing::info!("listen-only: microphone closed");
            }
        }
        Ok(())
    }

    /// Sends the serial thread what changed since the last call: ducking
    /// setting, render endpoint, pending flushes. Retried on the next tick
    /// if its queue is full.
    fn sync_link(&mut self) {
        let Some(link) = &self.link else {
            return;
        };
        let send = |control| link.audio(control).is_ok();
        if self.link_ducking != Some(self.ducking) && send(AudioControl::Ducking(self.ducking)) {
            self.link_ducking = Some(self.ducking);
        }
        let endpoint = self.output.as_ref().and_then(|o| o.endpoint_id());
        if let Some(id) = endpoint
            && self.link_endpoint.as_deref() != Some(id)
            && send(AudioControl::Endpoint(id.to_owned()))
        {
            self.link_endpoint = Some(id.to_owned());
        }
        if self.flush_output && send(AudioControl::FlushOutput) {
            self.flush_output = false;
        }
        if self.flush_mic && send(AudioControl::FlushMic) {
            self.flush_mic = false;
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
            LinkEvent::Ducking(state) => self.ducking_state = Some(state),
            LinkEvent::Closed(err) => {
                // The thread has ended; dropping the handle only joins it.
                self.link = None;
                self.input = None; // stops the capture thread
                self.output = None; // stops the render thread
                self.forget_link();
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
        s.ducking = self.ducking_state;
        s.audio = self.link_audio.clone();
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

/// Recording device to open for a link: none in listen-only mode.
fn input_device(options: &AudioOptions) -> Option<&str> {
    (!options.listen_only).then_some(options.microphone.as_str())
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
        Bridge::new(String::new(), true, AudioOptions::default(), Arc::new(|_, _| {}))
    }

    #[test]
    fn listen_only_opens_no_capture_and_sends_no_mic_frame() {
        let options = |listen_only| AudioOptions {
            output: "{out}".into(),
            microphone: "{mic}".into(),
            listen_only,
        };
        assert_eq!(input_device(&options(false)), Some("{mic}"));
        assert_eq!(input_device(&AudioOptions::default()), Some(""), "Windows default");
        assert_eq!(input_device(&options(true)), None);

        // Without a capture stream nothing reaches the queue, so even with
        // the call gate open the serial thread has no PBMIC01! to write.
        let mic = crate::audio::Mic::new();
        let t0 = Instant::now();
        mic.on_audio(16000, t0);
        assert_eq!(mic.gate(t0), Some(16000));
        let mut sender = crate::audio::mic::Sender::new();
        assert!(sender.next_frame(&mic, t0).is_none());
        assert_eq!(mic.counters().sent, 0);
    }

    #[test]
    fn audio_options_apply_to_the_next_link_when_stopped() {
        let t0 = Instant::now();
        let (mut b, log) = fake_bridge(AudioOptions::default());
        // Stopped (no port is ever looked up in this test).
        b.set_audio(options("{out}", "", true), t0);
        // No link open: nothing opened, nothing in use yet.
        b.tick(t0 + SETTLE);
        assert!(log.borrow().events.is_empty());
        assert_eq!(b.snapshot(t0).audio, None);
        // Next link uses the new options.
        let (link, _commands, _controls) = Link::detached("COM9");
        b.on_link_opened(link);
        assert_eq!(log.borrow().events, ["open output {out}"]);
        assert_eq!(b.link_audio, Some(options("{out}", "", true)));
    }

    // ------------------------------------------------- live audio settings

    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::mpsc::Receiver;

    use crate::protocol::ControlCommand;

    #[derive(Default)]
    struct HostLog {
        /// "open output X", "close output X", "open input X", "close input X".
        events: Vec<String>,
        fail_output: bool,
        fail_input: bool,
    }

    struct FakeStream {
        name: String,
        endpoint: Option<String>,
        log: Rc<RefCell<HostLog>>,
    }

    impl Stream for FakeStream {
        fn failed(&self) -> bool {
            false
        }
        fn endpoint_id(&self) -> Option<&str> {
            self.endpoint.as_deref()
        }
    }

    impl Drop for FakeStream {
        fn drop(&mut self) {
            self.log.borrow_mut().events.push(format!("close {}", self.name));
        }
    }

    struct FakeHost(Rc<RefCell<HostLog>>);

    impl FakeHost {
        fn open(&self, kind: &str, device: &str, fail: bool) -> Result<Box<dyn Stream>, EngineError> {
            if fail {
                return Err(EngineError {
                    kind: if kind == "output" { ErrorKind::AudioOutput } else { ErrorKind::AudioInput },
                    message: format!("cannot open {kind}"),
                });
            }
            let name = format!("{kind} {device}");
            self.0.borrow_mut().events.push(format!("open {name}"));
            // "" (Windows default) resolves to the endpoint "default".
            let endpoint = (kind == "output").then(|| if device.is_empty() { "default".into() } else { device.into() });
            Ok(Box::new(FakeStream { name, endpoint, log: Rc::clone(&self.0) }))
        }
    }

    impl AudioHost for FakeHost {
        fn open_output(&mut self, _ring: Arc<Ring>, device: &str) -> Result<Box<dyn Stream>, EngineError> {
            let fail = self.0.borrow().fail_output;
            self.open("output", device, fail)
        }
        fn open_input(&mut self, _mic: Arc<Mic>, device: &str) -> Result<Box<dyn Stream>, EngineError> {
            let fail = self.0.borrow().fail_input;
            self.open("input", device, fail)
        }
    }

    fn options(output: &str, microphone: &str, listen_only: bool) -> AudioOptions {
        AudioOptions {
            output: output.into(),
            microphone: microphone.into(),
            listen_only,
        }
    }

    fn fake_bridge(audio: AudioOptions) -> (Bridge, Rc<RefCell<HostLog>>) {
        let log = Rc::new(RefCell::new(HostLog::default()));
        let host = Box::new(FakeHost(Rc::clone(&log)));
        let b = Bridge::with_host(String::new(), true, audio, Arc::new(|_, _| {}), host);
        (b, log)
    }

    struct Running {
        bridge: Bridge,
        log: Rc<RefCell<HostLog>>,
        commands: Receiver<ControlCommand>,
        controls: Receiver<AudioControl>,
    }

    impl Running {
        /// Host events and link controls since the last call.
        fn take(&mut self) -> (Vec<String>, Vec<AudioControl>) {
            let events = std::mem::take(&mut self.log.borrow_mut().events);
            (events, self.controls.try_iter().collect())
        }

        /// The serial link is still the same one and was never restarted.
        fn assert_same_link(&self, generation: u64) {
            assert_eq!(self.bridge.port(), Some("COM9"));
            assert_eq!(self.bridge.generation, generation);
            assert!(self.commands.try_recv().is_err(), "no serial command sent");
            assert_eq!(self.bridge.error, None);
        }
    }

    /// A started bridge with an open (detached) link and its streams.
    fn running(audio: AudioOptions) -> Running {
        let (mut bridge, log) = fake_bridge(audio);
        bridge.started = true;
        bridge.generation = 7;
        let (link, commands, controls) = Link::detached("COM9");
        bridge.on_link_opened(link);
        let mut r = Running { bridge, log, commands, controls };
        let (_, controls) = r.take();
        assert_eq!(controls, [AudioControl::Endpoint("{a}".into())], "initial endpoint");
        r
    }

    #[test]
    fn output_change_reopens_only_the_render_stream_and_moves_ducking() {
        let t0 = Instant::now();
        let mut r = running(options("{a}", "{m}", false));
        r.bridge.set_audio(options("{b}", "{m}", false), t0);
        r.bridge.tick(t0 + SETTLE);
        let (events, controls) = r.take();
        assert_eq!(events, ["close output {a}", "open output {b}"]);
        assert_eq!(controls, [AudioControl::Endpoint("{b}".into()), AudioControl::FlushOutput]);
        r.assert_same_link(7);
        assert_eq!(r.bridge.snapshot(t0).audio, Some(options("{b}", "{m}", false)));
    }

    #[test]
    fn microphone_change_reopens_only_the_capture_stream() {
        let t0 = Instant::now();
        let mut r = running(options("{a}", "{m}", false));
        r.bridge.set_audio(options("{a}", "{n}", false), t0);
        r.bridge.tick(t0 + SETTLE);
        let (events, controls) = r.take();
        assert_eq!(events, ["close input {m}", "open input {n}"]);
        assert_eq!(controls, [AudioControl::FlushMic]);
        r.assert_same_link(7);
    }

    #[test]
    fn listen_only_closes_and_reopens_the_capture_stream() {
        let t0 = Instant::now();
        let mut r = running(options("{a}", "{m}", false));
        r.bridge.set_audio(options("{a}", "{m}", true), t0);
        r.bridge.tick(t0 + SETTLE);
        let (events, controls) = r.take();
        assert_eq!(events, ["close input {m}"]);
        // Queued blocks dropped: no PBMIC01! after listen-only is on.
        assert_eq!(controls, [AudioControl::FlushMic]);
        assert!(r.bridge.input.is_none());
        // Microphone changed while listen-only: nothing to open.
        let t1 = t0 + SETTLE;
        r.bridge.set_audio(options("{a}", "{n}", true), t1);
        r.bridge.tick(t1 + SETTLE);
        assert_eq!(r.take(), (vec![], vec![]));
        // Listen-only off: the current microphone opens.
        let t2 = t1 + SETTLE;
        r.bridge.set_audio(options("{a}", "{n}", false), t2);
        r.bridge.tick(t2 + SETTLE);
        let (events, controls) = r.take();
        assert_eq!(events, ["open input {n}"]);
        assert_eq!(controls, [AudioControl::FlushMic]);
        r.assert_same_link(7);
    }

    #[test]
    fn rapid_changes_are_coalesced() {
        let t0 = Instant::now();
        let ms = Duration::from_millis(1);
        let mut r = running(options("{a}", "{m}", false));
        for (i, device) in ["{b}", "{c}", "{d}"].iter().enumerate() {
            let t = t0 + 100 * ms * i as u32;
            r.bridge.set_audio(options(device, "{m}", false), t);
            r.bridge.tick(t + 50 * ms);
        }
        assert_eq!(r.take(), (vec![], vec![]), "nothing applied while changing");
        r.bridge.tick(t0 + 200 * ms + SETTLE);
        let (events, controls) = r.take();
        assert_eq!(events, ["close output {a}", "open output {d}"], "only the latest");
        assert_eq!(controls, [AudioControl::Endpoint("{d}".into()), AudioControl::FlushOutput]);
        // Back and forth to the value in use: nothing reopened.
        let t1 = t0 + Duration::from_secs(2);
        r.bridge.set_audio(options("{e}", "{m}", false), t1);
        r.bridge.set_audio(options("{d}", "{m}", false), t1);
        r.bridge.tick(t1 + SETTLE);
        assert_eq!(r.take(), (vec![], vec![]));
        r.assert_same_link(7);
    }

    #[test]
    fn ducking_toggle_is_sent_at_once_without_reopening() {
        let t0 = Instant::now();
        let mut r = running(options("{a}", "{m}", false));
        r.bridge.set_ducking(false);
        assert_eq!(r.take(), (vec![], vec![AudioControl::Ducking(false)]));
        r.bridge.set_ducking(false);
        r.bridge.tick(t0);
        assert_eq!(r.take(), (vec![], vec![]), "sent once");
        r.bridge.set_ducking(true);
        assert_eq!(r.take(), (vec![], vec![AudioControl::Ducking(true)]));
        r.assert_same_link(7);
    }

    #[test]
    fn output_reopen_failure_stops_the_bridge_and_retries() {
        let t0 = Instant::now();
        let mut r = running(options("{a}", "{m}", false));
        r.log.borrow_mut().fail_output = true;
        r.bridge.set_audio(options("{b}", "{m}", false), t0);
        r.bridge.tick(t0 + SETTLE);
        let s = r.bridge.snapshot(t0 + SETTLE);
        assert_eq!(s.state, BridgeState::Error);
        assert_eq!(s.error.unwrap().kind, ErrorKind::AudioOutput);
        assert!(r.bridge.link.is_none(), "link closed like any audio failure");
        assert_eq!(r.bridge.next_attempt, Some(t0 + SETTLE + RETRY));
        let (events, _) = r.take();
        assert_eq!(events, ["close output {a}", "close input {m}"]);
    }

    #[test]
    fn input_reopen_failure_stops_the_bridge_and_retries() {
        let t0 = Instant::now();
        let mut r = running(options("{a}", "{m}", true));
        r.log.borrow_mut().fail_input = true;
        r.bridge.set_audio(options("{a}", "{m}", false), t0);
        r.bridge.tick(t0 + SETTLE);
        let s = r.bridge.snapshot(t0 + SETTLE);
        assert_eq!(s.error.unwrap().kind, ErrorKind::AudioInput);
        assert!(r.bridge.link.is_none());
        assert_eq!(r.bridge.next_attempt, Some(t0 + SETTLE + RETRY));
    }

    /// Real devices through the bridge (live settings): switches the render
    /// stream between two endpoints (default and another active one, if
    /// any) and toggles capture off/on, all on one open link. Plays silence
    /// only. Opt-in: `SMARTCON_TEST_AUDIO=1 cargo test -p smartcon-engine
    /// live_audio_switch -- --ignored --nocapture`.
    #[cfg(windows)]
    #[test]
    #[ignore = "opens the real audio endpoints"]
    fn live_audio_switch() {
        if std::env::var("SMARTCON_TEST_AUDIO").as_deref() != Ok("1") {
            eprintln!("skipped: set SMARTCON_TEST_AUDIO=1");
            return;
        }
        let list = crate::audio::devices::list().expect("enumerate endpoints");
        let mut b = Bridge::new(String::new(), true, AudioOptions::default(), Arc::new(|_, _| {}));
        b.started = true;
        let (link, _commands, controls) = Link::detached("COM9");
        b.on_link_opened(link);
        assert_eq!(b.error, None, "initial open");
        let first = b.output.as_ref().and_then(|o| o.endpoint_id()).unwrap().to_owned();
        let other = list.outputs.iter().map(|e| e.id.clone()).find(|id| *id != first);
        println!("render: default = {first}, other = {other:?}");
        let mut now = Instant::now();
        let mut apply = |b: &mut Bridge, wanted: AudioOptions| {
            let started = Instant::now();
            b.set_audio(wanted, now);
            now += SETTLE;
            b.tick(now);
            assert_eq!(b.error, None, "live change failed");
            std::thread::sleep(Duration::from_millis(400));
            assert!(!b.output.as_ref().unwrap().failed(), "render stream failed");
            assert!(b.input.as_ref().is_none_or(|i| !i.failed()), "capture stream failed");
            println!("applied in {:?}: {:?}", started.elapsed(), b.link_audio);
        };
        let target = other.clone().unwrap_or_else(|| first.clone());
        apply(&mut b, options(&target, "", false));
        assert_eq!(b.output.as_ref().and_then(|o| o.endpoint_id()), Some(target.as_str()));
        apply(&mut b, options("", "", false));
        assert_eq!(b.output.as_ref().and_then(|o| o.endpoint_id()), Some(first.as_str()));
        if list.inputs.is_empty() {
            println!("no recording device: capture toggles skipped");
        } else {
            apply(&mut b, options("", "", true));
            assert!(b.input.is_none());
            apply(&mut b, options("", "", false));
            assert!(b.input.is_some());
        }
        let sent: Vec<_> = controls.try_iter().collect();
        println!("link controls: {sent:?}");
        if other.is_some() {
            assert!(sent.contains(&AudioControl::Endpoint(target)), "ducking not moved");
        }
        assert_eq!(b.port(), Some("COM9"), "serial link kept");
        b.stop();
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
