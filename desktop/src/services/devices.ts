// Display names for audio devices (Phase 5 step 7).
import { t } from "../i18n";
import type { DeviceEntry } from "./ipc";

/** "Windows default" for id "", "<name> (not connected)" for a missing saved device. */
export function deviceLabel(device: DeviceEntry): string {
  if (device.id === "") return t("audio.default");
  const name = device.name || t("audio.savedDevice");
  return device.available ? name : t("audio.notConnected", { name });
}
