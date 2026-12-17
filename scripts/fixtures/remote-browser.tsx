import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import "../../src/styles.css";
import "../../src/components/mobileApp.css";

const pause = (ms = 10) => new Promise(resolve => setTimeout(resolve, ms));
function expect(ok: unknown, why: string) { if (!ok) throw new Error(why); }
async function until(check: () => unknown, why: string) {
  for (let i = 0; i < 200; i++) {
    if (check()) return;
    await pause();
  }
  throw new Error(why);
}
const button = (label: string) => [...document.querySelectorAll("button")]
  .find(node => (node.getAttribute("aria-label") ?? node.textContent.trim()) === label);
function click(label: string) {
  const control = button(label);
  if (!control || control.disabled) throw new Error("Missing or disabled control " + label);
  flushSync(() => control.click());
}

async function check() {
  const sprite = { spriteId: "halo", hostId: "office", hostName: "Work Mac", name: "Halo",
    color: "#e3b473", role: "Researcher", online: true };
  const task = { id: "run", spriteId: sprite.spriteId, conversationId: "main", status: "waiting" };
  const approval = { id: "request", spriteId: sprite.spriteId, taskId: task.id, tool: "browser_handoff",
    arguments: { reason: "Please sign in to see this report." } };
  const second = { id: "two", title: "New tab", active: true };
  const first = { id: "one", title: "example.test", active: true };
  const original = { origin: "https://example.test", url: "https://example.test/login?private=query#fragment",
    canGoBack: true, canGoForward: false };
  const standard = { id: "default", name: "Default", active: true };
  const work = { id: "work", name: "Work", active: false };
  const frame = { ...original, tabs: [first], documentId: "1", width: 1280, height: 720,
    engine: "chrome", ephemeral: false, profiles: [standard],
    jpeg: document.createElement("canvas").toDataURL("image/jpeg").split(",")[1] };
  const events: Record<string, unknown>[] = [];
  const approvals: string[] = [];
  let nextId = 0, opened = 0, released = 0, frames = 0, sequence = 1;
  let pending = true, invalid = false, active = false, reject = false;
  Object.assign(window, { isTauri: true, __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} }, __TAURI_INTERNALS__: {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback() { return ++nextId; }, unregisterCallback() {},
    async invoke(command: string, args: Record<string, any> = {}) {
      if (command === "plugin:event|listen") return args.handler;
      if (command === "relay_remote_history") return { conversationId: "main", messages: [], tasks: [task],
        approvals: pending ? [approval] : [], browserEnabled: true, terminalEnabled: true };
      if (command.startsWith("browser_") || command === "relay_remote_send" || command === "report_diagnostic") invalid = true;
      if (command !== "relay_remote_browser" && command !== "relay_remote_approval") return null;
      if (args.spriteId !== sprite.spriteId || args.hostId !== sprite.hostId || active) invalid = true;
      if (command === "relay_remote_approval") {
        if (!released || opened !== released || !args.allow || args.approvalId !== approval.id) invalid = true;
        approvals.push(args.approvalId);
        pending = false;
        return;
      }
      active = true;
      try {
        const action = args.action;
        await pause(5);
        if (action.kind === "open") {
          if (action.approvalId !== (pending ? approval.id : undefined)) invalid = true;
          sequence = 1;
          return { lease: "lease-" + (++opened), frame };
        }
        if (action.lease !== "lease-" + opened) invalid = true;
        if (action.kind === "release") { released++; return; }
        if (action.kind === "frame") { frames++; return frame; }
        if (action.kind !== "input" || action.sequence !== sequence++ || action.documentId !== frame.documentId) invalid = true;
        const event = action.event;
        events.push(event);
        if (reject) throw new Error("private unknown failure");
        switch (event.kind) {
          case "newTab": Object.assign(frame, { tabs: [{ ...first, active: false }, second], origin: "null", url: "about:blank" }); break;
          case "selectTab":
            if (event.id !== first.id) invalid = true;
            Object.assign(frame, original, { tabs: [first, { ...second, active: false }] }); break;
          case "closeTab":
            if (event.id !== second.id) invalid = true;
            frame.tabs = [first]; break;
          case "newProfile":
            if (event.name !== "Work") invalid = true;
            Object.assign(frame, { tabs: [second], profiles: [{ ...standard, active: false }, { ...work, active: true }],
              origin: "null", url: "about:blank" });
            break;
          case "selectProfile":
            if (event.id !== standard.id) invalid = true;
            Object.assign(frame, original, { tabs: [first], profiles: [standard, work] });
            break;
          case "closeProfile":
            if (event.id !== work.id) invalid = true;
            frame.profiles = [standard];
            break;
          case "back": frame.canGoForward = true; break;
          case "navigate":
            if (event.url.includes("no-site")) throw new Error("Browser [navigation_dns] private URL");
            frame.url = event.url;
            frame.origin = new URL(event.url).origin;
            break;
          case "text": case "key": case "scroll": return;
        }
        frame.documentId = String(Number(frame.documentId) + 1);
      } finally { active = false; }
    },
  } });

  const { RemoteChat } = await import("../../src/components/RemoteChat");
  const root = createRoot(document.getElementById("root")!);
  function render(phone = false, online = true, team = false) {
    const options = { relayOnline: online, backToInbox: true, onThread() {}, enterToSend: true };
    const target = team ? { ...sprite, kind: "team" as const, spriteIds: [sprite.spriteId] } : sprite;
    flushSync(() => root.render(<StrictMode><div className={phone ? "mobile-companion" : ""}>
      <RemoteChat key={String(phone) + String(team)} hostSprites={[]} sprite={target}
        onBack={() => {}} mobile={phone ? options : undefined} /></div></StrictMode>));
  }
  const view = () => document.querySelector<HTMLCanvasElement>(".browser-viewport canvas:not([hidden])");
  const visible = () => until(view, "Missing remote page");
  const address = () => document.querySelector<HTMLInputElement>(".browser-address input")!;
  async function navigate(label: string, url?: string) {
    const before = events.length;
    if (url) address().value = url;
    click(label);
    await until(() => events.length === before + 1 && address() && !address().disabled, "No refresh after " + label);
  }
  render(false, true, true);
  await until(() => document.querySelector(".approval-card"), "Missing team approval");
  expect(!button("Take over") && !button("Open Halo’s browser"), "Browser available on a team");
  render();
  await until(() => button("Take over"), "Missing desktop Take over");
  expect(!opened && !button("Allow once"), "Handoff bypass");
  click("Open Halo’s browser");
  await visible();
  expect(button("Close tab 1")?.disabled && button("Forward")?.disabled && document.querySelector("#browser-title")?.textContent?.includes(sprite.hostName)
    && address().value === "https://example.test/login" && !document.body.innerHTML.includes("private=query"), "Unexpected initial toolbar");
  for (const invalidUrl of ["about:blank", "file:///tmp/test", "https://user:password@example.test"]) {
    address().value = invalidUrl;
    click("Go to address");
    expect(document.querySelector(".browser-warning") && !events.length && view(), "Unsafe URL accepted or closed preview");
  }
  await navigate("New tab");
  await until(() => document.activeElement === address(), "New tab did not focus the address");
  expect(address().value === "" && !button("Close tab 2")?.disabled, "Blank tab was not usable");
  await navigate("Go to address", "no-site.example");
  expect(document.querySelector(".browser-warning")?.textContent?.includes("DNS") &&
    !document.body.textContent?.includes("private URL") && !released, "Classified rejection exposed sensitive details or closed browser");
  await navigate("Go to address", "solar.example/signin?private=query");
  expect(events.at(-1)?.url === "https://solar.example/signin?private=query" && address().value === "https://solar.example/signin",
    "HTTPS default or address sanitization failed");
  await navigate("Go to address", "http://solar.example");
  expect(events.at(-1)?.url === "http://solar.example/", "Explicit HTTP address rejected");
  await navigate("example.test");
  await navigate("Close tab 2");
  await navigate("Back");
  await navigate("Forward");
  await navigate("Reload");
  expect(address().value === "https://example.test/login" && frames >= events.length && events.map(item => item.kind).join(",")
    === "newTab,navigate,navigate,navigate,selectTab,closeTab,back,forward,reload", "Incorrect navigation or stale address");
  click("Browser profile, Default");
  expect(!button("Remove Default") && document.querySelector(".browser-profile-picker")?.textContent?.includes("Chrome"),
    "Default profile was removable or engine missing");
  document.querySelector<HTMLInputElement>(".browser-profile-picker input")!.value = " Work ";
  await navigate("Add profile");
  expect(address().value === "", "New profile did not start blank");
  click("Browser profile, Work");
  expect(document.querySelector(".browser-profile-picker")?.textContent?.includes("Extra profiles last"),
    "Selecting an extra profile changed the default profile lifespan");
  await navigate("Default");
  expect(address().value === "https://example.test/login", "Switching profiles did not restore the original tab");
  click("Browser profile, Default");
  click("Remove Work");
  expect(document.querySelector(".browser-profile-picker")?.textContent?.includes("deletes its session"), "Missing profile deletion warning");
  click("Cancel");
  expect(events.at(-1)?.kind === "selectProfile", "Cancel removed a profile");
  click("Remove Work");
  await navigate("Remove profile");
  expect(events.at(-1)?.kind === "closeProfile", "Profile removal was not submitted");
  click("Close browser view");
  await until(() => released === 1, "Dismissal did not release lease");
  expect(!approvals.length, "Dismissal approved handoff");

  const style = document.createElement("style");
  style.textContent = ".mobile-companion .browser-backdrop{width:320px;height:600px}";
  document.head.appendChild(style);
  render(true);
  await until(() => button("Take over"), "Missing mobile Take over");
  click("Take over");
  await visible();
  const panel = document.querySelector<HTMLElement>(".browser-panel")!;
  expect(panel.clientWidth === 320 && panel.scrollWidth <= panel.clientWidth && view()!.clientWidth > 300 && view()!.clientHeight > 160,
    "Toolbar or live page does not fit a narrow phone");
  click("Zoom in");
  expect(view()!.clientWidth > 600, "Mobile zoom did not enlarge the page");
  click("Fit page");
  const draft = document.querySelector<HTMLInputElement>(".browser-typing input")!;
  draft.value = "not submitted";
  frame.url = "https://example.test/changed";
  await until(() => !draft.value, "Stale typing persisted across a document change");
  draft.value = "test input";
  click("Send text to page");
  click("Enter");
  click("Scroll down");
  click("Done and resume");
  await until(() => approvals.length === 1 && !view(), "Mobile handoff did not resume");
  expect(released === 2 && !draft.value && events.slice(-3).map(event => event.kind).join(",") === "text,key,scroll"
    && events.at(-3)?.text === "test input", "Input was lost, repeated or released out of order");
  await until(() => !button("Take over") && !button("Open Halo’s browser")?.disabled, "Approval did not complete");
  click("Open Halo’s browser");
  await visible();
  expect(button("Hand back"), "Manual takeover incorrectly resumed an approval");
  history.back();
  await until(() => released === 3 && !view(), "System back did not release");
  click("Open Halo’s browser");
  await visible();
  render(true, false);
  await until(() => released === 4 && !view() && !history.state?.solarMobileDialog, "Disconnect did not release");
  expect(button("Open Halo’s browser")?.disabled, "Offline browser enabled");

  render();
  await until(() => button("Open Halo’s browser"), "Missing desktop browser button");
  click("Open Halo’s browser");
  await visible();
  reject = true;
  const before = events.length;
  click("Reload");
  await until(() => released === 5 && !view(), "Failed input did not release");
  expect(!document.body.textContent?.includes("private unknown failure") && events.length === before + 1 && !invalid
    && approvals.length === 1, "Unsafe disclosure, replay, overlap, wrong destination or invalid sequence");
  root.unmount();
}
void check().then(() => { document.body.dataset.testResult = "passed"; }, error => { document.body.dataset.testResult = String(error); });
