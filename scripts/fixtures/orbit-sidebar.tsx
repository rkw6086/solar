import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import "../../src/styles.css";
import "../../src/theme/theme.css";
import "../../src/theme/redesign.css";

function expect(check: unknown, why: string) { if (!check) throw new Error(why); }
async function until<T>(read: () => T | null | undefined | false, why: string) {
  for (let n = 0; n < 180; n++) { const value = read(); if (value) return value; await new Promise(r => setTimeout(r, 20)); }
  throw new Error(why);
}
const button = (label: string) => [...document.querySelectorAll<HTMLButtonElement>("button")]
  .find(el => (el.getAttribute("aria-label") || el.textContent.trim()) === label);
function click(el?: HTMLElement | null) { if (!el) throw new Error("Missing control"); flushSync(() => el.click()); }

async function check() {
  const now = "2026-12-11T14:02:00Z";
  const orbits = Array.from({ length: 22 }, (_, index) => ({
    id: `orbit-${index}`, name: `Orbit ${String(index + 1).padStart(2, "0")}`, role: "Research", color: "#7da9ce",
    personality: "Calm", instructions: "", tasks: "Help", model: "demo", providerId: "demo", autonomy: "ask",
    toolGrants: [], projectIds: [], enabled: true,
  }));
  localStorage.setItem("solar.preview.v1", JSON.stringify({
    schemaVersion: 3, orbits, providers: [{ id: "demo", name: "Demo", kind: "openai", baseUrl: "https://example.test", models: ["demo"], connected: true }],
    projects: [], sharedFolders: [], conversations: orbits.map(orbit => ({ id: `chat-${orbit.id}`, title: orbit.name, orbitIds: [orbit.id], leadOrbitId: orbit.id, mainThread: true, createdAt: now })),
    routines: [], tasks: [{ id: "task-1", conversationId: "chat-orbit-0", orbitId: "orbit-0", status: "running", summary: "Working", createdAt: now }],
    approvals: [], memories: [], skills: [], messages: [], mcpServers: [], sharingOrbitIds: [], threadTasks: {},
    settings: { onboardingComplete: true, reducedMotion: true, soundEffects: false },
  }));
  const { App } = await import("../../src/App");
  const root = createRoot(document.getElementById("root")!);
  flushSync(() => root.render(<App />));
  await until(() => button("Chat with Orbit 01"), "Orbit list did not load");
  expect(!button("Your Orbits"), "Your Orbits page is still in the sidebar");
  expect(document.querySelector(".sidebar-chat-heading")?.textContent === "Orbits", "Sidebar section was not renamed to Orbits");
  expect(button("New Orbit"), "Missing New Orbit");
  expect(document.querySelectorAll(".sidebar-orbit-row").length === 22, "Long Orbit list did not render every row");
  const scroller = document.querySelector<HTMLElement>(".sidebar-scroll");
  expect(scroller && scroller.scrollHeight > scroller.clientHeight, "Sidebar did not scroll with 20+ Orbits");
  expect(document.querySelector('[aria-label="Chat with Orbit 01"] .tiny-dot')?.getAttribute("title") === "Working", "Working status tooltip missing");
  click(button("Actions for Orbit 02"));
  const items = [...document.querySelectorAll('[role="menuitem"]')].map(item => item.textContent?.trim());
  expect(["Edit Orbit", "Threads", "Export profile", "Pause", "Remove"].every(label => items.includes(label)), `Orbit menu missing actions: ${items.join(", ")}`);
  click(button("New Orbit"));
  await until(() => button("Create Orbit") && button("Import an Orbit profile"), "Create sheet did not open");
  click(button("Create Orbit"));
  await until(() => document.querySelector('[role="dialog"]')?.textContent?.includes("Create Orbit"), "Create Orbit form did not open");
  root.unmount();
}

void check().then(() => { document.body.dataset.testResult = "passed"; }, error => { document.body.dataset.testResult = String(error); });
