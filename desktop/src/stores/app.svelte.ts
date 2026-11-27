// Single reactive store for the popup. The UI only reflects engine events and
// command results; it never derives bridge state on its own.
import { t, type MessageKey } from "../i18n";
import {
  ipc,
  onSnapshot,
  type AppInfo,
  type Devices,
  type PhoneCommand,
  type PhoneError,
  type SettingsPatch,
  type SettingsView,
  type Snapshot,
} from "../services/ipc";

/** A question shown in the popup (no native dialogs: the popup hides on blur). */
export interface Confirmation {
  message: string;
  confirmLabel: string;
  danger?: boolean;
  resolve: (ok: boolean) => void;
}

const PHONE_ERRORS: PhoneError[] = ["unavailable", "callInProgress", "unknownPhone", "noPairingRequest", "busy", "listFull"];

class AppStore {
  snapshot = $state<Snapshot | null>(null);
  settings = $state<SettingsView | null>(null);
  devices = $state<Devices>({ outputs: [], inputs: [] });
  info = $state<AppInfo | null>(null);
  notice = $state<string | null>(null);
  /** Success notices are not styled as errors. */
  noticeOk = $state(false);
  confirmation = $state<Confirmation | null>(null);
  #noticeTimer: ReturnType<typeof setTimeout> | undefined;

  async init(): Promise<void> {
    await onSnapshot((s) => (this.snapshot = s));
    const [snapshot, settings, devices, info] = await Promise.all([
      ipc.getSnapshot(),
      ipc.getSettings(),
      ipc.listDevices(),
      ipc.getAppInfo(),
    ]);
    this.snapshot ??= snapshot;
    this.settings = settings;
    this.devices = devices;
    this.info = info;
    await this.refreshAppearance();
  }

  /** Windows accent colour as the primary colour; re-read each time the popup gets focus. */
  async refreshAppearance(): Promise<void> {
    try {
      const { accent, onAccent } = await ipc.getAppearance();
      const root = document.documentElement.style;
      root.setProperty("--accent", accent);
      root.setProperty("--on-accent", onAccent);
    } catch {
      // Keep the CSS default.
    }
  }

  /** Re-reads the audio devices (hot-plug); called each time the popup gets focus. */
  async refreshDevices(): Promise<void> {
    try {
      this.devices = await ipc.listDevices();
    } catch {
      // Keep the previous list.
    }
  }

  /** Re-reads settings (start with Windows can change outside the app). */
  async refreshSettings(): Promise<void> {
    this.settings = await ipc.getSettings();
  }

  showNotice(text: string, ok = false): void {
    this.notice = text;
    this.noticeOk = ok;
    clearTimeout(this.#noticeTimer);
    this.#noticeTimer = setTimeout(() => (this.notice = null), 4000);
  }

  /** Every setting is saved as soon as it changes (no Save button). */
  async update(patch: SettingsPatch): Promise<void> {
    try {
      this.settings = await ipc.updateSettings(patch);
      // A saved device that is not connected is listed only while selected.
      if (patch.output !== undefined || patch.microphone !== undefined) await this.refreshDevices();
    } catch (error) {
      this.showNotice(t("notice.saveFailed", { error: String(error) }));
      await this.refreshSettings();
    }
  }

  async setStartWithWindows(enabled: boolean): Promise<void> {
    try {
      this.settings = await ipc.setStartWithWindows(enabled);
    } catch (error) {
      this.showNotice(t("notice.saveFailed", { error: String(error) }));
      await this.refreshSettings();
    }
  }

  /** Asks in the popup; resolves false if dismissed. */
  confirm(message: string, confirmLabel: string, danger = false): Promise<boolean> {
    this.confirmation?.resolve(false);
    return new Promise((resolve) => {
      this.confirmation = {
        message,
        confirmLabel,
        danger,
        resolve: (ok) => {
          this.confirmation = null;
          resolve(ok);
        },
      };
    });
  }

  /** Sends a phone action; during a call, asks before resending with `force`. */
  async phone(command: PhoneCommand): Promise<void> {
    try {
      await ipc.phoneCommand(command);
    } catch (error) {
      const code = String(error) as PhoneError;
      const forced = "force" in command && command.force === true;
      if (code === "callInProgress" && !forced) {
        if (await this.confirm(t("phones.callConfirm"), t("phones.continue"), true)) {
          await this.phone({ ...command, force: true } as PhoneCommand);
        }
        return;
      }
      const key = PHONE_ERRORS.includes(code) ? (`phoneError.${code}` as MessageKey) : null;
      this.showNotice(key ? t(key) : t("notice.actionFailed", { error: String(error) }));
    }
  }

  async run(action: () => Promise<void>): Promise<void> {
    try {
      await action();
    } catch (error) {
      this.showNotice(t("notice.actionFailed", { error: String(error) }));
    }
  }
}

export const app = new AppStore();
