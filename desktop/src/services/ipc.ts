// Typed wrappers around Tauri commands and events. Mirrors the Rust types in
// `engine/src/model.rs` and `src-tauri/src/commands.rs`.
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type BridgeState = "stopped" | "connecting" | "connectedIdle" | "callActive" | "mediaActive" | "error";
export type ErrorKind = "deviceNotFound" | "portBusy" | "disconnected" | "internal";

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
  simulated: boolean;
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
  output: string;
  microphone: string;
  noMic: boolean;
  autoBridge: boolean;
  windowsDucking: boolean;
  startWithWindows: boolean;
  startWithWindowsLocked: boolean;
}

export type SettingsPatch = Partial<Pick<SettingsView, "output" | "microphone" | "noMic" | "autoBridge" | "windowsDucking">>;

export interface Devices {
  outputs: string[];
  inputs: string[];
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
};

export function onSnapshot(handler: (snapshot: Snapshot) => void): Promise<UnlistenFn> {
  return listen<Snapshot>("engine://state", (event) => handler(event.payload));
}
