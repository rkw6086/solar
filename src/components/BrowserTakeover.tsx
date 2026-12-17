import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { DragEvent, KeyboardEvent, RefObject } from "react";
import { createPortal } from "react-dom";
import {
  ArrowDown, ArrowLeft, ArrowRight, ArrowUp, Check, CircleUserRound, CornerDownLeft, Delete, Globe, LoaderCircle, Plus,
  RotateCw, Send, Trash2, X, ZoomIn, ZoomOut,
} from "lucide-react";
import { api } from "../api";
import { browserFailureMessage } from "./browserFailures";
import { useDialogFocus } from "./useDialogFocus";
import "./browserTakeover.css";

interface Profile {
  id: string;
  name: string;
  active: boolean;
}
interface Page {
  documentId: string;
  origin: string;
  url?: string;
  tabs?: { id: string; title: string; active: boolean }[];
  profiles?: Profile[];
  engine?: "chrome" | "webkit";
  ephemeral?: boolean;
  canGoBack?: boolean;
  canGoForward?: boolean;
}
interface Frame extends Page {
  width: number;
  height: number;
  jpeg: string;
}
type Navigation =
  | { kind: "navigate"; url: string }
  | { kind: "back" | "forward" | "reload" | "newTab" }
  | { kind: "newProfile"; name: string }
  | { kind: "selectTab" | "closeTab" | "selectProfile" | "closeProfile"; id: string };
type Input =
  | { kind: "click"; x: number; y: number }
  | { kind: "scroll"; x: number; y: number; deltaX: number; deltaY: number }
  | { kind: "text"; text: string }
  | { kind: "key"; key: string; modifiers: number };

function pageInfo(frame: Frame): Page {
  const origin = /^https?:\/\//i.test(frame.origin) ? new URL(frame.origin).origin : "";
  let url = origin;
  if (origin && frame.url && /^https?:\/\//i.test(frame.url)) {
    const address = new URL(frame.url);
    // The host already omits credentials, query and hash. Never use an
    // untrusted address to override the actual origin or reflect secrets.
    if (address.origin === origin) url += address.pathname;
  }
  return { documentId: frame.documentId, origin: origin || "Blank page", url, tabs: frame.tabs,
    profiles: frame.profiles, engine: frame.engine, ephemeral: frame.ephemeral,
    canGoBack: frame.canGoBack, canGoForward: frame.canGoForward };
}

