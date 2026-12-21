import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";

const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));
const until = async (condition: () => unknown, message: string) => {
  for (let i = 0; i < 200; i++) {
    if (condition()) return;
    await sleep(10);
  }
  throw new Error(message);
};

async function check() {
  const frame = { documentId: "document", frameId: "still", streamEnabled: true, width: 640, height: 480,
    origin: "https://example.test", url: "https://example.test/login", tabs: [{ id: "one", title: "Sign in", active: true }],
    engine: "webkit", jpeg: document.createElement("canvas").toDataURL("image/jpeg").split(",")[1] };
  let mode = "opening";
  let finish!: () => void;
  const requests: string[] = [];
  const releases: string[] = [];
  Object.assign(window, { isTauri: true, __TAURI_INTERNALS__: {
    async invoke(command: string, args: Record<string, any>) {
      if (command !== "relay_remote_browser") throw new Error("Expected the private Relay route");
      const { kind, lease, event } = args.action;
      if (kind === "open") {
        if (mode === "opening") await new Promise<void>(resolve => { finish = resolve; });
        return { lease: mode, frame };
      }
      if (kind === "release") { releases.push(lease); return; }
      if (kind === "input") {
        requests.push(event.kind);
        await new Promise<void>(resolve => { finish = resolve; });
        return null;
      }
      if (kind !== "frame") throw new Error("Unexpected viewer request");
      if (mode === "popup") {
        mode = "recovering";
        throw "Browser [popup_timeout] private-url";
      }
      if (mode === "recovering") {
        if (args.action.previous) throw new Error("Stale frame after popup timeout");
        mode = "recovered";
        return frame;
      }
      if (mode === "stale") throw "Browser [document_changed]";
      if (mode === "snapshot") throw "Browser [snapshot_timeout] private-url";
      if (mode === "frozen") return new Promise(() => {});
      return null;
    },
  } });
  // Accelerate only the mocked request deadlines and polling, never simulate a
  // timeout merely because an unchanged sign-in page is waiting for its user.
  const timer = window.setTimeout.bind(window);
  window.setTimeout = (callback, ms, ...args) =>
    timer(callback, ms === 50000 ? 150 : ms && ms >= 70 && ms <= 650 ? 5 : ms, ...args);
  const { BrowserTakeover } = await import("../../src/components/BrowserTakeover");
  const root = createRoot(document.getElementById("root")!);
  function open(test: string) {
    mode = test;
    flushSync(() => root.render(<BrowserTakeover key={test} spriteId="test" hostId="paired" name="Test" onClose={() => {}} />));
  }
  const visible = () => document.querySelector(".browser-viewport canvas:not([hidden])");
  const alert = () => document.querySelector(".browser-viewport [role=alert]")?.textContent;
  async function failure(phrase: string) {
    await until(() => alert()?.includes(phrase), "Missing timeout for " + mode);
    if (visible() || alert()?.includes("private-url")) throw new Error("Left private browser data visible after a failure");
  }
  open("opening");
  await failure("didn’t open in time");
  finish();
  await until(() => releases.includes("opening"), "Late lease was abandoned");
  for (const [stage, message] of [
    ["stale", "redirect"], ["snapshot", "preview image"], ["frozen", "browser preview"],
  ]) {
    open(stage);
    await failure(message);
    await until(() => releases.includes(stage), "Failed session was not released");
  }
  open("popup");
  await until(() => mode === "recovered" && visible() && document.querySelector(".browser-warning")?.textContent?.includes("popup"),
    "The viewer didn’t recover the original tab after the popup timed out");
  if (document.body.textContent?.includes("private-url") || releases.includes("popup")) throw new Error("Unsafe recovery");
  open("input");
  await until(visible, "Sign-in page did not appear");
  await sleep(250);
  if (!visible() || alert()) throw new Error("Idle sign-in treated as a timeout");
  const button = document.querySelector<HTMLButtonElement>('button[aria-label="Reload"]')!;
  flushSync(() => button.click());
  await failure("didn’t confirm the page change");
  finish();
  await sleep(50);
  if (requests.join() !== "reload" || releases.join() !== "opening,stale,snapshot,frozen,popup,input" || visible()) {
    throw new Error("Late reply, duplicate submission or lost release");
  }
  root.unmount();
}

void check().then(() => { document.body.dataset.testResult = "passed"; },
  error => { document.body.dataset.testResult = String(error); });
