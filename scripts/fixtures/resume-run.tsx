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
  const note = (id: string, taskId?: string, conversationId = "main") => ({ id, taskId, role: "system", conversationId,
    content: "Cancelled " + id, createdAt: original.createdAt });
  const thread = (id: string) => ({ id, title: id, mainThread: id === "main", spriteIds: ["halo"],
    leadSpriteId: "halo", createdAt: original.createdAt });
  localStorage.setItem(previewKey, JSON.stringify({
    schemaVersion: previewSchemaVersion, settings: { busyMessageMode: "steer" }, orbits: [{ id: "halo", name: "Halo" }],
    conversations: [thread("main"), thread("follow-up"), thread("external"), thread("steer")],
    messages: [note("one", original.id), note("two", "ineligible"), note("old-note"),
      note("archived-note", "archived"), note("follow-up", "follow-stop", "follow-up"),
      note("follow-archive", "follow-archived", "follow-up"), note("other-window", "archived-other", "external"),
      { ...note("old-resume"), content: "Resuming the stopped run." }],
    tasks: [original, { ...original, id: "archived" },
      { ...original, id: "archived-other", conversationId: "external" },
      { ...original, id: "external-legacy", conversationId: "external", status: "interrupted" },
      { ...original, id: "follow-stop", conversationId: "follow-up" },
      { ...original, id: "follow-archived", conversationId: "follow-up" },
      { ...original, id: "ineligible", canResume: false }, { ...original, id: "legacy", status: "interrupted" },
      { ...original, id: "running", conversationId: "steer", status: "running", canResume: false }], approvals: [],
  }));
  const { api } = await import("../../src/api");
  const { Chat } = await import("../../src/components/Chat");
  const root = createRoot(document.getElementById("root")!);
  const get = () => api<Bootstrap>("get_bootstrap");
  let pendingSave: Promise<void> | undefined;
  const saveSettings = (settings: Settings) => { pendingSave = api("save_settings", { settings }); };
  async function render(conversationId = "main", compact = false, mutate?: (data: Bootstrap) => void) {
    const data = await get();
    // Native bootstrap caps recent tasks. The archived notice is still in chat.
    data.tasks = data.tasks.filter(task => !["archived", "archived-other", "follow-archived"].includes(task.id));
    mutate?.(data);
    flushSync(() => root.render(<>
      <AutoResumeSetting settings={data.settings} onSave={saveSettings} />
      <Chat conversation={data.conversations.find(item => item.id === conversationId)!} data={data}
        compact={compact} onOpenThread={() => {}} />
    </>));
  }
  const row = (text: string) => Array.from(document.querySelectorAll<HTMLElement>(".system-message")).find(item => item.textContent?.startsWith(text));
  const resume = (text: string) => row(text)?.querySelector<HTMLButtonElement>("button");
  async function until(predicate: () => unknown, message: string) {
    for (let n = 0; n < 80; ++n) { if (predicate()) return; await step(); }
    throw new Error(message);
  }

  await render();
  await until(() => resume("Cancelled one") && resume("Earlier interrupted") && resume("Cancelled archived-note"),
    "Missing linked, archived or historical action");
  expect(!resume("Cancelled two") && !resume("Cancelled old-note"), "Offered a resume by guessing eligible status or message text");
  expect(!row("Resuming the stopped run."), "Rendered a legacy internal resume marker");
  const toggle = document.querySelector<HTMLButtonElement>('[role="switch"]')!;
  expect(toggle.getAttribute("aria-checked") === "false", "Auto-resume must default off");
  flushSync(() => toggle.click()); await pendingSave;
  await render("main", true);
  expect(toggle.getAttribute("aria-checked") === "true" && (await get()).settings.busyMessageMode === "steer", "Updating auto-resume clobbered settings");

  await render("main", true, data => { data.tasks.find(task => task.id === "ineligible")!.canResume = true; });
  flushSync(() => resume("Cancelled two")!.click());
  await until(() => document.querySelector(".inline-error[role='alert']"), "A stale resume failed without feedback");
  expect(!resume("Cancelled two"), "A stale action became available again after the backend rejected it");

  const button = resume("Cancelled one")!;
  flushSync(() => { button.click(); button.click(); });
  expect(!resume("Cancelled one") && !resume("Earlier interrupted"), "Resume actions stayed visible while in flight");
  const resumed = (await get()).tasks.filter(task => task.resumedFromTaskId === "stopped");
  expect(resumed.length === 1 && resumed[0].status === "queued", "Duplicate resume or dropped queued continuation");
  await render();
  expect(!resume("Cancelled one") && !resume("Earlier interrupted") && !resume("Cancelled archived-note"),
    "An older same-thread action survived after Resume");
  expect(row("Cancelled one")?.textContent === "Cancelled one", "Left a resume confirmation in the chat");
  expect((await api<Message[]>("get_messages", { conversationId: "main" })).some(item => item.taskId === "stopped" && item.content === "Cancelled one"),
    "Continuing removed the original cancellation notice");

  flushSync(() => root.render(null));
  await render();
  await until(() => row("Cancelled archived-note"), "Archived cancellation notice disappeared on reopen");
  await step();
  expect(!resume("Cancelled one") && !resume("Cancelled archived-note") && !resume("Earlier interrupted"),
    "Reopening the resumed chat restored an old action");

  await render("external");
  await until(() => resume("Cancelled other-window") && resume("Earlier interrupted"),
    "Resuming a thread consumed another thread's action");

  await api("resume_task", { taskId: "archived-other" });
  await render("external", false, data => { data.tasks.find(task => task.id === "external-legacy")!.canResume = true; });
  expect(!resume("Cancelled other-window") && !resume("Earlier interrupted"), "A continuation from another window left stale actions");
  await step();
  await render("external", false, data => {
    data.tasks = data.tasks.filter(task => task.resumedFromTaskId !== "archived-other");
    data.tasks.find(task => task.id === "external-legacy")!.canResume = true;
  });
  expect(!resume("Cancelled other-window") && !resume("Earlier interrupted"),
    "A continuation falling out of the recent list restored an old action");

  await render("follow-up", true);
  await until(() => resume("Cancelled follow-up") && resume("Cancelled follow-archive"), "Missing follow-up test actions");
  const textarea = document.querySelector<HTMLTextAreaElement>("textarea")!;
  function draft(value: string) {
    flushSync(() => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(textarea, value);
      textarea.dispatchEvent(new Event("input", { bubbles: true }));
    });
  }
  draft("A new request in this thread.");
  expect(!resume("Cancelled follow-up") && !resume("Cancelled follow-archive"), "Typing left an older action visible");
  draft("");
  expect(resume("Cancelled follow-up") && resume("Cancelled follow-archive"), "Clearing the draft consumed the actions");

  const randomUUID = crypto.randomUUID;
  const attachmentId = "230b0997-4ce3-4085-b59b-a5dfca712eaf";
  const input = document.querySelector<HTMLInputElement>(".chat-attachment-input")!;
  const files = new DataTransfer();
  files.items.add(new File(["Draft content"], "draft.txt"));
  crypto.randomUUID = () => attachmentId;
  try {
    input.files = files.files;
    flushSync(() => input.dispatchEvent(new Event("change", { bubbles: true })));
    await until(() => document.querySelector('button[aria-label="Remove draft.txt"]'), "Could not stage a file for the failed send test");
  } finally {
    crypto.randomUUID = randomUUID;
  }
  await api("discard_chat_attachment", { conversationId: "follow-up", attachmentId });
  draft("A new request in this thread.");
  flushSync(() => textarea.form!.requestSubmit());
  await until(() => document.querySelector(".inline-error")?.textContent?.includes("Choose these files again"),
    "A rejected follow-up could not report its error");
  expect(resume("Cancelled follow-up") && resume("Cancelled follow-archive"), "A rejected follow-up consumed the actions");
  flushSync(() => document.querySelector<HTMLButtonElement>('button[aria-label="Remove draft.txt"]')!.click());
  await until(() => !document.querySelector('button[aria-label="Remove draft.txt"]'), "Could not remove the expired file");
  draft("A new request in this thread.");
  flushSync(() => textarea.form!.requestSubmit());
  await until(() => !textarea.value, "The fresh request did not submit");
  expect(!resume("Cancelled follow-up") && !resume("Cancelled follow-archive"),
    "Accepting a new user message restored an older action from stale task data");
  expect(await api("get_resumable_task", { taskId: "follow-archived" }) === null, "Archived recovery survived newer work");
  flushSync(() => root.render(null));
  await render("follow-up");
  await until(() => row("Cancelled follow-archive"), "A follow-up removed the archived history");
  await step();
  expect(!resume("Cancelled follow-up") && !resume("Cancelled follow-archive"), "Reopening after a send restored an action");

  const steered = await api<{ taskId: string; delivery: string }>("send_message", { conversationId: "steer", content: "Use this new detail." });
  expect(steered.delivery === "steered" && steered.taskId === "running", "Steering fixture started another run");
  await api("stop_task", { taskId: "running" });
  const afterStop = await get();
  const stopped = afterStop.tasks.find(task => task.id === "running");
  expect(stopped?.status === "cancelled" && stopped.canResume &&
    !afterStop.tasks.some((task: Task) => task.resumedFromTaskId === "running"), "Automatic resume overrode explicit Stop");
  await render("steer");
  await until(() => resume("Run stopped."), "Steering prevented the current run's later Resume action");
}

void check().then(() => { document.body.dataset.testResult = "passed"; },
  error => { document.body.dataset.testResult = String(error); });
