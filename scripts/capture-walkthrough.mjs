import { spawn } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { assertWalkthroughPngs } from "./walkthrough-pngs.mjs";

const chrome = process.env.SOLAR_CHROME || "/usr/local/bin/google-chrome";
const out = new URL("../docs/redesign/walkthrough/", import.meta.url);
mkdirSync(out, { recursive: true });

const now = "2026-12-11T14:02:00Z";
const orbit = (id, name, role, color) => ({
  id, name, role, color, personality: "Calm and precise.", instructions: "", tasks: "Help with the release.",
  model: "demo", providerId: "demo", autonomy: "ask", toolGrants: [], projectIds: ["docs"], enabled: true,
});
const orbits = [
  orbit("polaris", "Polaris", "Research", "#7da9ce"),
  orbit("halo", "Halo", "Writing", "#e0b15a"),
  orbit("vega", "Vega", "Engineering", "#7fb59a"),
];
const conversations = [
  { id: "chat-polaris", title: "Polaris", orbitIds: ["polaris"], leadOrbitId: "polaris", mainThread: true, createdAt: now },
  { id: "chat-halo", title: "Halo", orbitIds: ["halo"], leadOrbitId: "halo", mainThread: true, createdAt: now },
  { id: "chat-vega", title: "Vega", orbitIds: ["vega"], leadOrbitId: "vega", mainThread: true, createdAt: now },
  { id: "thread-notes", title: "Release notes", orbitIds: ["polaris"], leadOrbitId: "polaris", createdAt: now },
];
const goal = {
  id: "goal-release", conversationId: "chat-polaris", title: "Publish the release notes",
  objective: "Ship the notes after review.", successCriteria: "Notes are published.", summary: "",
  priority: "normal", status: "active", createdAt: now, updatedAt: now, current: true, completed: 1, total: 2,
};
const populated = {
  schemaVersion: 3,
  orbits,
  providers: [{ id: "demo", name: "Demo", kind: "openai", baseUrl: "https://example.test", models: ["demo"], connected: true, experimental: false }],
  projects: [{ id: "docs", name: "Release docs", directory: "/tmp/solar-docs", description: "Notes and install steps." }],
  sharedFolders: [],
  conversations,
  routines: [{
    id: "routine-notes", title: "Weekday notes check", orbitId: "polaris", prompt: "Check the release notes.",
    trigger: "cron", cron: "0 9 * * 1-5", intervalMinutes: 0, enabled: true, projectId: "docs",
  }],
  tasks: [
    { id: "task-approve", conversationId: "chat-polaris", orbitId: "polaris", status: "waiting", summary: "Needs approval", createdAt: now },
    { id: "task-queued", conversationId: "chat-polaris", orbitId: "polaris", status: "queued", summary: "Queued follow-up", createdAt: now },
  ],
  approvals: [{ id: "approval-1", taskId: "task-approve", orbitId: "polaris", tool: "shell_run", arguments: { command: "git status" }, createdAt: now }],
  memories: [
    { id: "mem-polaris", orbitIds: ["polaris"], orbitId: "polaris", projectIds: ["docs"], projectId: "docs", content: "From Launch planning (2026-12-11): Objective: Plan the release.", createdAt: now },
    { id: "mem-halo", orbitIds: ["halo"], orbitId: "halo", projectIds: ["docs"], projectId: "docs", content: "From Launch planning (2026-12-11): Decision: We will ship Friday.", createdAt: now },
    { id: "mem-system", content: "Keep release notes short.", createdAt: now },
  ],
  skills: [{ id: "skill-notes", title: "Tighten release notes", description: "Shorten install steps.", instructions: "Keep the install steps under eight lines.", scope: "orbit", orbitIds: ["polaris"], projectIds: [], updatedAt: now }],
  messages: [
    { id: "m1", conversationId: "chat-polaris", role: "user", content: "What changed in the last draft of the release notes?", createdAt: now, attachments: [{ id: "att-notes", name: "notes.md", mimeType: "text/markdown", size: 128, kind: "text" }] },
    { id: "m2", conversationId: "chat-polaris", orbitId: "polaris", role: "assistant", content: "The last draft added Relay pairing notes and shortened the install steps.", createdAt: now, attachments: [{ id: "att-notes", name: "notes.md", mimeType: "text/markdown", size: 128, kind: "text" }] },
    { id: "m3", conversationId: "chat-polaris", orbitId: "polaris", role: "tool", content: "", createdAt: now, toolActivity: { callId: "m3", name: "files_search", arguments: { query: "Windows signing" }, output: "docs/release.md: Windows signing is still open.", status: "completed", truncated: false, diffs: [] } },
    { id: "m4", conversationId: "chat-polaris", orbitId: "polaris", role: "tool", content: "", createdAt: now, toolActivity: { callId: "m4", name: "orbit_delegate", arguments: { orbitId: "halo", task: "Tighten the release notes." }, output: "Halo shortened the install steps.", status: "completed", truncated: false, diffs: [] } },
    { id: "m5", conversationId: "chat-polaris", orbitId: "polaris", role: "system", content: "Asked Halo to help: Tighten the release notes.", createdAt: now },
    { id: "m6", conversationId: "chat-polaris", orbitId: "halo", role: "assistant", content: "I shortened the install steps and left Windows signing open.", createdAt: now },
    { id: "h1", conversationId: "chat-halo", role: "user", content: "Please take the notes Polaris sent.", createdAt: now },
    { id: "h2", conversationId: "chat-halo", orbitId: "polaris", role: "system", content: "Delegated to Halo", createdAt: now },
    { id: "h3", conversationId: "chat-halo", orbitId: "polaris", role: "assistant", content: "Please shorten the install steps.", createdAt: now },
    { id: "h4", conversationId: "chat-halo", orbitId: "halo", role: "assistant", content: "I shortened the install steps.", createdAt: now },
  ],
  mcpServers: [{ id: "mcp-files", name: "Files", transport: "stdio", command: "mcp-files", enabled: true }],
  sharingOrbitIds: [],
  threadTasks: {
    "chat-polaris": [
      { id: "task-review", orbitId: "polaris", title: "Review comments", status: "completed", priority: "normal", goal },
      { id: "task-publish", orbitId: "polaris", title: "Publish the notes", status: "pending", priority: "normal", goal },
    ],
  },
  settings: { desktopEnabled: false, reducedMotion: true, onboardingComplete: true, soundEffects: false, autonomousTasks: true },
};

