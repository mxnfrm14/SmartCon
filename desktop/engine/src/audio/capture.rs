//! Event-driven shared-mode WASAPI capture stream for the microphone
//! (Phase 5 step 2), same thread model as the render stream in
//! [`super::wasapi`]: dedicated thread, COM MTA, MMCSS "Pro Audio".
//!
//! Endpoint: the saved capture endpoint (step 7), or with "Windows default"
//! the default capture endpoint for the **eConsole** role, i.e. the Windows
//! "default recording device". The Python app opens PortAudio's default
//! input (MME sound mapper), which follows that same device.
//!
//! Format: 48 kHz s16 with AUTOCONVERTPCM (Windows converts from the mix
//! format), mono first, then stereo if mono is refused (Python probes the
//! same order with `check_input_settings`).
//!
//! The capture loop only waits on events, reads packets and hands them to
//! [`Capture`] (preallocated, lock-free): no allocation, lock or logging
//! until it exits.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, SetEvent,
    WaitForMultipleObjects,
};
use windows::core::w;

use super::devices::Flow;
use super::endpoints::open_device;
use super::mic::{Capture, Mic};
use super::wasapi::{Event, Running, describe};

/// Shared-mode capture buffer. Larger than one 20 ms block so a late wake-up
/// never loses data; it adds no latency (packets arrive every device period).
const BUFFER_100NS: i64 = 1_000_000;
const SAMPLE_BYTES: usize = 2;
const START_TIMEOUT: Duration = Duration::from_secs(5);
const WAIT_MS: u32 = 500;

pub struct Input {
    stop: Arc<Event>,
    failed: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    channels: usize,
}

impl Input {
    /// `device`: saved endpoint ID, empty = Windows default.
    pub fn open(mic: Arc<Mic>, device: String) -> Result<Self, String> {
        let stop = Arc::new(Event::new().map_err(|e| format!("CreateEvent: {e}"))?);
        let failed = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready) = sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("audio-capture".into())
            .spawn({
                let stop = Arc::clone(&stop);
                let failed = Arc::clone(&failed);
                move || capture_thread(&mic, &device, &stop, &failed, ready_tx)
            })
            .map_err(|e| format!("Cannot start microphone thread: {e}"))?;
        let mut input = Self {
            stop,
            failed,
            thread: Some(thread),
            channels: 0,
        };
        match ready.recv_timeout(START_TIMEOUT) {
            Ok(Ok(channels)) => {
                input.channels = channels;
                Ok(input)
            }
            Ok(Err(message)) => Err(message),
            Err(RecvTimeoutError::Disconnected) => Err("Microphone thread ended".into()),
            Err(RecvTimeoutError::Timeout) => {
                let _ = unsafe { SetEvent(input.stop.0) };
                input.thread = None;
                Err("Microphone did not start in time".into())
            }
        }
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    pub fn channels(&self) -> usize {
        self.channels
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        let _ = unsafe { SetEvent(self.stop.0) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

type Ready = SyncSender<Result<usize, String>>;

fn capture_thread(mic: &Mic, device: &str, stop: &Event, failed: &AtomicBool, ready: Ready) {
    let mut ready = Some(ready);
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if let Err(e) = hr.ok() {
        let _ = ready.take().map(|r| r.send(Err(format!("CoInitializeEx: {e}"))));
        return;
    }
    let result = stream(mic, device, stop, &mut ready);
    unsafe { CoUninitialize() };
    match (result, ready.take()) {
        (Err(e), Some(ready)) => {
            let _ = ready.send(Err(describe(&e)));
        }
        (Err(e), None) => {
            failed.store(true, Ordering::Relaxed);
            tracing::warn!(error = %describe(&e), counters = ?mic.counters(), "microphone stopped");
        }
        (Ok(()), _) => tracing::info!(counters = ?mic.counters(), "microphone closed"),
    }
}

fn format(channels: u16) -> WAVEFORMATEX {
    let block = channels * SAMPLE_BYTES as u16;
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: channels,
        nSamplesPerSec: 48_000,
        nAvgBytesPerSec: 48_000 * u32::from(block),
        nBlockAlign: block,
        wBitsPerSample: 16,
        cbSize: 0,
    }
}

/// Activates a client on `device` and initializes it for `channels`.
fn open_client(device: &IMMDevice, channels: u16) -> windows::core::Result<IAudioClient> {
    unsafe {
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            BUFFER_100NS,
            0,
            &format(channels),
            None,
        )?;
        Ok(client)
    }
}

fn stream(mic: &Mic, saved: &str, stop: &Event, ready: &mut Option<Ready>) -> windows::core::Result<()> {
    unsafe {
        let event = Event::new()?;
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = open_device(&enumerator, Flow::Input, saved)?;
        // Mono first, stereo fallback (a fresh client: a failed Initialize
        // leaves the first one unusable).
        let (client, channels) = match open_client(&device, 1) {
            Ok(client) => (client, 1usize),
            Err(_) => (open_client(&device, 2)?, 2),
        };
        client.SetEventHandle(event.0)?;
        let capture: IAudioCaptureClient = client.GetService()?;
        // Preallocated before the stream starts.
        let mut blocks = Capture::new(mic, channels);
        let frame_bytes = channels * SAMPLE_BYTES;
        let mut task = 0;
        let mmcss = AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task).ok();
        client.Start()?;
        let running = Running(&client);
        if let Some(ready) = ready.take() {
            let _ = ready.send(Ok(channels));
        }

        let handles = [stop.0, event.0];
        let result = loop {
            let wait = WaitForMultipleObjects(&handles, false, WAIT_MS);
            if wait == WAIT_OBJECT_0 {
                break Ok(());
            }
            if wait != WAIT_TIMEOUT && wait.0 != WAIT_OBJECT_0.0 + 1 {
                break Err(windows::core::Error::from_thread());
            }
            if let Err(e) = read_packets(&capture, &mut blocks, frame_bytes) {
                break Err(e);
            }
        };
        drop(running);
        if let Some(mmcss) = mmcss {
            let _ = AvRevertMmThreadCharacteristics(mmcss);
        }
        result
    }
}

/// Reads every available packet into `blocks`. Real-time safe.
fn read_packets(
    capture: &IAudioCaptureClient,
    blocks: &mut Capture<'_>,
    frame_bytes: usize,
) -> windows::core::Result<()> {
    unsafe {
        while capture.GetNextPacketSize()? > 0 {
            let mut data = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
            let now = Instant::now();
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                blocks.write_silence(frames as usize, now);
            } else {
                // SAFETY: WASAPI hands out `frames` frames of our format.
                let bytes = std::slice::from_raw_parts(data, frames as usize * frame_bytes);
                blocks.write(bytes, now);
            }
            capture.ReleaseBuffer(frames)?;
        }
        Ok(())
    }
}
