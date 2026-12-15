import { createRoot } from "react-dom/client";
import { emptyBootstrap } from "../../src/types";
import "../../src/styles.css";

async function wait<T>(read: () => T | null | false | undefined, why: string) {
  for (let attempt = 0; attempt < 120; attempt += 1) {
    const result = read();
    if (result) return result;
    await new Promise(resolve => setTimeout(resolve, 20));
  }
  throw new Error(why);
}

async function run() {
  const calls: { command: string; args: Record<string, unknown> }[] = [];
  const callbacks = new Map<number, (value: unknown) => void>();
  const listeners = new Map<number, string>();
  const remote = { spriteId: "nova", hostId: "relay-1-host", relayName: "Office", name: "Remote Nova", role: "Researcher", color: "#42abc3", online: true };
  const local = { id: "nova", name: "Local Nova", role: "Researcher", color: "#ffa944", enabled: true };
  let view: { planetCount: number; remote: typeof remote | null; needsAttention: boolean } = { planetCount: 19, remote, needsAttention: false };
  let expanded = true;
  function updateView(needsAttention: boolean) {
    view = { ...view, needsAttention };
    for (const [id, event] of listeners) {
      if (event === "solar://desktop-widget-view") callbacks.get(id)?.({ event, id, payload: null });
    }
  }
  let serial = 0;
  Object.assign(window, { isTauri: true, __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} }, __TAURI_INTERNALS__: {
    metadata: { currentWindow: { label: "orbit-remote:fixture" }, currentWebview: { label: "orbit-remote:fixture", windowLabel: "orbit-remote:fixture" } },
    unregisterCallback(id: number) { callbacks.delete(id); },
    transformCallback(callback: (value: unknown) => void) { callbacks.set(++serial, callback); return serial; },
    async invoke(command: string, args: Record<string, unknown> = {}) {
      calls.push({ command, args });
      if (command === "plugin:event|listen") { listeners.set(Number(args.handler), String(args.event)); return args.handler; }
      if (command === "plugin:event|unlisten") { listeners.delete(Number(args.eventId)); return; }
      if (command === "get_bootstrap") return { ...emptyBootstrap, orbits: [local], desktopExpanded: expanded };
      if (command === "toggle_desktop_expanded") return expanded = !expanded;
      if (command === "get_desktop_widget_view") return view;
    },
  } });
  const { DesktopWidget } = await import("../../src/DesktopWidget");
  const root = createRoot(document.getElementById("root")!);
  root.render(<DesktopWidget type="orbit" spriteId="remote:fixture" />);
  const planet = await wait(() => document.querySelector<HTMLButtonElement>('button[aria-label="Chat with Remote Nova, remote Sprite"]'), "Remote planet did not render using Relay metadata");
  await wait(() => calls.some(call => call.command === "widget_ready"), "Remote planet did not join the desktop formation");
  if (planet.querySelector("svg")?.getAttribute("width") !== "72") throw new Error("Planet size ignored the combined formation count");
  planet.click();
  const open = await wait(() => calls.find(call => call.command === "open_remote_widget_chat"), "Remote planet did not open its Relay chat");
  if (Object.keys(open.args).length || calls.some(call => call.command === "open_orbit_chat")) throw new Error("Remote opening confused the matching local Sprite or forwarded an unverified target");
  const blink = (widget: Element) => getComputedStyle(widget.querySelector(".planet-eyes")!).animationDuration;
  const remoteBlink = blink(planet);
  view.planetCount = 5;
  updateView(true);
  await wait(() => planet.querySelector("svg")?.getAttribute("width") === "88", "The same planet did not adapt to the new formation count");
  const bubble = await wait(() => planet.querySelector(".planet-alert"), "Remote alert didn't appear");
  if (!planet.ariaLabel?.includes("needs your attention") || blink(planet) !== remoteBlink ||
      getComputedStyle(planet.querySelector("svg")!).animationName !== "planet-hello" ||
      getComputedStyle(bubble).animationName !== "alert-pop") throw new Error("Missing or restarted widget animations");
  document.documentElement.dataset.motion = "reduced";
  for (const node of [planet.querySelector("svg")!, planet.querySelector(".planet-eyes")!, bubble]) {
    if (getComputedStyle(node).animationName !== "none") throw new Error("Reduced motion ignored");
  }
  if (!bubble.getBoundingClientRect().width) throw new Error("Reduced motion hid the alert bubble");
  document.documentElement.dataset.motion = "full";
  updateView(false);
  await wait(() => !planet.querySelector(".planet-alert") && !planet.ariaLabel?.includes("needs your attention"), "Remote alert stayed after dismissal");

  view = { ...view, remote: null, needsAttention: true };
  root.render(<DesktopWidget key="local" type="orbit" spriteId="nova" />);
  const localWidget = await wait(() => document.querySelector('button[aria-label="Chat with Local Nova, needs your attention"]'), "No local alert");
  if (!localWidget.querySelector(".planet-alert") || blink(localWidget) === remoteBlink) throw new Error("Local and remote widgets did not animate independently");

  expanded = false;
  root.render(<DesktopWidget key="sun" type="sun" />);
  const sun = await wait(() => document.querySelector<HTMLButtonElement>(".sun-character:has(.planet-alert)"), "Collapsed Sun missed a pending alert");
  if (!sun.querySelector('[data-smile-style="smile"]') || blink(sun) === remoteBlink) throw new Error("Sun lost its smile or its own blink interval");
  sun.click();
  await wait(() => sun.ariaExpanded === "true" && !sun.querySelector(".planet-alert"), "Sun kept the bubble with the Sprites out");
  sun.click();
  await wait(() => sun.ariaExpanded === "false" && sun.querySelector(".planet-alert"), "Sun forgot the alert when gathered");
  updateView(false);
  await wait(() => !sun.querySelector(".planet-alert"), "Sun kept a cleared alert");
  root.unmount();
}

void run().then(() => { document.body.dataset.testResult = "passed"; }, error => {
  document.body.dataset.testResult = error.stack ?? String(error);
});
