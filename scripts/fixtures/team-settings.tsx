import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { emptyBootstrap, type Conversation, type Orbit } from "../../src/types";
import "../../src/styles.css";

function expect(value: unknown, message: string) { if (!value) throw new Error(message); }
async function until<T>(read: () => T | null | undefined | false, message: string) {
  for (let attempt = 0; attempt < 180; attempt++) {
    const value = read();
    if (value) return value;
    await new Promise(resolve => setTimeout(resolve, 20));
  }
  throw new Error(message);
}
const button = (label: string) => [...document.querySelectorAll<HTMLButtonElement>("button")]
  .find(element => (element.getAttribute("aria-label") ?? element.textContent.trim()) === label);
function click(element?: HTMLElement) {
  if (!element) throw new Error("Missing team control");
  flushSync(() => element.click());
}
function setField(element: HTMLInputElement | HTMLTextAreaElement, value: string) {
  const prototype = element instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
  Object.getOwnPropertyDescriptor(prototype, "value")!.set!.call(element, value);
  flushSync(() => element.dispatchEvent(new Event("input", { bubbles: true })));
}

async function check() {
  const sprite = (id: string, name: string): Orbit => ({ id, name, role: "Research", color: "#7da9ce", model: "model", providerId: "test",
    personality: "", instructions: "", enabled: true, autonomy: "ask", toolGrants: [], projectIds: [] });
  const orbits = [sprite("nova", "Nova"), sprite("halo", "Halo")];
  const relays = [
    { id: "https://work.example.test", url: "https://work.example.test", name: "Work Relay", paired: true, state: "connected" },
    { id: "https://home.example.test", url: "https://home.example.test", name: "Home Relay", paired: true, state: "connected" },
  ];
  const shared = new Set<string>();
  const changes: Record<string, unknown>[] = [];
  let conversation: Conversation | undefined;
  let serial = 0;
  Object.assign(window, { isTauri: true, __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} }, __TAURI_INTERNALS__: {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback: () => ++serial, unregisterCallback() {},
    async invoke(command: string, args: Record<string, unknown> = {}) {
      switch (command) {
        case "plugin:event|listen": return args.handler;
        case "get_bootstrap": return { ...emptyBootstrap, orbits, conversations: conversation ? [conversation] : [],
          settings: { ...emptyBootstrap.settings, onboardingComplete: true, desktopEnabled: false, reducedMotion: true } };
        case "get_update_state": return { status: "idle", channel: "development", currentVersion: "1.0.9" };
        case "relay_remote_sprites": case "get_remote_attention": case "get_messages": case "get_thread_tasks": return [];
        case "relay_connections": return relays;
        case "create_team": case "update_team":
          conversation = { ...conversation, ...args, id: "team-one", createdAt: "2026-12-11T12:00:00Z" } as unknown as Conversation;
          return conversation;
        case "relay_team_sharing": {
          const id = String(args.relayId);
          return { shared: shared.has(id), unsharedSpriteIds: id === relays[0].id && !shared.has(id) ? ["halo"] : [] };
        }
        case "relay_set_team_sharing": {
          changes.push(args);
          const id = String(args.relayId);
          if (args.shared) shared.add(id); else shared.delete(id);
          return { shared: shared.has(id), unsharedSpriteIds: [] };
        }
        default: return null;
      }
    },
  } });
  const { App } = await import("../../src/App");
  const root = createRoot(document.getElementById("root")!);
  flushSync(() => root.render(<App />));
  click(await until(() => button("New team"), "New team was absent from the sidebar"));
  await until(() => button("Create team"), "Team creation did not open");
  const name = document.querySelector<HTMLInputElement>(".modal input[type=text], .modal .field input")!;
  const objective = document.querySelector<HTMLTextAreaElement>(".modal textarea")!;
  setField(name, "Launch planning");
  expect(button("Create team")?.disabled, "The form accepted a team without an objective");
  setField(objective, "Plan the release.");
  click(button("Create team"));
  click(await until(() => button("Team settings"), "The new team chat did not open"));
  expect(conversation?.title === "Launch planning" && conversation.objective === "Plan the release.", "The team fields were not saved");
  setField(document.querySelector<HTMLTextAreaElement>(".modal textarea")!, "Verify the release.");
  click(button("Save team"));
  await until(() => document.querySelector(".team-objective summary")?.textContent?.includes("Verify the release."), "The updated objective was missing from the team chat");
  click(button("Team Relay sharing"));
  click(await until(() => button("Share with Work Relay"), "Relay sharing did not show the available Relays"));
  await until(() => document.querySelector(".team-share-permissions")?.textContent === "Halo", "Consent did not identify the private Sprite");
  expect(changes.length === 0, "The team or Sprite was shared before consent");
  click(button("Go back"));
  expect(changes.length === 0, "Going back shared the team");
  click(button("Share with Work Relay"));
  click(await until(() => button("Share Sprites and team"), "Share confirmation did not reopen"));
  await until(() => button("Stop sharing with Work Relay"), "The selected Relay did not show the team as shared");
  const [change] = changes;
  expect(change.conversationId === "team-one" && change.relayId === relays[0].id && change.shared === true
    && JSON.stringify(change.approveSpriteIds) === '["halo"]', "Approval was not limited to Halo and Work Relay");
  expect(button("Share with Home Relay"), "Sharing with Work Relay changed Home Relay");
  click(button("Stop sharing with Work Relay"));
  await until(() => button("Share with Work Relay"), "The UI could not unshare the team");
  expect(changes[1]?.shared === false && JSON.stringify(changes[1].approveSpriteIds) === "[]", "Unsharing requested Sprite permission changes");
  root.unmount();
}
void check().then(() => { document.body.dataset.testResult = "passed"; }, error => { document.body.dataset.testResult = error.stack ?? String(error); });
