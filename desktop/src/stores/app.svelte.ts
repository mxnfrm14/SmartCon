// Single reactive store for the popup. The UI only reflects engine events and
// command results; it never derives bridge state on its own.
import { t } from "../i18n";
import { ipc, onSnapshot, type AppInfo, type Devices, type SettingsPatch, type SettingsView, type Snapshot } from "../services/ipc";

class AppStore {
  snapshot = $state<Snapshot | null>(null);
  settings = $state<SettingsView | null>(null);
  devices = $state<Devices>({ outputs: [], inputs: [] });
  info = $state<AppInfo | null>(null);
  notice = $state<string | null>(null);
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

  /** Re-reads settings (start with Windows can change outside the app). */
  async refreshSettings(): Promise<void> {
    this.settings = await ipc.getSettings();
  }

  showNotice(text: string): void {
    this.notice = text;
    clearTimeout(this.#noticeTimer);
    this.#noticeTimer = setTimeout(() => (this.notice = null), 4000);
  }

  /** Every setting is saved as soon as it changes (no Save button). */
  async update(patch: SettingsPatch): Promise<void> {
    try {
      this.settings = await ipc.updateSettings(patch);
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

  async run(action: () => Promise<void>): Promise<void> {
    try {
      await action();
    } catch (error) {
      this.showNotice(t("notice.actionFailed", { error: String(error) }));
    }
  }
}

export const app = new AppStore();
