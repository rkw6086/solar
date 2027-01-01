import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import { emptyBootstrap, type Orbit } from "../../src/types";
import "../../src/styles.css";

const local: Orbit = {
  id: "shared", name: "Atlas", role: "Researcher", color: "#719dba", enabled: true,
  model: "local-model", providerId: "desktop-provider", autonomy: "workspace",
  personality: "", instructions: "", toolGrants: [], projectIds: [],
};
const desktop = { orbitId: local.id, name: local.name, role: local.role, color: "#9b91dc", online: true,
  hostId: "home/laptop", relayName: "Home Relay", hostName: "Laptop" };
const container = { ...desktop, hostId: "work/worker", hostName: "Worker", relayName: "Work Relay",
  container: true, configurable: true, version: "1.0.9", color: "#80ac93" };
const team = { ...desktop, orbitId: "team", name: "Research team", kind: "team", orbitIds: [desktop.orbitId] };
const first = { revision: "revision-1", name: "Atlas", role: local.role, personality: "Patient", tasks: "Research",
  instructions: "Check sources.", autonomy: "ask", busyMessageMode: "queue", color: container.color, avatarSeed: "worker-avatar",
  providerKind: "openai", baseUrl: "https://api.example.test/v1", model: "worker-model", connected: true };

function expect(condition: unknown, message: string) { if (!condition) throw new Error(message); }
async function until<T>(read: () => T | null | undefined | false, message: string) {
  for (let attempt = 0; attempt < 150; attempt++) {
    const value = read();
    if (value) return value;
    await new Promise(resolve => setTimeout(resolve, 15));
  }
  throw new Error(message);
}
const button = (name: string, parent: ParentNode = document) =>
  [...parent.querySelectorAll("button")].find(b => (b.getAttribute("aria-label") ?? b.textContent.trim()) === name);