const empty = {
  ...populated,
  orbits: [], providers: [], projects: [], conversations: [], routines: [], tasks: [], approvals: [],
  memories: [], skills: [], messages: [], mcpServers: [], threadTasks: {},
};

const port = 9224;
const profile = join(tmpdir(), "solar-walkthrough-chrome");
const browser = spawn(chrome, ["--headless=new", "--disable-gpu", `--remote-debugging-port=${port}`, `--user-data-dir=${profile}`, "about:blank"], { stdio: "ignore" });

async function version() {
  for (let i = 0; i < 40; i++) {
    try { return await fetch(`http://127.0.0.1:${port}/json/version`).then(r => r.json()); }
    catch { await new Promise(r => setTimeout(r, 150)); }
  }
  throw new Error("Chrome did not start");
}

function cdp(ws) {
  let id = 0;
  const pending = new Map();
  ws.addEventListener("message", event => {
    const message = JSON.parse(event.data);
    if (message.id && pending.has(message.id)) {
      pending.get(message.id)(message);
      pending.delete(message.id);
    }
  });
  return (method, params = {}) => new Promise((resolve, reject) => {
    const next = ++id;
    pending.set(next, message => message.error ? reject(new Error(message.error.message)) : resolve(message.result));
    ws.send(JSON.stringify({ id: next, method, params }));
  });
}

