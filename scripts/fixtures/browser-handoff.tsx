import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { emptyBootstrap, type Bootstrap } from "../../src/types";
import "../../src/styles.css";

function expect(ok: unknown, why: string) { if (!ok) throw new Error(why); }
async function until(check: () => unknown, why: string) {
  for (let i = 0; i < 150; i++) {
    if (check()) return;
    await new Promise(resolve => setTimeout(resolve, 10));
  }
  throw new Error(why);
}

async function check() {
  const sprite = { id: "halo", name: "Halo", color: "#e3b473", role: "Researcher" };
  const remote = { ...sprite, spriteId: sprite.id, hostId: "office", hostName: "Work Mac", online: true };
  const chat = { id: "main", title: "Main", spriteIds: [sprite.id], leadSpriteId: sprite.id, createdAt: "2026-01-01" };
  const task = { id: "run", spriteId: sprite.id, conversationId: chat.id, status: "waiting" };
  const approval = { id: "request", spriteId: sprite.id, taskId: task.id, tool: "browser_handoff",
    arguments: { reason: "Please sign in to see this report." } };
  const history = { conversationId: chat.id, messages: [], tasks: [task], approvals: [approval] };
  const data = { ...emptyBootstrap, ...history, orbits: [sprite], conversations: [chat] } as Bootstrap;
  const resolutions: { command: string; args: Record<string, unknown> }[] = [];
  const unexpected: string[] = [];
  let serial = 0;
  Object.assign(window, { isTauri: true, __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} }, __TAURI_INTERNALS__: {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback() { return ++serial; }, unregisterCallback() {},
    async invoke(command: string, args: Record<string, unknown> = {}) {
      if (command === "plugin:event|listen") return args.handler;
      if (command === "get_messages" || command === "relay_remote_threads") return [];
      // An older host may still advertise remote control. Never open a stream for it.
      if (command === "relay_remote_history") return { ...history, browserEnabled: true };
      if (command === "resolve_approval" || command === "relay_remote_approval") resolutions.push({ command, args });
      if (command === "open_viewer" || command.includes("browser") || command.startsWith("tunnel_")) unexpected.push(command);
      return null;
    },
  } });

  const { Chat } = await import("../../src/components/Chat");
  const { RemoteChat } = await import("../../src/components/RemoteChat");
  const root = createRoot(document.getElementById("root")!);
  for (const mode of ["local", "compact", "remote", "mobile"]) {
    const paired = mode === "remote" || mode === "mobile";
    const allow = mode === "local" || mode === "remote";
    flushSync(() => root.render(paired
      ? <RemoteChat key={mode} sprite={remote} hostSprites={[remote]} onBack={() => {}}
        mobile={mode === "mobile" ? { relayOnline: true, backToInbox: true, enterToSend: true, onThread() {} } : undefined} />
      : <Chat key={mode} conversation={chat} data={data} compact={mode === "compact"} onOpenThread={() => {}} onExpand={() => {}} />));
    await until(() => document.querySelector(".approval-card"), "Missing approval in " + mode);
    const card = document.querySelector<HTMLElement>(".approval-card")!;
    expect(card.textContent.includes(approval.arguments.reason) && card.textContent.includes(paired ? remote.hostName : "this computer"),
      "Missing reason or Chrome location in " + mode);
    const buttons = [...card.querySelectorAll("button")];
    expect(buttons.map(item => item.textContent.trim()).join(",") === "Cancel,Continue", "Wrong actions in " + mode);
    expect(!document.querySelector(".browser-view-button, .browser-viewport"), "Browser controls remained in " + mode);
    flushSync(() => buttons[allow ? 1 : 0].click());
    await until(() => resolutions.length === 1, "Missing approval response in " + mode);
    const { command, args } = resolutions.pop()!;
    expect(args.allow === allow && (paired
      ? command === "relay_remote_approval" && args.approvalId === approval.id && args.hostId === remote.hostId && args.spriteId === sprite.id
      : command === "resolve_approval" && args.id === approval.id), "Incorrect approval route in " + mode);
  }
  root.unmount();
  expect(!unexpected.length && !resolutions.length, "Unexpected browser command or duplicate approval");
}

void check().then(() => { document.body.dataset.testResult = "passed"; },
  error => { document.body.dataset.testResult = error.stack ?? String(error); });
