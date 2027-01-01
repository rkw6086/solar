import { api, native } from "../api";
import { applyDerivedTheme, deriveTheme } from "./derive.ts";
import {
  familyBase,
  readPreference,
  resolveMode,
  THEME_FAMILIES,
  writePreference,
  type ThemeFamily,
  type ThemeMode,
  type ThemePreference,
} from "./model.ts";

const listeners = new Set<() => void>();
let preference = readPreference();
let media: MediaQueryList | undefined;

function currentMode() {
  return resolveMode(preference.mode, media?.matches ? "dark" : "light");
}

function paint() {
  const mode = currentMode();
  const family = THEME_FAMILIES[preference.theme];
  const base = familyBase(preference.theme, mode);
  const derived = deriveTheme(base);
  const root = document.documentElement;
  root.dataset.theme = preference.theme;
  root.dataset.mode = mode;
  root.dataset.preference = preference.mode;
  root.dataset.details = base.details;
  root.style.colorScheme = mode;
  applyDerivedTheme(root, derived, family.layout);
  const meta = document.querySelector('meta[name="theme-color"]');
  if (meta) meta.setAttribute("content", derived.background);
  if (native) {
    void api("set_system_bars", { background: derived.background, mode }).catch(() => undefined);
  }
  listeners.forEach(listener => listener());
}

export function getThemePreference(): ThemePreference {
  return preference;
}

export function subscribeTheme(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function setThemePreference(next: Partial<ThemePreference>) {
  preference = {
    theme: next.theme ?? preference.theme,
    mode: next.mode ?? preference.mode,
  };
  writePreference(preference);
  paint();
}

export function setThemeFamily(theme: ThemeFamily) {
  setThemePreference({ theme });
}

export function setThemeMode(mode: ThemeMode) {
  setThemePreference({ mode });
}

export function startTheme() {
  preference = readPreference();
  media = window.matchMedia("(prefers-color-scheme: dark)");
  const onChange = () => { if (preference.mode === "system") paint(); };
  media.addEventListener("change", onChange);
  paint();
  return () => media?.removeEventListener("change", onChange);
}
