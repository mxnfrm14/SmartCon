//! Phase 5 spike (a): native WASAPI reproduction of `pc/test_windows_ducking.py`.
//!
//! - Audible playback: shared-mode render client, category Media, 48 kHz stereo
//!   s16 (AUTOCONVERTPCM), `SetDuckingPreference(TRUE)` on OUR session only.
//! - During a call: a separate silent Communications session with a fresh
//!   GUID per call (NOPERSIST, 200 ms, device mix format), released at hangup.
//! - An `IAudioVolumeDuckNotification` observes DUCK/UNDUCK; no application's
//!   volume is ever changed by this program.
//!
//! Run: `cargo run -p smartcon-engine --example spike_ducking` (plays silence).

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    if let Err(error) = spike::run() {
        eprintln!("FAILED: {error}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod spike {
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::*;
    use windows::core::{GUID, Interface, PCWSTR, Result, implement};

    #[implement(IAudioVolumeDuckNotification)]
    struct DuckObserver(Mutex<Sender<(&'static str, String)>>);

    impl IAudioVolumeDuckNotification_Impl for DuckObserver_Impl {
        fn OnVolumeDuckNotification(&self, session: &PCWSTR, _count: u32) -> Result<()> {
            let id = unsafe { session.to_string() }.unwrap_or_default().to_lowercase();
            let _ = self.0.lock().unwrap().send(("duck", id));
            Ok(())
        }
        fn OnVolumeUnduckNotification(&self, session: &PCWSTR) -> Result<()> {
            let id = unsafe { session.to_string() }.unwrap_or_default().to_lowercase();
            let _ = self.0.lock().unwrap().send(("unduck", id));
            Ok(())
        }
    }

    fn set_category(client: &IAudioClient, category: AUDIO_STREAM_CATEGORY) -> Result<()> {
        let client2: IAudioClient2 = client.cast()?;
        let props = AudioClientProperties {
            cbSize: size_of::<AudioClientProperties>() as u32,
            bIsOffload: false.into(),
            eCategory: category,
            Options: AUDCLNT_STREAMOPTIONS_NONE,
        };
        unsafe { client2.SetClientProperties(&props) }
    }

    /// Fill all free frames with the SILENT flag (no data is copied).
    fn pump_silence(client: &IAudioClient, render: &IAudioRenderClient) -> Result<()> {
        unsafe {
            let free = client.GetBufferSize()? - client.GetCurrentPadding()?;
            if free > 0 {
                render.GetBuffer(free)?;
                render.ReleaseBuffer(free, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
            }
        }
        Ok(())
    }

    /// The audible Media stream (what the bridge will render voice/music into).
    struct MediaPlayback {
        client: IAudioClient,
        render: IAudioRenderClient,
    }

    impl MediaPlayback {
        fn open(device: &IMMDevice) -> Result<Self> {
            unsafe {
                let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
                set_category(&client, AudioCategory_Media)?;
                let format = WAVEFORMATEX {
                    wFormatTag: WAVE_FORMAT_PCM as u16,
                    nChannels: 2,
                    nSamplesPerSec: 48_000,
                    nAvgBytesPerSec: 48_000 * 4,
                    nBlockAlign: 4,
                    wBitsPerSample: 16,
                    cbSize: 0,
                };
                // 20 ms buffer (same block size as Python: 960 frames).
                client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                    200_000,
                    0,
                    &format,
                    None,
                )?;
                // Opt OUR session out of ducking so the call audio stays audible.
                let control: IAudioSessionControl = client.GetService()?;
                control.cast::<IAudioSessionControl2>()?.SetDuckingPreference(true)?;
                let render: IAudioRenderClient = client.GetService()?;
                let playback = Self { client, render };
                playback.pump()?;
                playback.client.Start()?;
                Ok(playback)
            }
        }
        fn pump(&self) -> Result<()> {
            pump_silence(&self.client, &self.render)
        }
        fn padding(&self) -> Result<u32> {
            unsafe { self.client.GetCurrentPadding() }
        }
    }

    impl Drop for MediaPlayback {
        fn drop(&mut self) {
            let _ = unsafe { self.client.Stop() };
        }
    }

    /// Silent Communications session; a new GUID each call, dropped at hangup.
    struct CommunicationSession {
        client: IAudioClient,
        render: IAudioRenderClient,
        id: String,
    }

    impl CommunicationSession {
        fn open(device: &IMMDevice) -> Result<Self> {
            unsafe {
                let session = GUID::new()?;
                let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
                set_category(&client, AudioCategory_Communications)?;
                let mix = client.GetMixFormat()?;
                let init = client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_NOPERSIST,
                    2_000_000,
                    0,
                    mix,
                    Some(&session),
                );
                CoTaskMemFree(Some(mix as *const _));
                init?;
                let render: IAudioRenderClient = client.GetService()?;
                pump_silence(&client, &render)?;
                client.Start()?;
                Ok(Self { client, render, id: format!("{session:?}").to_lowercase() })
            }
        }
        fn pump(&self) -> Result<()> {
            pump_silence(&self.client, &self.render)
        }
    }

    impl Drop for CommunicationSession {
        fn drop(&mut self) {
            // Stop before release, as in windows_audio.py.
            let _ = unsafe { self.client.Stop() };
        }
    }

    struct Duck {
        manager: IAudioSessionManager2,
        observer: IAudioVolumeDuckNotification,
    }

    impl Drop for Duck {
        fn drop(&mut self) {
            let _ = unsafe { self.manager.UnregisterDuckNotification(&self.observer) };
        }
    }

    /// Pump both streams for up to `duration`, collecting events; stop early on `until`.
    fn collect(
        playback: &MediaPlayback,
        call: Option<&CommunicationSession>,
        events: &Receiver<(&'static str, String)>,
        observed: &mut Vec<(&'static str, String)>,
        duration: Duration,
        until: impl Fn(&(&'static str, String)) -> bool,
    ) -> Result<bool> {
        let deadline = Instant::now() + duration;
        while Instant::now() < deadline {
            playback.pump()?;
            if let Some(call) = call {
                call.pump()?;
            }
            if let Ok(event) = events.recv_timeout(Duration::from_millis(5)) {
                let stop = until(&event);
                observed.push(event);
                if stop {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    pub fn run() -> std::result::Result<(), String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        hr.ok().map_err(|e| format!("CoInitializeEx: {e}"))?;
        let outcome = run_com().map_err(|e| format!("{e} ({:#010X})", e.code().0));
        unsafe { CoUninitialize() };
        outcome?.map_err(|e| e.to_string())
    }

    fn run_com() -> Result<std::result::Result<(), String>> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole)? };
        let name = unsafe {
            let store = device.OpenPropertyStore(STGM_READ)?;
            store.GetValue(&PKEY_Device_FriendlyName)?.to_string()
        };
        println!("endpoint: {name}");

        let (sender, events) = channel();
        let duck = unsafe {
            let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
            let observer: IAudioVolumeDuckNotification = DuckObserver(Mutex::new(sender)).into();
            manager.RegisterDuckNotification(PCWSTR::null(), &observer)?;
            Duck { manager, observer }
        };

        let started = Instant::now();
        let playback = MediaPlayback::open(&device)?;
        println!("media playback started in {:?}", started.elapsed());
        let mut observed = Vec::new();
        let mut ids = Vec::new();
        for round in 1..=2 {
            let call = CommunicationSession::open(&device)?;
            let id = call.id.trim_matches(['{', '}']).to_string();
            println!("round {round}: communication session {id}");
            let matches = |e: &(&'static str, String)| e.1.contains(&id);
            let ducked = collect(&playback, Some(&call), &events, &mut observed,
                                 Duration::from_secs(3), |e| matches(e) && e.0 == "duck")?;
            if !ducked {
                return Ok(Err(format!("round {round}: no DUCK for {id}; events: {observed:?}")));
            }
            drop(call); // hangup
            let unducked = collect(&playback, None, &events, &mut observed,
                                   Duration::from_secs(3), |e| matches(e) && e.0 == "unduck")?;
            if !unducked {
                return Ok(Err(format!("round {round}: no UNDUCK for {id}; events: {observed:?}")));
            }
            // Media playback must not retrigger a Communications duck.
            collect(&playback, None, &events, &mut observed, Duration::from_secs(1), |_| false)?;
            let mine: Vec<_> = observed.iter().filter(|e| matches(e)).map(|e| e.0).collect();
            if mine != ["duck", "unduck"] {
                return Ok(Err(format!("round {round}: expected [duck, unduck], got {mine:?}")));
            }
            println!("round {round}: duck -> unduck OK, media padding {} frames", playback.padding()?);
            ids.push(id);
        }
        if ids[0] == ids[1] {
            return Ok(Err("session GUID reused between calls".into()));
        }
        drop(playback);
        drop(duck);
        println!("OK: 2 calls, fresh GUID each, DUCK/UNDUCK observed, media stream kept running");
        Ok(Ok(()))
    }
}
