import { spawn } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const chrome = process.env.SOLAR_CHROME || "/usr/local/bin/google-chrome";
const out = new URL("../docs/model-ladder/", import.meta.url);
mkdirSync(out, { recursive: true });

const now = "2027-01-01T14:02:00Z";
const state = {
  schemaVersion: 3,
  orbits: [{
    id: "polaris", name: "Polaris", role: "Research", color: "#7da9ce",
    personality: "Calm and precise.", instructions: "", tasks: "Help with the release.",
    model: "gpt-4.1", providerId: "openai", autonomy: "ask", toolGrants: [], projectIds: [], enabled: true,
  }],
  providers: [
    { id: "openai", name: "OpenAI", kind: "openai", baseUrl: "https://api.openai.com/v1", models: ["gpt-4.1", "gpt-4o"], connected: true, experimental: false },
    { id: "claude", name: "Claude", kind: "claude", baseUrl: "", models: ["sonnet"], connected: true, experimental: true },
  ],
  projects: [],
  sharedFolders: [],
  conversations: [{ id: "chat-polaris", title: "Polaris", orbitIds: ["polaris"], leadOrbitId: "polaris", mainThread: true, createdAt: now }],
  routines: [],
  tasks: [],
  approvals: [],
  memories: [],
  skills: [],
  messages: [
    { id: "m1", conversationId: "chat-polaris", role: "user", content: "Summarize the release notes.", createdAt: now },
    { id: "m2", conversationId: "chat-polaris", orbitId: "polaris", role: "system", content: "Switched to gpt-4o, gpt-4.1 was unavailable (rate limited)", createdAt: now },
    { id: "m3", conversationId: "chat-polaris", orbitId: "polaris", role: "assistant", content: "The notes now include Relay pairing and shorter install steps.", createdAt: now },
  ],
  mcpServers: [],
  sharingOrbitIds: [],
  modelLadder: {
    entries: [
      { providerId: "openai", providerName: "OpenAI", model: "gpt-4.1", enabled: true, status: "disabledToday", lastCheckedAt: now, reason: "rate limited", contextWindow: 1047576 },
      { providerId: "openai", providerName: "OpenAI", model: "gpt-4o", enabled: true, status: "healthy", lastCheckedAt: now, reason: "Healthy", contextWindow: 128000 },
      { providerId: "claude", providerName: "Claude", model: "sonnet", enabled: true, status: "unknown", contextWindow: 200000 },
    ],
  },
  settings: { desktopEnabled: false, reducedMotion: true, onboardingComplete: true, soundEffects: false },
};

const port = 9225;
const profile = join(tmpdir(), "solar-model-ladder-chrome");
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

async function shot(call, name) {
  await new Promise(r => setTimeout(r, 300));
  const image = await call("Page.captureScreenshot", { format: "png" });
  writeFileSync(new URL(name, out), Buffer.from(image.data, "base64"));
  console.log(name);
}

async function load(call, themeMode, hash) {
  await call("Page.navigate", { url: "http://127.0.0.1:1420/" });
  await new Promise(r => setTimeout(r, 500));
  await evaluate(call, `localStorage.setItem("solar.preview.v1", ${JSON.stringify(JSON.stringify(state))}); localStorage.setItem("solar.theme.v1", JSON.stringify({ theme: "quiet", mode: ${JSON.stringify(themeMode)} })); location.hash = ${JSON.stringify(hash)}; location.reload();`);
  await new Promise(r => setTimeout(r, 1400));
}

async function clickText(call, text) {
  for (let i = 0; i < 20; i++) {
    const found = await evaluate(call, `(() => { const el = [...document.querySelectorAll("button, a, summary")].find(b => ((b.getAttribute("aria-label") || "") + " " + (b.textContent || "")).includes(${JSON.stringify(text)})); if (!el) return false; el.click(); return true; })()`);
    if (found) {
      await new Promise(r => setTimeout(r, 450));
      return;
    }
    await new Promise(r => setTimeout(r, 200));
  }
  throw new Error("missing " + text);
}

const page = await open();
await load(page.call, "dark", "");
await clickText(page.call, "Settings");
await evaluate(page.call, `document.querySelector("#settings-models-heading")?.scrollIntoView()`);
await shot(page.call, "settings-models-dark.png");
await load(page.call, "light", "");
await clickText(page.call, "Settings");
await evaluate(page.call, `document.querySelector("#settings-models-heading")?.scrollIntoView()`);
await shot(page.call, "settings-models-light.png");
await load(page.call, "dark", "");
await clickText(page.call, "Chat with Polaris");
await new Promise(r => setTimeout(r, 800));
await shot(page.call, "chat-switched-row-dark.png");
page.ws.close();
browser.kill();