async function open() {
  const info = await version();
  const ws = new WebSocket(info.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => { ws.addEventListener("open", resolve); ws.addEventListener("error", reject); });
  const send = cdp(ws);
  const { targetId } = await send("Target.createTarget", { url: "about:blank" });
  const { sessionId } = await send("Target.attachToTarget", { targetId, flatten: true });
  const call = (method, params = {}) => new Promise((resolve, reject) => {
    const next = Math.floor(Math.random() * 1e9);
    const onMessage = event => {
      const message = JSON.parse(event.data);
      if (message.sessionId === sessionId && message.id === next) {
        ws.removeEventListener("message", onMessage);
        message.error ? reject(new Error(message.error.message)) : resolve(message.result);
      }
    };
    ws.addEventListener("message", onMessage);
    ws.send(JSON.stringify({ id: next, sessionId, method, params }));
  });
  await call("Page.enable");
  await call("Runtime.enable");
  await call("Emulation.setDeviceMetricsOverride", { width: 1280, height: 860, deviceScaleFactor: 1, mobile: false });
  return { ws, call };
}

async function evaluate(call, expression) {
  const result = await call("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text || "evaluate failed");
  return result.result?.value;
}

async function waitFor(call, expression, label, timeout = 8000) {
  const start = Date.now();
  while (Date.now() - start < timeout) {
    if (await evaluate(call, expression)) return;
    await new Promise(r => setTimeout(r, 100));
  }
  throw new Error("timed out waiting for " + label);
}

async function settle(call) {
  await evaluate(call, `Promise.all([...document.getAnimations()].filter(animation => Number.isFinite(animation.effect?.getComputedTiming?.().endTime ?? 0)).map(animation => animation.finished.catch(() => {}))).then(() => true)`);
  await new Promise(r => setTimeout(r, 200));
}

async function shot(call, name) {
  await settle(call);
  const image = await call("Page.captureScreenshot", { format: "png" });
  writeFileSync(new URL(name, out), Buffer.from(image.data, "base64"));
  console.log(name);
}

async function clickText(call, text) {
  for (let i = 0; i < 20; i++) {
    const found = await evaluate(call, `(() => { const el = [...document.querySelectorAll("button")].find(b => ((b.getAttribute("aria-label") || "") + " " + (b.textContent || "")).includes(${JSON.stringify(text)})); if (!el) return false; el.click(); return true; })()`);
    if (found) {
      await new Promise(r => setTimeout(r, 450));
      return;
    }
    await new Promise(r => setTimeout(r, 200));
  }
  throw new Error("missing " + text);
}

async function load(call, state, theme, mode, hash = "") {
  await call("Page.navigate", { url: "http://127.0.0.1:1420/" });
  await new Promise(r => setTimeout(r, 500));
  await evaluate(call, `localStorage.setItem("solar.preview.v1", ${JSON.stringify(JSON.stringify(state))}); localStorage.setItem("solar.theme.v1", JSON.stringify({ theme: ${JSON.stringify(theme)}, mode: ${JSON.stringify(mode)} })); location.hash = ${JSON.stringify(hash)}; location.reload();`);
  await waitFor(call, `document.readyState === "complete" && !document.querySelector(".startup-black") && Boolean(document.querySelector(".onboarding, .app-shell, .mobile-companion"))`, "app paint");
}

const page = await open();
const steps = ["birth", "welcome", "team", "desktop", "connection", "orbit", "workspace", "ready"];
const stepHeadings = {
  birth: "Solar", welcome: "Meet your Orbits", team: "How you work together", desktop: "At home on your desktop",
  connection: "Choose a connection", orbit: "Make an Orbit yours", workspace: "Give your work a home", ready: "Ready when you are",
};
for (const [index, step] of steps.entries()) {
  const state = { ...populated, settings: { ...populated.settings, onboardingComplete: false, onboardingStep: step, soundEffects: false, reducedMotion: true } };
  await load(page.call, state, "quiet", "dark");
  await waitFor(page.call, `[...document.querySelectorAll("h1")].some(el => el.textContent.trim() === ${JSON.stringify(stepHeadings[step])} && getComputedStyle(el).opacity !== "0")`, step + " heading");
  await shot(page.call, `${String(index + 1).padStart(2, "0")}-onboarding-${step}.png`);
}

await load(page.call, populated, "quiet", "dark");
await clickText(page.call, "Solar system");
await shot(page.call, "09-home-dark.png");
await waitFor(page.call, `Boolean(document.querySelector('[aria-label="Chat with Polaris"]') && document.querySelector('[aria-label="New Orbit"]'))`, "sidebar Orbits");
await shot(page.call, "10-sidebar-orbits-dark.png");
await evaluate(page.call, `document.querySelector('[aria-label="Actions for Polaris"]')?.click()`);
await waitFor(page.call, `Boolean(document.querySelector('[role="menu"]'))`, "Orbit menu");
await shot(page.call, "10-orbit-menu-dark.png");
await evaluate(page.call, `window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }))`);
await clickText(page.call, "New Orbit");
await waitFor(page.call, `Boolean([...document.querySelectorAll("button")].find(b => (b.textContent || "").includes("Import an Orbit profile")))`, "create sheet");
await shot(page.call, "11-orbit-create-sheet-dark.png");
await clickText(page.call, "Create Orbit");
await waitFor(page.call, `Boolean(document.querySelector('[role="dialog"]'))`, "create form");
await shot(page.call, "11-orbit-create-dark.png");
await evaluate(page.call, `document.querySelector('[aria-label="Close dialog"]')?.click()`);
await new Promise(r => setTimeout(r, 300));
await evaluate(page.call, `document.querySelector('[aria-label="Actions for Polaris"]')?.click()`);
await clickText(page.call, "Edit Orbit");
await shot(page.call, "12-orbit-edit-dark.png");
await evaluate(page.call, `document.querySelector('[aria-label="Close dialog"]')?.click()`);
await new Promise(r => setTimeout(r, 300));
const manyOrbits = {
  ...populated,
  orbits: Array.from({ length: 24 }, (_, index) => orbit(`orbit-${index}`, `Orbit ${String(index + 1).padStart(2, "0")}`, "Research", "#7da9ce")),
  conversations: Array.from({ length: 24 }, (_, index) => ({ id: `chat-orbit-${index}`, title: `Orbit ${index + 1}`, orbitIds: [`orbit-${index}`], leadOrbitId: `orbit-${index}`, mainThread: true, createdAt: now })),
};
await load(page.call, manyOrbits, "quiet", "dark");
await waitFor(page.call, `document.querySelectorAll(".sidebar-orbit-row").length === 24`, "long Orbit list");
await evaluate(page.call, `document.querySelector(".sidebar-scroll")?.scrollTo(0, 9999)`);
await shot(page.call, "10-orbits-scrolled-dark.png");

await load(page.call, populated, "quiet", "dark");
await clickText(page.call, "Chat with Polaris");
await shot(page.call, "13-chat-normal-dark.png");
await shot(page.call, "14-chat-tool-collapsed-dark.png");
await evaluate(page.call, `document.querySelector(".tool-activity")?.setAttribute("open", "")`);
await shot(page.call, "15-chat-tool-expanded-dark.png");
await evaluate(page.call, `document.querySelector(".tool-activity")?.removeAttribute("open")`);
await shot(page.call, "16-chat-approval-dark.png");
await shot(page.call, "17-chat-orbit-sent-collapsed-dark.png");
await evaluate(page.call, `document.querySelector(".orbit-activity")?.setAttribute("open", "")`);
await shot(page.call, "18-chat-orbit-sent-expanded-dark.png");
await clickText(page.call, "Tasks");
await shot(page.call, "19-chat-tasks-dark.png");
await evaluate(page.call, `document.querySelector('[aria-label="Close tasks"]')?.click()`);
await clickText(page.call, "Threads");
await shot(page.call, "20-chat-threads-dark.png");
await evaluate(page.call, `document.querySelector('[aria-label="Close dialog"]')?.click()`);
await evaluate(page.call, `document.querySelector(".chat-messages")?.scrollTo(0, 0)`);
await new Promise(r => setTimeout(r, 400));
await shot(page.call, "21-chat-attachments-queue-dark.png");

await clickText(page.call, "Chat with Halo");
await shot(page.call, "22-chat-orbit-received-collapsed-dark.png");
await evaluate(page.call, `document.querySelector(".orbit-activity")?.setAttribute("open", "")`);
await shot(page.call, "23-chat-orbit-received-expanded-dark.png");

await clickText(page.call, "Projects");
await shot(page.call, "24-projects-dark.png");
await clickText(page.call, "Add project");
await shot(page.call, "25-project-create-dark.png");
await evaluate(page.call, `document.querySelector('[aria-label="Close dialog"]')?.click()`);

await clickText(page.call, "Secrets");
await shot(page.call, "26-secrets-dark.png");
await clickText(page.call, "Memory");
await shot(page.call, "27-memory-imported-dark.png");
await clickText(page.call, "Skills");
await shot(page.call, "28-skills-dark.png");
await clickText(page.call, "Routines");
await shot(page.call, "29-routines-list-dark.png");
await evaluate(page.call, `document.querySelector('[aria-label="Edit routine schedule"]')?.click()`);
await new Promise(r => setTimeout(r, 500));
await shot(page.call, "30-routine-editor-dark.png");
await evaluate(page.call, `document.querySelector('[aria-label="Close dialog"]')?.click()`);

await clickText(page.call, "Connections");
await shot(page.call, "31-connections-dark.png");
await evaluate(page.call, `document.querySelector("#connections-tools-heading")?.scrollIntoView()`);
await shot(page.call, "32-connections-mcp-dark.png");

await clickText(page.call, "Settings");
await shot(page.call, "33-settings-appearance-dark.png");
for (const [name, heading] of [
  ["34-settings-companions-dark.png", "Desktop companions"],
  ["35-settings-welcome-dark.png", "Welcome experience"],
  ["36-settings-work-dark.png", "Work and connections"],
  ["37-settings-autonomy-dark.png", "Task autonomy"],
  ["38-settings-updates-dark.png", "Software updates"],
  ["39-settings-about-dark.png", "About Solar"],
]) {
  await evaluate(page.call, `[...document.querySelectorAll("h2")].find(el => el.textContent === ${JSON.stringify(heading)} || el.closest("section")?.getAttribute("aria-label") === ${JSON.stringify(heading)})?.scrollIntoView()`);
  await shot(page.call, name);
}

await evaluate(page.call, `location.hash = "";`);
await clickText(page.call, "Settings");
await evaluate(page.call, `document.querySelector('[aria-label="Orbit to preview"]')?.scrollIntoView()`);
await clickText(page.call, "Preview");
await new Promise(r => setTimeout(r, 700));
await shot(page.call, "40-notifications-dark.png");

await load(page.call, empty, "quiet", "dark");
await clickText(page.call, "Solar system");
await shot(page.call, "41-empty-home-dark.png");
await waitFor(page.call, `Boolean(document.querySelector('[aria-label="New Orbit"]'))`, "empty sidebar Orbits");
await shot(page.call, "42-empty-orbits-dark.png");
await clickText(page.call, "Projects");
await shot(page.call, "43-empty-projects-dark.png");
await clickText(page.call, "Secrets");
await shot(page.call, "44-empty-secrets-dark.png");
await clickText(page.call, "Memory");
await shot(page.call, "45-empty-memory-dark.png");
await clickText(page.call, "Skills");
await shot(page.call, "46-empty-skills-dark.png");
await clickText(page.call, "Routines");
await shot(page.call, "47-empty-routines-dark.png");
await clickText(page.call, "Connections");
await shot(page.call, "48-empty-connections-dark.png");

await load(page.call, populated, "quiet", "dark");
await clickText(page.call, "Routines");
await evaluate(page.call, `document.querySelector(".routine-details")?.setAttribute("open", "")`);
await clickText(page.call, "Run now");
await shot(page.call, "49-error-dark.png");

await load(page.call, populated, "quiet", "light");
await clickText(page.call, "Chat with Polaris");
await shot(page.call, "50-chat-light.png");
await clickText(page.call, "Settings");
await shot(page.call, "51-settings-theme-picker-light.png");

await page.call("Emulation.setDeviceMetricsOverride", { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
await load(page.call, populated, "quiet", "dark");
await evaluate(page.call, `document.querySelector('[aria-label="Open navigation"]')?.click()`);
await new Promise(r => setTimeout(r, 350));
await clickText(page.call, "Chat with Polaris");
await shot(page.call, "52-phone-chat-dark.png");
await evaluate(page.call, `document.querySelector('[aria-label="Open navigation"]')?.click()`);
await new Promise(r => setTimeout(r, 350));
await clickText(page.call, "Solar system");
await shot(page.call, "53-phone-home-dark.png");
await evaluate(page.call, `document.querySelector('[aria-label="Open navigation"]')?.click()`);
await new Promise(r => setTimeout(r, 350));
await shot(page.call, "54-phone-orbits-dark.png");
await evaluate(page.call, `document.querySelector('[aria-label="Actions for Polaris"]')?.click()`);
await waitFor(page.call, `Boolean(document.querySelector('[role="menu"]'))`, "phone Orbit menu");
await shot(page.call, "54-phone-orbit-menu-dark.png");
await evaluate(page.call, `window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }))`);
await clickText(page.call, "New Orbit");
await waitFor(page.call, `Boolean([...document.querySelectorAll("button")].find(b => (b.textContent || "").includes("Import an Orbit profile")))`, "phone create sheet");
await shot(page.call, "54-phone-create-sheet-dark.png");

page.ws.close();

const mobile = await open();
await mobile.call("Emulation.setDeviceMetricsOverride", { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
await mobile.call("Page.addScriptToEvaluateOnNewDocument", { source: `(() => {
  const at = "2026-12-11T14:02:00Z";
  window.isTauri = true;
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
  window.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    unregisterCallback() {},
    transformCallback(cb) { return 1; },
    async invoke(command) {
      if (command === "plugin:event|listen") return 1;
      if (command === "plugin:event|unlisten") return;
      if (command === "relay_pairing_status") return { state: "connected", paired: true, url: "https://relay.example", deviceId: "phone", role: "client" };
      if (command === "relay_connections") return [{ id: "https://relay.example", name: "Work Relay", url: "https://relay.example", paired: true }];
      if (command === "relay_remote_orbits") return [
        { orbitId: "polaris", hostId: "office", name: "Polaris", role: "Research", color: "#7da9ce", hostName: "Office", relayName: "Work Relay", online: true },
        { orbitId: "halo", hostId: "office", name: "Halo", role: "Writing", color: "#e0b15a", hostName: "Office", relayName: "Work Relay", online: true },
      ];
      if (command === "relay_remote_history") return { conversationId: "main", messages: [{ id: "m", orbitId: "polaris", conversationId: "main", role: "assistant", content: "The release notes are ready for review.", createdAt: at }], tasks: [], approvals: [], providerConnected: true };
      if (command === "get_remote_attention") return [];
      if (command === "relay_sync") return;
      return null;
    }
  };
})();` });
await mobile.call("Page.navigate", { url: "http://127.0.0.1:1420/#relay-mobile" });
await new Promise(r => setTimeout(r, 1400));
await shot(mobile.call, "55-mobile-companion-inbox-dark.png");
await clickText(mobile.call, "Polaris");
await shot(mobile.call, "56-mobile-companion-chat-dark.png");
await evaluate(mobile.call, `document.querySelector('[aria-label="Open mobile settings"], [aria-label="Settings"]')?.click()`);
await new Promise(r => setTimeout(r, 400));
await shot(mobile.call, "57-mobile-companion-settings-dark.png");

mobile.ws.close();
browser.kill();
assertWalkthroughPngs(fileURLToPath(out));
console.log("captured walkthrough");
