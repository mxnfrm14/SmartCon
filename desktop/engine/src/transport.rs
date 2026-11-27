//! USB serial link to the ESP32 (CP210x, 921600 8N1).
//!
//! One I/O thread per open port: it polls the status every 2 s, writes queued
//! commands, reads and parses frames, and reports [`LinkEvent`]s. Behaviour
//! follows `pc/listen.py` `_run_bridge` (DTR/RTS low, 0.1 s read timeout,
//! 0.2 s write timeout, partial writes are errors, pairing cancelled on a
//! normal close). The same thread runs the Windows ducking controller
//! (COM MTA), like Python's bridge thread. Audio settings changed while the
//! link runs reach this thread as [`AudioControl`]s; the port stays open.

use std::cell::RefCell;
use std::io::{self, Read, Write};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serialport::{SerialPort, SerialPortType};

use crate::audio::ducking::Ducking;
use crate::audio::feed::{AudioFeed, MEDIA_RATE};
use crate::audio::sbc::{MediaDecoder, SbcDecoder};
use crate::audio::mic::{self, Mic};
use crate::audio::{self, ComGuard, Ring};
use crate::model::{DuckingState, EngineError, ErrorKind};
use crate::protocol::{ControlCommand, Opcode, Packet, Parser, Status, decode_status};

pub const BAUD: u32 = 921_600;
pub const CP210X_VID: u16 = 0x10C4;
pub const CP210X_PID: u16 = 0xEA60;
const READ_TIMEOUT: Duration = Duration::from_millis(100);
const WRITE_TIMEOUT: Duration = Duration::from_millis(200);
pub const STATUS_POLL: Duration = Duration::from_secs(2);
pub const COMMAND_QUEUE: usize = 32;
/// Pending live audio changes (the bridge coalesces them, so few are queued).
pub const AUDIO_CONTROL_QUEUE: usize = 16;
/// Commands written per loop turn, like the Python app.
const COMMANDS_PER_TURN: usize = 8;
/// Audio activity is reported at most this often per kind.
const ACTIVITY_EVERY: Duration = Duration::from_millis(200);
const STATS_EVERY: Duration = Duration::from_secs(5);

/// Live audio change for the running link, applied by the I/O thread
/// (which owns the ducking session, the render producer and the microphone
/// sender). Never restarts the serial link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioControl {
    /// "Windows ducking during calls" changed: off closes the session at once.
    Ducking(bool),
    /// The render stream is open on this endpoint (first open or live
    /// change): the ducking session must use it, so an open one is moved.
    Endpoint(String),
    /// The render stream was reopened: drop queued audio and treat the next
    /// frame as a transition (ring cleared, SBC decoder reset).
    FlushOutput,
    /// The capture stream was closed or reopened: drop queued microphone
    /// blocks so nothing captured before the change is sent.
    FlushMic,
}

/// What the I/O thread reports to the engine.
#[derive(Clone, Debug, PartialEq)]
pub enum LinkEvent {
    Opened { port: String },
    Status(Status),
    /// Audio frames are arriving (throttled). `call` is false for media.
    Activity { call: bool },
    /// The ducking controller changed state (sent once at start, then on change).
    Ducking(DuckingState),
    /// The link is closed. `None` after a normal stop.
    Closed(Option<EngineError>),
}

// ---------------------------------------------------------------- discovery

/// A serial port seen on the system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortInfo {
    pub name: String,
    /// USB VID/PID when known.
    pub usb: Option<(u16, u16)>,
}

impl PortInfo {
    pub fn is_cp210x(&self) -> bool {
        self.usb == Some((CP210X_VID, CP210X_PID))
    }
}

pub fn list_ports() -> Vec<PortInfo> {
    serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        .map(|p| PortInfo {
            usb: match p.port_type {
                SerialPortType::UsbPort(usb) => Some((usb.vid, usb.pid)),
                _ => None,
            },
            name: p.port_name,
        })
        .collect()
}

