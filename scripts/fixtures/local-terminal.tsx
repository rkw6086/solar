import { StrictMode } from "react";
import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import { emptyBootstrap, type Bootstrap, type Conversation } from "../../src/types";
import "../../src/styles.css";

function expect(value: unknown, reason: string) { if (!value) throw new Error(reason); }
async function until(check: () => unknown, reason: string) {
  for (let i = 0; i < 180; i++) {
    if (check()) return;
    await new Promise(resolve => setTimeout(resolve, 15));
  }
  throw new Error(reason);
}
const button = (label: string) => [...document.querySelectorAll("button")]
  .find(node => (node.getAttribute("aria-label") ?? node.textContent.trim()) === label);
function click(label: string) {
  const target = button(label);
  if (!target) throw new Error("Missing button " + label);
  flushSync(() => target.click());
}

async function check() {
  const sprite = { id: "halo", name: "Halo", role: "Researcher", color: "#e3b473" };
  const main: Conversation = { id: "direct", title: "Halo", leadSpriteId: sprite.id, spriteIds: [sprite.id], createdAt: "2026-12-10" };
  const currentWindow = { label: "main" };
  const opens: string[] = [], closes: string[] = [], polls: string[] = [];
  const widths: number[] = [];
  const unexpected: string[] = [];
  const callbacks = new Map<number, (event: unknown) => void>();
  const closeEvents = new Set<number>();
  const requests: { kind: string; spriteId: string; hostId?: string; directory: string }[] = [];
  let destroyed = 0, rejectFirst = true;
  let finishClose: (() => void) | undefined;
  let finishOpen: (() => void) | undefined;
  let serial = 0;
  Object.assign(window, { isTauri: true, __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} }, __TAURI_INTERNALS__: {
    metadata: { currentWindow, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback(callback: (event: unknown) => void) { callbacks.set(++serial, callback); return serial; },
    unregisterCallback() {},
    async invoke(command: string, args: Record<string, unknown> = {}) {
      if (command === "plugin:event|listen") {
        if (args.event === "tauri://close-requested") closeEvents.add(args.handler as number);
        return args.handler;
      }
      if (command === "plugin:event|unlisten") closeEvents.delete(args.eventId as number);
      if (command === "plugin:window|destroy") { destroyed++; return; }
      if (command === "open_viewer") {
        if (rejectFirst) { rejectFirst = false; throw new Error("PRIVATE LAUNCH ERROR"); }
        requests.push(args.options as typeof requests[number]);
        return;
      }
      if (command === "viewer_options") return requests.at(-1);
      if (command === "get_messages") return [];
      if (command !== "local_terminal" && command !== "relay_remote_terminal") {
        if (command.startsWith("relay_") || command === "send_message") unexpected.push(command);
        return null;
      }
      const action = args.action as { kind: string; directory: string; sessionId: string; input: string; cols: number };
      const remote = requests.at(-1)?.hostId;
      if (args.spriteId !== sprite.id || args.hostId !== remote || action.input || currentWindow.label === "main"
        || command !== (remote ? "relay_remote_terminal" : "local_terminal")) unexpected.push("wrong terminal target or unsolicited input");
      if (action.kind === "open") {
        opens.push(action.directory);
        if (remote) await new Promise<void>(resolve => { finishOpen = resolve; });
      }
      if (action.kind === "exchange") { polls.push(action.sessionId); widths.push(action.cols); }
      if (action.kind === "close") {
        closes.push(action.sessionId);
        await new Promise<void>(resolve => { finishClose = resolve; });
      }
      return { sessionId: "shell-" + opens.length, cursor: 0, output: "", exited: false, truncated: false };
    },
  } });
  const { Chat } = await import("../../src/components/Chat");
  const { ViewerWindow } = await import("../../src/components/ViewerWindow");
  const { TerminalButton } = await import("../../src/components/TerminalButton");
  const root = createRoot(document.getElementById("root")!);
  function show(userAgent: string, conversation = main, compact = false) {
    Object.defineProperty(navigator, "userAgent", { value: userAgent, configurable: true });
    const data = { ...emptyBootstrap, orbits: [sprite], conversations: [conversation] } as Bootstrap;
    flushSync(() => root.render(<StrictMode>
      <Chat conversation={conversation} data={data} compact={compact} onOpenThread={() => {}} />
    </StrictMode>));
  }
  for (const agent of ["Windows NT 10.0", "Linux Android", "Macintosh Mobile"]) {
    show(agent);
    expect(!button("Terminal"), "Unsupported platform exposed a terminal");
  }
  show("Linux", { ...main, spriteIds: ["halo", "nova"] });
  expect(!button("Terminal"), "Team chat exposed a local terminal");
  show("Linux", { ...main, routineRun: true });
  expect(!button("Terminal"), "A routine exposed a local terminal");
  show("Linux", { ...main, parentConversationId: "parent" });
  expect(!button("Terminal"), "A delegated task exposed a local terminal");
  show("Linux", main, true);
  expect(!button("Terminal"), "Compact chat exposed a local terminal");
  currentWindow.label = "sprite-widget";
  show("Macintosh");
  expect(!button("Terminal"), "A secondary window exposed a local terminal");
  currentWindow.label = "main";
  for (const [index, directory] of ["workspace", "home", "workspace"].entries()) {
    const hostId = index === 2 ? "work-mac" : undefined;
    if (hostId) flushSync(() => root.render(<TerminalButton name="Halo" spriteId="halo" hostId={hostId} hostName="Office" />));
    else show(index ? "Macintosh" : "Linux");
    click("Terminal");
    await until(() => button("Open terminal"), "Missing starting directory chooser");
    expect(button("Sprite workspace") && button("My home"), "Missing directory choices");
    if (directory === "home") click("My home");
    if (rejectFirst) {
      click("Open terminal");
      await until(() => document.querySelector(".terminal-setup [role=alert]"), "Launch failure had no retry");
      expect(!document.body.textContent?.includes("PRIVATE LAUNCH ERROR"), "Launch failure leaked private details");
    }
    expect(opens.length === index, "A shell opened before the user clicked Open terminal");
    click("Open terminal");
    await until(() => requests.length > index && !button("Open terminal"), "Missing viewer request");
    const options = requests[index];
    expect(!document.querySelector(".terminal-panel") && opens.length === index && options.kind === "terminal"
      && options.spriteId === sprite.id && options.directory === directory && options.hostId === hostId, "Wrong window or target");
    currentWindow.label = "viewer-terminal-" + index;
    flushSync(() => root.render(<StrictMode><ViewerWindow /></StrictMode>));
    const session = "shell-" + (index + 1);
    await until(() => hostId ? finishOpen : polls.includes(session), "The terminal did not connect");
    expect(opens.length === index + 1 && opens[index] === directory, "Unexpected starting directory or duplicate session");
    const panel = document.querySelector<HTMLElement>(".terminal-window [role=main]");
    expect(panel?.offsetWidth === innerWidth && panel.offsetHeight === innerHeight, "Terminal did not fill its window");
    if (!index) {
      const initial = widths.at(-1)!;
      panel!.parentElement!.style.width = "60vw";
      await until(() => widths.at(-1)! < initial, "Window resizing did not resize the host terminal");
    }
    const osClose = () => {
      expect(closeEvents.size === 1, "Missing or duplicate close listener");
      for (const id of closeEvents) callbacks.get(id)!({ event: "tauri://close-requested", id });
    };
    if (!index) click("Close terminal");
    else osClose();
    if (hostId) {
      await until(() => button("Close terminal")?.disabled, "Closing did not wait for a pending open");
      expect(destroyed === index && closes.length === index, "Destroyed before the open reply");
      finishOpen!();
    }
    await until(() => closes.includes(session), "Closing the terminal left the shell open");
    osClose();
    expect(destroyed === index && closes.length === index + 1, "Window closed before cleanup or sent duplicate closes");
    finishClose!();
    await until(() => destroyed === index + 1, "Terminal window stayed open after cleanup");
    flushSync(() => root.render(null));
    currentWindow.label = "main";
  }
  root.unmount();
  expect(closes.length === 3 && !unexpected.length, "Terminal activity reached the wrong target or closed more than once");
}

void check().then(
  () => { document.body.dataset.testResult = "passed"; },
  error => { document.body.dataset.testResult = error.stack ?? String(error); },
);
