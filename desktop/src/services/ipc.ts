// Typed wrappers around Tauri commands and events. Mirrors the Rust types in
// `engine/src/model.rs` and `src-tauri/src/commands.rs`.
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type BridgeState = "stopped" | "connecting" | "connectedIdle" | "callActive" | "mediaActive" | "error";
export type ErrorKind =
  | "deviceNotFound"
  | "driverProblem"
  | "connectionProblem"
  | "portBusy"
  | "disconnected"
  | "audioOutput"
  | "audioInput"
  | "internal";

/** Windows ducking controller state while the serial link is open. */
export type DuckingState = "disabled" | "waiting" | "active" | "unavailable";

export interface Phone {
  address: string;
  name: string;
}

export interface Snapshot {
  state: BridgeState;
  error: { kind: ErrorKind; message: string } | null;
  hfp: boolean;
  a2dp: boolean;
  call: boolean;
  phones: Phone[];
  selected: string | null;
  signal: number | null;
  battery: number | null;
  pairing: number;
  pending: { address: string; number: number; confirmed: boolean } | null;
  controlsAvailable: boolean;
  /** Last firmware message (English) and its i18n key when known. */
  message: string | null;
  messageKey: string | null;
  ducking: DuckingState | null;
  /** Audio options the running link uses (live changes show up once applied). */
  audio: AudioOptions | null;
  simulated: boolean;
}

/** Endpoint IDs; "" = Windows default. */
export interface AudioOptions {
  output: string;
  microphone: string;
  listenOnly: boolean;
}

/** Phone actions. Approve/reject carry nothing: the engine binds them to the current request. */
export type PhoneCommand =
  | { cmd: "pair"; force?: boolean }
  | { cmd: "cancel" }
  | { cmd: "approve" }
  | { cmd: "reject" }
  | { cmd: "select"; address: string; force?: boolean }
  | { cmd: "disconnect"; force?: boolean }
  | { cmd: "forget"; address: string; force?: boolean };

/** Refusal codes from `PhoneError` (engine/src/model.rs). */
export type PhoneError = "unavailable" | "callInProgress" | "unknownPhone" | "noPairingRequest" | "busy" | "listFull";

export interface SettingsView {
  /** Output endpoint ID; "" = Windows default. */
  output: string;
  /** Microphone endpoint ID; "" = Windows default. */
  microphone: string;
  noMic: boolean;
  autoBridge: boolean;
  windowsDucking: boolean;
  startWithWindows: boolean;
  startWithWindowsLocked: boolean;
}

export type SettingsPatch = Partial<Pick<SettingsView, "output" | "microphone" | "noMic" | "autoBridge" | "windowsDucking">>;

/** An audio endpoint; "Windows default" (id "") is added by the UI. */
export interface DeviceEntry {
  id: string;
  /** Windows friendly name; empty if unknown. */
  name: string;
  /** False for a saved device that is unplugged or disabled. */
  available: boolean;
}

export interface Devices {
  outputs: DeviceEntry[];
  inputs: DeviceEntry[];
}

export interface AppInfo {
  version: string;
  debug: boolean;
  simulated: boolean;
}

export interface Appearance {
  accent: string;
  onAccent: string;
}

/** Mirrors `Verdict` in engine/src/diagnostics.rs. */
export type Verdict =
  | { kind: "inUseBySmartCon"; port: string }
  | { kind: "portAvailable"; port: string }
  | { kind: "portBusy"; port: string }
  | { kind: "openFailed"; port: string; message: string }
  | { kind: "noPort" }
  | { kind: "driverDisabled" }
  | { kind: "driverError"; code: number }
  | { kind: "driverMissing" }
  | { kind: "connectionProblem" }
  | { kind: "notDetected"; seenBefore: boolean };

export interface UsbDevice {
  instanceId: string;
  present: boolean;
  problem: number | null;
  port: string | null;
  name: string | null;
  service: string | null;
  driverProvider: string | null;
  driverVersion: string | null;
}

export interface DiagnosticsView {
  report: {
    verdict: Verdict;
    device: UsbDevice | null;
    devices: UsbDevice[];
    connectionFailures: number;
    serialPorts: { name: string; usb: string | null }[];
    bridge: BridgeState;
    simulated: boolean;
  };
  /** Plain-text report for the clipboard. */
  text: string;
  driverBundled: boolean;
  driverInstalling: boolean;
}

export type DriverOutcome =
  | { kind: "installed" }
  | { kind: "rebootRequired" }
  | { kind: "notApplied" }
  | { kind: "cancelled" }
  | { kind: "failed"; code: number };

export const ipc = {
  getSnapshot: () => invoke<Snapshot>("get_snapshot"),
  startBridge: () => invoke<void>("start_bridge"),
  stopBridge: () => invoke<void>("stop_bridge"),
  phoneCommand: (command: PhoneCommand) => invoke<void>("phone_command", { command }),
  getSettings: () => invoke<SettingsView>("get_settings"),
  updateSettings: (patch: SettingsPatch) => invoke<SettingsView>("update_settings", { patch }),
  setStartWithWindows: (enabled: boolean) => invoke<SettingsView>("set_start_with_windows", { enabled }),
  listDevices: () => invoke<Devices>("list_devices"),
  getAppInfo: () => invoke<AppInfo>("get_app_info"),
  getAppearance: () => invoke<Appearance>("get_appearance"),
  openWindowsCommunications: () => invoke<void>("open_windows_communications"),
  hidePopup: () => invoke<void>("hide_popup"),
  getDiagnostics: () => invoke<DiagnosticsView>("get_diagnostics"),
  openLogFolder: () => invoke<void>("open_log_folder"),
  openDeviceManager: () => invoke<void>("open_device_manager"),
  openDriverPage: () => invoke<void>("open_driver_page"),
  installDriver: () => invoke<void>("install_driver"),
  takeDriverResult: () => invoke<DriverOutcome | null>("take_driver_result"),
};

export function onDriverDone(handler: () => void): Promise<UnlistenFn> {
  return listen("driver://done", () => handler());
}

export function onSnapshot(handler: (snapshot: Snapshot) => void): Promise<UnlistenFn> {
  return listen<Snapshot>("engine://state", (event) => handler(event.payload));
}
