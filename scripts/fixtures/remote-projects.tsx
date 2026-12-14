import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import { emptyBootstrap, type RemoteProject } from "../../src/types";

const atlas = { hostId: "work-host", spriteId: "atlas", name: "Atlas", role: "Developer", color: "#6688bb", online: true, relayName: "Work Relay" };
const nova = { ...atlas, spriteId: "nova", name: "Nova" };
const home = { ...atlas, hostId: "home-host", relayName: "Home Relay" };
const projectId = "guide";

function expect(check: unknown, message: string) { if (!check) throw new Error(message); }
async function until<T>(read: () => T | undefined | null | false, message: string) {
  for (let n = 0; n < 140; n++) {
    const value = read();
    if (value) return value;
    await new Promise(resolve => setTimeout(resolve, 15));
  }
  throw new Error(message);
}
const buttons = (container: ParentNode = document) => [...container.querySelectorAll<HTMLButtonElement>("button")];
const button = (label: string, container?: ParentNode) => buttons(container)
  .find(item => (item.getAttribute("aria-label") ?? item.textContent.trim()) === label);
const click = (item: HTMLElement) => flushSync(() => item.click());

async function verify() {
  const requests: { command: string; args: Record<string, unknown> }[] = [];
  const handlers = new Map<number, (event: object) => void>();
  const subscriptions = new Map<number, string>();
  let next = 0;
  let atlasShared = true;
  let holdChange = false;
  let novaHasCheckout = false;
  let completeChange: (() => void) | undefined;
  Object.assign(window, { isTauri: true, __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} }, __TAURI_INTERNALS__: {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback(handle: (event: object) => void) { handlers.set(++next, handle); return next; },
    unregisterCallback(id: number) { handlers.delete(id); },
    async invoke(command: string, args: Record<string, unknown> = {}) {
      requests.push({ command, args });
      switch (command) {
        case "plugin:event|listen": subscriptions.set(Number(args.handler), String(args.event)); return args.handler;
        case "plugin:event|unlisten": subscriptions.delete(Number(args.eventId)); return;
        case "plugin:app|version": return "1.0.9";
        case "get_bootstrap": return { ...emptyBootstrap, settings: { onboardingComplete: true, reducedMotion: true, soundEffects: false, desktopEnabled: false },
          projects: [{ id: projectId, name: "Local guide", directory: "/fixtures/local", description: "" }] };
        case "get_remote_attention": return [];
        case "relay_remote_sprites": return atlasShared ? [atlas, nova, home] : [nova, home];
        case "get_project_diff_overview": return { rows: [], partial: false };
        case "relay_remote_resources": {
          expect(args.kind === "projects", "Unexpected resource kind in the project view");
          const project: RemoteProject = { id: projectId, name: "Shared guide", spriteId: String(args.spriteId), source: "git",
            diff: { additions: 4, deletions: 2, fileCount: 1, truncated: false, revision: "first" } };
          return { items: [project, { ...project, id: "ungranted", name: "Unexpected project", spriteId: "private" }] };
        }
        case "relay_remote_project_diff": {
          if (args.spriteId === nova.spriteId) return { isGit: true,
            checkouts: novaHasCheckout ? [{ spriteId: nova.spriteId, files: [], truncated: false }] : [] };
          if (holdChange) await new Promise<void>(resolve => { completeChange = resolve; });
          return { isGit: true, checkouts: [
            { spriteId: args.spriteId, files: [{ path: `${args.hostId}.txt`, patch: "@@ -1 +1 @@\n-before\n+after", truncated: false }], truncated: false },
            { spriteId: "private", files: [{ path: "unexpected.txt", patch: "", truncated: false }], truncated: false },
            { spriteId: null, files: [{ path: "unattributed.txt", patch: "", truncated: false }], truncated: false },
          ] };
        }
        case "relay_remote_history": return { conversationId: "remote-main", messages: [], tasks: [], approvals: [] };
        case "get_update_state": return { status: "idle", channel: "development", currentVersion: "1.0.9", restartRequired: false };
        default: return null;
      }
    },
  } });
  const { App } = await import("../../src/App");
  const root = createRoot(document.querySelector("#root")!);
  flushSync(() => root.render(<App />));
  click(await until(() => button("Projects"), "Projects navigation did not load"));
  const cards = () => [...document.querySelectorAll<HTMLElement>(".remote-project-card")];
  await until(() => cards().length === 3, "Projects with the same ID collided between Sprites or Relays");
  const work = cards().find(card => card.textContent.includes("Atlas · Work Relay"))!;
  expect(work.querySelector(".remote-sprite-badge")?.textContent === "Remote" && work.textContent.includes("Git repository")
    && buttons(work).length === 1, "The project lost its source label or exposed local editing controls");
  expect(button("Edit Local guide") && !document.body.textContent.includes("Unexpected project"), "Local editing disappeared or an ungranted project appeared");
  expect(!requests.some(request => request.command === "relay_remote_project_diff"), "A remote patch was read before review opened");

  click(button("Review changes in Shared guide", work)!);
  const review = await until(() => document.querySelector<HTMLElement>('[aria-label="Remote changes by Sprite"]'), "The Diffs tab did not open");
  await until(() => review.querySelector(".tool-file-diff summary")?.textContent.includes("work-host.txt"), "The selected project diff did not load");
  expect(review.querySelectorAll(".project-diff-group").length === 1 && !review.textContent.includes("unexpected.txt")
    && !review.textContent.includes("unattributed.txt")
    && review.textContent.includes("+4−2"), "The review lost the selected Sprite, attribution, or diff counts");
  expect(requests.some(({ command, args }) => command === "relay_remote_project_diff" && args.hostId === atlas.hostId
    && args.spriteId === atlas.spriteId && args.projectId === projectId), "The diff request lost its Relay, Sprite or project scope");
  click(review.querySelector(".tool-file-diff summary")!);
  await until(() => review.querySelector("pre")?.textContent.includes("+after"), "The patch could not be expanded");

  holdChange = true;
  click(button("Refresh remote changes", review)!);
  await until(() => completeChange, "Refresh did not request a new remote diff");
  atlasShared = false;
  for (const [id, event] of subscriptions) if (event === "solar://relay-remote-updated") handlers.get(id)?.({ id, event, payload: { hostId: atlas.hostId } });
  await until(() => review.textContent.includes("No shared projects to review"), "The revoked Sprite stayed visible");
  completeChange!();
  await Promise.resolve();
  expect(!review.querySelector(".tool-file-diff"), "The late patch restored a revoked Sprite’s files");

  click(await until(() => button("Chat with remote Sprite Atlas on Home Relay"), "The other Relay’s chat disappeared"));
  click(await until(() => button("Review remote project changes"), "The remote chat had no diff shortcut"));
  const group = await until(() => document.querySelector('[aria-label="Atlas’s remote project changes"]'), "Chat did not open the Sprite’s diff group");
  expect(group.textContent.includes("Home Relay") && !document.querySelector('[aria-label="Nova’s remote project changes"]'),
    "Chat shortcut opened the wrong Sprite or Relay");
  click(button("Show all Sprites")!);
  const novaGroup = await until(() => document.querySelector('[aria-label="Nova’s remote project changes"]'), "The other Sprite’s project did not appear");
  click(buttons(novaGroup)[0]);
  await until(() => novaGroup.textContent.includes("This Sprite has no checkout to review yet."), "A project without a checkout did not show its state");
  novaHasCheckout = true;
  click(button("Refresh remote changes", novaGroup)!);
  await until(() => novaGroup.textContent.includes("No uncommitted changes for this Sprite."), "A clean checkout did not show its state");
  root.unmount();
}

void verify().then(() => { document.body.dataset.testResult = "passed"; }, reason => { document.body.dataset.testResult = String(reason); });
