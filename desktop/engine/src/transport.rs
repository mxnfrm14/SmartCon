//! USB serial link to the ESP32 (CP210x, 921600 8N1).
//!
//! One I/O thread per open port: it polls the status every 2 s, writes queued
//! commands, reads and parses frames, and reports [`LinkEvent`]s. Behaviour
//! follows `pc/listen.py` `_run_bridge` (DTR/RTS low, 0.1 s read timeout,
//! 0.2 s write timeout, partial writes are errors, pairing cancelled on a
//! normal close).

use std::io::{self, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serialport::{SerialPort, SerialPortType};

use crate::model::{EngineError, ErrorKind};
use crate::protocol::{ControlCommand, Opcode, Packet, Parser, Status, decode_status};

pub const BAUD: u32 = 921_600;
pub const CP210X_VID: u16 = 0x10C4;
pub const CP210X_PID: u16 = 0xEA60;
const READ_TIMEOUT: Duration = Duration::from_millis(100);
const WRITE_TIMEOUT: Duration = Duration::from_millis(200);
pub const STATUS_POLL: Duration = Duration::from_secs(2);
pub const COMMAND_QUEUE: usize = 32;
/// Commands written per loop turn, like the Python app.
const COMMANDS_PER_TURN: usize = 8;
/// Audio activity is reported at most this often per kind.
const ACTIVITY_EVERY: Duration = Duration::from_millis(200);
const STATS_EVERY: Duration = Duration::from_secs(5);

/// What the I/O thread reports to the engine.
#[derive(Clone, Debug, PartialEq)]
pub enum LinkEvent {
    Opened { port: String },
    Status(Status),
    /// Audio frames are arriving (throttled). `call` is false for media.
    Activity { call: bool },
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
    /// later failures arrive as `LinkEvent::Closed(Some(_))`.
    pub fn open(
        name: &str,
        notify: impl Fn(LinkEvent) + Send + 'static,
    ) -> Result<Self, EngineError> {
        let port = open(name)?;
        tracing::info!(port = name, "serial port opened");
        notify(LinkEvent::Opened { port: name.into() });
        let (commands, queue) = sync_channel(COMMAND_QUEUE);
        let stop = Arc::new(AtomicBool::new(false));
        let thread = std::thread::Builder::new()
            .name("serial".into())
            .spawn({
                let stop = Arc::clone(&stop);
                let name = name.to_owned();
                move || {
                    let result = run(port, &queue, &stop, &notify);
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

/// I/O loop. Returns `None` after a normal stop, `Some(error)` on failure.
fn run(
    mut port: Port,
    queue: &Receiver<ControlCommand>,
    stop: &AtomicBool,
    notify: &dyn Fn(LinkEvent),
) -> Option<EngineError> {
    let mut parser = Parser::new();
    let mut buf = vec![0u8; 8192];
    let mut last_poll: Option<Instant> = None;
    let mut last_activity = [None::<Instant>; 2]; // [media, call]
    let mut stats = Stats::default();
    let mut last_stats = Instant::now();
    let error = loop {
        if stop.load(Ordering::Relaxed) {
            // Normal close never leaves a pairing window open (Python parity).
            let cancel = ControlCommand::simple(Opcode::Cancel).frame();
            let _ = write_frame(&mut port, &cancel);
            let _ = port.flush();
            break None;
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
                    Some(status) => notify(LinkEvent::Status(status)),
                    None => stats.invalid_status += 1,
                },
                Packet::Call { sequence, .. } | Packet::Media { sequence, .. } => {
                    let call = matches!(packet, Packet::Call { .. });
                    stats.audio(sequence);
                    let slot = &mut last_activity[usize::from(call)];
                    let now = Instant::now();
                    if slot.is_none_or(|t| now.duration_since(t) >= ACTIVITY_EVERY) {
                        *slot = Some(now);
                        notify(LinkEvent::Activity { call });
                    }
                }
            }
        }
        for line in parser.take_log_lines() {
            tracing::info!(target: "esp32", "{line}");
        }
        if last_stats.elapsed() >= STATS_EVERY {
            stats.bad = parser.bad;
            tracing::debug!(?stats, "serial");
            last_stats = Instant::now();
        }
    };
    drop(port);
    error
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
    fn sequence_gaps_are_counted_with_wraparound() {
        let mut stats = Stats::default();
        for seq in [u32::MAX - 1, u32::MAX, 0, 3, 2] {
            stats.audio(seq);
        }
        // MAX-1 -> MAX -> 0 (no loss), 0 -> 3 (2 lost), 3 -> 2 (reordered: ignored).
        assert_eq!((stats.packets, stats.missing), (5, 2));
    }
}
