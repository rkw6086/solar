import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { gesture } from "./browser-gesture";
import { browserViewer } from "./browser-viewer";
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
  const frame = { ...original, tabs: [first], documentId: "1", width: 1280, height: 720, clipboardEnabled: true,
    engine: "chrome", ephemeral: false, profiles: [standard], browserVersion: "150.0.1",
    jpeg: document.createElement("canvas").toDataURL("image/jpeg").split(",")[1] };
  const events: Record<string, unknown>[] = [];
  let cursor = "pointer", clipboard = "", clipboardImage = false, delayPaste = false;
  let resumeRead: () => void;
  const png = document.createElement("canvas").toDataURL().split(",")[1];
  Object.defineProperty(navigator, "platform", { value: "Linux" });
  Object.defineProperty(navigator, "clipboard", { value: {
    async read() {
      if (delayPaste) await new Promise<void>(resolve => { resumeRead = resolve; });
      return [{ types: ["image/png", "text/plain"], async getType() { return new Blob(["picture"], { type: "image/png" }); } }];
    },
    async writeText(value: string) { clipboard = value; },
    async write(items: ClipboardItem[]) { clipboardImage = (await items[0].getType("image/png")).size > 0; },
  } });
  const approvals: string[] = [];
  let nextId = 0, opened = 0, released = 0, frames = 0, sequence = 1;
  let streaming = false, minimized = false, unchanged = 0;
  let redirectOn = "", pageMenu = false;
  let pageId = frame.documentId, holdResize = false;
  let continueResize: () => void;
  function currentFrame() {
    return streaming ? { ...frame, pageId, paused: minimized, jpeg: minimized ? "" : frame.jpeg,
      frameId: minimized ? "paused" : frame.documentId + "-" + frame.width + "-" + frame.height,
      resizable: true, streamEnabled: true } : frame;
  }
  let pending = true, invalid = false, active = false, reject = false;
  const viewer = browserViewer({
    open(options) {
      if (options.kind !== "browser" || options.spriteId !== sprite.spriteId || options.hostId !== sprite.hostId
        || options.approvalId !== (pending ? approval.id : undefined)) invalid = true;
    },
    done() { invalid = true; },
    destroy() { if (active || opened !== released) invalid = true; },
  });
  Object.assign(window, { isTauri: true, __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} }, __TAURI_INTERNALS__: {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback() { return ++nextId; }, unregisterCallback() {},
    async invoke(command: string, args: Record<string, any> = {}) {
      if (viewer.handles(command)) return viewer.invoke(command, args);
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
          return { lease: "lease-" + (++opened), frame: currentFrame() };
        }
        if (action.lease !== "lease-" + opened) invalid = true;
        if (action.kind === "release") { released++; return; }
        if (action.kind === "frame") {
          frames++;
          const result = currentFrame();
          if (action.previous && !streaming) invalid = true;
          if ("frameId" in result && action.previous === result.frameId) { unchanged++; return null; }
          return result;
        }
        if (action.kind !== "input" || action.sequence !== sequence++ || action.documentId !== frame.documentId) invalid = true;
        const event = action.event;
        events.push(event);
        if (minimized && event.kind !== "setForeground") invalid = true;
        if (reject) throw new Error("private unknown failure");
        if (event.kind === redirectOn) {
          redirectOn = "";
          pageId = frame.documentId = String(Number(frame.documentId) + 1);
          frame.url = original.origin + "/after-" + event.kind;
          if (event.kind === "hover") throw "The page changed. Check the new page before entering more information.";
          throw new Error("Browser [document_changed] private redirect");
        }
        switch (event.kind) {
          case "setForeground":
            minimized = false;
            Object.assign(frame, event.enabled ? { foreground: true, tabs: [second], origin: "null", url: "about:blank" }
              : { foreground: false, tabs: [first], ...original });
            break;
          case "resize":
            if (!streaming || event.width < 320 || event.width > 2560 || event.height < 240 || event.height > 1600) invalid = true;
            if (holdResize) await new Promise<void>(resolve => { continueResize = resolve; });
            frame.documentId = String(Number(frame.documentId) + 1);
            frame.width = event.width;
            frame.height = event.height;
            return;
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
          case "hover": return { cursor };
          case "contextMenu": return { handled: pageMenu, media: true, link: true, selection: true, editable: true };
          case "copyLink": return { items: [{ mime: "text/plain", name: "", data: btoa("https://link.test/?private") }] };
          case "openLink":
            Object.assign(frame, { tabs: [{ ...first, active: false }, { ...second, title: "Details" }],
              origin: "https://link.test", url: "https://link.test/?private" });
            break;
          case "copy": return { items: [{ name: "", mime: "text/plain", data: btoa("fixture selection") }] };
          case "copyAt": return { items: [{ name: "sample.png", mime: "image/png", data: png }] };
          case "text": case "key": case "scroll": case "select": case "paste": return;
        }
        pageId = frame.documentId = String(Number(frame.documentId) + 1);
      } finally { active = false; }
    },
  } });

  const { RemoteChat } = await import("../../src/components/RemoteChat");
  const { readBrowserClipboard, ClipboardProblem } = await import("../../src/components/browserClipboard");
  const sample = new File(["movie data"], "sample.mov", { type: "video/quicktime" });
  const report = new File(["report"], "report.pdf", { type: "application/pdf" });
  const encoded = await readBrowserClipboard("test", true, [sample, report]);
  expect(encoded.length === 2 && encoded[0].mime === "video/quicktime" && atob(encoded[0].data) === "movie data"
    && encoded[1].name === "report.pdf", "Video or document paste lost its content");
  for (const invalid of [
    Array(9).fill(report), [new File(["invalid"], "../unsafe.png")], [new File(["invalid"], "run.exe")],
    [new File([new Uint8Array(10 * 1024 * 1024)], "large.mov"), report],
    [new File([new Uint8Array(1024 * 1024 + 1)], "", { type: "text/plain" })],
  ]) {
    const error = await readBrowserClipboard("test", true, invalid).catch(error => error);
    expect(error instanceof ClipboardProblem, "A clipboard size, type or file-count restriction was skipped");
  }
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
  expect(!button("Show on host"), "A legacy host exposed unsupported foreground controls");
  expect(document.querySelector(".browser-window") && !document.querySelector(".browser-backdrop"),
    "Desktop opened a modal instead of a dedicated remote browser window");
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
  expect(!button("Remove Default") && document.querySelector(".browser-profile-picker")?.textContent?.includes("Chrome 150.0.1"),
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
  const canvas = view()!;
  const rect = canvas.getBoundingClientRect();
  const pointer = (type: string, fraction: number) => canvas.dispatchEvent(new PointerEvent(type, {
    bubbles: true, pointerType: "mouse", pointerId: 1, isPrimary: true,
    clientX: rect.left + rect.width * fraction, clientY: rect.top + rect.height / 2,
  }));
  for (let n = 1; n <= 50; n++) pointer("pointermove", n / 100);
  await until(() => canvas.style.cursor === "pointer", "Missing page cursor");
  expect(events.filter(event => event.kind === "hover").length === 1 && Math.abs(Number(events.at(-1)?.x) - 640) < 4,
    "Hover requests were not coalesced");
  cursor = "url(https://unsafe.invalid), text";
  pointer("pointermove", 0.7);
  await until(() => canvas.style.cursor === "default", "An untrusted cursor escaped the keyword list");
  pointer("pointerdown", 0.2);
  pointer("pointermove", 0.7);
  pointer("pointerup", 0.8);
  pointer("click", 0.8);
  await until(() => events.at(-1)?.kind === "select", "Missing drag selection");
  expect(Math.abs(Number(events.at(-1)?.x) - 256) < 4 && Math.abs(Number(events.at(-1)?.endX) - 1024) < 4 &&
    !events.some(event => event.kind === "click"), "Selection clicked the page or mapped to incorrect coordinates");
  await gesture(button("Copy")!);
  await until(() => clipboard === "fixture selection", "Selection never reached the clipboard");
  pointer("contextmenu", 0.3);
  await until(() => button("Copy media or link"), "No media copy action");
  expect(!clipboardImage && !events.some(event => event.kind === "copyAt"), "Right-click wrote to the clipboard on its own");
  await gesture(button("Copy media or link")!);
  await until(() => clipboardImage, "Image copy did not use the device clipboard");
  // The context menu event rounds its client coordinates to a CSS pixel.
  expect(Math.abs(Number(events.at(-1)?.x) - 384) <= Math.ceil(canvas.width / rect.width), "Media copy missed the clicked item");
  expect(!events.some(event => event.kind === "contextMenu"), "Sent a new command to an older host");
  for (const kind of ["hover", "click", "reload"]) {
    const before = events.length;
    redirectOn = kind;
    if (kind === "reload") click("Reload");
    else pointer(kind === "hover" ? "pointermove" : "click", 0.45);
    await until(() => address()?.value === original.origin + "/after-" + kind, "Redirect did not refresh " + kind);
    expect(!released && !document.querySelector(".browser-warning") && events.length === before + 1,
      "A redirect replayed input, disconnected, or showed an error");
  }
  click("Close browser view");
  await until(() => released === 1, "Dismissal did not release lease");
  expect(!approvals.length, "Dismissal approved handoff");

  const style = document.createElement("style");
  style.textContent = ".mobile-companion .browser-backdrop{width:320px;height:600px}";
  document.head.appendChild(style);
  render(true);
  await until(() => button("Take over"), "Missing mobile Take over");
  Object.assign(frame, { contextMenuEnabled: true });
  click("Take over");
  await visible();
  const panel = document.querySelector<HTMLElement>(".browser-panel")!;
  expect(panel.clientWidth === 320 && panel.scrollWidth <= panel.clientWidth && view()!.clientWidth > 300 && view()!.clientHeight > 160,
    "Toolbar or live page does not fit a narrow phone");
  click("Zoom in");
  expect(view()!.clientWidth > 600, "Mobile zoom did not enlarge the page");
  click("Fit page");
  const mobileCanvas = view()!;
  const edge = mobileCanvas.getBoundingClientRect();
  const nearCorner = { bubbles: true, pointerType: "touch", isPrimary: true, pointerId: 5,
    clientX: edge.right - 2, clientY: edge.bottom - 2 };
  const rightClick = () => mobileCanvas.dispatchEvent(new MouseEvent("contextmenu", nearCorner));
  const menu = () => document.querySelector<HTMLElement>(".browser-page-menu");
  mobileCanvas.dispatchEvent(new PointerEvent("pointerdown", nearCorner));
  await until(menu, "Long press did not open page actions");
  rightClick(); // Some phones deliver both touch and contextmenu for the same gesture.
  mobileCanvas.dispatchEvent(new PointerEvent("pointerup", nearCorner));
  mobileCanvas.dispatchEvent(new MouseEvent("click", nearCorner));
  await pause(55);
  const bounds = panel.getBoundingClientRect(), placement = menu()!.getBoundingClientRect();
  expect(placement.left >= bounds.left && placement.top >= bounds.top && placement.right <= bounds.right &&
    placement.bottom <= bounds.bottom && button("Open link in new tab")!.clientHeight >= 44,
    "The menu was clipped or touch targets were too small");
  expect(events.filter(event => event.kind === "contextMenu").length === 1 && events.at(-1)?.kind === "contextMenu"
    && ["Copy media", "Copy selection", "Copy link address", "Paste", "Select all", "Back", "Reload"]
      .every(label => [...menu()!.querySelectorAll("button")].some(el => el.textContent === label)),
    "One long press produced duplicate input or missed page actions");
  click("Copy link address");
  expect(events.at(-1)?.kind === "contextMenu", "A synthetic click wrote to the clipboard");
  await gesture(button("Copy link address")!);
  await until(() => !menu() && clipboard === "https://link.test/?private", "Could not copy the link");
  expect(!document.body.innerHTML.includes("link.test/?private"), "Copied link leaked into the viewer");
  mobileCanvas.dispatchEvent(new PointerEvent("pointerdown", { ...nearCorner, button: 2, pointerType: "mouse" }));
  rightClick();
  await until(menu, "Right-click did not open page actions");
  menu()!.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, key: "Escape" }));
  await until(() => !menu() && view(), "Escape dismissed the whole viewer");
  rightClick();
  await until(menu, "Could not reopen page actions");
  document.querySelector<HTMLElement>(".browser-menu-shade")!.click();
  await until(() => !menu(), "Outside click did not dismiss page actions");
  const beforeMenu = events.length;
  pageMenu = true;
  rightClick();
  await until(() => events.length > beforeMenu && !active, "The site never saw its right-click");
  expect(!menu() && events.at(-1)?.kind === "contextMenu", "Solar overlaid the site’s own context menu");
  pageMenu = false;
  rightClick();
  await until(menu, "Missing second link menu");
  await gesture(button("Open link in new tab")!);
  await until(() => button("Details")?.getAttribute("aria-current") === "page" && address()?.value === "https://link.test/",
    "Host-selected link popup did not become the active tab");
  expect(events.at(-1)?.kind === "openLink" && events.at(-1)?.x === events.at(-2)?.x && !events.at(-1)?.url,
    "Opening a link did not use its original coordinates");
  await navigate("example.test");
  await navigate("Close tab 2");
  click("Select all");
  await until(() => events.at(-1)?.key === "a" && events.at(-1)?.modifiers === 2, "Missing mobile select all");
  await gesture(button("Paste")!);
  await until(() => events.at(-1)?.kind === "paste", "Paste did not reach the host");
  const files = events.at(-1)?.items as { name: string; mime: string; data: string }[];
  expect(files.length === 1 && files[0].name.endsWith(".png") && files[0].mime === "image/png" && atob(files[0].data) === "picture",
    "Image paste was dropped or converted to text");
  delayPaste = true;
  await until(() => !button("Paste")?.matches(":disabled"), "Paste stayed disabled");
  await gesture(button("Paste")!);
  await until(() => !!resumeRead, "Missing delayed clipboard read");
  const draft = document.querySelector<HTMLInputElement>(".browser-typing input")!;
  draft.value = "not submitted";
  frame.tabs = [{ ...first, active: false }, { ...second, title: "Popup" }];
  await until(() => !draft.value && button("Popup")?.getAttribute("aria-current") === "page",
    "A popup at the same address kept stale typing or missed selection");
  resumeRead!();
  await pause(75);
  expect(events.filter(event => event.kind === "paste").length === 1 && !document.body.innerHTML.includes("fixture selection"),
    "Delayed paste crossed documents or exposed selection data");
  redirectOn = "text";
  const beforeRedirect = events.length;
  draft.value = "test cancelled";
  click("Send text to page");
  click("Enter");
  await until(() => address()?.value === original.origin + "/after-text", "Text rejection stopped the viewer");
  expect(events.length === beforeRedirect + 1 && events.at(-1)?.kind === "text"
    && document.querySelector(".browser-warning")?.textContent?.includes("Check the field")
    && !document.body.textContent?.includes("private redirect"), "Stale input escaped, replayed, or leaked an error");
  click("Dismiss browser notice");
  const currentDraft = document.querySelector<HTMLInputElement>(".browser-typing input")!;
  currentDraft.value = "test input";
  click("Send text to page");
  click("Enter");
  click("Scroll down");
  click("Done and resume");
  await until(() => approvals.length === 1 && !view(), "Mobile handoff did not resume");
  expect(released === 2 && !currentDraft.value && events.slice(-3).map(event => event.kind).join(",") === "text,key,scroll"
    && events.at(-3)?.text === "test input", "Input was lost, repeated or released out of order");
  await until(() => !button("Take over") && !button("Open Halo’s browser")?.disabled, "Approval did not complete");
  streaming = true;
  Object.assign(frame, { foreground: false });
  click("Open Halo’s browser");
  await visible();
  expect(button("Hand back"), "Manual takeover incorrectly resumed an approval");
  const resized = () => events.filter(event => event.kind === "resize");
  const surface = view()!.parentElement!;
  const phonePanel = document.querySelector<HTMLElement>(".browser-panel")!;
  await until(() => resized().length && view()!.width === frame.width && unchanged >= 2, "No adaptive frame or mobile resize");
  expect(phonePanel.scrollWidth <= phonePanel.clientWidth && view()!.clientWidth === surface.clientWidth &&
    Math.abs(view()!.clientHeight - surface.clientHeight) <= 1, "Foreground controls or fitted frame overflowed the phone");
  click("Zoom in");
  expect(view()!.clientWidth > 600, "New hosts lost zoom");
  click("Fit page");
  const draftAfterResume = document.querySelector<HTMLInputElement>(".browser-typing input")!;
  draftAfterResume.value = "unsent";
  click("Expand page");
  style.textContent = ".mobile-companion .browser-backdrop{width:650px;height:340px}";
  await pause(40);
  style.textContent = ".mobile-companion .browser-backdrop{width:720px;height:340px}";
  await until(() => view()!.width === 720 && view()!.height === surface.clientHeight, "Rotation did not resize to the expanded viewport");
  expect(resized().length === 2 && surface.clientHeight > 270 && !!document.querySelector<HTMLElement>(".browser-origin")?.clientHeight
    && !address().clientHeight && draftAfterResume.value === "unsent", "Lost origin or draft, or sent intermediate sizes");
  holdResize = true;
  const beforeResize = events.length;
  click("Show browser controls");
  await until(() => !!continueResize, "Restoring controls did not refit the view");
  view()!.dispatchEvent(new MouseEvent("click", { bubbles: true, clientX: 100, clientY: 100 }));
  click("Scroll down");
  click("Send text to page");
  holdResize = false;
  continueResize!();
  await until(() => view()!.width !== 720 && events.at(-1)?.text === "unsent", "Pending typing was lost across a reflow");
  expect(events.slice(beforeResize).map(event => event.kind).join(",") === "resize,text", "Input crossed a stale layout");
  click("Show on host");
  const consent = document.querySelector('[role="alertdialog"]');
  expect(consent?.textContent?.includes("Work Mac") && consent.textContent.includes("blank tab")
    && document.activeElement === button("Cancel"), "Missing foreground visibility or separate profile confirmation");
  click("Show browser");
  click("Cancel");
  expect(!events.some(event => event.kind === "setForeground"), "A cancelled or synthetic confirmation exposed the page");
  click("Show on host");
  await gesture(button("Show browser")!);
  await until(() => button("Hide on host")?.getAttribute("aria-pressed") === "true" && !address().disabled && !address().value,
    "Failed to switch to a blank foreground Chrome session");
  click("Hide on host");
  await until(() => button("Show on host") && address().value === original.origin + "/login", "Background tab did not return");
  click("Show on host");
  click("Cancel");
  expect(events.filter(event => event.kind === "setForeground").map(event => event.enabled).join(",") === "true,false",
    "Foreground permissions or toggle ordering were lost");
  history.back();
  await until(() => released === 3 && !view(), "System back did not release");
  minimized = true;
  const beforePause = events.length;
  click("Open Halo’s browser");
  await until(() => button("Use background tabs"), "Missing minimized Chrome recovery options");
  const paused = document.querySelector<HTMLCanvasElement>(".browser-viewport canvas")!;
  paused.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  paused.dispatchEvent(new KeyboardEvent("keydown", { key: "z", bubbles: true }));
  await pause(260);
  expect(paused.hidden && !paused.width && !paused.height && !button("Reload") && !button("Copy") && !button("Send text to page")
    && !address() && events.length === beforePause, "Minimized Chrome retained pixels or accepted input or resizing");
  click("Show on host");
  expect(document.querySelector('[role="alertdialog"]')?.textContent?.includes("restore the minimized Chrome window"),
    "Reopening a minimized window did not explain visibility and restoration");
  click("Cancel");
  expect(events.length === beforePause, "Cancel restored a minimized window");
  click("Show on host");
  await gesture(button("Show browser")!);
  await until(() => view() && button("Hide on host"), "Restoring Chrome did not resume the page");
  expect(events[beforePause].enabled === true, "The restore action lost the foreground request");
  render(true, false);
  await until(() => released === 4 && !view() && !history.state?.solarMobileDialog, "Disconnect did not release");
  expect(button("Open Halo’s browser")?.disabled, "Offline browser enabled");

  render();
  await until(() => button("Open Halo’s browser"), "Missing desktop browser button");
  minimized = true;
  click("Open Halo’s browser");
  await until(() => button("Use background tabs"), "Desktop lacked a private way to resume");
  click("Use background tabs");
  await visible();
  expect(events.at(-1)?.enabled === false && address().value === original.origin + "/login",
    "The background choice displayed a host window or lost its original page");
  reject = true;
  const before = events.length;
  click("Reload");
  await until(() => released === 5 && !view(), "Failed input did not release");
  expect(!document.body.textContent?.includes("private unknown failure") && events.length === before + 1 && !invalid
    && approvals.length === 1, "Unsafe disclosure, replay, overlap, wrong destination or invalid sequence");
  root.unmount();
}
void check().then(() => { document.body.dataset.testResult = "passed"; }, error => { document.body.dataset.testResult = String(error); });
