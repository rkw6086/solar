import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { emptyBootstrap } from "../../src/types";

async function until<T>(read: () => T | null | undefined | false, why: string) {
  for (let n = 0; n < 240; n++) {
    const value = read(); if (value) return value;
    await new Promise(resolve => setTimeout(resolve, 20));
  }
  throw new Error(why);
}
const buttons = () => [...document.querySelectorAll<HTMLButtonElement>("button")];
const label = (name: string) => buttons().find(el => (el.getAttribute("aria-label") ?? el.textContent.trim()) === name);
const click = (button: HTMLButtonElement) => flushSync(() => button.click());

async function checkRoute() {
  const at = "2026-12-07T10:00:00Z";
  const sprite = { id: "halo", name: "Halo", role: "Developer", color: "#b28f77", personality: "Kind",
    enabled: true, toolGrants: [], projectIds: [], providerId: "model", model: "fixture", instructions: "", tasks: "", autonomy: "ask" };
  const thread = { id: "main", spriteIds: [sprite.id], leadSpriteId: sprite.id, createdAt: at, mainThread: true, title: "Halo" };
  const data = { ...emptyBootstrap, orbits: [sprite], projects: [{ id: "workshop", name: "Workshop", directory: "/fixtures/workshop", description: "" }],
    conversations: [thread], providers: [{id:"model",name:"Fixture",kind:"openai",models:["fixture"],connected:true}],
    settings: { onboardingComplete: true, reducedMotion: true, soundEffects: false, desktopEnabled: false } };
  let next = 0, additions = 4;
  const handlers = new Map<number,(event: unknown) => void>(), subscriptions = new Map<number,string>();
  const details: Record<string,unknown>[] = [];
  Object.assign(window, { isTauri: true, __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} }, __TAURI_INTERNALS__: {
    metadata: { currentWindow: { label:"main" }, currentWebview: { label:"main",windowLabel:"main" } },
    transformCallback(cb: (event: unknown) => void) { handlers.set(++next, cb); return next; },
    unregisterCallback(id: number) { handlers.delete(id); },
    async invoke(command: string, args: Record<string,unknown> = {}) {
      if (command === "plugin:event|listen") { subscriptions.set(Number(args.handler), String(args.event)); return args.handler; }
      if (command === "plugin:event|unlisten") { subscriptions.delete(Number(args.eventId)); return; }
      if (command === "get_bootstrap") return structuredClone(data);
      if (command === "get_messages" || command === "relay_remote_sprites" || command === "get_remote_attention") return [];
      if (command === "get_update_state") return { status: "idle", channel: "development", currentVersion: "1.0.9", restartRequired: false };
      if (command === "plugin:app|version") return "1.0.9";
      if (command === "get_project_diff_overview") {
        const rows = [{ spriteId: sprite.id, projectId: "workshop", additions, deletions: 2, fileCount: 1, truncated: false, revision: String(additions) },
          { spriteId: null, projectId: "workshop", additions: 3, deletions: 1, fileCount: 1, truncated: false, revision: "shared" }];
        return { partial: false, rows: rows.filter(row => !args.spriteId || row.spriteId === args.spriteId) };
      }
      if (command === "get_project_diff") { details.push(args); return { isGit:true,checkouts:[{spriteId:args.spriteId ?? null,truncated:false,
        files:[{path: `${args.spriteId ?? "unattributed"}.txt`, patch:"@@ -1 +1 @@\n-before\n+after",truncated:false}]}] }; }
      return null;
    },
  } });
  const { App } = await import("../../src/App");
  const root = createRoot(document.querySelector("#root")!);
  flushSync(() => root.render(<App />));
  click(await until(() => label("Chat with Halo"), "DM did not load"));
  await until(() => document.querySelector(".chat-diff-button")?.textContent === "+4−2", "DM tracker did not display the Sprite's counts");
  additions = 7;
  for (const [id, event] of subscriptions) if (event === "solar://project-diffs") handlers.get(id)?.({ event, id, payload: null });
  const live = await until(() => buttons().find(button => button.matches(".chat-diff-button") && button.textContent === "+7−2"), "DM tracker did not update");
  click(live);
  await until(() => document.querySelector(".project-diffs .tool-file-diff summary")?.textContent?.includes("halo.txt"), "Click did not open Halo's project files");
  if (document.querySelectorAll(".project-diff-group").length !== 1 || !label("Show all Sprites") || details.at(-1)?.spriteId !== "halo") throw new Error("The chat route opened an unfiltered project view");
  click(label("Show all Sprites")!);
  const unattributed = await until(() => [...document.querySelectorAll(".project-diff-group")].find(group => group.querySelector("h3")?.textContent === "Unattributed changes"), "Clearing the filter did not show unattributed files");
  click(unattributed.querySelector("button")!);
  await until(() => document.querySelector(".tool-file-diff summary")?.textContent?.includes("unattributed.txt"), "Unattributed review did not open its own files");
  if (details.at(-1)?.unattributed !== true) throw new Error("Unattributed route loaded unrestricted project files");
  click(buttons().find(el => el.textContent.trim() === "Projects" && el.hasAttribute("aria-pressed"))!);
  click(await until(() => label("Review changes in Workshop"), "Project-first review was lost"));
  await until(() => document.querySelector('[role="dialog"] h2')?.textContent === "Project changes · Workshop", "Original project review did not open");
  if (details.at(-1)?.projectId !== "workshop" || details.at(-1)?.spriteId || details.at(-1)?.unattributed) throw new Error("Project-first route retained a Sprite filter");
  root.unmount();
}
void checkRoute().then(() => { document.body.dataset.testResult = "passed"; }, reason => { document.body.dataset.testResult = String(reason); });
