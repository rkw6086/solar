import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import { emptyBootstrap, type Conversation, type Routine } from "../../src/types";
import "../../src/styles.css";

const at = "2026-12-10T11:00:00.000Z";
const routine: Routine = { id: "same-routine", title: "Review digest", spriteId: "shared", prompt: "Summarize **new findings**.",
  trigger: "cron", cron: "0 9 * * 1-5", intervalMinutes: 60, enabled: true, lastRunAt: at };
const work = { hostId: "work/host", spriteId: "shared", name: "Atlas", role: "Researcher", color: "#6688bb", online: true, relayName: "Work Relay" };
const home = { ...work, hostId: "home/host", relayName: "Home Relay" };
const local = { ...routine, spriteId: "local", title: "Local routine" };
const run: Conversation = { id: "latest-run", title: "Latest run", spriteIds: [routine.spriteId], leadSpriteId: routine.spriteId,
  routineId: routine.id, routineRun: true, createdAt: at };
const earlier = { ...run, id: "older-run", title: "Earlier run", createdAt: "2026-12-09T11:00:00.000Z" };
const localRuns = [
  { ...run, spriteIds: ["local"], leadSpriteId: "local", id: "queued-local", title: "Queued run" },
  { ...earlier, spriteIds: ["local"], leadSpriteId: "local", id: "active-local", title: "Working run" },
];

async function until<T>(value: () => T | undefined | null | false, message: string) {
  for (let index = 0; index < 100; index++) {
    const found = value();
    if (found) return found;
    await new Promise(resolve => setTimeout(resolve, 15));
  }
  throw new Error(message);
}
function expect(condition: unknown, message: string) { if (!condition) throw new Error(message); }
const click = (button: HTMLElement) => flushSync(() => button.click());
const buttons = (node: ParentNode = document) => [...node.querySelectorAll<HTMLButtonElement>("button")];
const button = (name: string) => buttons().find(el => (el.getAttribute("aria-label") ?? el.textContent.trim()) === name);

