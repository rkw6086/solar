import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import { gesture } from "./browser-gesture";
import "../../src/styles.css";
import "../../src/components/mobileApp.css";

const pause = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));
function expect(ok: unknown, why: string) { if (!ok) throw new Error(why); }
async function until(condition: () => unknown, why: string) {
  for (let i = 0; i < 300; i++) {
    if (condition()) return;
    await pause(10);
  }
  throw new Error(why);
}
const button = (label: string) => document.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`);
const canvas = () => document.querySelector<HTMLCanvasElement>(".browser-viewport canvas:not([hidden])");
async function touch(kind: "tap" | "swipe") {
  const screen = canvas()!;
  const bounds = screen.getBoundingClientRect();
  const view = screen.parentElement!.getBoundingClientRect();
  const x = (Math.max(view.left, bounds.left) + Math.min(view.right, bounds.right)) / 2;
  const y = (Math.max(view.top, bounds.top) + Math.min(view.bottom, bounds.bottom)) / 2;
  expect(document.elementFromPoint(x, y) === screen, "The page is not reachable on a phone");
  document.body.dataset.testTouch = JSON.stringify({ kind, x, y });
  await until(() => !document.body.dataset.testTouch, "Touch dispatch failed");
  await pause(80);
}

async function verify() {
  const origin = "https://example.test";
  const fixture = "synthetic-native-field";
  const field = { kind: "password", name: "password", id: "opaque", origin };
  const frame = { origin, url: origin + "/login", documentId: "1", width: 1280, height: 720,
    engine: "chrome", touchEnabled: true, clipboardEnabled: true, contextMenuEnabled: true, fieldInputEnabled: true,
    jpeg: document.createElement("canvas").toDataURL("image/jpeg").split(",")[1] };
  const events: Record<string, any>[] = [];
  const prompts: unknown[] = [];
  const diagnostics: unknown[] = [];
  let resumeSwipe: (() => void) | undefined;
  let resolveField: ((value: string) => void) | undefined;
  let result: "accepted" | "cancelled" | "failed" | "pending" = "accepted";
  let invalid = false;
  Object.defineProperty(navigator, "userAgent", { value: "Android Solar WebView" });
  Object.assign(window, { isTauri: true, __TAURI_INTERNALS__: {
    async invoke(command: string, args: Record<string, any>) {
      if (command === "report_frontend_event") { diagnostics.push(args); return; }
      if (command === "android_browser_field") {
        prompts.push(args);
        if (result === "cancelled") return null;
        if (result === "failed") throw new Error(fixture);
        if (result === "pending") return new Promise<string>(resolve => { resolveField = resolve; });
        return fixture;
      }
      if (command !== "relay_remote_browser" || args.hostId !== "office" || args.spriteId !== "atlas") invalid = true;
      const { kind, event, documentId } = args.action;
      if (kind === "open") return { lease: "lease", frame: { ...frame } };
      if (kind === "frame") return { ...frame };
      if (kind === "release") return;
      if (kind !== "input" || documentId !== frame.documentId) invalid = true;
      events.push(event);
      if (event.kind === "focusedField") return { field: { ...field } };
      if (event.kind === "scroll" && !resumeSwipe) return new Promise<void>(resolve => { resumeSwipe = resolve; });
      return null;
    },
  } });

  const { BrowserTakeover } = await import("../../src/components/BrowserTakeover");
  const container = document.getElementById("root")!;
  container.className = "mobile-companion";
  const style = document.createElement("style");
  style.textContent = ".mobile-companion .browser-backdrop{width:360px;height:600px}";
  document.head.appendChild(style);
  const root = createRoot(container);
  const open = (id: string, mobile = true) => flushSync(() => root.render(
    <BrowserTakeover key={id} name="Atlas" spriteId="atlas" hostId="office" mobile={mobile} onClose={() => {}} />));
  open("android");
  await until(canvas, "No Android browser view");

  await touch("tap");
  expect(events.length === 1 && events[0].kind === "tap", "A tap triggered duplicate or missing input");
  const rect = canvas()!.getBoundingClientRect();
  const before = events.length;
  await touch("swipe");
  expect(events.length === before + 1 && events.at(-1)?.kind === "scroll" && resumeSwipe,
    "A fitted swipe selected text, clicked, or queued multiple inputs while blocked");
  resumeSwipe!();
  await until(() => events.length > before + 1, "Dropped continued motion while awaiting the first frame");
  const scroll = events.slice(before);
  const sum = (key: string) => scroll.reduce((n, event) => n + event[key], 0);
  expect(scroll.length === 2 && scroll.every(event => event.kind === "scroll" && event.x === scroll[0].x && event.y === scroll[0].y)
    && Math.abs(sum("deltaX") - 45 * frame.width / rect.width) < 6
    && Math.abs(sum("deltaY") - 50 * frame.height / rect.height) < 6, "Swipe lost its anchor, direction, scale or coalescing");

  flushSync(() => button("Zoom in")!.click());
  const viewport = canvas()!.parentElement!;
  const moves = events.length;
  await touch("swipe");
  await until(() => viewport.scrollLeft > 0, "Zoomed drag did not pan the local viewport");
  expect(events.length === moves, "Zoomed pan changed the remote page");
  flushSync(() => button("Drag to select")!.click());
  await touch("swipe");
  expect(events.length === moves + 1 && events.at(-1)?.kind === "select", "Zoomed selection panned or sent extra input");
  flushSync(() => button("Drag to select")!.click());
  flushSync(() => button("Fit page")!.click());
  flushSync(() => button("Drag to select")!.click());
  await touch("swipe");
  expect(events.length === moves + 2 && events.at(-1)?.kind === "select", "Explicit selection also scrolled or tapped");
  flushSync(() => button("Drag to select")!.click());

  const fill = () => button("Fill field");
  await until(fill, "No Android field action on a supported secure page");
  const start = events.length;
  fill()!.click();
  await pause(50);
  expect(events.length === start && !prompts.length, "Synthetic input opened native autofill");
  await gesture(fill()!);
  await until(() => events.at(-1)?.kind === "fillField", "Approved native value did not reach the field");
  const approved = events.at(-1)!;
  expect(events.length === start + 2 && events[start].kind === "focusedField" && prompts.length === 1 &&
    JSON.stringify(prompts[0]) === JSON.stringify({ field }) && approved.origin === origin &&
    approved.fieldId === field.id && approved.text === fixture, "Autofill used the wrong origin, field or action");
  for (const mode of ["cancelled", "failed"] as const) {
    result = mode;
    const before = prompts.length;
    await gesture(fill()!);
    await until(() => prompts.length === before + 1 && !fill()?.disabled, "Could not recover from " + mode + " autofill");
  }
  field.origin = "https://other.example.test";
  const beforeMismatch = prompts.length;
  await gesture(fill()!);
  await until(() => document.querySelector(".browser-warning")?.textContent?.includes("secure text field"),
    "Missing warning for a field from another origin");
  expect(prompts.length === beforeMismatch, "A mismatched origin reached native autofill");
  field.origin = origin;
  result = "pending";
  await gesture(fill()!);
  await until(() => resolveField, "Missing deferred field request");
  frame.documentId = "2";
  frame.url = origin + "/callback";
  await until(() => document.querySelector<HTMLInputElement>(".browser-address input")?.value === frame.url,
    "A document change during native input was missed");
  resolveField!(fixture);
  await until(() => !fill()?.disabled, "Late autofill reply did not release the control");
  await pause(100);
  expect(events.slice(start + 2).every(event => event.kind === "focusedField") && !invalid,
    "A cancelled, failed, or stale autofill sent input");
  expect(!document.body.innerHTML.includes(fixture) && !JSON.stringify(diagnostics).includes(fixture)
    && !JSON.stringify(localStorage).includes(fixture), "A credential reached the viewer, logs or storage");

  for (const [id, mobile, secure, capable] of [
    ["desktop", false, true, true], ["http", true, false, true], ["legacy", true, true, false],
  ] as const) {
    frame.origin = secure ? origin : "http://example.test";
    frame.url = frame.origin + "/login";
    frame.fieldInputEnabled = capable;
    open(id, mobile);
    await until(canvas, "Missing fallback viewer for " + id);
    expect(!fill(), "Offered native Android credentials on " + id);
    if (!mobile) {
      const rect = canvas()!.getBoundingClientRect();
      const before = events.length;
      canvas()!.dispatchEvent(new MouseEvent("click", { bubbles: true, clientX: rect.left + 10, clientY: rect.top + 10 }));
      await until(() => events.length > before, "Missing desktop click");
      expect(events.length === before + 1 && events[before].kind === "click", "Desktop click became a touch gesture");
    }
  }
  for (const engine of ["chrome", "webkit"]) {
    frame.engine = engine;
    frame.touchEnabled = engine === "webkit"; // A capability flag alone does not imply Chrome tap support.
    open(engine + "-fallback");
    await until(canvas, "Missing fallback viewer for " + engine);
    const before = events.length;
    await touch("tap");
    await touch("swipe");
    const fallback = events.slice(before);
    expect(fallback[0]?.kind === "click" && fallback.length > 1 && fallback.slice(1).every(event => event.kind === "scroll"),
      "Unsupported touch commands sent to " + engine);
  }
  root.unmount();
}

void verify().then(() => { document.body.dataset.testResult = "passed"; },
  error => { document.body.dataset.testResult = String(error); });
