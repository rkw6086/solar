import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import "../../src/styles.css";

const pause = (ms = 10) => new Promise(resolve => setTimeout(resolve, ms));
function expect(ok: unknown, message: string) { if (!ok) throw new Error(message); }
async function until(check: () => unknown, message: string, attempts = 200) {
  for (let attempt = 0; attempt < attempts; attempt++) {
    if (check()) return;
    await pause();
  }
  throw new Error(message);
}
const button = (label: string) => [...document.querySelectorAll<HTMLButtonElement>("button")]
  .find(el => (el.getAttribute("aria-label") ?? el.textContent.trim()) === label);
function click(label: string) {
  const el = button(label);
  if (!el || el.disabled) throw new Error("Missing or disabled button " + label);
  flushSync(() => el.click());
}
const browser = () => document.querySelector<HTMLSelectElement>(".tunnel-picker select")!;
const profile = () => document.querySelector<HTMLSelectElement>(".tunnel-profile select")!;
const confirm = () => document.querySelector<HTMLInputElement>(".tunnel-profile input[type=checkbox]")!;
function setField(field: HTMLInputElement | HTMLSelectElement, value: string) {
  const select = field instanceof HTMLSelectElement;
  const proto = select ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
  Object.getOwnPropertyDescriptor(proto, "value")!.set!.call(field, value);
  flushSync(() => field.dispatchEvent(new Event(select ? "change" : "input", { bubbles: true })));
}

