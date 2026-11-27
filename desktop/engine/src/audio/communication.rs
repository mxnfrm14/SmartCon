//! Silent WASAPI Communications session (pattern validated by
//! `examples/spike_ducking.rs`, same as `pc/windows_audio.py`
//! `CommunicationSession`): shared mode, category Communications, a fresh
//! session GUID per call, NOPERSIST, 200 ms buffer, device mix format, fed
//! with SILENT buffers. Stopped before it is released.
//!
//! Opened on the same endpoint as the render stream (by endpoint ID), from
//! the serial I/O thread, which runs in the COM MTA ([`Mta`]).

use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::core::{GUID, HSTRING, Interface};

use super::ducking::CommunicationSession;
use super::wasapi::describe;

/// Session buffer: 200 ms (Python `CommunicationSession`).
const BUFFER_100NS: i64 = 2_000_000;

/// COM multithreaded apartment for the current thread, left on drop.
pub struct Mta(bool);

impl Mta {
    pub fn enter() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if let Err(e) = hr.ok() {
            // Ducking will then fail to open and be reported unavailable.
            tracing::warn!(error = %describe(&e), "CoInitializeEx failed on the serial thread");
        }
        Self(hr.is_ok())
    }
}

impl Drop for Mta {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

pub struct Session {
    client: IAudioClient,
    render: IAudioRenderClient,
    id: String,
}

impl Session {
    /// Opens and starts a new session (fresh GUID) on `endpoint`.
    pub fn open(endpoint: &str) -> Result<Self, String> {
        open(endpoint).map_err(|e| describe(&e))
    }
}

fn open(endpoint: &str) -> windows::core::Result<Session> {
    unsafe {
        let guid = GUID::new()?;
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = enumerator.GetDevice(&HSTRING::from(endpoint))?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let props = AudioClientProperties {
            cbSize: size_of::<AudioClientProperties>() as u32,
            bIsOffload: false.into(),
            eCategory: AudioCategory_Communications,
            Options: AUDCLNT_STREAMOPTIONS_NONE,
        };
        client.cast::<IAudioClient2>()?.SetClientProperties(&props)?;
        let mix = client.GetMixFormat()?;
        let init = client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_NOPERSIST,
            BUFFER_100NS,
            0,
            mix,
            Some(&guid),
        );
        CoTaskMemFree(Some(mix as *const _));
        init?;
        let render: IAudioRenderClient = client.GetService()?;
        pump_silence(&client, &render)?;
        client.Start()?;
        let id = format!("{guid:?}").trim_matches(['{', '}']).to_lowercase();
        Ok(Session { client, render, id })
    }
}

/// Fills all free frames with the SILENT flag (no data is copied).
fn pump_silence(client: &IAudioClient, render: &IAudioRenderClient) -> windows::core::Result<()> {
    unsafe {
        let free = client.GetBufferSize()? - client.GetCurrentPadding()?;
        if free > 0 {
            render.GetBuffer(free)?;
            render.ReleaseBuffer(free, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
        }
    }
    Ok(())
}

impl CommunicationSession for Session {
    fn id(&self) -> &str {
        &self.id
    }

    fn pump(&mut self) -> Result<(), String> {
        pump_silence(&self.client, &self.render).map_err(|e| describe(&e))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Stop before release, as in windows_audio.py; the COM references
        // are released right after.
        let _ = unsafe { self.client.Stop() };
    }
}
