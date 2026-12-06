import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { useState } from "react";
import type { Bootstrap, Message } from "../../src/types";
import { previewKey, previewSchemaVersion } from "../../src/previewStorage";
import { useChatScroll } from "../../src/components/useChatScroll";

function expect(value: unknown, why: string) { if (!value) throw new Error(why); }
const tick = () => new Promise<void>(r => setTimeout(r, 24));
async function until(done: () => boolean, why: string) {
  for (let n = 0; n < 72; n++) { if (done()) return; await tick(); }
  const p = pane();
  throw new Error(`${why} (offset ${p?.scrollTop}, height ${p?.clientHeight}/${p?.scrollHeight}, last row ${p?.querySelector(".virtual-message-row:last-child")?.getAttribute("data-index")})`);
}
const pane = () => document.querySelector<HTMLDivElement>(".chat-messages")!;
const gap = () => pane().scrollHeight - pane().scrollTop - pane().clientHeight;
const atLatest = (index: number) => gap() <= 2 && !!pane().querySelector(`[data-index="${index}"]`);
const forward = (key: string) => pane().dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
const rows = (pane: HTMLElement) => pane.querySelectorAll(".virtual-message-row").length;

async function check() {
  const css = document.createElement("style");
  css.textContent = `.chat-messages{width:500px;height:280px;overflow:auto;box-sizing:border-box;padding:10px 16px;}
    .message{padding:5px}.message header{height:15px}.message-avatar{display:none}
    .markdown p{margin:4px 0}.markdown{white-space:normal}.composer textarea{height:40px}`;
  document.head.append(css);
  const count = 1200;
  const make = (id: string, index: number): Message => ({
    id: `${id}-${index}`, conversationId: id, role: "assistant", spriteId: "halo", createdAt: "2026-11-30T08:00:00Z",
    content: `Message ${index}\n\n${"Variable height markdown text. ".repeat((index % 9) + 1)}`
  });
  const entries = Array.from({ length: count }, (_, i) => make("long", i));
  const conversation = (id: string) => ({ id, title: id, spriteIds: ["halo"], leadSpriteId: "halo", mainThread: id==="long", createdAt: "2026-11-30T08:00:00Z" });
  localStorage.setItem(previewKey, JSON.stringify({ schemaVersion: previewSchemaVersion, settings: {},
    orbits: [{ id: "halo", name: "Halo", color: "#a97" }], conversations: [conversation("short"),conversation("long")],
    tasks: [], approvals: [], messages: [make("short", 0), ...entries] }));
  const { api } = await import("../../src/api");
  const { Chat } = await import("../../src/components/Chat");
  const { VirtualMessages } = await import("../../src/components/VirtualMessages");
  const data = await api<Bootstrap>("get_bootstrap");
  const root = createRoot(document.getElementById("root")!);
  function open(id: string, compact = false) {
    flushSync(() => root.render(<Chat conversation={data.conversations.find(c=>c.id===id)!} data={data} compact={compact} onOpenThread={()=>{}} />));
  }
  open("short");
  await until(() => atLatest(0), "Short thread did not load");
  open("long", true);
  await until(() => atLatest(count-1), "Opening a long chat did not align its last measured row");
  expect(rows(pane()) < 40, "Local chat mounted the entire history");
  forward("Home");
  await until(() => pane().scrollTop === 0 && !!pane().querySelector('[data-index="0"]'), "Home did not show earlier messages");
  open("short"); await until(() => atLatest(0), "Switching back to short thread failed");
  open("long"); await until(() => atLatest(count-1), "Reopening a previously scrolled thread stayed at its old position");

  const noIds = new Set<string>();
  let append: () => void, grow: () => void, resize: () => void, prepend: () => void;
  function Feed() {
    const { pane, content, following, paneProps } = useChatScroll("feed");
    const [messages, setMessages] = useState(entries);
    const [footerHeight, setFooterHeight] = useState(0);
    const [height, setHeight] = useState(280);
    append = () => setMessages(all => [...all, make("long", all.length)]);
    prepend = () => setMessages(all => [...Array.from({length: 50}, (_, i) => make("earlier", i)), ...all]);
    grow = () => setMessages(all => [...all.slice(0,-1), { ...all[all.length-1], content: all[all.length-1].content + "\n\n" + "Streaming reply. ".repeat(140) }]);
    resize = () => { setHeight(180); setFooterHeight(50); };
    return <div className="chat-messages" ref={pane} {...paneProps} tabIndex={0} style={{height}}>
      <div className="chat-message-content" ref={content}>
        <VirtualMessages preservePrepend messages={messages} keys={messages.map(m=>m.id)} scrollPane={pane} following={following} orbits={data.orbits}
          tasks={[]} conversationId="feed" loaded recoveryPaused noticeTaskIds={noIds} dismissedRecoveryIds={noIds} onError={()=>{}} />
        <div style={{height:footerHeight}} />
      </div></div>;
  }
  flushSync(() => root.render(<Feed />));
  await until(() => atLatest(count-1), "Virtual transcript did not start at end");
  const priorHeight = pane().scrollHeight;
  flushSync(() => grow!());
  await until(() => pane().scrollHeight > priorHeight + 120 && atLatest(count-1), "Streaming height changes did not stay pinned");
  flushSync(() => resize!());
  await until(() => pane().clientHeight === 180 && atLatest(count-1), "A resized composer or approval card displaced the end");
  // The upward gesture is intentional even if the user stays near the bottom.
  pane().dispatchEvent(new WheelEvent("wheel", {deltaY:-24, bubbles:true}));
  pane().scrollTop -= 24;
  await tick();
  const stoppedAt = pane().scrollTop;
  flushSync(() => grow!());
  await until(() => gap() > 90, "Streaming dragged a reader down from their position");
  flushSync(() => append!());
  for (let i=0;i<3;i++) await tick();
  expect(Math.abs(pane().scrollTop-stoppedAt) < 3, "Appending moved the reader's scroll position");
  forward("End");
  await until(() => atLatest(count), "End did not re-enable follow");
  flushSync(() => append!());
  await until(() => atLatest(count+1), "A new reply was not followed after End");
  pane().dispatchEvent(new WheelEvent("wheel", {deltaY:-240, bubbles:true}));
  pane().scrollTop -= 2400;
  const paneTop = pane().getBoundingClientRect().top;
  const visible = () => Array.from(pane().querySelectorAll<HTMLDivElement>("[data-message-id]")).find(row =>
    row.getBoundingClientRect().top <= paneTop + 18 && row.getBoundingClientRect().bottom > paneTop + 18);
  await until(() => !!visible(), "Could not identify the visible earlier message");
  for (let i=0;i<3;i++) await tick();
  const anchor = visible()!;
  const id = anchor.dataset.messageId;
  const top = anchor.getBoundingClientRect().top;
  flushSync(() => { prepend!(); grow!(); });
  await until(() => {
    const row = pane().querySelector<HTMLElement>(`[data-message-id="${id}"]`);
    return Boolean(row && Math.abs(row.getBoundingClientRect().top - top) < 3);
  }, "Prepending an older page while streaming lost the visible message");
  for (let i=0;i<3;i++) await tick();
  expect(visible()?.dataset.messageId === id && Math.abs(visible()!.getBoundingClientRect().top - top) < 3,
    "Delayed measurement moved the reading position after prepend");
  expect(rows(pane()) < 40, "Streaming mounted the entire history");
}
void check().then(() => {document.body.dataset.testResult="passed";}, err => {document.body.dataset.testResult=String(err);});
