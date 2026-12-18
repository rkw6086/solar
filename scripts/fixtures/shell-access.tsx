import { StrictMode } from "react";
import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import { emptyBootstrap, type Orbit } from "../../src/types";
import "../../src/styles.css";

function expect(ok: unknown, reason: string) { if (!ok) throw new Error(reason); }
async function until(check: () => unknown, reason: string) {
  for (let i = 0; i < 120; i++) {
    if (check()) return;
    await new Promise(resolve => setTimeout(resolve, 20));
  }
  throw new Error(reason);
}
function field(name: string) {
  const label = [...document.querySelectorAll<HTMLLabelElement>(".shell-access label")]
    .find(item => item.textContent === name);
  return label?.control as HTMLSelectElement | undefined;
}
function choose(name: string, mode: string) {
  const target = field(name)!;
  expect(!target.disabled, "Shell controls stayed locked");
  target.focus();
  target.value = mode;
  flushSync(() => target.dispatchEvent(new Event("change", { bubbles: true })));
}
function button(label: string) {
  return [...document.querySelectorAll("button")].find(item => item.textContent.trim() === label);
}
function click(label: string) {
  const control = button(label);
  if (!control || control.disabled) throw new Error("Missing action " + label);
  flushSync(() => control.click());
}

async function check() {
  const sprite: Orbit = { id: "local", name: "Mira", role: "QA", color: "#7da9ce", personality: "",
    model: "model", providerId: "test", autonomy: "ask", instructions: "", toolGrants: [], projectIds: [], enabled: true };
  const currentWindow = { label: "main" };
  let reads = 0, failRead = true, failSave = false;
  const saved: { spriteId: string; confirmed: boolean; access: typeof access }[] = [];
  let access = { terminal: "auto", commands: "auto" };
  Object.assign(window, { isTauri: true, __TAURI_INTERNALS__: {
    metadata: { currentWindow, currentWebview: { label: "main", windowLabel: "main" } },
    async invoke(command: string, args: Record<string, unknown> = {}) {
      if (command === "relay_connections") return [];
      if (command === "sprite_shell_access") {
        reads++;
        if (failRead) throw new Error("Load failed");
        return access;
      }
      if (command === "set_sprite_shell_access") {
        if (failSave) throw new Error("Write failed");
        saved.push(args as typeof saved[number]);
        return access = args.access as typeof access;
      }
      throw new Error("Unexpected command " + command);
    },
  } });
  const { OrbitSettingsPanel } = await import("../../src/components/OrbitSettingsPanel");
  const root = createRoot(document.getElementById("root")!);
  function show(platform: string, orbit = sprite) {
    Object.defineProperty(navigator, "userAgent", { configurable: true, value: platform });
    flushSync(() => root.render(<StrictMode>
      <OrbitSettingsPanel orbit={orbit} data={{ ...emptyBootstrap, orbits: [sprite] }}
        onClose={() => {}} onChanged={() => { throw new Error("Shell access edited unrelated Sprite settings"); }} />
    </StrictMode>));
  }
  const terminals = "Interactive terminals", commands = "Sprite commands";
  const visible = () => !!field(terminals) && !!field(commands);
  const ready = () => visible() && !field(commands)!.disabled && !button("Use account access");
  for (const agent of ["Windows NT 10.0", "Linux Android", "Macintosh Mobile"]) show(agent);
  currentWindow.label = "sprite-widget";
  show("Macintosh");
  currentWindow.label = "main";
  show("Linux", { ...sprite, id: "other" });
  show("Linux", { ...sprite, hostId: "remote" } as Orbit);
  show("Linux", { ...sprite, container: true } as Orbit);
  expect(reads === 0 && !visible(), "A non-host window queried shell settings");
  show("Macintosh");
  await until(() => button("Try again"), "A read failure left the settings stuck");
  failRead = false;
  click("Try again");
  await until(ready, "Shell access was unavailable after retry");
  expect(!saved.length && field(terminals)?.value === "auto" && field(commands)?.value === "auto",
    "Reading shell access changed the defaults");
  choose(commands, "sandbox");
  await until(ready, "Command settings did not save");
  expect(saved.length === 1 && !saved[0].confirmed && access.terminal === "auto" && access.commands === "sandbox",
    "Sandbox changed the wrong scope or asked for account access");
  choose(terminals, "account");
  const warning = document.querySelector(".shell-access-confirm")?.textContent;
  expect(saved.length === 1 && warning?.includes("current or future paired devices") && warning.includes("credential files") &&
    warning.includes("close immediately") && document.activeElement === button("Cancel"), "Missing paired-device warning or unsafe default action");
  click("Cancel");
  expect(field(terminals)?.value === "auto" && saved.length === 1, "Cancel enabled account access");
  choose(terminals, "account");
  click("Use account access");
  await until(ready, "Confirmed terminal setting did not save");
  expect(saved.length === 2 && saved[1].confirmed && access.terminal === "account" && access.commands === "sandbox",
    "Confirming a terminal setting changed command policy");
  choose(commands, "account");
  expect(document.querySelector(".shell-access-confirm")?.textContent?.includes("vault secrets") && saved.length === 2,
    "Sprite commands need a separate warning");
  click("Use account access");
  await until(ready, "Command access did not save");
  expect(saved.length === 3 && saved[2].confirmed && access.commands === "account", "Missing command confirmation");
  failSave = true;
  choose(terminals, "sandbox");
  await until(() => document.querySelector(".shell-access [role=alert]")?.textContent === "Write failed",
    "A failed write was reported as successful");
  expect(field(terminals)?.value === "account" && saved.length === 3, "A failed write changed the displayed access");
  failSave = false;
  choose(terminals, "auto");
  await until(ready, "Restoring automatic access failed");
  expect(!saved[3].confirmed && saved.every(entry => entry.spriteId === sprite.id), "Wrong Sprite or confirmation flag");
  show("Windows NT");
  show("Linux");
  await until(ready, "Linux host could not reload shell settings");
  expect(field(terminals)?.value === "auto" && field(commands)?.value === "account" && saved.length === 4,
    "Opening the settings lost the saved access");
  root.unmount();
}
void check().then(() => { document.body.dataset.testResult = "passed"; },
  error => { document.body.dataset.testResult = error.stack ?? String(error); });