async function verify() {
  const requests: { command: string; args: Record<string, unknown> }[] = [];
  let nextEvent = 0;
  let failPage = true;
  Object.assign(window, { isTauri: true, __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} }, __TAURI_INTERNALS__: {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback() { return ++nextEvent; }, unregisterCallback() {},
    async invoke(command: string, args: Record<string, unknown> = {}) {
      requests.push({ command, args });
      switch (command) {
        case "plugin:event|listen": return args.handler;
        case "plugin:app|version": return "1.0.9";
        case "get_bootstrap": return { ...emptyBootstrap, routines: [local], conversations: localRuns,
          tasks: localRuns.map((thread, index) => ({ conversationId: thread.id, status: index ? "running" : "queued", spriteId: "local" })), settings: {
          onboardingComplete: true, reducedMotion: true, soundEffects: false, desktopEnabled: false,
        } };
        case "get_remote_attention": return [];
        case "relay_remote_sprites": return [work, home];
        case "relay_remote_resources":
          expect(args.kind === "routines" && args.spriteId === routine.spriteId, "The routine list lost the resource kind or Sprite scope");
          return { items: [{ ...routine, title: args.hostId === work.hostId ? routine.title : "Home digest" }] };
        case "relay_remote_threads":
          if (args.routineId === undefined) return { conversations: [run, earlier] };
          expect(args.hostId === work.hostId && args.spriteId === work.spriteId && args.routineId === routine.id,
            "The remote history request targeted the wrong Relay, Sprite, or routine");
          if (args.before === "earlier") {
            if (failPage) { failPage = false; throw new Error("History temporarily unavailable"); }
            return { conversations: [run, earlier], activeConversations: [earlier] };
          }
          return { conversations: [run,
            { ...run, id: "wrong-routine", routineId: "another", title: "Unrelated routine run" },
            { ...run, id: "wrong-sprite", spriteIds: ["private"], title: "Unrelated Sprite run" },
          ], nextCursor: "earlier", activeConversations: [earlier] };
        case "relay_remote_history": return { conversationId: args.conversationId, messages: [], tasks: [], approvals: [] };
        case "get_update_state": return { status: "idle", channel: "development", currentVersion: "1.0.9", restartRequired: false };
        default: return null;
      }
    },
  } });
  const { App } = await import("../../src/App");
  const root = createRoot(document.querySelector("#root")!);
  flushSync(() => root.render(<App />));
  click(await until(() => button("Routines"), "Routines navigation did not load"));
  const cards = () => [...document.querySelectorAll<HTMLElement>(".routine-card")];
  await until(() => cards().length === 3, "Same-ID routines collided across Relays or with a local routine");
  const workCard = cards().find(card => card.textContent.includes("Work Relay"))!;
  expect(workCard.querySelector(".remote-sprite-badge")?.textContent === "Remote" && workCard.textContent.includes("Atlas · Work Relay")
    && workCard.textContent.includes("Scheduled · Enabled") && buttons(workCard).length === 1,
  "The shared routine did not display its source and status or had local editing controls");
  const localCard = cards().find(card => card.textContent.includes(local.title!))!;
  expect(localCard.querySelector('[role="switch"]') && !localCard.querySelector(".remote-sprite-badge"), "Local controls were replaced by the remote card");
  click(button("Run history for Local routine")!);
  const localDialog = await until(() => document.querySelector<HTMLElement>('[role="dialog"]'), "Local run history did not open");
  const localRows = [...localDialog.querySelectorAll(".thread-choice")];
  expect(localRows[0]?.textContent.includes("Working run") && localRows[0].querySelector(".thread-working-icon")
    && localRows[1]?.textContent.includes("Queued run") && !localRows[1].querySelector(".thread-working-icon"),
  "Local history did not place a working thread above a newer queued thread");
  click(button("Close dialog")!);
  click(workCard.querySelector("summary")!);
  expect(workCard.querySelector(".routine-markdown strong")?.textContent === "new findings" && workCard.querySelector("code")?.textContent === routine.cron,
    "The shared routine did not display Markdown instructions and its schedule");
  click(buttons(workCard)[0]);
  const dialog = await until(() => document.querySelector<HTMLElement>('[role="dialog"]'), "Remote run history did not open");
  await until(() => dialog.textContent.includes("Latest run"), "The routine's run did not load");
  expect(!dialog.textContent.includes("Unrelated") && dialog.textContent.includes("Remote · Atlas · Work Relay"), "History mixed in an unrelated run or lost its source");
  const workingRow = dialog.querySelector(".thread-choice");
  expect(workingRow?.textContent.includes("Earlier run") && workingRow.querySelector(".thread-working-icon"),
    "An older working routine did not appear first with a spinner");
  click(await until(() => button("More threads"), "Older history did not offer paging"));
  click(await until(() => button("Retry"), "Failed history page did not offer retry"));
  await until(() => requests.filter(({ command, args }) => command === "relay_remote_threads" && args.before === "earlier").length === 2
    && !dialog.querySelector(".thread-load-status"), "Retry did not load the earlier run");
  expect(buttons(dialog).filter(el => el.textContent.includes("Latest run")).length === 1, "Paging duplicated the latest run");
  expect(buttons(dialog).filter(el => el.textContent.includes("Earlier run")).length === 1, "Paging duplicated a working run");
  click(buttons(dialog).find(el => el.textContent.includes("Earlier run"))!);
  await until(() => requests.some(({ command, args }) => command === "relay_remote_history" && args.hostId === work.hostId
    && args.spriteId === work.spriteId && args.conversationId === earlier.id), "The selected run did not open in the correct remote chat");
  expect(!document.querySelector('[role="dialog"]') && document.querySelector(".remote-chat"), "Opening the run left the history modal open");
  root.unmount();
}

void verify().then(() => { document.body.dataset.testResult = "passed"; }, reason => { document.body.dataset.testResult = String(reason); });
