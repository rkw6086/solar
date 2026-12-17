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
  const unexpected: string[] = [];
  let serial = 0;
  Object.assign(window, { isTauri: true, __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} }, __TAURI_INTERNALS__: {
    metadata: { currentWindow, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback() { return ++serial; }, unregisterCallback() {},
    async invoke(command: string, args: Record<string, unknown> = {}) {
      if (command === "plugin:event|listen") return args.handler;
      if (command === "get_messages") return [];
      if (command.startsWith("relay_") || command === "send_message") unexpected.push(command);
      if (command !== "local_terminal") return null;
      const action = args.action as { kind: string; directory: string; sessionId: string; input: string };
      if (args.spriteId !== sprite.id || "hostId" in args || action.input) unexpected.push("wrong terminal target or unsolicited input");
      if (action.kind === "open") opens.push(action.directory);
      if (action.kind === "exchange") polls.push(action.sessionId);
      if (action.kind === "close") closes.push(action.sessionId);
      return { sessionId: "local-" + opens.length, cursor: 0, output: "", exited: false, truncated: false };
    },
  } });
  const { Chat } = await import("../../src/components/Chat");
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
  for (const [index, directory] of ["workspace", "home"].entries()) {
    show(index ? "Macintosh" : "Linux");
    click("Terminal");
    await until(() => button("Open terminal"), "Missing starting directory chooser");
    expect(button("Sprite workspace") && button("My home"), "Missing directory choices");
    if (index) click("My home");
    expect(opens.length === index, "A shell opened before the user clicked Open terminal");
    click("Open terminal");
    const session = "local-" + (index + 1);
    await until(() => polls.includes(session), "The local terminal did not connect");
    expect(opens.length === index + 1 && opens[index] === directory, "Unexpected starting directory or duplicate session");
    click("Close terminal");
    await until(() => closes.includes(session), "Closing the terminal left the shell open");
  }
  root.unmount();
  expect(closes.length === 2 && !unexpected.length, "Terminal activity reached chat or the Relay, or closed more than once");
}

void check().then(
  () => { document.body.dataset.testResult = "passed"; },
  error => { document.body.dataset.testResult = error.stack ?? String(error); },
);
