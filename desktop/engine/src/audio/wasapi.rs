//! Event-driven shared-mode WASAPI render stream (pattern validated by
//! `examples/spike_ducking.rs`).
//!
//! The render loop only waits on events, asks WASAPI for free space and
//! copies from the ring: no allocation, lock or logging until it exits.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW, SetEvent,
    WaitForMultipleObjects,
};
use windows::core::{Interface, w};

use super::devices::Flow;
use super::endpoints::{id_of, open_device};
use super::ring::Ring;

/// Shared-mode buffer: 20 ms (Python: blocks of 960 frames).
const BUFFER_100NS: i64 = 200_000;
const FRAME_BYTES: usize = 4;
/// How long `open` waits for the render thread to start the stream.
const START_TIMEOUT: Duration = Duration::from_secs(5);
/// Wake-up when the device sends no event (keeps stop responsive anyway).
const WAIT_MS: u32 = 500;

/// Win32 event handle, closed when the last owner drops it.
pub(super) struct Event(pub(super) HANDLE);

// SAFETY: an event handle can be used and closed from any thread.
unsafe impl Send for Event {}
unsafe impl Sync for Event {}

impl Event {
    pub(super) fn new() -> windows::core::Result<Self> {
        // Auto-reset, initially not signalled.
        unsafe { CreateEventW(None, false, false, None) }.map(Self)
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Sent by the render thread once the stream runs: the endpoint ID.
type Ready = SyncSender<Result<String, String>>;

pub struct Output {
    /// Endpoint ID of the render device (the ducking session uses the same).
    endpoint: String,
    stop: Arc<Event>,
    failed: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Output {
    /// `device`: saved endpoint ID, empty = Windows default (see
    /// [`super::devices`] for the missing-device policy).
    pub fn open(ring: Arc<Ring>, device: String) -> Result<Self, String> {
        let stop = Arc::new(Event::new().map_err(|e| format!("CreateEvent: {e}"))?);
        let failed = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready) = sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("audio-render".into())
            .spawn({
                let stop = Arc::clone(&stop);
                let failed = Arc::clone(&failed);
                move || render_thread(&ring, &device, &stop, &failed, ready_tx)
            })
            .map_err(|e| format!("Cannot start audio thread: {e}"))?;
        let mut output = Self {
            endpoint: String::new(),
            stop,
            failed,
            thread: Some(thread),
        };
        match ready.recv_timeout(START_TIMEOUT) {
            Ok(Ok(endpoint)) => {
                output.endpoint = endpoint;
                Ok(output)
            }
            Ok(Err(message)) => Err(message), // the thread has ended (joined on drop)
            Err(RecvTimeoutError::Disconnected) => Err("Audio thread ended".into()),
            Err(RecvTimeoutError::Timeout) => {
                // Stuck in the audio stack: ask it to stop but don't block on it.
                let _ = unsafe { SetEvent(output.stop.0) };
                output.thread = None;
                Err("Audio output did not start in time".into())
            }
        }
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        let _ = unsafe { SetEvent(self.stop.0) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn render_thread(ring: &Ring, device: &str, stop: &Event, failed: &AtomicBool, ready: Ready) {
    let mut ready = Some(ready);
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if let Err(e) = hr.ok() {
        let _ = ready.take().map(|r| r.send(Err(format!("CoInitializeEx: {e}"))));
        return;
    }
    let result = stream(ring, device, stop, &mut ready);
    unsafe { CoUninitialize() };
    match (result, ready.take()) {
        // Failed before the stream was running: `open` reports it.
        (Err(e), Some(ready)) => {
            let _ = ready.send(Err(describe(&e)));
        }
        (Err(e), None) => {
            failed.store(true, Ordering::Relaxed);
            tracing::warn!(error = %describe(&e), counters = ?ring.counters(), "audio output stopped");
        }
        (Ok(()), _) => tracing::info!(counters = ?ring.counters(), "audio output closed"),
    }
}

pub(super) fn describe(e: &windows::core::Error) -> String {
    format!("{} ({:#010X})", e.message(), e.code().0)
}

/// Stops the client when dropped (before it is released), like the spike.
pub(super) struct Running<'a>(pub(super) &'a IAudioClient);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        let _ = unsafe { self.0.Stop() };
    }
}

fn stream(
    ring: &Ring,
    saved: &str,
    stop: &Event,
    ready: &mut Option<Ready>,
) -> windows::core::Result<()> {
    unsafe {
        // Declared first so it outlives the client that signals it.
        let event = Event::new()?;
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = open_device(&enumerator, Flow::Output, saved)?;
        let endpoint = id_of(&device)?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let props = AudioClientProperties {
            cbSize: size_of::<AudioClientProperties>() as u32,
            bIsOffload: false.into(),
            eCategory: AudioCategory_Media,
            Options: AUDCLNT_STREAMOPTIONS_NONE,
        };
        client.cast::<IAudioClient2>()?.SetClientProperties(&props)?;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 48_000 * FRAME_BYTES as u32,
            nBlockAlign: FRAME_BYTES as u16,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            BUFFER_100NS,
            0,
            &format,
            None,
        )?;
        // Opt our session out of ducking: Windows lowers the other apps
        // during a call, never SmartCon's own audio.
        let control: IAudioSessionControl = client.GetService()?;
        control.cast::<IAudioSessionControl2>()?.SetDuckingPreference(true)?;
        client.SetEventHandle(event.0)?;
        let render: IAudioRenderClient = client.GetService()?;
        let size = client.GetBufferSize()?;
        // Start on silence, without anything queued while no stream was open.
        render.GetBuffer(size)?;
        render.ReleaseBuffer(size, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
        ring.discard();
        // Raise the thread to the MMCSS "Pro Audio" class (best effort).
        let mut task = 0;
        let mmcss = AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task).ok();
        client.Start()?;
        let running = Running(&client);
        if let Some(ready) = ready.take() {
            let _ = ready.send(Ok(endpoint));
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
            if let Err(e) = render_period(ring, &client, &render, size) {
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

/// Fills all free frames of the endpoint buffer from the ring. Real-time safe.
fn render_period(
    ring: &Ring,
    client: &IAudioClient,
    render: &IAudioRenderClient,
    size: u32,
) -> windows::core::Result<()> {
    unsafe {
        let free = size - client.GetCurrentPadding()?;
        if free == 0 {
            return Ok(());
        }
        let data = render.GetBuffer(free)?;
        // SAFETY: WASAPI hands out `free` frames of our 4-byte format.
        let buffer = std::slice::from_raw_parts_mut(data, free as usize * FRAME_BYTES);
        ring.fill(buffer);
        render.ReleaseBuffer(free, 0)
    }
}
