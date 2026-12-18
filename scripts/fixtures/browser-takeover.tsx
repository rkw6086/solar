import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { gesture } from "./browser-gesture";
import { emptyBootstrap, type Bootstrap } from "../../src/types";
import "../../src/styles.css";

const pause = (ms = 10) => new Promise(resolve => setTimeout(resolve, ms));
function expect(ok: unknown, why: string) { if (!ok) throw new Error(why); }
async function until(check: () => unknown, why: string) {
  for (let i = 0; i < 150; i++) {
    if (check()) return;
    await pause();
  }
  throw new Error(why);
}
function button(label: string) {
  return [...document.querySelectorAll("button")].find(node => (node.getAttribute("aria-label") ?? node.textContent.trim()) === label);
}
function click(label: string) {
  const target = button(label);
  if (!target) throw new Error("Missing button " + label);
  flushSync(() => target.click());
}
function hide(hidden: boolean) {
  Object.defineProperty(document, "hidden", { value: hidden, configurable: true });
  document.dispatchEvent(new Event("visibilitychange"));
}

async function check() {
  const source = document.createElement("canvas");
  const jpeg = source.toDataURL("image/jpeg").split(",")[1];
  const frame = { origin: "https://example.test/path?key=secret", documentId: "original", width: 1280, height: 720, jpeg, clipboardEnabled: false };
  let clipboardReads = 0, clipboardWrites = 0;
  const selected = [{ name: "", mime: "text/plain", data: btoa("private clipboard text") }];
  Object.defineProperty(navigator, "platform", { value: "MacIntel" });
  const orbit = { id: "halo", name: "Halo", color: "#e3b473", role: "Researcher" };
  const conversation = { id: "main", title: "Main", spriteIds: [orbit.id], leadSpriteId: orbit.id, createdAt: "2026-01-01" };
  const task = { id: "run", spriteId: orbit.id, conversationId: conversation.id, status: "waiting" };
  const approval = { id: "user-request", spriteId: orbit.id, taskId: task.id, tool: "browser_handoff",
    arguments: { reason: "Please sign in to see this report." } };
  const events: Record<string, unknown>[] = [];
  const resolutions: { id: string; allow: boolean }[] = [];
  let active = 0, overlap = false, invalidRoute = false, released = 0, opened = 0, frames = 0, nextId = 0;
  let delayOpen = false, rejectNext = false;
  Object.assign(window, { isTauri: true, __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} }, __TAURI_INTERNALS__: {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback() { return ++nextId; }, unregisterCallback() {},
    async invoke(command: string, args: Record<string, any> = {}) {
      if (command === "plugin:event|listen") return args.handler;
      if (command === "get_messages") return [];
      if (command === "relay_remote_history") return { conversationId: conversation.id, messages: [], tasks: [task], approvals: [approval] };
      if (command === "resolve_approval") {
        if (active || !released || released !== opened) invalidRoute = true;
        resolutions.push(args as typeof resolutions[number]);
      }
      if (command.startsWith("browser_clipboard_")) {
        if (args.lease !== "lease-" + opened) invalidRoute = true;
        if (command === "browser_clipboard_read") {
          clipboardReads++;
          return { items: selected };
        }
        if (args.items?.[0]?.data !== selected[0].data) invalidRoute = true;
        clipboardWrites++;
        return;
      }
      if (command.startsWith("browser_")) {
        if (args.spriteId !== orbit.id || (command !== "browser_take_over" && args.lease !== "lease-" + opened)) invalidRoute = true;
        if (++active > 1) overlap = true;
        try {
          await pause(10);
          if (command === "browser_take_over") {
            opened++;
            if (delayOpen) await pause(110);
            return { lease: "lease-" + opened, frame };
          }
          if (command === "browser_input") {
            if (args.documentId !== frame.documentId || !args.event) invalidRoute = true;
            events.push(args.event);
            if (rejectNext) throw new Error("Do not show sensitive input.");
            if (args.event.kind === "copy") return { items: selected };
          }
          if (command === "browser_frame") { frames++; return frame; }
          if (command === "browser_release") released++;
        } finally { active--; }
      }
      return null;
    },
  } });

  const { Chat } = await import("../../src/components/Chat");
  const { RemoteChat } = await import("../../src/components/RemoteChat");
  const root = createRoot(document.getElementById("root")!);
  function render(approvalPending: boolean, compact = false) {
    const data = { ...emptyBootstrap, orbits: [orbit], conversations: [conversation], tasks: [task],
      approvals: approvalPending ? [approval] : [] } as Bootstrap;
    flushSync(() => root.render(<StrictMode><Chat compact={compact} conversation={conversation} data={data} onExpand={() => {}}
      onOpenThread={() => {}} /></StrictMode>));
  }
  const view = () => document.querySelector<HTMLCanvasElement>(".browser-viewport canvas:not([hidden])");
  const visible = () => until(view, "The live page did not appear");
  render(true);
  await pause(40);
  expect(!opened && !button("Allow once") && document.body.textContent.includes(approval.arguments.reason),
    "Handoff started on its own or offered a one-click bypass");
  click("Take over");
  await visible();
  const canvas = view()!;
  const box = canvas.getBoundingClientRect();
  expect(box.width > 0 && box.height > 0 && Math.abs(box.width / box.height - 16 / 9) < 0.02,
    "Scaled page did not preserve its aspect ratio");
  expect(document.querySelector(".browser-origin")?.textContent === "https://example.test"
    && !document.body.innerHTML.includes(jpeg), "Frame data or private URL details were exposed in the DOM");
  const coords = { clientX: box.left + box.width / 4, clientY: box.top + box.height / 2, bubbles: true };
  canvas.dispatchEvent(new MouseEvent("click", coords));
  canvas.dispatchEvent(new WheelEvent("wheel", { ...coords, deltaY: 120 }));
  const key = (key: string, shiftKey = false) => canvas.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, key, shiftKey }));
  key("S", true);
  key("Tab", true);
  const clipboard = new DataTransfer();
  clipboard.setData("text/plain", "sample input");
  canvas.dispatchEvent(new ClipboardEvent("paste", { bubbles: true, clipboardData: clipboard }));
  key("Enter");
  key("Escape");
  expect(document.activeElement === button("Close browser view"), "Keyboard users could not leave the live page");
  await until(() => events.length === 6, "Some input was dropped");
  expect(events.map(e => e.kind).join(",") === "click,scroll,text,key,text,key" &&
    Math.abs(Number(events[0].x) - 320) < 4 && Math.abs(Number(events[0].y) - 360) < 4 &&
    events[1].deltaY === 120 && events[2].text === "S" && events[3].modifiers === 8 &&
    events[4].text === "sample input" && events[5].key === "Enter", "Viewport coordinates or keyboard mapping were wrong");
  expect(!document.body.innerHTML.includes("sample input"), "Input was retained in the chat");
  await until(() => frames === 1, "The browser did not refresh");
  hide(true);
  await pause(440);
  expect(!view() && frames === 1, "A hidden browser kept a visible page or continued requesting frames");
  hide(false);
  await visible();
  click("Close browser view");
  await until(() => released === 1, "Dismissal did not release the browser");
  expect(!resolutions.length && !document.querySelector(".browser-panel"), "Closing the view resumed the Sprite");

  click("Open Halo’s browser");
  await visible();
  click("Done and resume");
  await until(() => resolutions.length === 1, "Done did not resolve the pending handoff");
  expect(resolutions[0].id === approval.id && resolutions[0].allow && released === 2, "Incorrect handoff resolution");

  render(false);
  frame.clipboardEnabled = true;
  click("Open Halo’s browser");
  await visible();
  expect(button("Hand back"), "Manual takeover was incorrectly linked to an approval");
  click("Copy");
  click("Paste");
  await pause(30);
  expect(!clipboardReads && !clipboardWrites, "The app accessed the clipboard without a trusted gesture");
  await gesture(view()!, "c");
  await until(() => clipboardWrites === 1 && !button("Paste")?.matches(":disabled"), "Keyboard copy did not use the native clipboard");
  await gesture(view()!, "v");
  await until(() => events.length === 8, "Keyboard paste did not reach the browser");
  expect(clipboardReads === 1 && (events.at(-1)?.items as typeof selected)?.[0]?.data === selected[0].data &&
    !document.body.innerHTML.includes(selected[0].data), "Native clipboard contents were lost or exposed");
  rejectNext = true;
  view()!.dispatchEvent(new KeyboardEvent("keydown", { key: "s", bubbles: true }));
  await until(() => released === 3, "Failed input did not release the lease");
  expect(!view() && events.length === 9 && !document.body.textContent.includes("sensitive input"),
    "An input error leaked details, retried input or kept the frame");
  click("Close browser view");
  delayOpen = true;
  click("Open Halo’s browser");
  await until(() => opened === 4, "Delayed takeover never started");
  click("Close browser view");
  await until(() => released === 4, "A late lease was left open");
  expect(!document.querySelector(".browser-panel") && resolutions.length === 1 && !invalidRoute && !overlap,
    "Stale takeover, incorrect target or overlapping requests");

  render(true, true);
  expect(button("Open in Solar") && !button("Take over") && !button("Allow once") && !button("Open Halo’s browser"),
    "A compact approval exposed a browser or generic approval");
  flushSync(() => root.render(<RemoteChat hostSprites={[]} sprite={{ spriteId: orbit.id, name: orbit.name, role: orbit.role, color: orbit.color,
    hostId: "peer", online: true }} onBack={() => {}} />));
  await until(() => document.querySelector(".approval-card"), "Remote approval did not load");
  expect(document.body.textContent.includes("Sprite’s computer") && !button("Take over") && !button("Allow once"),
    "Remote browser approval did not direct the user to the host");
  root.unmount();
}
void check().then(() => { document.body.dataset.testResult = "passed"; }, error => { document.body.dataset.testResult = String(error); });
