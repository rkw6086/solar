import { solidColor, type ColorStop, type ResolvedMode, type ThemeBase, type ThemeDetails } from "./model.ts";

export interface DerivedTheme {
  mode: ResolvedMode;
  details: ThemeDetails;
  background: string;
  backgroundWash: string;
  foreground: string;
  accent: string;
  accentWash: string;
  onAccent: string;
  surface: string;
  surfaceHover: string;
  sidebar: string;
  border: string;
  muted: string;
  soft: string;
  chip: string;
  danger: string;
  success: string;
  warning: string;
  overlay: string;
  code: string;
  selection: string;
}

function clamp(value: number): number {
  return Math.min(255, Math.max(0, Math.round(value)));
}

export function parseHex(value: string): [number, number, number] {
  const hex = value.replace("#", "");
  const full = hex.length === 3 ? hex.split("").map(part => part + part).join("") : hex;
  return [parseInt(full.slice(0, 2), 16), parseInt(full.slice(2, 4), 16), parseInt(full.slice(4, 6), 16)];
}

export function toHex([r, g, b]: [number, number, number]): string {
  return `#${[r, g, b].map(channel => clamp(channel).toString(16).padStart(2, "0")).join("")}`;
}

export function mix(from: string, to: string, amount: number): string {
  const a = parseHex(from);
  const b = parseHex(to);
  return toHex([
    a[0] + (b[0] - a[0]) * amount,
    a[1] + (b[1] - a[1]) * amount,
    a[2] + (b[2] - a[2]) * amount,
  ]);
}

export function luminance(color: string): number {
  const [r, g, b] = parseHex(color).map(channel => {
    const value = channel / 255;
    return value <= 0.03928 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

export function inferMode(background: string): ResolvedMode {
  return luminance(background) < 0.45 ? "dark" : "light";
}

function shadeTarget(details: ThemeDetails): string {
  return details === "lighter" ? "#ffffff" : "#000000";
}

export function contrastRatio(foreground: string, background: string): number {
  const lighter = Math.max(luminance(foreground), luminance(background));
  const darker = Math.min(luminance(foreground), luminance(background));
  return (lighter + 0.05) / (darker + 0.05);
}

export function ensureContrast(foreground: string, background: string, minimum = 4.5): string {
  if (contrastRatio(foreground, background) >= minimum) return foreground;
  const target = luminance(background) < 0.45 ? "#ffffff" : "#000000";
  for (let step = 1; step <= 10; step++) {
    const next = mix(foreground, target, step / 10);
    if (contrastRatio(next, background) >= minimum) return next;
  }
  return target;
}

function wash(stop: ColorStop, direction: string): string {
  return Array.isArray(stop) ? `linear-gradient(${direction}, ${stop[0]}, ${stop[1]})` : stop;
}

/** Build the full color set from Galaxy-style base tokens. */
export function deriveTheme(base: ThemeBase): DerivedTheme {
  const background = solidColor(base.background);
  const accent = solidColor(base.accent);
  const mode = inferMode(background);
  const shade = shadeTarget(base.details);
  const foreground = ensureContrast(base.foreground, background);
  const towardText = foreground;
  const muted = ensureContrast(mix(foreground, background, 0.42), background, 4.5);
  const onAccent = contrastRatio("#ffffff", accent) >= contrastRatio("#1c160e", accent) ? "#ffffff" : "#1c160e";
  return {
    mode,
    details: base.details,
    background,
    backgroundWash: wash(base.background, "to bottom"),
    foreground,
    accent,
    accentWash: wash(base.accent, "to right"),
    onAccent,
    surface: mode === "dark" ? mix(background, shade, 0.06) : mix(background, "#ffffff", 0.72),
    surfaceHover: mode === "dark" ? mix(background, shade, 0.11) : mix(background, shade, 0.06),
    sidebar: mode === "dark" ? mix(background, shade, 0.03) : mix(background, shade, 0.05),
    border: mix(background, towardText, mode === "dark" ? 0.16 : 0.14),
    muted,
    soft: ensureContrast(mix(foreground, background, 0.22), background, 4.5),
    chip: mix(accent, background, 0.78),
    danger: mode === "dark" ? "#e7a39a" : "#a33b32",
    success: mode === "dark" ? "#8fbbae" : "#2f6f5e",
    warning: mode === "dark" ? "#e6bc7d" : "#8a5a16",
    overlay: mode === "dark" ? "rgba(0,0,0,.55)" : "rgba(28,27,24,.28)",
    code: mix(background, shade, mode === "dark" ? 0.02 : 0.08),
    selection: mix(accent, background, 0.45),
  };
}

export function applyDerivedTheme(root: HTMLElement, derived: DerivedTheme, layout: { font: string; mono: string; ui: string; title: string; radius: string; sideWidth: string; pad: string }) {
  const style = root.style;
  style.setProperty("--theme-background", derived.background);
  style.setProperty("--theme-foreground", derived.foreground);
  style.setProperty("--theme-accent", derived.accent);
  style.setProperty("--background", derived.background);
  style.setProperty("--background-wash", derived.backgroundWash);
  style.setProperty("--accent-wash", derived.accentWash);
  style.setProperty("--surface", derived.surface);
  style.setProperty("--surface-hover", derived.surfaceHover);
  style.setProperty("--sidebar", derived.sidebar);
  style.setProperty("--border", derived.border);
  style.setProperty("--text", derived.foreground);
  style.setProperty("--muted", derived.muted);
  style.setProperty("--soft", derived.soft);
  style.setProperty("--accent", derived.accent);
  style.setProperty("--on-accent", derived.onAccent);
  style.setProperty("--chip", derived.chip);
  style.setProperty("--danger", derived.danger);
  style.setProperty("--green", derived.success);
  style.setProperty("--warning", derived.warning);
  style.setProperty("--overlay", derived.overlay);
  style.setProperty("--code", derived.code);
  style.setProperty("--selection", derived.selection);
  style.setProperty("--font", layout.font);
  style.setProperty("--mono", layout.mono);
  style.setProperty("--ui", layout.ui);
  style.setProperty("--title", layout.title);
  style.setProperty("--radius", layout.radius);
  style.setProperty("--side-w", layout.sideWidth);
  style.setProperty("--pad", layout.pad);
}
