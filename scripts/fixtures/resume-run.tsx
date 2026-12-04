import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { AutoResumeSetting } from "../../src/components/AutoResumeSetting";
import { previewKey, previewSchemaVersion } from "../../src/previewStorage";
import type { Bootstrap, Message, Settings, Task } from "../../src/types";

const step = () => new Promise<void>(resolve => setTimeout(resolve, 12));
function expect(value: unknown, message: string) { if (!value) throw new Error(message); }
async function check() {
  const style = document.createElement("style");
  style.textContent = ".chat-messages{height:440px;width:640px;overflow:auto}.system-message{padding:6px;}";
  document.head.append(style);
  const original = { id: "stopped", spriteId: "halo", conversationId: "main", status: "cancelled", summary: "Stopped",
    canResume: true, userMessageId: "u", createdAt: "2026-11-30T10:00:00Z" };
  const note = (id: string, taskId?: string) => ({ id, taskId, role: "system", conversationId: "main",
    content: "Cancelled " + id, createdAt: original.createdAt });
  localStorage.setItem(previewKey, JSON.stringify({
    schemaVersion: previewSchemaVersion, settings: { busyMessageMode: "steer" }, orbits: [{ id: "halo", name: "Halo" }],
    conversations: [{ id: "main", title: "Halo", mainThread: true, spriteIds: ["halo"], leadSpriteId: "halo", createdAt: original.createdAt }],
    messages: [note("one", original.id), note("two", "ineligible"), note("old-note"),
      note("archived-note", "archived"), note("other-window", "archived-other"),
      { ...note("old-resume"), content: "Resuming the stopped run." }],
    tasks: [original, { ...original, id: "archived" }, { ...original, id: "archived-other" },
      { ...original, id: "ineligible", canResume: false }, { ...original, id: "legacy", status: "interrupted" },
      { ...original, id: "running", status: "running", canResume: false }], approvals: [],
  }));
  const { api } = await import("../../src/api");
  const { Chat } = await import("../../src/components/Chat");
  const root = createRoot(document.getElementById("root")!);
  const get = () => api<Bootstrap>("get_bootstrap");
  let pendingSave: Promise<void> | undefined;
  const saveSettings = (settings: Settings) => { pendingSave = api("save_settings", { settings }); };
  async function render(compact = false, mutate?: (data: Bootstrap) => void) {
    const data = await get();
    // Native bootstrap caps recent tasks. The archived notice is still in chat.
    data.tasks = data.tasks.filter(task => task.id !== "archived" && task.id !== "archived-other" &&
      task.resumedFromTaskId !== "archived");
    mutate?.(data);
    flushSync(() => root.render(<>
      <AutoResumeSetting settings={data.settings} onSave={saveSettings} />
      <Chat conversation={data.conversations[0]} data={data} compact={compact} onOpenThread={() => {}} />
    </>));
  }
  const row = (text: string) => Array.from(document.querySelectorAll<HTMLElement>(".system-message")).find(item => item.textContent?.startsWith(text));
  const resume = (text: string) => row(text)?.querySelector<HTMLButtonElement>("button");
  async function until(predicate: () => unknown, message: string) {
    for (let n = 0; n < 80; ++n) { if (predicate()) return; await step(); }
    throw new Error(message);
  }

  await render();
  await until(() => resume("Cancelled one") && resume("Earlier interrupted") &&
    resume("Cancelled archived-note") && resume("Cancelled other-window"),
    "Missing linked, archived or historical action");
  expect(!resume("Cancelled two") && !resume("Cancelled old-note"), "Offered a resume by guessing eligible status or message text");
  expect(!row("Resuming the stopped run."), "Rendered a legacy internal resume marker");
  const toggle = document.querySelector<HTMLButtonElement>('[role="switch"]')!;
  expect(toggle.getAttribute("aria-checked") === "false", "Auto-resume must default off");
  flushSync(() => toggle.click()); await pendingSave;
  await render(true);
  expect(toggle.getAttribute("aria-checked") === "true" && (await get()).settings.busyMessageMode === "steer", "Updating auto-resume clobbered settings");

  const button = resume("Cancelled one")!;
  flushSync(() => { button.click(); button.click(); });
  expect(!resume("Cancelled one"), "Resume stayed visible while in flight");
  const resumed = (await get()).tasks.filter(task => task.resumedFromTaskId === "stopped");
  expect(resumed.length === 1 && resumed[0].status === "queued", "Duplicate resume or dropped queued continuation");
  await render();
  expect(!resume("Cancelled one") && resume("Earlier interrupted"), "Lost resume linkage or unrelated historical action after rerender");
  expect(row("Cancelled one")?.textContent === "Cancelled one", "Left a resume confirmation in the chat");
  expect((await api<Message[]>("get_messages", { conversationId: "main" })).some(item => item.taskId === "stopped" && item.content === "Cancelled one"),
    "Continuing removed the original cancellation notice");

  await render(false, data => { data.tasks.find(task => task.id === "ineligible")!.canResume = true; });
  flushSync(() => resume("Cancelled two")!.click());
  await until(() => row("Cancelled two")?.querySelector('[role="alert"]'), "A stale resume failed without feedback");
  expect(!resume("Cancelled two")!.disabled, "Failed resume was left stuck");

  await api("resume_task", { taskId: "archived-other" });
  await render();
  expect(!resume("Cancelled other-window"), "A continuation from another window left a duplicate action");
  await step();
  await render(false, data => { data.tasks = data.tasks.filter(task => task.resumedFromTaskId !== "archived-other"); });
  expect(!resume("Cancelled other-window"), "A continuation falling out of the recent list restored an old action");

  await api("stop_task", { taskId: "running" });
  const afterStop = await get();
  expect(afterStop.tasks.find(task => task.id === "running")?.status === "cancelled" &&
    !afterStop.tasks.some((task: Task) => task.resumedFromTaskId === "running"), "Automatic resume overrode explicit Stop");
  flushSync(() => resume("Cancelled archived-note")!.click());
  expect(!resume("Cancelled archived-note"), "Archived resume stayed visible while in flight");
  expect(await api("get_resumable_task", { taskId: "archived" }) === null, "Could not resume archived run");
  flushSync(() => root.render(null));
  await render();
  await until(() => row("Cancelled archived-note"), "Archived notice was removed on reopen");
  await step();
  expect(!resume("Cancelled archived-note") && await api("get_resumable_task", { taskId: "archived" }) === null,
    "Reopened archive offered a duplicate resume");
}

void check().then(() => { document.body.dataset.testResult = "passed"; },
  error => { document.body.dataset.testResult = String(error); });