/// Picks the port to open: the saved port if it is a CP210x, else the first
/// CP210x, else the saved port if it exists (another adapter), else none.
pub fn choose_port(ports: &[PortInfo], saved: &str) -> Option<String> {
    let saved_port = ports.iter().find(|p| p.name.eq_ignore_ascii_case(saved));
    if let Some(p) = saved_port.filter(|p| p.is_cp210x()) {
        return Some(p.name.clone());
    }
    let mut cp210x = ports.iter().filter(|p| p.is_cp210x());
    if let Some(p) = cp210x.next() {
        if cp210x.next().is_some() {
            tracing::warn!(port = %p.name, "several CP210x adapters found; using the first");
        }
        return Some(p.name.clone());
    }
    saved_port.map(|p| p.name.clone())
}

// --------------------------------------------------------------------- open

type Port = Box<dyn SerialPort>;

/// Opens without pulsing DTR/RTS (which would reset the ESP32).
/// `serialport` writes a DCB with DTR and RTS disabled right after
/// `CreateFile`, like pyserial with `dtr = rts = False` before `open()`.
fn open(name: &str) -> Result<Port, EngineError> {
    let port = serialport::new(name, BAUD)
        .flow_control(serialport::FlowControl::None)
        .dtr_on_open(false)
        .timeout(READ_TIMEOUT)
        .open_native()
        .map_err(|e| open_error(name, &e))?;
    #[cfg(windows)]
    set_timeouts(&port).map_err(|e| EngineError {
        kind: ErrorKind::Internal,
        message: format!("Cannot configure {name}: {e}"),
    })?;
    let mut port: Port = Box::new(port);
    // Belt and braces: both lines low.
    let _ = port.write_request_to_send(false);
    let _ = port.write_data_terminal_ready(false);
    Ok(port)
}

