import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { emptyBootstrap, type Bootstrap, type Orbit, type Task } from "../../src/types";

function expect(condition: unknown, message: string) { if (!condition) throw new Error(message); }
async function until<T>(read: () => T | undefined | null | false, message: string) {
  for (let i = 0; i < 120; i++) {
    const value = read();
    if (value) return value;
    await new Promise(resolve => setTimeout(resolve, 20));
  }
  throw new Error(message);
}

const at = "2026-12-10T00:00:00Z";
const lead = { id: "atlas", name: "Atlas", providerId: "missing" };
const responder = { id: "nova", name: "Nova Prime", providerId: "available" };
const outsider = { id: "other", name: "Other Orbit", providerId: "available" };
const team = { id: "team", title: "Team review", orbitIds: [lead.id, responder.id], leadOrbitId: lead.id, createdAt: at };
const dm = { ...team, id: "dm", title: lead.name, orbitIds: [lead.id], mainThread: true };
const task = (orbitId: string, conversationId = team.id): Task => ({
  id: `task-${orbitId}`, orbitId, conversationId, createdAt: at, status: "running", summary: "Reading",
});
const data: Bootstrap = {
  ...emptyBootstrap,
  conversations: [team, dm],
  settings: { ...emptyBootstrap.settings, busyMessageMode: "steer" },
  orbits: [lead, responder, outsider].map(member => ({
    ...member, role: "Developer", color: "#6688bb", personality: "Focused", instructions: "", tasks: "", ring: 1,
    toolGrants: [], projectIds: [], autonomy: "ask", model: "fixture", enabled: true, avatarSeed: member.id,
  } as Orbit)),
  providers: [{ id: "available", name: "Fixture", kind: "openai", baseUrl: "http://localhost", models: ["fixture"], connected: true, experimental: false }],
  modelLadder: { entries: [{ providerId: "available", providerName: "Fixture", model: "fixture", enabled: true, status: "unknown", contextWindow: 128000 }] },
  tasks: [task(responder.id), task(lead.id, dm.id)],
};

