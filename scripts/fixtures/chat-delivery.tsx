import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { BusyMessageSetting } from "../../src/components/BusyMessageSetting";
import { previewKey, previewSchemaVersion } from "../../src/previewStorage";
import type { Bootstrap, Message, SendMessageReceipt, Settings } from "../../src/types";

function expect(condition: unknown, message: string) { if (!condition) throw new Error(message); }
const step = () => new Promise<void>(resolve => setTimeout(resolve, 0));

async function check() {
  const conversation = (id: string, spriteIds: string[]) => ({ id, title: id, spriteIds, leadSpriteId: spriteIds[0], createdAt: "2026-01-01" });
  const main = conversation("main", ["halo"]);
  const child = { ...conversation("child", ["halo"]), parentConversationId: main.id, delegationAncestry: ["halo"] };
  const group = conversation("team", ["halo", "gary"]);
  localStorage.setItem(previewKey, JSON.stringify({
    schemaVersion: previewSchemaVersion, settings: { maxConcurrent: 3 }, conversations: [main, child, group],
    orbits: [{ id: "halo", name: "Halo", color: "#e3b473" }, { id: "gary", name: "Gary", color: "#8dc2bd" }],
    tasks: [{ id: "original", conversationId: "main", spriteId: "halo", status: "waiting", summary: "Waiting" },
      { id: "child-task", conversationId: "child", spriteId: "halo", status: "running", summary: "Working" },
      { id: "unrelated", conversationId: "gary-main", spriteId: "gary", status: "waiting", summary: "Waiting" }],
    approvals: ["original", "unrelated"].map((taskId, index) => ({ id: "approval-" + taskId, taskId,
      spriteId: index ? "gary" : "halo", tool: "shell_run", arguments: { command: "pwd" } })),
  }));
  const { api } = await import("../../src/api");
  const { Chat } = await import("../../src/components/Chat");
  const root = createRoot(document.getElementById("root")!);
  let savedSettings: Promise<unknown> | undefined;
  const saveSettings = (settings: Settings) => { savedSettings = api("save_settings", { settings }); };
  const bootstrap = () => api<Bootstrap>("get_bootstrap");
  async function render(id: string, compact: boolean) {
    const data = await bootstrap();
    flushSync(() => root.render(<>
      <BusyMessageSetting settings={data.settings} onSave={saveSettings} />
      <Chat conversation={data.conversations.find(item => item.id === id)!} data={data} compact={compact} onOpenThread={() => {}} />
    </>));
    await step();
  }
  const sendButton = () => document.querySelector<HTMLButtonElement>(".send-button")!;
  const stop = () => document.querySelector<HTMLButtonElement>(".stop-button");
  const notice = () => document.querySelector(".composer-delivery-hint")?.textContent ?? "";
  function draft(value: string) {
    const field = document.querySelector<HTMLTextAreaElement>(".composer textarea")!;
    flushSync(() => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, value);
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
    return field;
  }
  await render("main", false);
  const mode = document.querySelector<HTMLSelectElement>("#busy-message-mode")!;
  expect(mode.value === "queue" && !!stop(), "Missing default Queue or Stop");
  draft("Run this separately");
  expect(sendButton().getAttribute("aria-label") === "Queue message" && !sendButton().disabled, "Cannot queue with pointer");
  flushSync(() => sendButton().click()); await step();
  expect(notice().includes("Queued for a separate run"), "Missing authoritative queued receipt");
  expect((await bootstrap()).approvals.length === 2, "Queue withdrew an approval");
  mode.value = "steer";
  flushSync(() => mode.dispatchEvent(new Event("change", { bubbles: true })));
  await savedSettings;
  await render("main", true);
  expect(sendButton().getAttribute("aria-label") === "Steer current run" && !!stop(), "Popup lacks Steer and Stop");
  expect(document.querySelector("#busy-message-description")?.textContent?.includes("Changes already made remain"),
    "Settings must explain that steering cannot undo previous effects");
  const beforeSteer = (await bootstrap()).tasks.length;
  const input = draft("Adjust the current work");
  expect(notice().includes("Steer interrupts the current tool"), "Composer must explain the interruption before sending");
  flushSync(() => input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))); await step();
  expect(notice().includes("Accepted for the current run"), "Enter did not steer the popup");
  const after = await bootstrap();
  expect(after.tasks.length === beforeSteer && after.approvals.length === 1 && after.approvals[0].taskId === "unrelated",
    "Steering must withdraw only the superseded request from the active run");
  expect(!(await api<Message[]>("get_messages", { conversationId: "main" })).some(message => message.role === "tool"),
    "Steering must not execute the superseded tool");
  expect((await api<Message[]>("get_messages", { conversationId: "main" })).filter(message => message.role === "user").length === 2, "Lost the follow-up transcript");
  const files = new DataTransfer();
  files.items.add(new File(["Adjustment"], "notes.txt", { type: "text/plain" }));
  const fileInput = document.querySelector<HTMLInputElement>('.composer input[type="file"]')!;
  fileInput.files = files.files;
  flushSync(() => fileInput.dispatchEvent(new Event("change", { bubbles: true })));
  for (let i = 0; i < 100 && sendButton().disabled; i++) await step();
  expect(!sendButton().disabled, "Attachment-only follow-up could not be sent");
  flushSync(() => sendButton().click()); await step();
  expect(notice().includes("Accepted for the current run") &&
    (await api<Message[]>("get_messages", { conversationId: "main" })).at(-1)?.attachments?.[0]?.name === "notes.txt",
    "Attachment-only steering lost its file or delivery status");
  await render("team", true);
  expect(!stop() && sendButton().getAttribute("aria-label") === "Send message", "Other thread inherited active work");
  draft("A separate team question");
  flushSync(() => sendButton().click()); await step();
  expect(notice().includes("starting a reply"), "Another thread incorrectly queued the Team reply");
  await render("main", false);
  flushSync(() => stop()!.click()); await step();
  const stopped = await bootstrap();
  expect(stopped.tasks.filter(task => task.conversationId === "main").every(task => task.status === "cancelled"), "Stop missed active or queued work");
  expect(stopped.tasks.some(task => task.conversationId === "child" && task.status === "running"), "Stop cancelled the working child thread");
  expect(stopped.settings.busyMessageMode === "steer" && stopped.settings.maxConcurrent === 3, "Settings were not preserved");
  const receipt = await api<SendMessageReceipt>("send_message", { conversationId: "main", content: "One more main question" });
  expect(receipt.delivery === "started" && !!receipt.taskId, "A working child blocked the main thread");
}

void check().then(
  () => { document.body.dataset.testResult = "passed"; },
  error => { document.body.dataset.testResult = String(error); },
);
