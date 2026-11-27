//! State exposed to the UI. Field names are camelCase on the wire.

use serde::{Deserialize, Serialize};

/// High-level bridge state (see `docs/ARCHITECTURE_AUDIT.md` §10.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeState {
    #[default]
    Stopped,
    Connecting,
    /// Bridge running, phone linked, no audio flowing.
    ConnectedIdle,
    CallActive,
    MediaActive,
    Error,
}

impl BridgeState {
    pub fn is_running(self) -> bool {
        !matches!(self, Self::Stopped | Self::Error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorKind {
    DeviceNotFound,
    /// The CP210x is plugged in but Windows reports a driver problem.
    DriverProblem,
    /// A USB device is plugged in but failed to enumerate (cable/port).
    ConnectionProblem,
    PortBusy,
    Disconnected,
    /// The audio output (selected or default render endpoint) could not be opened or failed.
    AudioOutput,
    /// The microphone (selected or default recording device) could not be opened or failed.
    AudioInput,
    Internal,
}

/// Error shown to the user. `message` is an English fallback; the UI
/// translates from `kind`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineError {
    pub kind: ErrorKind,
    pub message: String,
}

/// An authorized phone, as listed by the firmware (`phones[]` in the status JSON).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Phone {
    pub address: String,
    pub name: String,
}

/// Numeric comparison waiting for the user (`pending` in the status JSON).
/// The challenge stays in the engine; the UI never sends it back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    pub address: String,
    pub number: u32,
    #[serde(skip)]
    pub challenge: u32,
    pub confirmed: bool,
}

/// What the Windows ducking controller is doing for the current link
/// (Python `DesktopOutput` notices). Ducking means Windows lowers the other
/// apps while a call is signalled through a silent Communications session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DuckingState {
    /// "Windows ducking during calls" is off.
    Disabled,
    /// Enabled, no call signalled to Windows.
    Waiting,
    /// A call is signalled to Windows (Communications session open).
    Active,
    /// Opening or feeding the session failed: off for this bridge run;
    /// playback continues.
    Unavailable,
}

/// Audio device options of a bridge run (Phase 5 step 7). Device fields are
/// endpoint IDs; "" = Windows default.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioOptions {
    pub output: String,
    pub microphone: String,
    /// Listen-only: no capture stream, no `PBMIC01!` frame.
    pub listen_only: bool,
}

/// Everything the popup needs, sent as one coalesced event.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub state: BridgeState,
    pub error: Option<EngineError>,
    pub hfp: bool,
    pub a2dp: bool,
    pub call: bool,
    pub phones: Vec<Phone>,
    /// Address of the selected phone, if any.
    pub selected: Option<String>,
    /// HFP signal strength 0–5; `None` when HFP is down.
    pub signal: Option<u8>,
    /// Phone battery level 0–5; `None` when HFP is down.
    pub battery: Option<u8>,
    /// Seconds left in the pairing window; 0 when closed.
    pub pairing: u32,
    pub pending: Option<Pending>,
    /// Phone controls are usable (status fresh, < 5 s old).
    pub controls_available: bool,
    /// Last firmware message (English) and its i18n key when known.
    pub message: Option<String>,
    pub message_key: Option<String>,
    /// Ducking controller state while the serial link is open.
    pub ducking: Option<DuckingState>,
    /// Audio options in use on the open link (live changes show up here once
    /// applied); `None` while no link is open.
    pub audio: Option<AudioOptions>,
    /// Data comes from the simulator, not from an ESP32.
    pub simulated: bool,
}

impl Snapshot {
    pub fn selected_phone(&self) -> Option<&Phone> {
        let selected = self.selected.as_deref()?;
        self.phones.iter().find(|p| p.address == selected)
    }
}

/// Phone actions requested by the UI. Approve/reject carry no address or
/// challenge: the engine uses its current `pending`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "cmd", rename_all = "camelCase")]
pub enum PhoneCommand {
    Pair {
        #[serde(default)]
        force: bool,
    },
    Cancel,
    Approve,
    Reject,
    Select {
        address: String,
        #[serde(default)]
        force: bool,
    },
    Disconnect {
        #[serde(default)]
        force: bool,
    },
    Forget {
        address: String,
        #[serde(default)]
        force: bool,
    },
}

/// Why a phone command was refused. Serialized as a camelCase code that the
/// UI translates (`phoneError.<code>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PhoneError {
    /// Bridge stopped, or no fresh status from the firmware.
    Unavailable,
    /// A call is active: confirm, then resend with `force`.
    CallInProgress,
    UnknownPhone,
    NoPairingRequest,
    /// The command queue is full; try again.
    Busy,
    /// Simulator only.
    ListFull,
}

impl std::fmt::Display for PhoneError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self, f)
    }
}
