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
  let view: { planetCount: number; remote: typeof remote | null } = { planetCount: 19, remote };
  let serial = 0;
  Object.assign(window, { isTauri: true, __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} }, __TAURI_INTERNALS__: {
    metadata: { currentWindow: { label: "orbit-remote:fixture" }, currentWebview: { label: "orbit-remote:fixture", windowLabel: "orbit-remote:fixture" } },
    unregisterCallback(id: number) { callbacks.delete(id); },
    transformCallback(callback: (value: unknown) => void) { callbacks.set(++serial, callback); return serial; },
    async invoke(command: string, args: Record<string, unknown> = {}) {
      calls.push({ command, args });
      if (command === "plugin:event|listen") { listeners.set(Number(args.handler), String(args.event)); return args.handler; }
      if (command === "plugin:event|unlisten") { listeners.delete(Number(args.eventId)); return; }
      if (command === "get_bootstrap") return { ...emptyBootstrap, orbits: [local], desktopExpanded: true };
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
  view = { planetCount: 5, remote };
  for (const [id, event] of listeners) {
    if (event === "solar://desktop-widget-view") callbacks.get(id)?.({ event, id, payload: null });
  }
  await wait(() => planet.querySelector("svg")?.getAttribute("width") === "88", "The same planet did not adapt to the new formation count");
  root.unmount();
}

void run().then(() => { document.body.dataset.testResult = "passed"; }, error => {
  document.body.dataset.testResult = error.stack ?? String(error);
});