function click(element: HTMLElement | undefined) {
  if (!element) throw new Error("Missing button");
  flushSync(() => element.click());
}
function field(name: string) {
  const label = [...document.querySelectorAll(".container-config .field")].find(el => el.querySelector("span")?.textContent === name);
  const input = label?.querySelector<HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement>("input, textarea, select");
  if (!input) throw new Error("Missing field " + name);
  return input;
}
function edit(name: string, value: string) {
  const input = field(name);
  flushSync(() => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value")!.set!.call(input, value);
    input.dispatchEvent(new Event(input instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
}

async function verify() {
  type Arguments = Record<string, unknown>;
  const requests: { command: string; args: Arguments }[] = [];
  const saves: Arguments[] = [];
  let current = first;
  let nextEvent = 0;
  Object.assign(window, { isTauri: true, __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} }, __TAURI_INTERNALS__: {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback() { return ++nextEvent; }, unregisterCallback() {},
    async invoke(command: string, args: Arguments = {}) {
      requests.push({ command, args });
      switch (command) {
        case "plugin:event|listen": return args.handler;
        case "plugin:app|version": return "1.0.9";
        case "get_bootstrap": return { ...emptyBootstrap, orbits: [local],
          providers: [{ id: local.providerId, name: "Desktop only", kind: "openai", connected: true, models: [local.model] }],
          settings: { onboardingComplete: true, reducedMotion: true, soundEffects: false, desktopEnabled: false } };
        case "get_remote_attention": return [];
        case "get_update_state": return { status: "idle", channel: "development", currentVersion: "1.0.9", restartRequired: false };
        case "kubernetes_contexts": return { contexts: [], current: null, image: null };
        case "relay_remote_orbits": return [desktop, container, team];
        case "relay_remote_threads": return { conversations: [] };
        case "relay_remote_history": return { conversationId: args.hostId + "-chat", messages: [], tasks: [], approvals: [] };
        case "relay_remote_orbit_settings": return current;
        case "relay_remote_save_orbit_settings": {
          const { apiKey, clearApiKey, ...settings } = args.settings as Arguments;
          saves.push(args.settings as Arguments);
          if (settings.revision !== current.revision) throw new Error("This Orbit changed on another device or restarted.");
          current = { ...current, ...settings, connected: !clearApiKey && Boolean(apiKey || current.connected),
            revision: "revision-" + (saves.length + 1) };
          return current;
        }
        default: return null;
      }
    },
  } });
  const { App } = await import("../../src/App");
  const root = createRoot(document.querySelector("#root")!);
  flushSync(() => root.render(<App />));

  const planets = () => [...document.querySelectorAll<HTMLButtonElement>(".solar-system-orbit")];
  await until(() => planets().length === 3 && planets().every(el => el.style.transform), "Missing local or remote Orbit or unexpected Team planet");
  const tracks = [...document.querySelectorAll<HTMLElement>(".solar-system-track")];
  expect(tracks.length === 3 && new Set(tracks.map(track => track.style.width)).size === 3
    && new Set(planets().map(el => el.style.transform)).size === 3, "Same-ID Orbits shared a track or a positioning reference");
  expect(button("Chat with Atlas, Researcher") && !planets().some(el => el.textContent.includes(team.name)),
    "A remote entry replaced the local Orbit or a Team was drawn as an Orbit");
  async function open(orbit: typeof desktop) {
    const start = requests.length;
    click(await until(() => button("Chat with Atlas, Researcher · " + orbit.relayName), "Missing planet for " + orbit.relayName));
    const history = await until(() => requests.slice(start).find(call => call.command === "relay_remote_history"),
      "Selecting a remote planet did not request chat history");
    expect(history.args.hostId === orbit.hostId && history.args.orbitId === orbit.orbitId
      && document.querySelector(".remote-chat .chat-heading")?.textContent.includes(orbit.relayName),
    "The planet opened a different host's conversation");
  }
  await open(desktop);
  expect(!document.querySelector(".container-settings-button"), "An ordinary desktop share exposed Docker settings");
  click(button("Back to Solar system"));
  await open(container);
  expect(document.querySelector(".remote-chat .remote-orbit-badge")?.textContent === "Docker", "Docker host was not identified");
  click(button("Settings for Atlas"));
  const form = await until(() => document.querySelector<HTMLFormElement>(".container-config fieldset")?.closest("form"),
    "The container profile did not open");
  const press = (name: string) => click(button(name, form));
  const saved = () => until(() => form.querySelector(".form-footer [role=status]")?.textContent.includes("Saved on Orbit"),
    "The settings save did not complete");
  expect(field("Role").value === local.role && field("Instructions").value === first.instructions, "Profile fields did not load");
  edit("Role", "Reviewer");
  edit("Messages sent while working", "steer");
  press("Save changes");
  await saved();
  expect(saves.length === 1 && saves[0].role === "Reviewer" && saves[0].busyMessageMode === "steer" && saves[0].revision === first.revision
    && saves[0].model === first.model && !("apiKey" in saves[0]) && saves[0].clearApiKey === false,
    "Editing a profile changed the saved AI connection or lost the revision");

  press("AI connection");
  expect(field("Model ID").value === first.model && field("API key").value === "" && field("API key").type === "password",
    "The connection used desktop defaults or exposed the saved key");
  edit("Provider", "litellm");
  edit("Provider URL", "https://gateway.example.test/v1");
  edit("Model ID", "worker-only-model");
  press("Save changes");
  expect(saves.length === 1 && form.querySelector("[role=alert]")?.textContent.includes("new key"),
    "The old credential could be forwarded to a new endpoint");
  edit("API key", "  fixture-replacement  ");
  press("Save changes");
  await saved();
  const replacement = saves[1];
  expect(saves.length === 2 && replacement.revision === "revision-2" && replacement.role === "Reviewer"
    && replacement.providerKind === "litellm" && replacement.baseUrl === "https://gateway.example.test/v1"
    && replacement.busyMessageMode === "steer" && replacement.model === "worker-only-model" && replacement.apiKey === "fixture-replacement"
    && replacement.clearApiKey === false && field("API key").value === "", "The per-Orbit connection was saved incorrectly");

  // Another paired device updates the same container while this editor is open.
  current = { ...current, revision: "elsewhere", model: "updated-on-another-device" };
  edit("Model ID", "outdated-model");
  edit("API key", "fixture-stale");
  press("Save changes");
  await until(() => form.querySelector("[role=alert]")?.textContent.includes("another device"), "A stale edit did not surface the conflict");
  expect(saves.length === 3 && saves[2].revision === "revision-3" && !form.querySelector(".form-footer [role=status]")
    && field("API key").value === "" && !form.textContent.includes("fixture-stale"), "A stale save was reported as successful or retained credentials");
  press("Discard edits and reload");
  await until(() => button("AI connection", form), "Reload did not fetch the current profile");
  press("AI connection");
  expect(field("Model ID").value === current.model && field("API key").value === "", "Reload retained outdated credentials or model");
  press("Cancel");
  const remoteRows = await until(() => {
    const rows = [...document.querySelectorAll(".sidebar-orbit-row")].filter(row => row.querySelector(".remote-orbit-badge"));
    return rows.length === 2 ? rows : null;
  }, "Remote Orbits were missing from the sidebar");
  for (const row of remoteRows) {
    click(row.querySelector<HTMLElement>(".sidebar-orbit-more"));
    const settings = document.querySelector(".sidebar-orbit-menu .container-settings-button");
    expect(Boolean(settings) === Boolean(row.textContent?.includes(container.relayName)),
      "The sidebar exposed the wrong host's settings");
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  }
  const settingsCalls = requests.filter(call => ["relay_remote_orbit_settings", "relay_remote_save_orbit_settings"].includes(call.command));
  expect(settingsCalls.length === 5 && settingsCalls.every(({ args }) => args.hostId === container.hostId && args.orbitId === container.orbitId)
    && !requests.some(({ command }) => ["save_provider", "save_orbit", "open_main_thread"].includes(command)),
    "Container changes escaped their host or affected the desktop");
  root.unmount();
}

void verify().then(() => { document.body.dataset.testResult = "passed"; }, error => { document.body.dataset.testResult = String(error); });
