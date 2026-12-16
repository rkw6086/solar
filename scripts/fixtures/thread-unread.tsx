import { useRef } from "react";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { emptyBootstrap, type Conversation, type Message } from "../../src/types";

const at = (n: number) => new Date(n).toISOString();
const first: Conversation = { id: "first", title: "One", leadSpriteId: "nova", spriteIds: ["nova"], createdAt: at(10), latestAssistantAt: at(60) };
const next = { ...first, id: "next", title: "Two", latestAssistantAt: at(80) };
const remote = { spriteId: "nova", hostId: "office" };
const frames = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
function expect(ok: unknown, reason: string) { if (!ok) throw new Error(reason); }
const indicator = (title: string) => [...document.querySelectorAll(".thread-choice")]
  .find(row => row.querySelector("strong")?.textContent === title)?.querySelector(".thread-unread-dot")?.getAttribute("aria-label");

async function run() {
  const calls: { key: string; at: number }[] = [];
  const callbacks = new Map(), events = new Map();
  let serial = 0, visible = false;
  Object.defineProperty(document, "visibilityState", { get: () => visible ? "visible" : "hidden" });
  Object.defineProperty(document, "hasFocus", { value: () => true });
  Object.assign(window, { isTauri: true, __TAURI_INTERNALS__: {
    transformCallback(cb: unknown) { callbacks.set(++serial, cb); return serial; },
    async invoke(command: string, args: Record<string, unknown>) {
      if (command === "plugin:event|listen") { events.set(args.event, callbacks.get(args.handler)); return args.handler; }
      if (command === "get_thread_reads") return { since: 50 };
      if (command === "mark_thread_read") calls.push(args as { key: string; at: number });
    },
  } });
  const { useThreadActivity, useThreadRead } = await import("../../src/components/threadUnread");
  const { ThreadBrowser, ThreadPicker } = await import("../../src/components/ThreadBrowser");
  function Surface({ stamp, picker }: { stamp: number; picker?: "local" | "remote" | "approval" }) {
    useThreadActivity();
    const pane = useRef<HTMLDivElement>(null);
    const message: Message = { id: "reply", role: "assistant", conversationId: "first", content: "Done", createdAt: at(stamp) };
    useThreadRead({ spriteId: "nova", conversationId: "first", messages: [message], approvals: [], tasks: [], pane });
    const choices = { title: "Browse", onOpen: () => {}, onClose: () => {} };
    const threads = [first, next];
    return <><div ref={pane}>One</div>
      {picker === "approval" ? <ThreadBrowser {...choices} scope={{ spriteId: "nova" }} onChanged={async () => {}}
        data={{ ...emptyBootstrap, conversations: threads, tasks: [{ id: "t", conversationId: "next", spriteId: "nova",
          createdAt: at(55), summary: "Review", status: "awaiting_approval" }],
          approvals: [{ id: "a", taskId: "t", spriteId: "nova", tool: "shell", arguments: {} }] }} /> :
      picker && <ThreadPicker {...choices} threads={threads} remote={picker === "remote" ? remote : undefined} />}</>;
  }
  const root = createRoot(document.querySelector("#root")!);
  async function render(stamp: number, picker?: "local" | "remote" | "approval") {
    flushSync(() => root.render(<Surface stamp={stamp} picker={picker} />));
    await frames();
  }
  await render(60);
  expect(!calls.length, "Hidden chat was marked read");
  await render(60, "local");
  expect(indicator("One") === "Unread" && indicator("Two") === "Unread", "Missing local reply activity");
  visible = true;
  document.dispatchEvent(new Event("visibilitychange"));
  await frames();
  expect(!calls.length, "Chat covered by picker was marked read");
  await render(55);
  window.dispatchEvent(new Event("focus"));
  await frames();
  expect(calls[0]?.at === 55 && calls[0].key === '["","nova","first"]', "Stale snapshot consumed a newer reply");
  await render(55, "local");
  expect(indicator("One") === "Unread", "Unseen reply lost its dot");
  await render(60);
  await render(60, "local");
  expect(!indicator("One") && indicator("Two") === "Unread", "Viewing one chat consumed other threads");
  events.get("solar://thread-read")({ payload: { key: '["","nova","next"]', at: 80 } });
  await frames();
  expect(!indicator("Two"), "Widget read event was not applied to the open selector");
  await render(60, "approval");
  expect(indicator("Two") === "Awaiting approval" && document.querySelector(".thread-working-icon"), "Approval hid the spinner or vanished");
  await render(60, "remote");
  expect(indicator("One") === "Unread" && indicator("Two") === "Unread", "Local reads leaked into a remote Sprite");
  root.unmount();
}

void run().then(() => { document.body.dataset.testResult = "passed"; }, reason => { document.body.dataset.testResult = String(reason); });
