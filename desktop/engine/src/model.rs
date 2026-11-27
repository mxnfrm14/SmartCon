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
    PortBusy,
    Disconnected,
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
    Pair,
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
