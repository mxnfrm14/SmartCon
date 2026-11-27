// Minimal i18n: every user-facing string comes from a locale file.
// Only English exists for now; add `fr.json` etc. and pick by `navigator.language` later.
import en from "./en.json";

export type MessageKey = keyof typeof en;
type Params = Record<string, string | number>;

const messages: Record<string, string> = en;

/** Translates `key`, replacing `{name}` placeholders. Falls back to the key itself. */
export function t(key: MessageKey, params?: Params): string {
  const text = messages[key] ?? key;
  if (!params) return text;
  return text.replace(/\{(\w+)\}/g, (match, name: string) => (name in params ? String(params[name]) : match));
}
