import { useEffect, useState } from "react";
import { deriveTheme } from "./derive.ts";
import { getThemePreference, setThemeFamily, setThemeMode, subscribeTheme } from "./apply.ts";
import { THEME_FAMILIES, THEME_FAMILY_IDS, familyBase, resolveMode, type ThemeMode } from "./model.ts";

const modes: { id: ThemeMode; label: string }[] = [
  { id: "light", label: "Light" },
  { id: "dark", label: "Dark" },
  { id: "system", label: "System" },
];

export function ThemePicker() {
  const [preference, setPreference] = useState(getThemePreference);
  useEffect(() => subscribeTheme(() => setPreference(getThemePreference())), []);
  const previewMode = resolveMode(preference.mode);
  return <div className="theme-picker">
    <div className="theme-families" role="group" aria-label="Theme">
      {THEME_FAMILY_IDS.map(id => {
        const family = THEME_FAMILIES[id];
        const derived = deriveTheme(familyBase(id, previewMode));
        return <button key={id} type="button" className="theme-card" aria-pressed={preference.theme === id}
          onClick={() => setThemeFamily(id)}>
          <span className="theme-preview" aria-hidden="true" style={{
            ["--preview-bg" as string]: derived.backgroundWash,
            ["--preview-side" as string]: derived.sidebar,
            ["--preview-fg" as string]: derived.foreground,
            ["--preview-accent" as string]: derived.accent,
          }}>
            <i className="theme-preview-side" />
            <span className="theme-preview-main"><b /><em /></span>
          </span>
          <strong>{family.name}</strong>
          <small>{family.description}</small>
        </button>;
      })}
    </div>
    <div className="theme-modes" role="group" aria-label="Color mode">
      {modes.map(mode => <button key={mode.id} type="button" aria-pressed={preference.mode === mode.id}
        onClick={() => setThemeMode(mode.id)}>{mode.label}</button>)}
    </div>
  </div>;
}