async function verify() {
  let nextEvent = 0;
  const sends: { command: string; args: Record<string, unknown> }[] = [];
  const stops: Record<string, unknown>[] = [];
  Object.assign(window, { isTauri: true, __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} }, __TAURI_INTERNALS__: {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback() { return ++nextEvent; }, unregisterCallback() {},
    async invoke(command: string, args: Record<string, unknown> = {}) {
      switch (command) {
        case "plugin:event|listen": return args.handler;
        case "get_messages": return [];
        case "send_message": {
          sends.push({ command, args });
          return { taskId: `sent-${sends.length}`, delivery: args.recipientOrbitId ? "queued" : "steered" };
        }
        case "relay_remote_history": return { conversationId: team.id, messages: [], tasks: [task(responder.id), task(outsider.id)],
          approvals: [{ id: "approval", orbitId: responder.id, taskId: `task-${responder.id}`, tool: "shell_run", arguments: { command: "pwd" } }] };
        case "relay_remote_send": {
          sends.push({ command, args });
          return { submission: { taskId: `sent-${sends.length}`, delivery: "queued" } };
        }
        case "relay_remote_action": stops.push(args); return {};
        default: return null;
      }
    },
  } });
  const [{ Chat }, { RemoteChat }] = await Promise.all([import("../../src/components/Chat"), import("../../src/components/RemoteChat")]);
  const root = createRoot(document.querySelector("#root")!);
  const field = () => document.querySelector<HTMLTextAreaElement>(".composer textarea")!;
  const send = () => document.querySelector<HTMLButtonElement>(".send-button")!;
  const list = () => document.querySelector('[role="listbox"][aria-label="Team Orbits"]');
  const options = () => [...(list()?.querySelectorAll<HTMLElement>('[role="option"]') ?? [])];
  const click = (element: HTMLElement) => flushSync(() => element.click());
  const key = (name: string) => flushSync(() => field().dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true })));
  function draft(value: string, caret = value.length) {
    const input = field();
    flushSync(() => {
      input.focus();
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(input, value);
      input.setSelectionRange(caret, caret);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
  }

  flushSync(() => root.render(<Chat key="local-team" conversation={team} data={data} onOpenThread={() => {}} onConnections={() => {}} />));
  expect(send().getAttribute("aria-label") === "Steer current Team reply" && document.querySelector(".connection-dot.online")
    && !document.querySelector(".connection-hint"), "The Team ignored a nonpreferred responder or their connected model");
  draft("mail@example");
  expect(!list(), "An email address opened Team suggestions");
  draft("@a");
  expect(options().map(option => option.textContent).join(",") === "Atlas,Nova Prime", "Suggestions lost a Team member or included a nonmember");
  key("Escape");
  expect(!list() && document.activeElement === field(), "Escape did not close suggestions and keep focus");
  draft("Before @no after", 10);
  expect(options().length === 1 && options()[0].textContent === responder.name, "Suggestions did not filter at the caret");
  key("Enter");
  expect(field().value === "Before @Nova Prime after" && field().selectionStart === 19 && document.activeElement === field() && !sends.length,
    "Selection lost surrounding text or caret, or submitted too early");
  expect(document.querySelector(".team-mention-recipient")?.textContent?.includes(responder.name), "The chosen recipient was not visible");
  click(send());
  await until(() => sends[0], "A directed local reply was not sent");
  expect(sends[0].args.content === "Before @Nova Prime after" && sends[0].args.recipientOrbitId === responder.id,
    "The directed send did not keep plain @Name text and the selected Orbit ID");
  await until(() => !field().value, "The finished draft did not clear");
  draft("@");
  expect(options().length === 2, "Unfiltered suggestions included a nonmember");
  key("ArrowDown");
  expect(options()[1].getAttribute("aria-selected") === "true", "Arrow navigation did not highlight the next Team member");
  key("Tab");
  expect(field().value === "@Nova Prime " && document.activeElement === field(), "Tab did not select the highlighted Orbit in place");
  draft("@Nova Prime @Nova Prime");
  draft("Note @Nova Prime @Nova Prime", 5);
  expect(document.querySelector(".team-mention-recipient"), "An edit before the chosen token did not preserve the recipient");
  draft("Note @Nova Prime", 5);
  expect(!document.querySelector(".team-mention-recipient"), "Deleting the chosen token kept an identical plain-text mention directed");
  click(send());
  await until(() => sends[1], "A general Team reply was not sent");
  expect(!("recipientOrbitId" in sends[1].args), "An identical plain-text mention was routed after deleting the chosen token");
  await until(() => !field().value, "The general Team draft did not clear");
  draft("A message with @unknown");
  expect(!list(), "An unknown term opened suggestions");
  key("Enter");
  await until(() => sends[2], "Enter did not send a message with an unmatched term");
  expect(!("recipientOrbitId" in sends[2].args), "Unmatched text selected a recipient");

  flushSync(() => root.render(<Chat key="direct" conversation={dm} data={data} onOpenThread={() => {}} />));
  draft("@");
  expect(!list() && send().getAttribute("aria-label") === "Steer current run", "Team suggestions or copy appeared in a direct chat");

  const remote = { hostId: "remote-host", orbitId: team.id, name: team.title, color: "#6688bb", role: "Team", kind: "team" as const,
    orbitIds: team.orbitIds, online: true };
  const hostOrbits = [lead, responder, outsider].map(item => ({ ...remote, orbitId: item.id, name: item.name, kind: undefined }));
  flushSync(() => root.render(<RemoteChat key="remote-team" orbit={remote} hostOrbits={hostOrbits} onBack={() => {}}
    mobile={{ relayOnline: true, backToInbox: true, onThread() {}, enterToSend: true }} />));
  await until(() => document.querySelector(".approval-title")?.textContent?.includes("Nova Prime would like permission"),
    "The remote Team omitted an approval from its current responder");
  expect(document.querySelector(".thinking-indicator")?.textContent?.includes("Nova Prime") && document.querySelector(".stop-button"),
    "The remote Team did not identify its active responder or offer Stop");
  draft("@no");
  expect(options().length === 1 && options()[0].textContent === responder.name, "The remote mobile composer did not filter its Team roster");
  click(options()[0]);
  expect(field().value === "@Nova Prime " && document.activeElement === field(), "Tapping a remote suggestion did not complete the mention in place");
  click(send());
  await until(() => sends[3], "A directed remote reply was not sent");
  expect(sends[3].command === "relay_remote_send" && sends[3].args.text === "@Nova Prime" && sends[3].args.recipientOrbitId === responder.id
    && sends[3].args.hostId === remote.hostId && sends[3].args.orbitId === team.id, "The relay send lost its route or selected recipient");
  click(document.querySelector(".stop-button")!);
  await until(() => stops[0], "The remote Team stop action was not sent");
  expect(stops.length === 1 && stops[0].taskId === `task-${responder.id}`, "Stop targeted a run outside the shared Team roster");
  root.unmount();
}

void verify().then(() => { document.body.dataset.testResult = "passed"; }, error => { document.body.dataset.testResult = String(error); });