function webAddress(raw: string) {
  const address = raw.trim();
  if (!address || /[\\\u0000-\u001f\u007f]/.test(address)) return;
  const explicit = /^https?:\/\//i.test(address);
  if (!explicit && (/^(?:about|data|file|javascript|https?):/i.test(address)
    || /^[a-z][a-z\d+.-]*:(?!\d+(?:[/?#]|$))/i.test(address))) return;
  try {
    const url = new URL(explicit ? address : "https://" + address);
    if (url.username || url.password) return;
    return url.href;
  } catch { return; }
}

function point(canvas: HTMLCanvasElement, clientX: number, clientY: number) {
  const box = canvas.getBoundingClientRect();
  return {
    x: Math.min(canvas.width - 1, Math.max(0, Math.floor((clientX - box.left) * canvas.width / box.width))),
    y: Math.min(canvas.height - 1, Math.max(0, Math.floor((clientY - box.top) * canvas.height / box.height))),
  };
}

// One ordered stream for frames and user actions. Never retry input, associate it
// with the displayed document, and keep page pixels and keystrokes out of chat.
function controlBrowser(spriteId: string, canvas: HTMLCanvasElement,
  { show, fail, warn, clearDraft, setLoading }: {
    show: (page?: Page) => void; fail: (message: string) => void; warn: (message: string) => void;
    clearDraft: () => void; setLoading: (loading: boolean) => void;
  },
  hostId?: string, approvalId?: string) {
  const remote = <T,>(action: Record<string, unknown>) =>
    api<T>("relay_remote_browser", { hostId, spriteId, action });
  let inputSequence = 1;
  let lease: string | undefined;
  let documentId: string | undefined;
  let timer: number | undefined;
  let stopping = false;
  let discard = false;
  let failed = false;
  let sequence = Promise.resolve();
  let release: Promise<boolean> | undefined;
  let visibility = 0;
  let navigating = false;
  let inputRevision = 0;
  let displayedUrl: string | undefined;
  let pageKey = "";

  function clear() {
    documentId = undefined;
    displayedUrl = undefined;
    pageKey = "";
    clearDraft();
    canvas.width = 0;
    canvas.blur();
    show();
  }

  // On Done, drain submitted actions before releasing. Dismissal and unmount
  // abandon unsent input and still release a lease that arrives late.
  function close(done = false) {
    if (!done) discard = true;
    stopping = true;
    window.clearTimeout(timer);
    document.removeEventListener("visibilitychange", onVisibility);
    window.removeEventListener("pagehide", onPageHide);
    canvas.removeEventListener("wheel", onWheel);
    release ??= sequence.then(async () => {
      if (lease) {
        if (hostId) await remote({ kind: "release", lease });
        else await api("browser_release", { spriteId, lease });
      }
      return !failed && !discard && !!lease;
    });
    return release;
  }

  function enqueue(action: () => Promise<void>) {
    if (stopping) return;
    sequence = sequence.then(() => { if (!discard) return action(); }).catch(error => {
      if (discard) return;
      failed = true;
      clear();
      fail(browserFailureMessage(error) ?? (lease
        ? "Browser control stopped. Check the current page before repeating an action."
        : "Couldn’t open the browser. Check your connection and the Sprite’s browser access."));
      void close().catch(() => {});
    });
  }

  async function draw(frame: Frame, version: number) {
    if (stopping || document.hidden || version !== visibility) return;
    if (!frame.documentId || !Number.isInteger(frame.width) || !Number.isInteger(frame.height)
      || frame.width <= 0 || frame.height <= 0 || frame.width > 4096 || frame.height > 4096) throw new Error();
    const image = new Image();
    image.src = "data:image/jpeg;base64," + frame.jpeg;
    await image.decode();
    if (stopping || document.hidden || version !== visibility) return;
    const page = pageInfo(frame);
    if (documentId && (documentId !== frame.documentId || displayedUrl !== page.url)) {
      inputRevision++;
      clearDraft();
      canvas.blur();
    }
    canvas.width = frame.width;
    canvas.height = frame.height;
    canvas.getContext("2d")!.drawImage(image, 0, 0, frame.width, frame.height);
    documentId = frame.documentId;
    displayedUrl = page.url;
    const key = JSON.stringify(page);
    if (key !== pageKey) show(page);
    pageKey = key;
  }

  async function refresh(version: number) {
    if (stopping || document.hidden || version !== visibility) return;
    await draw(hostId ? await remote<Frame>({ kind: "frame", lease })
      : await api<Frame>("browser_frame", { spriteId, lease }), version);
  }

  function schedule() {
    if (stopping || document.hidden || timer !== undefined) return;
    const version = visibility;
    timer = window.setTimeout(() => enqueue(async () => {
      if (version !== visibility) return;
      timer = undefined;
      await refresh(version);
      schedule();
    }), hostId ? 650 : 350);
  }

  function onPageHide() {
    clear();
    fail("Browser control ended. Reopen the browser to continue.");
    void close().catch(() => {});
  }

  function onVisibility() {
    visibility++;
    if (document.hidden) {
      window.clearTimeout(timer);
      timer = undefined;
      clear();
    } else schedule();
  }

  function send(event: Input | Navigation, navigation = false) {
    const target = documentId;
    const version = visibility;
    const revision = inputRevision;
    if (!target || stopping || navigating || document.hidden) return;
    if (navigation) {
      navigating = true;
      setLoading(true);
      warn("");
      clearDraft();
    }
    enqueue(async () => {
      try {
        if (target !== documentId || version !== visibility || revision !== inputRevision || document.hidden) return;
        try {
          if (hostId) {
            await remote({ kind: "input", lease, documentId: target, event, sequence: inputSequence++ });
          } else await api("browser_input", { spriteId, lease, documentId: target, event });
        } catch (error) {
          const message = browserFailureMessage(error);
          if (!message || stopping) throw error;
          // A classified rejection consumes its sequence. Preserve the lease,
          // drop input that depended on this action and fetch the actual page.
          inputRevision++;
          clearDraft();
          warn(message);
          await refresh(version);
          return;
        }
        if (navigation) await refresh(version);
      } finally {
        if (navigation) {
          navigating = false;
          if (!discard) setLoading(false);
        }
      }
    });
  }

  function onWheel(event: WheelEvent) {
    event.preventDefault();
    const scale = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? canvas.height : 1;
    send({ kind: "scroll", ...point(canvas, event.clientX, event.clientY),
      deltaX: Math.round(event.deltaX * scale), deltaY: Math.round(event.deltaY * scale) });
  }

  canvas.addEventListener("wheel", onWheel, { passive: false });
  document.addEventListener("visibilitychange", onVisibility);
  window.addEventListener("pagehide", onPageHide);
  enqueue(async () => {
    const version = visibility;
    type Taken = { lease: string; frame: Frame };
    const taken = hostId ? await remote<Taken>({ kind: "open", ...(approvalId && { approvalId }) })
      : await api<Taken>("browser_take_over", { spriteId });
    if (!taken.lease) throw new Error();
    lease = taken.lease;
    await draw(taken.frame, version);
    schedule();
  });
  return { send, navigate: (action: Navigation) => send(action, true), close };
}

const keys = new Set(["Enter", "Backspace", "Delete", "Tab", "ArrowLeft", "ArrowRight", "ArrowUp",
  "ArrowDown", "Home", "End", "PageUp", "PageDown"]);
function blockDrop(event: DragEvent) {
  event.stopPropagation();
  event.preventDefault();
}

function ProfilePicker({ page, dismiss, choose }: {
  page: Page; dismiss: () => void; choose: (action: Navigation) => void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const field = useRef<HTMLInputElement>(null);
  const [removeId, setRemoveId] = useState("");
  const profiles = page.profiles ?? [];
  const removing = profiles.find(profile => profile.id === removeId && profile.id !== "default");
  useDialogFocus(panel, dismiss);

  return <div className="browser-profile-shade" onClick={event => { if (event.target === event.currentTarget) dismiss(); }}>
    <div className="browser-profile-picker" ref={panel} role="dialog" aria-modal="true" aria-label="Browser profiles" tabIndex={-1}>
      <header><strong>Browser profiles</strong>
        <button className="icon-button" type="button" aria-label="Close profile picker" onClick={dismiss}><X size={16} /></button>
      </header>
      {removing ? <>
        <p>Remove <bdi>{removing.name}</bdi>? This closes all its tabs and deletes its session, including sign-ins.</p>
        <div className="button-row">
          <button type="button" className="button button-quiet" onClick={() => setRemoveId("")}>Cancel</button>
          <button type="button" className="button button-danger" onClick={() => choose({ kind: "closeProfile", id: removing.id })}>
            Remove profile
          </button>
        </div>
      </> : <>
        <p>{page.engine && <strong>{page.engine === "chrome" ? "Chrome" : "WebKit"} · </strong>}
          Each profile has its own tabs and sign-ins. {page.ephemeral ? "All profiles" : "Extra profiles"} last until this Sprite’s browser stops.</p>
        {profiles.map(profile => <div key={profile.id} className="browser-profile-row">
          <button type="button" aria-pressed={profile.active}
            onClick={() => profile.active ? dismiss() : choose({ kind: "selectProfile", id: profile.id })}>
            <CircleUserRound size={16} /><bdi>{profile.name}</bdi>{profile.active && <Check size={16} />}
          </button>
          {profile.id !== "default" && <button className="icon-button" type="button"
            aria-label={"Remove " + profile.name} title="Remove profile" onClick={() => setRemoveId(profile.id)}>
            <Trash2 size={15} />
          </button>}
        </div>)}
        {profiles.length < 4 ? <form autoComplete="off" onSubmit={event => {
          event.preventDefault();
          const name = field.current?.value.trim();
          if (name) choose({ kind: "newProfile", name });
          else field.current?.focus();
        }}>
          <input ref={field} type="text" aria-label="New profile name" placeholder="Profile name" maxLength={32}
            autoComplete="off" autoCorrect="off" spellCheck={false} required />
          <button type="submit" className="button button-primary" aria-label="Add profile"><Plus size={15} />Add</button>
          <small>Use a label like Work. Keep passwords out of profile names.</small>
        </form> : <p>Remove a profile to add another. The limit is four.</p>}
      </>}
    </div>
  </div>;
}

function BrowserNavigation({ page, loading, address, navigate, warn }: {
  page: Page; loading: boolean; address: RefObject<HTMLInputElement | null>;
  navigate: (action: Navigation) => void; warn: (message: string) => void;
}) {
  const strip = useRef<HTMLDivElement>(null);
  const tabs = page.tabs ?? [];
  const active = tabs.find(tab => tab.active)?.id;
  const profile = page.profiles?.find(item => item.active);
  const [profilesOpen, setProfilesOpen] = useState(false);
  const newTab = useRef(!page.url);
  useLayoutEffect(() => {
    const field = address.current;
    if (field && !loading) field.value = page.url || "";
  }, [active, profile?.id, page.documentId, page.url, loading, address]);
  useLayoutEffect(() => {
    strip.current?.querySelector('[aria-current="page"]')?.scrollIntoView({ inline: "nearest", block: "nearest" });
  }, [active]);
  useEffect(() => {
    if (!loading && newTab.current) {
      newTab.current = false;
      if (!page.url) address.current?.focus({ preventScroll: true });
    }
  }, [loading, page.url, address]);

  function submit() {
    const input = address.current;
    if (!input || loading) return;
    const url = webAddress(input.value);
    if (!url) {
      warn("Enter a site name or an HTTP or HTTPS address without embedded credentials.");
      if (input.value.includes("@")) input.value = page.url || "";
      input.select();
      return;
    }
    input.value = page.url || "";
    input.blur();
    navigate({ kind: "navigate", url });
  }

  return <>
    {profile && profilesOpen && !loading && <ProfilePicker page={page} dismiss={() => setProfilesOpen(false)}
      choose={action => {
        setProfilesOpen(false);
        newTab.current = action.kind === "newProfile";
        navigate(action);
      }} />}
    {!!tabs.length && <div className="browser-tabs">
      {profile && <button type="button" className="browser-profile-button" disabled={loading} title="Switch browser profiles"
        aria-haspopup="dialog" aria-label={"Browser profile, " + profile.name} aria-expanded={profilesOpen}
        onClick={() => setProfilesOpen(true)}>
        <CircleUserRound size={17} /><bdi>{profile.name}</bdi>
      </button>}
      <div ref={strip} role="group" aria-label="Browser tabs" className="browser-tab-strip">
        {tabs.map((tab, index) =>
          <div key={tab.id} className={tab.active ? "browser-tab active" : "browser-tab"}>
            <button type="button" disabled={loading} aria-current={tab.active ? "page" : undefined}
              onClick={() => { if (!tab.active) navigate({ kind: "selectTab", id: tab.id }); }}>
              <bdi>{tab.title || "New tab"}</bdi>
            </button>
            <button className="icon-button" aria-label={`Close tab ${index + 1}`} title="Close tab"
              type="button" disabled={loading || tabs.length === 1} onClick={() => navigate({ kind: "closeTab", id: tab.id })}>
              <X size={14} />
            </button>
          </div>)}
      </div>
      <button className="icon-button" type="button" disabled={loading} aria-label="New tab" title="New tab"
        onClick={() => { newTab.current = true; navigate({ kind: "newTab" }); }}><Plus size={17} /></button>
    </div>}
    <form className="browser-address" autoComplete="off" onSubmit={event => { event.preventDefault(); submit(); }}>
      <button type="button" className="icon-button" title="Back" aria-label="Back" disabled={loading || !page.canGoBack}
        onClick={() => navigate({ kind: "back" })}><ArrowLeft size={17} /></button>
      <button type="button" className="icon-button" title="Forward" aria-label="Forward" disabled={loading || !page.canGoForward}
        onClick={() => navigate({ kind: "forward" })}><ArrowRight size={17} /></button>
      <button type="button" className="icon-button" title="Reload" aria-label="Reload" disabled={loading}
        onClick={() => navigate({ kind: "reload" })}>
        {loading ? <LoaderCircle className="spin" size={16} /> : <RotateCw size={16} />}
      </button>
      <input ref={address} type="text" inputMode="url" aria-label="Website address" placeholder="Enter a web address" dir="ltr"
        disabled={loading} enterKeyHint="go" autoComplete="off" autoCorrect="off" autoCapitalize="off" spellCheck={false}
        onFocus={event => event.currentTarget.select()} onKeyDown={event => {
          if (event.key === "Escape") {
            event.preventDefault();
            event.currentTarget.value = page.url || "";
            event.currentTarget.blur();
          }
        }} />
      <button className="icon-button" type="submit" disabled={loading} title="Go" aria-label="Go to address">
        <ArrowRight size={17} />
      </button>
    </form>
  </>;
}

export function BrowserTakeover({ spriteId, name, onClose, onDone, hostId, hostName, mobile, approvalId }: {
  hostId?: string; hostName?: string; mobile?: boolean; approvalId?: string;
  spriteId: string; name: string; onClose: () => void; onDone?: () => void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const address = useRef<HTMLInputElement>(null);
  const draft = useRef<HTMLInputElement>(null);
  const [zoom, setZoom] = useState(false);
  const closeButton = useRef<HTMLButtonElement>(null);
  const controller = useRef<ReturnType<typeof controlBrowser> | null>(null);
  const [page, setPage] = useState<Page>();
  const origin = page?.origin;
  const [warning, setWarning] = useState("");
  const [loading, setLoading] = useState(false);
  const [failure, setFailure] = useState("");
  const [finishing, setFinishing] = useState(false);
  useDialogFocus(panel, finishing ? undefined : onClose);
  useEffect(() => {
    const session = controlBrowser(spriteId, canvas.current!, {
      show: setPage, fail: setFailure, warn: setWarning, setLoading,
      clearDraft: () => {
        if (draft.current) {
          draft.current.value = "";
          draft.current.blur();
        }
        setZoom(false);
      },
    }, hostId, approvalId);
    controller.current = session;
    return () => {
      controller.current = null;
      void session.close().catch(() => {});
    };
  }, [spriteId, hostId, approvalId]);

  async function finish() {
    const session = controller.current;
    if (!session || finishing) return;
    setFinishing(true);
    try {
      const ok = await session.close(true);
      if (controller.current !== session) return;
      if (ok) {
        onClose();
        onDone?.();
      }
    } catch (error) {
      setFailure(browserFailureMessage(error) ??
        "Solar could not confirm the browser was released. Close this view and check the page before continuing.");
    } finally {
      setFinishing(false);
    }
  }

  function shortcut(event: KeyboardEvent<HTMLDivElement>) {
    if (!(event.metaKey || event.ctrlKey) || event.altKey || event.shiftKey || !page || failure || loading || finishing
      || panel.current?.querySelector(".browser-profile-picker")) return;
    switch (event.key.toLowerCase()) {
      case "l":
        event.preventDefault();
        event.stopPropagation();
        address.current?.focus();
        address.current?.select();
        break;
      case "r":
        event.preventDefault();
        event.stopPropagation();
        controller.current?.navigate({ kind: "reload" });
        break;
    }
  }

  function keyDown(event: KeyboardEvent<HTMLCanvasElement>) {
    const { key, ctrlKey, metaKey, shiftKey, altKey } = event;
    const shortcut = ctrlKey || metaKey;
    if (shortcut && key.toLowerCase() === "v") return; // The paste event supplies plain text.
    event.preventDefault();
    // Tab moves between fields on the page. Escape returns to Solar's controls
    // so the user can reach Done with the keyboard or press Escape again to close.
    if (key === "Escape") {
      closeButton.current?.focus();
      return;
    }
    const selectAll = ctrlKey !== metaKey && !shiftKey && !altKey && key.toLowerCase() === "a";
    if (selectAll || keys.has(key)) {
      const modifiers = Number(altKey) + 2 * Number(ctrlKey) + 4 * Number(metaKey) + 8 * Number(shiftKey);
      controller.current?.send({ kind: "key", key: selectAll ? "a" : key, modifiers });
    } else if (!shortcut && [...key].length === 1) {
      controller.current?.send({ kind: "text", text: key });
    }
  }

  function sendText() {
    const field = draft.current;
    if (!field?.value || finishing || !origin) return;
    controller.current?.send({ kind: "text", text: field.value });
    field.value = "";
    field.blur();
  }

  function scroll(deltaY: number) {
    const page = canvas.current!;
    controller.current?.send({ kind: "scroll", x: Math.floor(page.width / 2), y: Math.floor(page.height / 2), deltaX: 0, deltaY });
  }

  return createPortal(
    <div className="modal-backdrop browser-backdrop" onDragEnter={blockDrop} onDragOver={blockDrop}
      onDragLeave={blockDrop} onDrop={blockDrop}>
      <div className="modal browser-panel" role="dialog" onKeyDownCapture={shortcut} aria-modal="true" aria-labelledby="browser-title" ref={panel} tabIndex={-1}>
        <div className="browser-chrome">
          <header className="browser-toolbar">
            <Globe size={18} aria-hidden="true" />
            <h2 id="browser-title"><bdi>{name}</bdi>’s browser <span>· <bdi>{hostId ? hostName || "Remote host" : "This computer"}</bdi></span></h2>
            {page && !failure && <span className="browser-control-status">{finishing ? "Handing back…" : "You’re in control"}</span>}
            <bdi className="browser-origin" dir="ltr">{origin}</bdi>
            <button ref={closeButton} type="button" className="icon-button" aria-label="Close browser view"
              title={onDone ? "Close without resuming" : "Close browser view"}
              disabled={finishing} onClick={onClose}><X size={17} /></button>
          </header>
          {page && !failure && <BrowserNavigation page={page} address={address} loading={loading || finishing}
            navigate={action => controller.current?.navigate(action)} warn={setWarning} />}
          {warning && !failure && <div role="alert" className="browser-warning">
            <span>{warning}</span>
            <button type="button" className="icon-button" aria-label="Dismiss browser notice" onClick={() => setWarning("")}>
              <X size={15} />
            </button>
          </div>}
        </div>
        <div className={zoom ? "browser-viewport zoomed" : "browser-viewport"}>
          <canvas ref={canvas} role="application" aria-label="Live page. Click to interact. Escape returns to Solar’s controls."
            tabIndex={origin && !failure ? 0 : -1} hidden={!origin || !!failure}
            onContextMenu={event => event.preventDefault()}
            onClick={event => {
              event.currentTarget.focus({ preventScroll: true });
              controller.current?.send({ kind: "click", ...point(event.currentTarget, event.clientX, event.clientY) });
            }}
            onKeyDown={keyDown}
            onPaste={event => {
              event.preventDefault();
              const text = event.clipboardData.getData("text/plain");
              if (text) controller.current?.send({ kind: "text", text });
            }} />
          {failure ? <p role="alert">{failure}</p> :
            !origin && <p role="status"><LoaderCircle className="spin" size={16} /> Connecting to the browser…</p>}
        </div>
        {mobile && origin && !failure && <fieldset disabled={loading || finishing} className="browser-controls" aria-label="Page controls">
          <div className="browser-keys">
            <button type="button" onClick={() => setZoom(value => !value)} aria-label={zoom ? "Fit page" : "Zoom in"}>
              {zoom ? <ZoomOut size={18} /> : <ZoomIn size={18} />}</button>
            <button type="button" aria-label="Scroll up" onClick={() => scroll(-480)}><ArrowUp size={18} /></button>
            <button type="button" aria-label="Scroll down" onClick={() => scroll(480)}><ArrowDown size={18} /></button>
            <button type="button" onClick={() => controller.current?.send({ kind: "key", key: "Tab", modifiers: 0 })}>Tab</button>
            <button type="button" aria-label="Backspace" onClick={() => controller.current?.send({ kind: "key", key: "Backspace", modifiers: 0 })}>
              <Delete size={17} /></button>
            <button type="button" aria-label="Enter" onClick={() => controller.current?.send({ kind: "key", key: "Enter", modifiers: 0 })}>
              <CornerDownLeft size={17} /></button>
          </div>
          <div className="browser-typing">
            <input ref={draft} type="password" aria-label="Text for selected field" autoComplete="off" autoCorrect="off"
              autoCapitalize="off" spellCheck={false} maxLength={8192} disabled={finishing} enterKeyHint="send"
              placeholder="Tap a field, then type here" onKeyDown={event => {
                if (event.key === "Enter" && !event.nativeEvent.isComposing) { event.preventDefault(); sendText(); }
              }}/>
            <button type="button" onClick={sendText} disabled={finishing} aria-label="Send text to page"><Send size={17} /></button>
          </div>
        </fieldset>}
        <footer className="browser-toolbar">
          <p>{failure ? onDone && "Your Sprite is still waiting." : mobile
            ? "Check the site before signing in. Your Sprite can use this page afterward." :
            "Browser tools pause here. Check the site before signing in. Your Sprite can use the page afterward. Press Esc to return to Solar’s controls."}</p>
          {!failure && <button className="button button-primary" type="button" disabled={!origin || loading || finishing}
            onClick={() => void finish()}><Check size={15} /> {onDone ? "Done and resume" : "Hand back"}</button>}
          {failure && <button className="button button-quiet" type="button" onClick={onClose}>Close</button>}
        </footer>
      </div>
    </div>, (mobile && document.querySelector(".mobile-companion")) || document.body);
}
