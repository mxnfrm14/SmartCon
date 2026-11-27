//! Audio engine (Phase 5). Step 1: call voice playback; step 2: microphone;
//! steps 3-5: SBC media decoding, playback and transitions; step 6: Windows
//! ducking during calls; step 7: device selection and listen-only.
//!
//! - [`ring`]: preallocated lock-free SPSC ring (200 ms cap, counters).
//! - [`feed`]: producer side, on the serial thread (transitions, call voice
//!   upsampling, media decoding).
//! - [`sbc`]: incremental FFmpeg SBC decoder (serial thread only).
//! - [`AudioOutput`]: consumer side, a dedicated render thread with COM MTA
//!   and event-driven shared-mode WASAPI on the selected render endpoint
//!   (or the Windows default), category Media, 48 kHz s16 stereo (Windows converts to the mix format).
//! - [`mic`]: call gate, 5-block SPSC queue, downsampling and `PBMIC01!`
//!   framing (platform-independent).
//! - [`AudioInput`]: dedicated capture thread, event-driven shared-mode
//!   WASAPI on the selected recording device (or the Windows default), not
//!   opened at all in listen-only mode, 48 kHz s16 mono (stereo
//!   fallback), feeding [`mic::Mic`].
//! - [`ducking`]: ducking controller (platform-independent) and
//!   [`open_communication()`], the silent Communications session it opens on
//!   the render endpoint during calls (serial thread, COM MTA).
//! - [`devices`]: endpoint enumeration, missing-device policy and the
//!   mapping of the Python app's device labels.

pub mod devices;
pub mod ducking;
pub mod feed;
pub mod mic;
pub mod ring;
pub mod sbc;

#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod communication;
#[cfg(windows)]
mod endpoints;
#[cfg(windows)]
mod wasapi;

use std::sync::Arc;

use crate::model::{EngineError, ErrorKind};
pub use mic::{Mic, MicCounters};
pub use ring::{Counters, Ring};

/// Open render stream. Dropping it stops the render thread and releases the
/// device.
pub struct AudioOutput {
    #[cfg(windows)]
    inner: wasapi::Output,
}

impl AudioOutput {
    /// Opens the render endpoint `device` (endpoint ID; empty = Windows
    /// default; missing → default, see [`devices`]) and starts rendering
    /// from `ring`. Returns once the stream is running (or failed to start).
    pub fn open(ring: Arc<Ring>, device: &str) -> Result<Self, EngineError> {
        #[cfg(windows)]
        {
            wasapi::Output::open(ring, device.to_owned())
                .map(|inner| Self { inner })
                .map_err(audio_error)
        }
        #[cfg(not(windows))]
        {
            let _ = (ring, device);
            Err(audio_error("audio output is only supported on Windows".into()))
        }
    }

    /// True once the render thread has stopped on an error (device removed,
    /// audio service restarted...). The owner should close and reopen.
    pub fn failed(&self) -> bool {
        #[cfg(windows)]
        {
            self.inner.failed()
        }
        #[cfg(not(windows))]
        {
            true
        }
    }