/// Distinct read (0.1 s) and write (0.2 s) timeouts; `serialport` only has one.
#[cfg(windows)]
fn set_timeouts(port: &serialport::COMPort) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Devices::Communication::{COMMTIMEOUTS, SetCommTimeouts};
    let timeouts = COMMTIMEOUTS {
        // Return as soon as any byte is available, else after the constant.
        ReadIntervalTimeout: u32::MAX,
        ReadTotalTimeoutMultiplier: u32::MAX,
        ReadTotalTimeoutConstant: READ_TIMEOUT.as_millis() as u32,
        WriteTotalTimeoutMultiplier: 0,
        WriteTotalTimeoutConstant: WRITE_TIMEOUT.as_millis() as u32,
    };
    // SAFETY: the handle is owned by `port` and valid for this call.
    if unsafe { SetCommTimeouts(port.as_raw_handle() as _, &timeouts) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// `serialport` reports both "missing" and "access denied" as `NoDevice`;
/// a port that is still listed but cannot be opened is held by another app.
fn open_error(name: &str, error: &serialport::Error) -> EngineError {
    let listed = list_ports()
        .iter()
        .any(|p| p.name.eq_ignore_ascii_case(name));
    if listed && error.kind() == serialport::ErrorKind::NoDevice {
        EngineError {
            kind: ErrorKind::PortBusy,
            message: format!("{name} is used by another application"),
        }
    } else if !listed {
        EngineError {
            kind: ErrorKind::DeviceNotFound,
            message: format!("{name} not found"),
        }
    } else {
        EngineError {
            kind: ErrorKind::Internal,
            message: format!("Cannot open {name}: {error}"),
        }
    }
}

/// Test open for diagnostics: opens (DTR/RTS low, no ESP32 reset) and closes.
pub fn probe(name: &str) -> crate::diagnostics::PortProbe {
    use crate::diagnostics::PortProbe;
    match open(name) {
        Ok(port) => {
            drop(port);
            PortProbe::Available
        }
        Err(err) if err.kind == ErrorKind::PortBusy => PortProbe::Busy,
        Err(err) => PortProbe::Failed(err.message),
    }
}

// ------------------------------------------------------------------- link

/// Handle to a running I/O thread. Dropping it stops the thread and closes the port.
pub struct Link {
    pub port: String,
    commands: SyncSender<ControlCommand>,
    audio: SyncSender<AudioControl>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SendError {
    /// The bounded queue is full.
    Full,
    /// The I/O thread has ended.
    Closed,
}

impl Link {
    /// Opens `name` and starts the I/O thread. Errors are returned directly;
    /// later failures arrive as `LinkEvent::Closed(Some(_))`. Call voice is
    /// upsampled into `audio` (the render ring) on the I/O thread; received
    /// audio drives the `mic` gate, and queued microphone blocks are written
    /// as `PBMIC01!` frames. `ducking` is the initial "Windows ducking during
    /// calls" setting; the session opens only once the render endpoint has
    /// been sent ([`AudioControl::Endpoint`]).
    pub fn open(
        name: &str,
        audio: Arc<Ring>,
        mic: Arc<Mic>,
        ducking: bool,
        notify: impl Fn(LinkEvent) + Send + 'static,
    ) -> Result<Self, EngineError> {
        let port = open(name)?;
        tracing::info!(port = name, "serial port opened");
        notify(LinkEvent::Opened { port: name.into() });
        let (commands, queue) = sync_channel(COMMAND_QUEUE);
        let (audio_controls, controls) = sync_channel(AUDIO_CONTROL_QUEUE);
        let stop = Arc::new(AtomicBool::new(false));
        let thread = std::thread::Builder::new()
            .name("serial".into())
            .spawn({
                let stop = Arc::clone(&stop);
                let name = name.to_owned();
                move || {
                    // The ducking session is a COM object owned by this thread.
                    let com = ComGuard::mta();
                    let endpoint = Rc::new(RefCell::new(None));
                    let ducking = Ducking::new(ducking, opener(Rc::clone(&endpoint)));
                    let result = run(port, &queue, &controls, &stop, &notify, audio, &mic, ducking, &endpoint);
                    drop(com);
                    // No call audio any more: no microphone data either.
                    mic.reset_gate();
                    if let Some(err) = &result {
                        tracing::warn!(port = %name, error = %err.message, "serial link closed");
                    } else {
                        tracing::info!(port = %name, "serial port closed");
                    }
                    notify(LinkEvent::Closed(result));
                }
            })
            .map_err(|e| EngineError {
                kind: ErrorKind::Internal,
                message: format!("Cannot start serial thread: {e}"),
            })?;
        Ok(Self {
            port: name.into(),
            commands,
            audio: audio_controls,
            stop,
            thread: Some(thread),
        })
    }

    pub fn send(&self, command: ControlCommand) -> Result<(), SendError> {
        self.commands.try_send(command).map_err(|e| match e {
            std::sync::mpsc::TrySendError::Full(_) => SendError::Full,
            std::sync::mpsc::TrySendError::Disconnected(_) => SendError::Closed,
        })
    }

    /// Queues a live audio change for the I/O thread (never blocks).
    pub fn audio(&self, control: AudioControl) -> Result<(), SendError> {
        self.audio.try_send(control).map_err(|e| match e {
            std::sync::mpsc::TrySendError::Full(_) => SendError::Full,
            std::sync::mpsc::TrySendError::Disconnected(_) => SendError::Closed,
        })
    }

    /// A link without port or I/O thread, for bridge tests: returns the
    /// receiving ends of its command and audio queues.
    #[cfg(test)]
    pub(crate) fn detached(port: &str) -> (Self, Receiver<ControlCommand>, Receiver<AudioControl>) {
        let (commands, queue) = sync_channel(COMMAND_QUEUE);
        let (audio, controls) = sync_channel(AUDIO_CONTROL_QUEUE);
        let link = Self {
            port: port.into(),
            commands,
            audio,
            stop: Arc::new(AtomicBool::new(false)),
            thread: None,
        };
        (link, queue, controls)
    }

    /// Normal close: cancels pairing, closes the port, joins the thread.
    pub fn close(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn write_frame(port: &mut Port, frame: &[u8]) -> Result<(), EngineError> {
    match port.write(frame) {
        Ok(n) if n == frame.len() => Ok(()),
        Ok(n) => Err(disconnected(format!(
            "Incomplete write ({n}/{} bytes)",
            frame.len()
        ))),
        Err(e) => Err(disconnected(format!("Write failed: {e}"))),
    }
}

fn disconnected(message: String) -> EngineError {
    EngineError {
        kind: ErrorKind::Disconnected,
        message,
    }
}

/// Render endpoint as last reported by the bridge (I/O thread only).
type Endpoint = Rc<RefCell<Option<String>>>;

/// Opens Communications sessions on the current render endpoint.
fn opener(endpoint: Endpoint) -> audio::ducking::Opener {
    Box::new(move || match endpoint.borrow().as_deref() {
        Some(id) => audio::open_communication(id),
        None => Err("no audio output".into()),
    })
}

/// Applies one live audio change on the I/O thread.
fn apply_audio<D: MediaDecoder>(
    control: AudioControl,
    ducking: &mut Ducking,
    endpoint: &RefCell<Option<String>>,
    feed: &mut AudioFeed<D>,
    mic: &Mic,
) {
    match control {
        AudioControl::Ducking(enabled) => {
            tracing::info!(enabled, "Windows ducking setting changed");
            ducking.set_enabled(enabled);
        }
        AudioControl::Endpoint(id) => {
            let previous = endpoint.replace(Some(id));
            if previous.is_some() && previous != *endpoint.borrow() {
                // Moves an open session: reopened on the new endpoint next tick.
                ducking.endpoint_changed();
            }
        }
        AudioControl::FlushOutput => feed.flush(),
        AudioControl::FlushMic => mic.discard(),
    }
}

/// I/O loop. Returns `None` after a normal stop, `Some(error)` on failure.
/// `ducking` is dropped on return (session released on every exit path).
#[allow(clippy::too_many_arguments)]
fn run(
    mut port: Port,
    queue: &Receiver<ControlCommand>,
    controls: &Receiver<AudioControl>,
    stop: &AtomicBool,
    notify: &dyn Fn(LinkEvent),
    audio: Arc<Ring>,
    mic: &Mic,
    mut ducking: Ducking,
    endpoint: &RefCell<Option<String>>,
) -> Option<EngineError> {
    // Python creates its `MediaDecoder` when the bridge starts and fails
    // the run if FFmpeg is unusable; same here.
    let decoder = match SbcDecoder::new() {
        Ok(decoder) => decoder,
        Err(e) => {
            return Some(EngineError {
                kind: ErrorKind::Internal,
                message: format!("SBC decoder unavailable: {e}"),
            });
        }
    };
    let mut feed = AudioFeed::new(Arc::clone(&audio), decoder);
    // Python: one queue and sequence per bridge run; never send blocks
    // captured for a previous link.
    mic.discard();
    let mut mic_sender = mic::Sender::new();
    let mut parser = Parser::new();
    let mut buf = vec![0u8; 8192];
    let mut last_poll: Option<Instant> = None;
    let mut last_activity = [None::<Instant>; 2]; // [media, call]
    let mut stats = Stats::default();
    let mut last_stats = Instant::now();
    let mut ducking_state = ducking.state();
    notify(LinkEvent::Ducking(ducking_state));
    let error = loop {
        if stop.load(Ordering::Relaxed) {
            // Normal close never leaves a pairing window open (Python parity).
            let cancel = ControlCommand::simple(Opcode::Cancel).frame();
            let _ = write_frame(&mut port, &cancel);
            let _ = port.flush();
            break None;
        }
        // Live audio changes (device, listen-only, ducking setting).
        while let Ok(control) = controls.try_recv() {
            apply_audio(control, &mut ducking, endpoint, &mut feed, mic);
        }
        let now = Instant::now();
        let mut outgoing = Vec::new();
        if last_poll.is_none_or(|t| now.duration_since(t) >= STATUS_POLL) {
            outgoing.push(ControlCommand::simple(Opcode::Status));
            last_poll = Some(now);
        }
        for _ in 0..COMMANDS_PER_TURN {
            match queue.try_recv() {
                Ok(command) => outgoing.push(command),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
        if let Some(err) = outgoing
            .iter()
            .find_map(|c| write_frame(&mut port, &c.frame()).err())
        {
            break Some(err);
        }
        let n = match port.read(&mut buf) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::TimedOut => 0,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => 0,
            Err(e) => break Some(disconnected(format!("Read failed: {e}"))),
        };
        stats.bytes += n as u64;
        for packet in parser.feed(&buf[..n]) {
            match packet {
                Packet::Control(payload) => match decode_status(&payload) {
                    Some(status) => {
                        // Only validated snapshots drive ducking (Python `control`).
                        ducking.control(status.ready, status.hfp, status.call, Instant::now());
                        notify(LinkEvent::Status(status));
                    }
                    None => stats.invalid_status += 1,
                },
                Packet::Call { sequence, .. } | Packet::Media { sequence, .. } => {
                    let call = matches!(packet, Packet::Call { .. });
                    stats.audio(sequence);
                    let now = Instant::now();
                    route_audio(&packet, mic, &mut feed, now);
                    let slot = &mut last_activity[usize::from(call)];
                    if slot.is_none_or(|t| now.duration_since(t) >= ACTIVITY_EVERY) {
                        *slot = Some(now);
                        notify(LinkEvent::Activity { call });
                    }
                }
            }
        }
        // Every turn (≤ ~100 ms: read timeout), like Python's `tick`; waits
        // for the audio output so the session uses the same endpoint.
        if endpoint.borrow().is_some() {
            ducking.tick(Instant::now());
        }
        if ducking.state() != ducking_state {
            ducking_state = ducking.state();
            notify(LinkEvent::Ducking(ducking_state));
        }
        // Microphone frames queued by the capture thread (Python's
        // `send_microphone` thread; here the same serial thread writes them,
        // so writes never interleave). Write failures close the link.
        if let Some(err) = send_microphone(&mut port, mic, &mut mic_sender) {
            break Some(err);
        }
        for line in parser.take_log_lines() {
            tracing::info!(target: "esp32", "{line}");
        }
        if last_stats.elapsed() >= STATS_EVERY {
            stats.bad = parser.bad;
            let audio = audio.counters();
            let mic = mic.counters();
            tracing::debug!(
                ?stats,
                sbc_errors = feed.decode_errors(),
                underruns = audio.underruns,
                overruns = audio.overruns,
                mic_captured = mic.captured,
                mic_sent = mic.sent,
                mic_dropped = mic.dropped,
                mic_stale = mic.stale,
                mic_peak = mic.peak,
                "serial"
            );
            last_stats = Instant::now();
        }
    };
    drop(port);
    error
}

/// One audio packet: updates the microphone gate (call audio opens it,
/// media closes it at once) and feeds the render ring.
fn route_audio<D: MediaDecoder>(packet: &Packet, mic: &Mic, feed: &mut AudioFeed<D>, now: Instant) {
    match packet {
        Packet::Call { rate, sequence, pcm } => {
            mic.on_audio(*rate, now);
            feed.on_audio(*rate, *sequence, pcm, now);
        }
        Packet::Media { sequence, sbc } => {
            mic.on_audio(MEDIA_RATE, now);
            feed.on_audio(MEDIA_RATE, *sequence, sbc, now);
        }
        Packet::Control(_) => {}
    }
}

/// Writes every queued microphone block that is still fresh.
fn send_microphone(port: &mut Port, mic: &Mic, sender: &mut mic::Sender) -> Option<EngineError> {
    while let Some(frame) = sender.next_frame(mic, Instant::now()) {
        if let Err(err) = write_frame(port, &frame) {
            return Some(err);
        }
        sender.sent(mic);
    }
    None
}

/// Link counters, logged every 5 s (same names as the Python console output).
#[derive(Debug, Default)]
struct Stats {
    bytes: u64,
    packets: u64,
    /// Missing sequence numbers (audio frames lost).
    missing: u64,
    bad: u64,
    invalid_status: u64,
    previous: Option<u32>,
}

impl Stats {
    fn audio(&mut self, sequence: u32) {
        if let Some(previous) = self.previous {
            let delta = sequence.wrapping_sub(previous).wrapping_sub(1);
            if delta < 0x8000_0000 {
                self.missing += u64::from(delta);
            }
        }
        self.previous = Some(sequence);
        self.packets += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port(name: &str, usb: Option<(u16, u16)>) -> PortInfo {
        PortInfo {
            name: name.into(),
            usb,
        }
    }

    const CP: Option<(u16, u16)> = Some((CP210X_VID, CP210X_PID));

    #[test]
    fn port_choice() {
        let ports = [
            port("COM1", None),
            port("COM5", CP),
            port("COM3", CP),
            port("COM7", Some((0x1A86, 0x7523))),
        ];
        assert_eq!(choose_port(&ports, "COM3").as_deref(), Some("COM3"));
        assert_eq!(choose_port(&ports, "com3").as_deref(), Some("COM3"));
        // Saved port is not a CP210x: prefer the detected device.
        assert_eq!(choose_port(&ports, "COM7").as_deref(), Some("COM5"));
        assert_eq!(choose_port(&ports, "").as_deref(), Some("COM5"));
        // No CP210x: fall back to the saved port if it exists.
        let others = [port("COM1", None), port("COM7", Some((0x1A86, 0x7523)))];
        assert_eq!(choose_port(&others, "COM7").as_deref(), Some("COM7"));
        assert_eq!(choose_port(&others, "COM3"), None);
        assert_eq!(choose_port(&[], "COM3"), None);
    }

    #[test]
    fn media_closes_the_mic_gate_and_reaches_the_ring() {
        use crate::audio::feed::tests::FakeDecoder;
        let ring = Arc::new(Ring::default());
        let mic = Mic::new();
        let mut feed = AudioFeed::new(Arc::clone(&ring), FakeDecoder::default());
        let t0 = Instant::now();
        let ms = Duration::from_millis(1);
        let call = Packet::Call { rate: 16000, sequence: 0, pcm: vec![1, 0] };
        route_audio(&call, &mic, &mut feed, t0);
        assert_eq!(mic.gate(t0 + ms), Some(16000));
        let media = Packet::Media { sequence: 1, sbc: vec![9, 9] };
        route_audio(&media, &mic, &mut feed, t0 + 2 * ms);
        // Gate closed at once; the call audio was cleared by the transition.
        assert_eq!(mic.gate(t0 + 2 * ms), None);
        assert_eq!(ring.queued(), 2);
        // Call again: gate reopens.
        let call = Packet::Call { rate: 16000, sequence: 2, pcm: vec![1, 0] };
        route_audio(&call, &mic, &mut feed, t0 + 3 * ms);
        assert_eq!(mic.gate(t0 + 3 * ms), Some(16000));
    }

    /// Fake Communications session that logs which endpoint it was opened on.
    struct FakeSession {
        id: String,
        closed: Rc<RefCell<Vec<String>>>,
    }

    impl audio::ducking::CommunicationSession for FakeSession {
        fn id(&self) -> &str {
            &self.id
        }
        fn pump(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    impl Drop for FakeSession {
        fn drop(&mut self) {
            self.closed.borrow_mut().push(self.id.clone());
        }
    }

    struct Serial {
        ducking: Ducking,
        endpoint: Endpoint,
        feed: AudioFeed<crate::audio::feed::tests::FakeDecoder>,
        ring: Arc<Ring>,
        mic: Mic,
        opened: Rc<RefCell<Vec<String>>>,
        closed: Rc<RefCell<Vec<String>>>,
    }

    /// I/O-thread state with a fake session opener: sessions are named
    /// after the endpoint they were opened on.
    fn serial() -> Serial {
        let endpoint: Endpoint = Rc::new(RefCell::new(None));
        let opened = Rc::new(RefCell::new(Vec::new()));
        let closed = Rc::new(RefCell::new(Vec::new()));
        let open: audio::ducking::Opener = Box::new({
            let endpoint = Rc::clone(&endpoint);
            let opened = Rc::clone(&opened);
            let closed = Rc::clone(&closed);
            move || {
                let id = endpoint.borrow().clone().ok_or("no audio output")?;
                opened.borrow_mut().push(id.clone());
                Ok(Box::new(FakeSession { id, closed: Rc::clone(&closed) }) as Box<dyn audio::ducking::CommunicationSession>)
            }
        });
        let ring = Arc::new(Ring::default());
        Serial {
            ducking: Ducking::new(true, open),
            endpoint,
            feed: AudioFeed::new(Arc::clone(&ring), crate::audio::feed::tests::FakeDecoder::default()),
            ring,
            mic: Mic::new(),
            opened,
            closed,
        }
    }

    impl Serial {
        fn apply(&mut self, control: AudioControl) {
            apply_audio(control, &mut self.ducking, &self.endpoint, &mut self.feed, &self.mic);
        }
    }

    #[test]
    fn output_change_moves_the_ducking_session_to_the_new_endpoint() {
        let t0 = Instant::now();
        let mut s = serial();
        s.apply(AudioControl::Endpoint("A".into()));
        s.ducking.control(true, true, true, t0);
        s.ducking.tick(t0);
        assert_eq!(s.ducking.session_id(), Some("A"));
        // Same endpoint again (e.g. default -> explicit same device): kept.
        s.apply(AudioControl::Endpoint("A".into()));
        assert!(s.closed.borrow().is_empty());
        s.apply(AudioControl::Endpoint("B".into()));
        assert_eq!(*s.closed.borrow(), ["A"], "old session released at once");
        s.ducking.tick(t0 + Duration::from_millis(50));
        assert_eq!(s.ducking.session_id(), Some("B"));
        assert_eq!(*s.opened.borrow(), ["A", "B"]);
    }

    #[test]
    fn ducking_off_closes_the_session_at_once() {
        let t0 = Instant::now();
        let mut s = serial();
        s.apply(AudioControl::Endpoint("A".into()));
        s.ducking.control(true, true, true, t0);
        s.ducking.tick(t0);
        s.apply(AudioControl::Ducking(false));
        assert_eq!(*s.closed.borrow(), ["A"]);
        assert_eq!(s.ducking.state(), DuckingState::Disabled);
        s.apply(AudioControl::Ducking(true));
        s.ducking.control(true, true, true, t0 + Duration::from_secs(2));
        s.ducking.tick(t0 + Duration::from_secs(2));
        assert_eq!(s.ducking.state(), DuckingState::Active);
    }

    #[test]
    fn flush_output_drops_queued_audio_and_resets_the_decoder() {
        let t0 = Instant::now();
        let mut s = serial();
        let media = Packet::Media { sequence: 0, sbc: vec![1, 2] };
        route_audio(&media, &s.mic, &mut s.feed, t0);
        assert_eq!(s.ring.queued(), 2);
        s.apply(AudioControl::FlushOutput);
        assert_eq!(s.ring.queued(), 0);
        let media = Packet::Media { sequence: 1, sbc: vec![3] };
        route_audio(&media, &s.mic, &mut s.feed, t0 + Duration::from_millis(5));
        assert_eq!(s.ring.queued(), 1, "only audio received after the change");
    }

    #[test]
    fn flush_mic_drops_blocks_captured_before_the_change() {
        let t0 = Instant::now();
        let mut s = serial();
        s.mic.on_audio(16000, t0);
        let mut capture = mic::Capture::new(&s.mic, 1);
        capture.write(&[0u8; mic::BLOCK_FRAMES * 2], t0);
        assert_eq!(s.mic.counters().queued, 1);
        s.apply(AudioControl::FlushMic);
        let mut sender = mic::Sender::new();
        assert!(sender.next_frame(&s.mic, t0).is_none(), "no PBMIC01! after the flush");
    }

    #[test]
    fn sequence_gaps_are_counted_with_wraparound() {
        let mut stats = Stats::default();
        for seq in [u32::MAX - 1, u32::MAX, 0, 3, 2] {
            stats.audio(seq);
        }
        // MAX-1 -> MAX -> 0 (no loss), 0 -> 3 (2 lost), 3 -> 2 (reordered: ignored).
        assert_eq!((stats.packets, stats.missing), (5, 2));
    }
}
