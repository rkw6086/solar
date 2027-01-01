/** Theme families and modes. Each family is a light/dark pair of base tokens. */

import families from "./families.json" with { type: "json" };

export type ThemeFamily = keyof typeof families;
export type ThemeMode = "light" | "dark" | "system";
export type ResolvedMode = "light" | "dark";
/** Galaxy-style hint: derived shades step darker or lighter from the background. */
export type ThemeDetails = "darker" | "lighter";
export type ColorStop = string | [string, string];

export interface ThemeBase {
  background: ColorStop;
  foreground: string;
  accent: ColorStop;
  details: ThemeDetails;
}

export interface ThemeLayout {
  font: string;
  mono: string;
  ui: string;
  title: string;
  radius: string;
  sideWidth: string;
  pad: string;
}

export interface ThemeFamilyDefinition {
  id: ThemeFamily;
  name: string;
  description: string;
  layout: ThemeLayout;
  light: ThemeBase;
  dark: ThemeBase;
}

export interface ThemePreference {
  theme: ThemeFamily;
  mode: ThemeMode;
}

export const THEME_STORAGE_KEY = "solar.theme.v1";
export const DEFAULT_PREFERENCE: ThemePreference = { theme: "quiet", mode: "system" };

const LAYOUTS: Record<string, ThemeLayout> = {
  quiet: {
    font: '"Segoe UI", -apple-system, BlinkMacSystemFont, sans-serif',
    mono: 'ui-monospace, "SF Mono", Menlo, Consolas, monospace',
    ui: "13px", title: "22px", radius: "8px", sideWidth: "228px", pad: "20px",
  },
  paper: {
    font: '"Avenir Next", "Segoe UI", -apple-system, sans-serif',
    mono: 'ui-monospace, "SF Mono", Menlo, Consolas, monospace',
    ui: "15px", title: "28px", radius: "16px", sideWidth: "248px", pad: "28px",
  },
  console: {
    font: '"Segoe UI", -apple-system, BlinkMacSystemFont, sans-serif',
    mono: 'ui-monospace, "SF Mono", Menlo, Consolas, monospace',
    ui: "12px", title: "18px", radius: "4px", sideWidth: "212px", pad: "16px",
  },
};

function asBase(value: { background: string | string[]; foreground: string; accent: string | string[]; details: string }): ThemeBase {
  const stop = (color: string | string[]): ColorStop => Array.isArray(color) ? [color[0], color[1]] : color;
  return {
    background: stop(value.background),
    foreground: value.foreground,
    accent: stop(value.accent),
    details: value.details === "darker" ? "darker" : "lighter",
  };
}

export const THEME_FAMILIES = Object.fromEntries(Object.entries(families).map(([id, family]) => [id, {
  id: id as ThemeFamily,
  name: family.name,
  description: family.description,
  layout: LAYOUTS[family.layout] ?? LAYOUTS.quiet,
  light: asBase(family.light),
  dark: asBase(family.dark),
}])) as Record<ThemeFamily, ThemeFamilyDefinition>;

export const THEME_FAMILY_IDS = Object.keys(THEME_FAMILIES) as ThemeFamily[];

export function isThemeFamily(value: unknown): value is ThemeFamily {
  return typeof value === "string" && value in THEME_FAMILIES;
}

export function isThemeMode(value: unknown): value is ThemeMode {
  return value === "light" || value === "dark" || value === "system";
}

export function solidColor(stop: ColorStop): string {
  return Array.isArray(stop) ? stop[0] : stop;
}

export function readPreference(storage: Pick<Storage, "getItem"> | undefined = globalThis.localStorage): ThemePreference {
  try {
    const raw = storage?.getItem(THEME_STORAGE_KEY);
    if (!raw) return { ...DEFAULT_PREFERENCE };
    const value = JSON.parse(raw) as Partial<ThemePreference>;
    return {
      theme: isThemeFamily(value.theme) ? value.theme : DEFAULT_PREFERENCE.theme,
      mode: isThemeMode(value.mode) ? value.mode : DEFAULT_PREFERENCE.mode,
    };
  } catch {
    return { ...DEFAULT_PREFERENCE };
  }
}

export function writePreference(preference: ThemePreference, storage: Pick<Storage, "setItem"> | undefined = globalThis.localStorage): boolean {
  try {
    storage?.setItem(THEME_STORAGE_KEY, JSON.stringify(preference));
    return true;
  } catch {
    return false;
  }
}

export function systemMode(media: Pick<MediaQueryList, "matches"> | undefined = globalThis.matchMedia?.("(prefers-color-scheme: dark)")): ResolvedMode {
  return media?.matches ? "dark" : "light";
}

export function resolveMode(mode: ThemeMode, system: ResolvedMode = systemMode()): ResolvedMode {
  return mode === "system" ? system : mode;
}

export function familyBase(theme: ThemeFamily, mode: ResolvedMode): ThemeBase {
  return THEME_FAMILIES[theme][mode];
}