    /// ID of the render endpoint, for the ducking session.
    pub fn endpoint_id(&self) -> Option<&str> {
        #[cfg(windows)]
        {
            Some(self.inner.endpoint())
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// Stops the stream and joins the render thread.
    pub fn close(self) {}
}

/// Opens a silent Communications session (fresh GUID) on the render
/// endpoint `endpoint`. Must run on a thread holding a [`ComGuard`].
pub fn open_communication(endpoint: &str) -> Result<Box<dyn ducking::CommunicationSession>, String> {
    #[cfg(windows)]
    {
        communication::Session::open(endpoint)
            .map(|s| Box::new(s) as Box<dyn ducking::CommunicationSession>)
    }
    #[cfg(not(windows))]
    {
        let _ = endpoint;
        Err("Windows ducking is only supported on Windows".into())
    }
}

/// COM multithreaded apartment for the current thread, left when dropped
/// (no-op off Windows).
pub struct ComGuard {
    #[cfg(windows)]
    _mta: communication::Mta,
}

impl ComGuard {
    pub fn mta() -> Self {
        Self {
            #[cfg(windows)]
            _mta: communication::Mta::enter(),
        }
    }
}

fn audio_error(message: String) -> EngineError {
    EngineError {
        kind: ErrorKind::AudioOutput,
        message,
    }
}

/// Open microphone stream. Dropping it stops the capture thread and releases
/// the device (the Windows microphone privacy indicator goes away).
pub struct AudioInput {
    #[cfg(windows)]
    inner: capture::Input,
}

impl AudioInput {
    /// Opens the recording endpoint `device` (endpoint ID; empty = Windows
    /// default; missing → default) and starts feeding `mic`. Returns once
    /// the stream is running (or failed to start).
    pub fn open(mic: Arc<Mic>, device: &str) -> Result<Self, EngineError> {
        #[cfg(windows)]
        {
            capture::Input::open(mic, device.to_owned())
                .map(|inner| {
                    tracing::info!(channels = inner.channels(), "microphone opened");
                    Self { inner }
                })
                .map_err(input_error)
        }
        #[cfg(not(windows))]
        {
            let _ = (mic, device);
            Err(input_error("microphone capture is only supported on Windows".into()))
        }
    }

    /// True once the capture thread has stopped on an error (device removed...).
    pub fn failed(&self) -> bool {
        #[cfg(windows)]
        {
            self.inner.failed()
        }
        #[cfg(not(windows))]
        {
            true
        }
    }

    /// Stops the stream and joins the capture thread.
    pub fn close(self) {}
}

fn input_error(message: String) -> EngineError {
    EngineError {
        kind: ErrorKind::AudioInput,
        message,
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Real device: opens the default render endpoint and plays ~1 s of
    /// silence. Opt-in: `SMARTCON_TEST_AUDIO=1 cargo test -p smartcon-engine
    /// default_endpoint_plays_silence -- --ignored --nocapture`.
    #[test]
    #[ignore = "opens the real default audio endpoint"]
    fn default_endpoint_plays_silence() {
        if std::env::var("SMARTCON_TEST_AUDIO").as_deref() != Ok("1") {
            eprintln!("skipped: set SMARTCON_TEST_AUDIO=1");
            return;
        }
        let ring = Arc::new(Ring::default());
        let started = std::time::Instant::now();
        let output = AudioOutput::open(Arc::clone(&ring), "").expect("open default endpoint");
        println!("stream running after {:?}", started.elapsed());
        std::thread::sleep(Duration::from_secs(1));
        assert!(!output.failed());
        // Nothing queued: every period was an underrun (filled with silence).
        let counters = ring.counters();
        println!("{counters:?}");
        assert!(counters.underruns > 10, "render thread not pulling: {counters:?}");
        output.close();
        // Reopen right away: the device was released.
        AudioOutput::open(ring, "").expect("reopen").close();
    }

    /// Real device: opens the default recording device for ~1 s. Opt-in:
    /// `SMARTCON_TEST_AUDIO=1 cargo test -p smartcon-engine
    /// default_endpoint_captures -- --ignored --nocapture`.
    #[test]
    #[ignore = "opens the real default recording device"]
    fn default_endpoint_captures() {
        if std::env::var("SMARTCON_TEST_AUDIO").as_deref() != Ok("1") {
            eprintln!("skipped: set SMARTCON_TEST_AUDIO=1");
            return;
        }
        let mic = Arc::new(Mic::new());
        let started = std::time::Instant::now();
        let input = AudioInput::open(Arc::clone(&mic), "").expect("open default recording device");
        println!("capture running after {:?}, {} channel(s)", started.elapsed(), input.inner.channels());
        std::thread::sleep(Duration::from_secs(1));
        assert!(!input.failed());
        let counters = mic.counters();
        println!("{counters:?}");
        // ~50 blocks of 20 ms per second; no call audio, so nothing queued.
        assert!(counters.captured >= 30, "capture thread not delivering: {counters:?}");
        assert_eq!(counters.queued, 0);
        input.close();
        AudioInput::open(mic, "").expect("reopen").close();
    }

    /// Real device, end to end through the engine's ducking controller
    /// (reproduces `pc/test_windows_ducking.py`): our Media render stream
    /// plays silence on the default endpoint; two calls each open a fresh
    /// Communications session on the same endpoint and Windows reports
    /// exactly DUCK then UNDUCK for it; the playback stream keeps running.
    /// Plays silence only and changes no application's volume. Opt-in:
    /// `SMARTCON_TEST_AUDIO=1 cargo test -p smartcon-engine
    /// ducking_controller_ducks_and_unducks -- --ignored --nocapture`.
    #[test]
    #[ignore = "opens the real default audio endpoint"]
    fn ducking_controller_ducks_and_unducks() {
        use std::sync::Mutex;
        use std::sync::mpsc::{Receiver, Sender, channel};
        use std::time::Instant;
        use windows::Win32::Media::Audio::*;
        use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
        use windows::core::{HSTRING, PCWSTR, implement};

        type Event = (&'static str, String);

        #[implement(IAudioVolumeDuckNotification)]
        struct Observer(Mutex<Sender<Event>>);

        impl IAudioVolumeDuckNotification_Impl for Observer_Impl {
            fn OnVolumeDuckNotification(&self, session: &PCWSTR, _count: u32) -> windows::core::Result<()> {
                let id = unsafe { session.to_string() }.unwrap_or_default().to_lowercase();
                let _ = self.0.lock().unwrap().send(("duck", id));
                Ok(())
            }
            fn OnVolumeUnduckNotification(&self, session: &PCWSTR) -> windows::core::Result<()> {
                let id = unsafe { session.to_string() }.unwrap_or_default().to_lowercase();
                let _ = self.0.lock().unwrap().send(("unduck", id));
                Ok(())
            }
        }

        /// Ticks the controller every 20 ms for up to `limit`, collecting
        /// events; returns early once `until` matches.
        fn run(
            ducking: &mut ducking::Ducking,
            events: &Receiver<Event>,
            seen: &mut Vec<Event>,
            limit: Duration,
            until: impl Fn(&Event) -> bool,
        ) -> bool {
            let deadline = Instant::now() + limit;
            while Instant::now() < deadline {
                ducking.tick(Instant::now());
                while let Ok(event) = events.recv_timeout(Duration::from_millis(20)) {
                    let done = until(&event);
                    seen.push(event);
                    if done {
                        return true;
                    }
                }
            }
            false
        }

        if std::env::var("SMARTCON_TEST_AUDIO").as_deref() != Ok("1") {
            eprintln!("skipped: set SMARTCON_TEST_AUDIO=1");
            return;
        }
        let _com = ComGuard::mta(); // like the serial thread
        let ring = Arc::new(Ring::default());
        let output = AudioOutput::open(Arc::clone(&ring), "").expect("open default endpoint");
        let endpoint = output.endpoint_id().expect("endpoint id").to_owned();
        println!("render endpoint {endpoint}");

        let (sender, events) = channel();
        let (manager, observer) = unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let device = enumerator.GetDevice(&HSTRING::from(endpoint.as_str())).unwrap();
            let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None).unwrap();
            let observer: IAudioVolumeDuckNotification = Observer(Mutex::new(sender)).into();
            manager.RegisterDuckNotification(PCWSTR::null(), &observer).unwrap();
            (manager, observer)
        };

        let opener_endpoint = endpoint.clone();
        let mut ducking = ducking::Ducking::new(true, Box::new(move || open_communication(&opener_endpoint)));
        let mut seen = Vec::new();
        let mut ids = Vec::new();
        let mut result = Ok(());
        for round in 1..=2 {
            ducking.control(true, true, true, Instant::now()); // call started
            ducking.tick(Instant::now());
            let Some(id) = ducking.session_id().map(str::to_owned) else {
                result = Err(format!("round {round}: session not opened: {:?}", ducking.state()));
                break;
            };
            println!("round {round}: communication session {id}");
            let mine = |e: &Event| e.1.contains(&id);
            if !run(&mut ducking, &events, &mut seen, Duration::from_secs(3), |e| mine(e) && e.0 == "duck") {
                result = Err(format!("round {round}: no DUCK for {id}: {seen:?}"));
                break;
            }
            ducking.control(true, true, false, Instant::now()); // hangup
            if !run(&mut ducking, &events, &mut seen, Duration::from_secs(3), |e| mine(e) && e.0 == "unduck") {
                result = Err(format!("round {round}: no UNDUCK for {id}: {seen:?}"));
                break;
            }
            // Media playback alone must not trigger another duck.
            run(&mut ducking, &events, &mut seen, Duration::from_secs(1), |_| false);
            let kinds: Vec<_> = seen.iter().filter(|e| mine(e)).map(|e| e.0).collect();
            if kinds != ["duck", "unduck"] {
                result = Err(format!("round {round}: expected [duck, unduck], got {kinds:?}"));
                break;
            }
            assert_eq!(ducking.state(), crate::model::DuckingState::Waiting);
            assert!(!output.failed(), "playback stream failed");
            println!("round {round}: duck -> unduck OK, {:?}", ring.counters());
            ids.push(id);
        }
        unsafe {
            let _ = manager.UnregisterDuckNotification(&observer);
        }
        drop(ducking);
        result.unwrap();
        assert_ne!(ids[0], ids[1], "session GUID reused between calls");
        assert!(!output.failed());
        assert!(ring.counters().underruns > 100, "render thread stopped pulling");
        output.close();
    }

    /// Real devices (step 7): enumerates the active endpoints, then opens the
    /// default render and capture endpoints **by ID** and checks both
    /// streams run on exactly that endpoint; a missing ID falls back to the
    /// default. Plays silence only. Opt-in: `SMARTCON_TEST_AUDIO=1 cargo test
    /// -p smartcon-engine endpoints_open_by_id -- --ignored --nocapture`.
    #[test]
    #[ignore = "opens the real audio endpoints"]
    fn endpoints_open_by_id() {
        use windows::Win32::Media::Audio::*;
        use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};

        if std::env::var("SMARTCON_TEST_AUDIO").as_deref() != Ok("1") {
            eprintln!("skipped: set SMARTCON_TEST_AUDIO=1");
            return;
        }
        let list = devices::list().expect("enumerate endpoints");
        for (kind, endpoints) in [("output", &list.outputs), ("input", &list.inputs)] {
            for e in endpoints.iter() {
                println!("{kind}: {} = {}", e.name, e.id);
            }
        }
        assert!(!list.outputs.is_empty(), "no active render endpoint");
        let (default_out, default_in) = {
            let _com = ComGuard::mta();
            unsafe {
                let enumerator: IMMDeviceEnumerator =
                    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
                let out = endpoints::id_of(&enumerator.GetDefaultAudioEndpoint(eRender, eConsole).unwrap()).unwrap();
                let input = enumerator
                    .GetDefaultAudioEndpoint(eCapture, eConsole)
                    .ok()
                    .map(|d| endpoints::id_of(&d).unwrap());
                (out, input)
            }
        };
        assert!(list.outputs.iter().any(|e| e.id == default_out), "default output not listed");
        assert_eq!(devices::name_of(&default_out).as_deref(), list.outputs.iter().find(|e| e.id == default_out).map(|e| e.name.as_str()));

        let ring = Arc::new(Ring::default());
        let output = AudioOutput::open(Arc::clone(&ring), &default_out).expect("open output by ID");
        assert_eq!(output.endpoint_id(), Some(default_out.as_str()));
        std::thread::sleep(Duration::from_millis(300));
        assert!(!output.failed());
        output.close();
        // Unknown ID → Windows default (logged), never an error.
        let output = AudioOutput::open(Arc::clone(&ring), "{0.0.0.00000000}.{00000000-0000-0000-0000-000000000000}")
            .expect("missing ID falls back");
        assert_eq!(output.endpoint_id(), Some(default_out.as_str()));
        output.close();
        println!("output by ID OK: {:?}", ring.counters());

        let Some(default_in) = default_in else {
            println!("no recording device: capture part skipped");
            return;
        };
        assert!(list.inputs.iter().any(|e| e.id == default_in), "default input not listed");
        let mic = Arc::new(Mic::new());
        let input = AudioInput::open(Arc::clone(&mic), &default_in).expect("open input by ID");
        std::thread::sleep(Duration::from_millis(500));
        assert!(!input.failed());
        assert!(mic.counters().captured >= 10, "capture not delivering: {:?}", mic.counters());
        input.close();
        println!("input by ID OK: {:?}", mic.counters());
    }
}