async function check() {
  const sprite = { spriteId: "nova", hostId: "work", name: "Nova", hostName: "Work Mac", role: "Research",
    color: "#d967a3", online: true };
  const oneClick = "Open browser through Work Mac";
  const stop = "Stop browser tunnel";
  const choose = "Choose a browser and profile";
  const open = "Open browser";
  const close = async () => { click(stop); await until(() => !button(stop), "Tunnel did not disconnect"); };
  let enabled = false, viewer = true, status: Record<string, unknown> = { active: false };
  let browsers = [{ id: "zen", name: "Zen", isDefault: true }];
  let resume: (() => void) | undefined;
  let finishSetup: (() => void) | undefined;
  let cancelSetup: (() => void) | undefined;
  let stall = false;
  let hold = false, failed = false, checks = 0, views = 0, stops = 0, history = 0;
  const opened: Record<string, unknown>[] = [];
  const saved = new Map<string, string>();
  const named = new Map<string, string>();
  const scope = (args: Record<string, unknown>) => [args.hostId, args.spriteId, args.browserId].join("/");
  let removed = false, leaked = false;
  let serial = 0;
  Object.assign(window, { isTauri: true, __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} }, __TAURI_INTERNALS__: {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback: () => ++serial, unregisterCallback() {},
    async invoke(command: string, args: Record<string, unknown> = {}) {
      if (command.startsWith("relay_") && /Research desk|existing-local|newName|profileId/.test(JSON.stringify(args))) leaked = true;
      switch (command) {
        case "plugin:event|listen": return args.handler;
        case "relay_remote_history":
          history++;
          return { conversationId: "chat", messages: [], tasks: [], approvals: [], browserEnabled: viewer,
            terminalEnabled: true, tunnelEnabled: enabled };
        case "open_viewer": views++; return;
        case "tunnel_browsers":
          checks++;
          if (hold) await new Promise<void>(resolve => { resume = resolve; });
          return browsers;
        case "tunnel_profiles": {
          const profiles = [{ id: "default", name: "Solar work profile", kind: "work" }];
          const name = named.get(scope(args));
          if (name) profiles.push({ id: "work-new", name, kind: "work" });
          if (args.browserId === "chrome" && !removed) {
            profiles.push({ id: "existing-local", name: "Personal", kind: "existing" });
          }
          return { profiles, selectedId: saved.get(scope(args)) ?? "default" };
        }
        case "tunnel_open":
          opened.push(args);
          if (failed) throw "The host denied this tunnel.";
          if (stall) {
            status = { active: true, browser: "Zen" };
            await new Promise<void>(resolve => { cancelSetup = resolve; });
            throw "Setup interrupted.";
          }
          if (opened.length === 1) await new Promise<void>(resolve => { finishSetup = resolve; });
          if (args.profileId === "new") named.set(scope(args), String(args.newName));
          saved.set(scope(args), args.profileId === "new" ? "work-new" : String(args.profileId));
          return status = { active: true, browser: args.browserId === "zen" ? "Zen" : "Chrome",
            personal: args.profileId === "existing-local", spriteId: sprite.spriteId, hostId: sprite.hostId };
        case "tunnel_status": return status;
        case "tunnel_stop": stops++; return status = { active: false };
        default: return null;
      }
    },
  } });
  const { RemoteChat } = await import("../../src/components/RemoteChat");
  const { BrowserTunnelProvider, BrowserTunnelStatus } = await import("../../src/components/BrowserTunnel");
  const root = createRoot(document.getElementById("root")!);
  let key = 0;
  async function show(mode: "desktop" | "offline" | "mobile" | "team" | "container" | "away" = "desktop") {
    const before = history;
    flushSync(() => root.render(<BrowserTunnelProvider>
      <div className="topbar"><div className="topbar-actions"><BrowserTunnelStatus sprites={[sprite]} /></div></div>
      {mode !== "away" && <div style={{ width: 440 }}><RemoteChat key={++key}
        sprite={{ ...sprite, online: mode !== "offline", kind: mode === "team" ? "team" : undefined, container: mode === "container" }}
        hostSprites={[sprite]} onBack={() => {}} onOpenDiffs={() => {}}
        mobile={mode === "mobile" ? { relayOnline: true, backToInbox: true, enterToSend: true, onThread() {} } : undefined} /></div>}
    </BrowserTunnelProvider>));
    if (mode !== "offline" && mode !== "away") {
      await until(() => history > before && document.querySelector(".chat-welcome"), "Missing chat history");
    }
  }

  await show();
  expect(!button(oneClick) && !checks, "Browser viewer grant alone offered a tunnel");
  click("Open Nova’s browser");
  expect(views === 1 && !opened.length, "Existing viewer was replaced");
  enabled = true;
  for (const mode of ["mobile", "container", "team", "offline"] as const) {
    await show(mode);
    expect(!button(oneClick) && !checks, "Tunnel exposed in " + mode);
  }
  await show();
  expect(button("Open Nova’s browser") && !checks, "New access replaced viewer or scanned before user intent");
  const header = document.querySelector<HTMLElement>(".chat-header")!;
  expect(header.scrollWidth <= header.clientWidth, "Browser controls overflowed the chat");
  click(oneClick);
  await until(() => finishSetup, "Default browser was not requested");
  expect(!document.querySelector(".tunnel-alert"), "First-launch help appeared before the browser could start");
  await until(() => document.querySelector(".tunnel-alert")?.textContent?.includes("first-launch"),
    "No guidance during first launch", 800);
  finishSetup!();
  await until(() => button(stop), "One-click launch did not connect");
  expect(!document.querySelector(".tunnel-alert"), "Connected browser still shows first-launch help");
  expect(opened.length === 1 && opened[0]?.browserId === "zen" && opened[0]?.profileId === "default" && opened[0]?.spriteId === sprite.spriteId
    && opened[0]?.hostId === sprite.hostId && button(oneClick)?.disabled, "Launch lost scope or allowed duplicate sessions");
  await show("away");
  expect(document.querySelector(".tunnel-status")?.textContent?.includes("Zen via Work Mac"), "No active session away from chat");
  click(stop);
  await until(() => !button(stop), "Stop did not update global status");
  viewer = false;
  browsers = [{ id: "zen", name: "Zen", isDefault: false }];
  await show();
  expect(!button("Open Nova’s browser"), "Tunnel enabled viewer control");
  click(oneClick);
  await until(() => browser()?.value === "zen" && profile()?.value === "default", "Unsupported default did not offer installed browsers");
  expect(document.querySelector(".tunnel-picker")?.textContent?.includes("Safari") && opened.length === 1,
    "Unsupported default launched silently");
  click(open);
  await until(() => button(stop), "Alternative browser did not connect");
  expect(opened[1]?.browserId === "zen" && stops === 1, "Explicit selection used the wrong browser");
  status = { active: false, error: "The host stopped sharing." };
  document.dispatchEvent(new Event("visibilitychange"));
  await until(() => !button(stop) && document.querySelector(".tunnel-alert")?.textContent?.includes("stopped sharing"),
    "Host disconnection was not reflected after returning");
  click("Dismiss browser tunnel notice");
  browsers = [];
  click(choose);
  await until(() => document.querySelector(".tunnel-picker")?.textContent?.includes("Install Firefox"), "No installation help");
  click("Close dialog");
  status = { active: false };
  browsers = [{ id: "zen", name: "Zen", isDefault: true }];
  failed = true;
  click(oneClick);
  await until(() => document.querySelector(".tunnel-alert")?.textContent?.includes("denied"), "Host refusal was hidden");
  click("Dismiss browser tunnel notice");
  failed = false;
  hold = true;
  click(oneClick);
  await until(() => resume, "No browser discovery pending");
  await show("away");
  resume!();
  await pause(50);
  expect(opened.length === 3 && !button(stop), "Leaving a chat during discovery started a browser");

  hold = false;
  browsers = [{ id: "zen", name: "Zen", isDefault: true }, { id: "chrome", name: "Chrome", isDefault: false }];
  await show();
  click(choose);
  await until(() => profile()?.value === "default", "No profile selector for supported browser");
  setField(profile(), "new");
  const field = document.querySelector<HTMLInputElement>(".tunnel-profile input[type=text]")!;
  expect(button("Create and open")?.disabled, "Empty name accepted");
  setField(field, "x".repeat(49));
  expect(button("Create and open")?.disabled, "Overlong name accepted");
  setField(field, "  Research desk  ");
  click("Create and open");
  await until(() => button(stop), "New Solar profile did not launch");
  expect(opened.at(-1)?.newName === "Research desk" && opened.at(-1)?.profileId === "new"
    && !opened.at(-1)?.personalConfirmed, "New profile lost its name or used personal consent");
  await close();
  await show();
  click(oneClick);
  await until(() => button(stop), "Saved Solar profile did not launch directly");
  expect(opened.at(-1)?.profileId === "work-new", "Default launch forgot the named profile");
  await close();
  sprite.spriteId = "luna";
  await show();
  click(oneClick);
  await until(() => button(stop), "Another Sprite could not connect");
  expect(opened.at(-1)?.profileId === "default", "Another Sprite inherited the selected profile");
  await close();
  sprite.spriteId = "nova";
  sprite.hostId = "second";
  await show();
  click(oneClick);
  await until(() => button(stop), "Another host could not connect");
  expect(opened.at(-1)?.profileId === "default", "Another host inherited the selected profile");
  await close();
  sprite.hostId = "work";
  await show();
  click(choose);
  await until(() => profile()?.value === "work-new", "Picker forgot this browser’s last selection");
  setField(browser(), "chrome");
  await until(() => profile()?.value === "default" && profile().textContent?.includes("Personal"),
    "Switching browsers did not replace the profile inventory");
  setField(profile(), "existing-local");
  expect(button(open)?.disabled && document.querySelector(".tunnel-personal")?.textContent?.includes("all Chrome windows"),
    "Personal profile lacks explicit consent or all-window disclosure");
  flushSync(() => confirm().click());
  setField(profile(), "default");
  setField(profile(), "existing-local");
  expect(!confirm().checked && button(open)?.disabled, "Confirmation survived a profile change");
  flushSync(() => confirm().click());
  click(open);
  await until(() => button(stop), "Existing profile did not open");
  expect(opened.at(-1)?.browserId === "chrome" && opened.at(-1)?.profileId === "existing-local"
    && opened.at(-1)?.personalConfirmed === true && !opened.at(-1)?.newName, "Launch lost personal confirmation");
  await close();
  expect(document.querySelector(".tunnel-alert")?.textContent?.includes("Quit and reopen Chrome"), "Missing reconnect guidance");
  click("Dismiss browser tunnel notice");
  browsers = [{ id: "chrome", name: "Chrome", isDefault: true }];
  const count = opened.length;
  click(oneClick);
  await until(() => profile()?.value === "existing-local" && confirm(), "Previous personal profile did not ask for confirmation");
  expect(button(open)?.disabled && !confirm().checked && opened.length === count, "Existing profile launched without new consent");
  click("Cancel");
  removed = true;
  click(oneClick);
  await until(() => profile()?.value === "" && button(open)?.disabled, "Missing saved profile fell back silently");
  expect(opened.length === count && !leaked, "Profile discovery started the wrong browser or passed private data to the Relay");
  click("Cancel");
  browsers = [{ id: "zen", name: "Zen", isDefault: true }];
  stall = true;
  click(oneClick);
  await until(() => cancelSetup && button("Cancel browser connection"), "Could not cancel a pending connection");
  click("Cancel browser connection");
  await until(() => !document.querySelector(".tunnel-status"), "Browser setup did not cancel");
  cancelSetup!();
  await pause(50);
  expect(!status.active && !document.querySelector(".tunnel-alert") && !button(oneClick)?.disabled,
    "Late startup response overrode cancellation");
  root.unmount();
}
void check().then(() => { document.body.dataset.testResult = "passed"; },
  error => { document.body.dataset.testResult = error.stack ?? String(error); });
