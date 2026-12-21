import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import "../../src/styles.css";

const expect = (ok: unknown, why: string) => { if (!ok) throw new Error(why); };
async function wait<T>(read: () => T, why: string) {
  for (let i = 0; i < 180; i++) {
    const value = read();
    if (value) return value;
    await new Promise(resolve => setTimeout(resolve, 15));
  }
  throw new Error(why);
}
const button = (name: string) => [...document.querySelectorAll<HTMLButtonElement>("button")]
  .find(b => (b.getAttribute("aria-label") || b.textContent.trim()) === name);
const panel = () => document.querySelector<HTMLElement>(".mobile-vpn");
const pick = () => document.querySelector<HTMLSelectElement>(".mobile-vpn select");
const click = (el: HTMLElement) => flushSync(() => el.click());
const activate = async (label: string) => click(await wait(() => button(label), "Missing " + label));
const on = "Turn on VPN and open browser";

async function run() {
  const base = { hostId: "office", spriteId: "halo", name: "Halo", hostName: "Work Mac", online: true, role: "Assistant", color: "#c5a383" };
  const sprites = [base, { ...base, hostId: "studio", name: "Nova" }, { ...base, spriteId: "worker", container: true }];
  const target = { hostId: base.hostId, spriteId: base.spriteId, browser: "com.chrome", browserName: "Chrome", spriteName: base.name };
  const off = { active: false, connecting: false };
  const connecting = { ...target, active: false, connecting: true };
  const connected = { ...target, active: true, connecting: false };
  let status = off;
  let grant = false;
  let version = 0;
  let start = "denied";
  let finish: ((value: typeof connected) => void) | undefined;
  const vpn: Array<{ command: string; args: Record<string, unknown> }> = [];
  const calls = (command: string) => vpn.filter(row => row.command === "android_vpn_" + command);
  const platform = (name: string) => Object.defineProperty(navigator, "userAgent", { value: name, configurable: true });
  let callback = 0;
  Object.assign(window, { isTauri: true, __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} }, __TAURI_INTERNALS__: {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback() { return ++callback; }, unregisterCallback() {},
    async invoke(command: string, args: Record<string, unknown> = {}) {
      if (command.startsWith("android_vpn_")) vpn.push({ command, args });
      if (command === "android_vpn_status") return status;
      if (command === "android_vpn_browsers") return { supported: true, browsers: [
        { id: "com.chrome", name: "Chrome", isDefault: false },
        { id: "com.test.beta", name: "Test Beta", isDefault: true },
      ] };
      if (command === "android_vpn_start") {
        if (start === "denied") throw new Error("VPN permission declined.");
        status = connecting;
        if (start === "delayed") return await new Promise<typeof connected>(resolve => { finish = resolve; });
        return status;
      }
      if (command === "android_vpn_stop") return status = off;
      if (command === "plugin:event|listen") return args.handler;
      if (command === "take_android_widget_target") return {};
      if (command === "relay_pairing_status") return { state: "connected", paired: true, url: "https://fixture.invalid", deviceId: "mobile", role: "client" };
      if (command === "relay_remote_sprites") return sprites;
      if (command === "relay_remote_resources") return { items: [] };
      if (command === "relay_remote_history") return { conversationId: "main", messages: [], tasks: [], approvals: [], tunnelEnabled: grant };
      return null;
    },
  } });
  platform("iPhone");
  const { MobileApp } = await import("../../src/components/MobileApp");
  const root = createRoot(document.getElementById("root")!);
  function show(sprite: typeof base, fresh = false) {
    const hash = "#relay-mobile/chat/" + sprite.hostId + "/" + sprite.spriteId;
    history.replaceState({}, "", hash);
    if (fresh) version++;
    flushSync(() => root.render(<div style={{ width: 320 }}><MobileApp key={version} routeHash={hash} /></div>));
  }
  const details = () => activate("View shared Sprite details");
  const vpnPanel = async () => { await details(); await activate("Browser VPN"); };
  show(base);
  await details();
  expect(!button("Browser VPN") && !vpn.length, "Android VPN surfaced on iOS");
  platform("Android Solar WebView");
  show(sprites[2], true);
  await details();
  expect(!button("Browser VPN"), "Docker Sprite exposed a browser VPN");
  show(base, true);
  await vpnPanel();
  await wait(() => panel()?.textContent?.includes("Relay sharing"), "Missing host grant instructions");
  expect(!calls("browsers").length && !calls("start").length, "Missing grant still prompted for a browser");
  grant = true;
  show(base, true);
  await vpnPanel();
  const selector = await wait(pick, "Missing browser picker");
  expect(selector.value === "com.test.beta" && !calls("start").length, "Opening VPN should select the default without starting it");
  expect(panel()!.textContent!.includes("one VPN") && panel()!.textContent!.includes("proxy"), "Missing network scope");
  expect(panel()!.scrollWidth <= panel()!.clientWidth + 1, "Browser VPN overflows the Sprite panel");
  selector.value = "com.chrome";
  flushSync(() => selector.dispatchEvent(new Event("change", { bubbles: true })));
  await activate(on);
  await wait(() => panel()?.textContent?.includes("VPN permission declined"), "Permission refusal was hidden");
  const args = calls("start")[0].args;
  expect(args.browser === "com.chrome" && args.hostId === "office" && args.spriteId === "halo" && calls("start").length === 1,
    "Browser or Sprite selection was lost, or permission was automatically retried");
  start = "delayed";
  await activate(on);
  expect(calls("start")[1]?.args.browser === "com.chrome", "Retry changed the selected browser");
  window.dispatchEvent(new Event("focus"));
  await activate("Cancel connection");
  await wait(() => calls("stop").length === 1 && pick(), "Connecting VPN was not stopped");
  finish!(connected);
  await new Promise(resolve => setTimeout(resolve, 80));
  expect(!button("Turn off VPN"), "A stale start reply revived the cancelled VPN");
  start = "ready";
  await activate(on);
  await wait(() => button("Cancel connection"), "Missing connection status");
  status = connected;
  document.dispatchEvent(new Event("visibilitychange"));
  await wait(() => button("Turn off VPN"), "Returning from the browser did not update connection state");
  show(sprites[1]);
  await vpnPanel();
  expect(!button(on) && panel()?.textContent?.includes("Halo"), "The same Sprite ID on another host silently changed the target");
  window.dispatchEvent(new Event("offline"));
  await activate("Stop Halo’s VPN");
  await wait(() => calls("stop").length === 2 && !button("Stop browser VPN"), "Cannot stop a VPN while offline");
  expect(calls("stop").every(call => call.args.hostId === "office" && call.args.spriteId === "halo"), "Stop targets the wrong host");
  window.dispatchEvent(new Event("online"));
  status = connected;
  show(base, true);
  await activate("Stop browser VPN");
  await wait(() => !button("Stop browser VPN"), "App-wide stop left stale status");
  root.unmount();
}

void run().then(() => { document.body.dataset.testResult = "passed"; },
  error => { document.body.dataset.testResult = error.stack ?? String(error); });
