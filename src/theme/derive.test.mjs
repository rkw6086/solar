import assert from "node:assert/strict";
import test from "node:test";
import { deriveTheme, inferMode } from "./derive.ts";
import { familyBase, readPreference, resolveMode, writePreference } from "./model.ts";

test("light or dark is inferred from the background", () => {
  assert.equal(inferMode("#0f1114"), "dark");
  assert.equal(inferMode("#f6f5f2"), "light");
});

test("derived shades follow the details hint", () => {
  const dark = deriveTheme(familyBase("quiet", "dark"));
  const light = deriveTheme(familyBase("quiet", "light"));
  assert.equal(dark.mode, "dark");
  assert.equal(light.mode, "light");
  assert.notEqual(dark.surface, dark.background);
  assert.notEqual(light.border, light.background);
  assert.equal(dark.accent, "#d4a05a");
});

test("every family keeps WCAG AA text contrast in dark and light", async () => {
  const { THEME_FAMILY_IDS, familyBase } = await import("./model.ts");
  const { contrastRatio } = await import("./derive.ts");
  for (const id of THEME_FAMILY_IDS) {
    for (const mode of ["dark", "light"]) {
      const derived = deriveTheme(familyBase(id, mode));
      assert.ok(contrastRatio(derived.foreground, derived.background) >= 4.5, `${id} ${mode} text`);
      assert.ok(contrastRatio(derived.muted, derived.background) >= 4.5, `${id} ${mode} muted`);
      assert.ok(contrastRatio(derived.onAccent, derived.accent) >= 4.5, `${id} ${mode} accent`);
      const accent = familyBase(id, mode).accent;
      if (Array.isArray(accent)) {
        for (const stop of accent) assert.ok(contrastRatio(derived.onAccent, stop) >= 4.5, `${id} ${mode} accent stop ${stop}`);
      }
      const background = familyBase(id, mode).background;
      if (Array.isArray(background)) {
        for (const stop of background) assert.ok(contrastRatio(derived.foreground, stop) >= 4.5, `${id} ${mode} background stop ${stop}`);
      }
    }
  }
});

test("theme preference saves per device and system mode follows the OS", () => {
  const store = new Map();
  const storage = {
    getItem: key => store.get(key) ?? null,
    setItem: (key, value) => { store.set(key, value); },
  };
  assert.deepEqual(readPreference(storage), { theme: "quiet", mode: "system" });
  assert.equal(writePreference({ theme: "paper", mode: "light" }, storage), true);
  assert.deepEqual(readPreference(storage), { theme: "paper", mode: "light" });
  assert.equal(resolveMode("system", "dark"), "dark");
  assert.equal(resolveMode("light", "dark"), "light");
});
