import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { ModelTurnSetting } from "../../src/components/ModelTurnSetting";
import { previewKey, previewSchemaVersion } from "../../src/previewStorage";
import type { Bootstrap, Settings } from "../../src/types";

async function check() {
  // Open a workspace saved before Solar had a workspace model-turn setting.
  localStorage.setItem(previewKey, JSON.stringify({ schemaVersion: previewSchemaVersion, settings: { maxConcurrent: 4, onboardingComplete: true } }));
  const { api } = await import("../../src/api");
  const settings = async () => (await api<Bootstrap>("get_bootstrap")).settings;
  const root = createRoot(document.getElementById("root")!);
  let saving: Promise<void> | undefined;
  const save = (value: Settings) => { saving = api<void>("save_settings", { settings: value }); };
  const open = async () => {
    const value = await settings();
    flushSync(() => root.render(<ModelTurnSetting settings={value} onSave={save} />));
    return document.querySelector("select")!;
  };
  const first = await open();
  if (first.value !== "default" || (await settings()).unlimitedModelTurns !== false) throw new Error("Legacy workspace lost its run limits");
  if (first.labels?.[0]?.textContent !== "Model turns per run" ||
    !document.getElementById(first.getAttribute("aria-describedby")!)?.textContent?.includes("Stop"))
    throw new Error("Missing accessible name or usage guidance");
  for (const [value, flag] of [["unlimited", true], ["default", false]] as const) {
    const select = document.querySelector("select")!;
    select.value = value;
    flushSync(() => select.dispatchEvent(new Event("change", { bubbles: true })));
    await saving;
    const saved = JSON.parse(localStorage.getItem(previewKey)!).settings;
    if (saved.unlimitedModelTurns !== flag || saved.maxConcurrent !== 4 || saved.onboardingComplete !== true)
      throw new Error("Turn preference failed to persist or changed another setting");
    flushSync(() => root.render(null));
    if ((await open()).value !== value) throw new Error("Reopening settings lost the selected mode");
  }
}

void check().then(
  () => { document.body.dataset.testResult = "passed"; },
  error => { document.body.dataset.testResult = String(error); },
);
