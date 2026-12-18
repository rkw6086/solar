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
  const sharedSprites = new Set<string>();
  const spriteChanges: Record<string, unknown>[] = [];
  const browserChanges: Record<string, unknown>[] = [];
  const tunnelChanges: Record<string, unknown>[] = [];
  const terminalChanges: Record<string, unknown>[] = [];
  const deletions: string[] = [];
  let teamBusy = true;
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
        case "get_current_goal": return null;
        case "relay_remote_sprites": case "get_remote_attention": case "get_messages": case "get_thread_tasks": return [];
        case "relay_connections": return relays;
        case "relay_sprite_sharing": return sharedSprites.has(JSON.stringify([args.spriteId, args.relayId]));
        case "relay_browser_access": return { supported: true, enabled: browserChanges.at(-1)?.enabled ?? false };
        case "relay_set_browser_access": {
          browserChanges.push(args);
          return args.enabled;
        }
        case "tunnel_status": return { active: false };
        case "relay_tunnel_access": return { supported: true, enabled: false, allHosts: false, allowedHosts: [] };
        case "relay_set_tunnel_access": {
          tunnelChanges.push(args);
          return args.enabled;
        }
        case "relay_terminal_access": return { supported: true, enabled: terminalChanges.at(-1)?.enabled ?? false };
        case "relay_set_terminal_access": {
          terminalChanges.push(args);
          return args.enabled;
        }
        case "relay_set_sprite_sharing": {
          spriteChanges.push(args);
          const key = JSON.stringify([args.spriteId, args.relayId]);
          if (args.shared) sharedSprites.add(key); else sharedSprites.delete(key);
          return sharedSprites.has(key);
        }
        case "create_team": case "update_team":
          conversation = { ...conversation, ...args, id: "team-one", createdAt: "2026-12-11T12:00:00Z" } as unknown as Conversation;
          return conversation;
        case "delete_team_chat":
          if (teamBusy) throw new Error("Stop or finish the Team’s active work before deleting the chat.");
          deletions.push(String(args.conversationId));
          conversation = undefined;
          return;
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
  click(button("Close dialog"));
  click(button("Team settings"));
  click(button("Delete team chat"));
  expect(document.querySelector(".modal-header h2")?.textContent === "Delete team chat?" && deletions.length === 0,
    "The Team was deleted before confirmation");
  click(button("Cancel"));
  expect(button("Save team") && deletions.length === 0, "Cancel did not return to Team settings");
  click(button("Delete team chat"));
  click(button("Delete chat"));
  await until(() => document.querySelector('[role="alert"]')?.textContent?.includes("active work"), "An active Team deletion error was not shown");
  expect(button("Open team Launch planning"), "The Team disappeared after a failed deletion");
  teamBusy = false;
  click(button("Delete chat"));
  await until(() => !button("Open team Launch planning") && !document.querySelector(".modal"), "Deletion did not remove the Team and close settings");
  expect(deletions.join() === "team-one" && button("Chat with Nova") && button("Chat with Halo"), "Deleting the Team affected its Sprites");

  click(button("Your Sprites"));
  const novaActions = await until(() => document.querySelector<HTMLElement>('[aria-label="Actions for Nova"]'), "Nova’s card menu was missing");
  click(novaActions);
  click([...novaActions.parentElement!.querySelectorAll("button")].find(item => item.textContent?.trim() === "Relay sharing"));
  const workShare = await until(() => {
    const action = button("Share with Work Relay");
    return action && !action.disabled && action;
  }, "Nova’s Work Relay control was unavailable");
  click(workShare);
  const stopSharing = await until(() => button("Stop sharing with Work Relay"), "Sharing Nova did not update the Work Relay row");
  expect(button("Share with Home Relay")?.closest("li")?.querySelector('[role="status"]')?.textContent === "Private",
    "Sharing Nova changed Home Relay");
  expect(!button("Enable browser on Home Relay"), "Browser available on an unshared Relay");
  click(await until(() => button("Enable browser on Work Relay"), "Missing browser opt-in"));
  expect(!browserChanges.length && document.body.textContent?.includes("including signed-in pages"),
    "Browser enabled before consent");
  click(button("Cancel"));
  expect(!browserChanges.length && !button("Allow browser access"), "Cancel enabled browser access");
  click(button("Enable browser on Work Relay"));
  click(button("Allow browser access"));
  click(await until(() => button("Disable browser on Work Relay"), "Browser opt-in was not saved"));
  await until(() => button("Enable browser on Work Relay"), "Could not revoke browser access");
  expect(!terminalChanges.length && browserChanges.length === 2 && browserChanges.every((item, index) =>
    item.spriteId === "nova" && item.relayId === relays[0].id && item.enabled === (index === 0)),
    "Browser access changed another capability, Sprite or Relay");
  expect(!tunnelChanges.length && !button("Enable browser tunnel on Home Relay"), "A browser grant also enabled network access");
  click(await until(() => button("Enable browser tunnel on Work Relay"), "Missing separate tunnel opt-in"));
  const tunnel = () => document.querySelector<HTMLElement>('[aria-label="Browser tunnel for Work Relay"]')!;
  const hosts = () => tunnel().querySelector<HTMLTextAreaElement>("textarea")!;
  const scope = () => tunnel().querySelectorAll<HTMLInputElement>("input[type=radio]");
  expect(scope()[0].checked && button("Allow browser tunnel")?.disabled && tunnel().textContent?.includes("computer awake")
    && tunnel().textContent?.includes("trusted desktops"),
    "Tunnel did not default to explicit hosts or lacked a warning");
  setField(hosts(), "https://code.example/path");
  expect(button("Allow browser tunnel")?.disabled, "Tunnel allowed a full URL");
  setField(hosts(), "code.example:8443");
  expect(button("Allow browser tunnel")?.disabled, "Tunnel allowed explicit ports");
  setField(hosts(), "2001:db8::1");
  expect(!button("Allow browser tunnel")?.disabled, "Tunnel rejected unbracketed IPv6");
  setField(hosts(), Array.from({ length: 129 }, (_, index) => "host" + index).join("\n"));
  expect(button("Allow browser tunnel")?.disabled, "Tunnel accepted more than 128 hostnames");
  click(button("Cancel"));
  expect(!tunnelChanges.length, "Cancelling the tunnel setup granted access");
  click(button("Enable browser tunnel on Work Relay"));
  setField(hosts(), "code.example\n*.login.example, 10.0.0.15\ncode.example");
  click(button("Allow browser tunnel"));
  click(await until(() => button("Edit browser tunnel on Work Relay"), "Could not update the tunnel scope"));
  expect(!tunnelChanges[0]?.allHosts && JSON.stringify(tunnelChanges[0]?.allowedHosts) === '["code.example","*.login.example","10.0.0.15"]',
    "Allowed hosts were lost or widened");
  click(scope()[1]);
  expect(!hosts() && tunnel().textContent?.includes("including the intranet") && tunnelChanges.length === 1,
    "All hosts was applied before confirmation or lacked an intranet warning");
  click(button("Save tunnel access"));
  click(await until(() => button("Disable browser tunnel on Work Relay"), "Enabled tunnel could not be disabled"));
  await until(() => button("Enable browser tunnel on Work Relay"), "Tunnel access was not revoked");
  expect(tunnelChanges.length === 3 && tunnelChanges[1]?.allHosts
    && JSON.stringify(tunnelChanges[1]?.allowedHosts) === JSON.stringify(tunnelChanges[0]?.allowedHosts)
    && tunnelChanges.every((item, index) =>
    item.spriteId === "nova" && item.relayId === relays[0].id && item.enabled === (index !== 2))
    && browserChanges.length === 2 && !terminalChanges.length, "Tunnel controls changed another grant, Sprite or Relay");
  expect(!button("Enable terminal on Home Relay"), "Terminal available on an unshared Relay");
  click(await until(() => button("Enable terminal on Work Relay"), "Missing terminal opt-in on shared Sprite"));
  expect(!terminalChanges.length && document.body.textContent?.includes("run shell commands as your user"),
    "Terminal was enabled before showing what access allows");
  click([...document.querySelectorAll<HTMLButtonElement>(".sprite-device-consent button")].find(item => item.textContent === "Cancel"));
  expect(!terminalChanges.length && !button("Allow terminal access"), "Cancel granted terminal access");
  click(button("Enable terminal on Work Relay"));
  click(button("Allow terminal access"));
  click(await until(() => button("Disable terminal on Work Relay"), "Terminal opt-in was not saved"));
  await until(() => button("Enable terminal on Work Relay"), "Could not revoke terminal access");
  expect(terminalChanges.length === 2 && terminalChanges.every((item, index) =>
    item.spriteId === "nova" && item.relayId === relays[0].id && item.enabled === (index === 0)),
    "Terminal access escaped its Sprite or Relay");
  click(stopSharing);
  await until(() => button("Share with Work Relay")?.closest("li")?.querySelector('[role="status"]')?.textContent === "Private",
    "Stopping sharing did not make Nova private on Work Relay");
  expect(spriteChanges.length === 2 && spriteChanges.every((item, index) => item.spriteId === "nova" && item.relayId === relays[0].id && item.shared === (index === 0)),
    "Sprite sharing changed a different Sprite or Relay");
  root.unmount();
}
void check().then(() => { document.body.dataset.testResult = "passed"; }, error => { document.body.dataset.testResult = error.stack ?? String(error); });
