import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { DragEvent, KeyboardEvent, PointerEvent, RefObject } from "react";
import { createPortal } from "react-dom";
import {
  ArrowDown, ArrowLeft, ArrowRight, ArrowUp, Check, CircleUserRound, ClipboardPaste, Copy, CornerDownLeft,
  Delete, ExternalLink, FileUp, Globe, KeyRound, Link, LoaderCircle, Maximize2, Minimize2, Monitor, Plus, RotateCw, Send, TextSelect, Trash2, X, ZoomIn, ZoomOut,
} from "lucide-react";
import { api } from "../api";
import { requestAndroidField, type AndroidBrowserField } from "./androidBrowserField";
import { browserFileTypes, ClipboardProblem, readBrowserClipboard, writeBrowserClipboard,
  type BrowserClipboardItem, type CopyFallback } from "./browserClipboard";
import { browserFailureMessage } from "./browserFailures";
import { useDialogFocus } from "./useDialogFocus";
import { useViewerClose } from "./useViewerClose";
import "./browserTakeover.css";

interface Profile {
  id: string;
  name: string;
  active: boolean;
}
interface Page {
  documentId: string;
  pageId?: string;
  origin: string;
  aspectRatio: number;
  url?: string;
  tabs?: { id: string; title: string; active: boolean }[];
  profiles?: Profile[];
  engine?: "chrome" | "webkit";
  browserVersion?: string;
  foreground?: boolean;
  paused?: boolean;
  resizable?: boolean;
  streamEnabled?: boolean;
  ephemeral?: boolean;
  canGoBack?: boolean;
  canGoForward?: boolean;
  clipboardEnabled?: boolean;
  contextMenuEnabled?: boolean;
  fieldInputEnabled?: boolean;
  touchEnabled?: boolean;
}
interface Frame extends Omit<Page, "aspectRatio"> {
  frameId?: string;
  width: number;
  height: number;
  jpeg: string;
}
type Navigation =
  | { kind: "resize"; width: number; height: number }
  | { kind: "setForeground"; enabled: boolean }
  | { kind: "navigate"; url: string }
  | { kind: "openLink"; x: number; y: number }
  | { kind: "back" | "forward" | "reload" | "newTab" }
  | { kind: "newProfile"; name: string }
  | { kind: "selectTab" | "closeTab" | "selectProfile" | "closeProfile"; id: string };
type Input =
  | { kind: "click" | "tap" | "hover" | "copyAt" | "copyLink" | "contextMenu"; x: number; y: number }
  | { kind: "select"; x: number; y: number; endX: number; endY: number }
  | { kind: "copy" }
  | { kind: "paste"; items: BrowserClipboardItem[] }
  | { kind: "scroll"; x: number; y: number; deltaX: number; deltaY: number }
  | { kind: "text"; text: string }
  | { kind: "focusedField" }
  | { kind: "fillField"; fieldId: string; origin: string; text: string }
  | { kind: "key"; key: string; modifiers: number };
type ContextTarget = { handled: boolean; link: boolean; media: boolean; selection: boolean; editable: boolean };
type InputResult = { cursor: string } | { items: BrowserClipboardItem[] } | ContextTarget | { field: AndroidBrowserField | null } | null;
type Point = { x: number; y: number };
const cursors = new Set(["default", "pointer", "text", "vertical-text", "crosshair", "help", "move", "wait",
  "progress", "not-allowed", "grab", "grabbing", "copy", "alias", "cell", "context-menu", "zoom-in", "zoom-out",
  "col-resize", "row-resize", "ew-resize", "ns-resize", "nesw-resize", "nwse-resize", "e-resize", "s-resize",
  "n-resize", "w-resize", "ne-resize", "sw-resize", "nw-resize", "se-resize"]);

function pageInfo(frame: Frame): Page {
  if (frame.paused === true) {
    // Never retain or offer controls for a minimized window's last page.
    return { documentId: frame.documentId, pageId: frame.pageId || frame.documentId, paused: true,
      engine: frame.engine, origin: "", aspectRatio: 1, foreground: false, streamEnabled: frame.streamEnabled === true };
  }
  const origin = /^https?:\/\//i.test(frame.origin) ? new URL(frame.origin).origin : "";
  let url = origin;
  if (origin && frame.url && /^https?:\/\//i.test(frame.url)) {
    const address = new URL(frame.url);
    // The host already omits credentials, query and hash. Never use an
    // untrusted address to override the actual origin or reflect secrets.
    if (address.origin === origin) url += address.pathname;
  }
  return { documentId: frame.documentId, pageId: frame.pageId || frame.documentId, origin: origin || "Blank page", url, tabs: frame.tabs,
    aspectRatio: frame.width / frame.height,
    profiles: frame.profiles, engine: frame.engine, ephemeral: frame.ephemeral,
    browserVersion: frame.browserVersion, foreground: typeof frame.foreground === "boolean" ? frame.foreground : undefined,
    resizable: frame.resizable === true, streamEnabled: frame.streamEnabled === true,
    canGoBack: frame.canGoBack, canGoForward: frame.canGoForward, clipboardEnabled: frame.clipboardEnabled === true,
    contextMenuEnabled: frame.contextMenuEnabled === true, fieldInputEnabled: frame.fieldInputEnabled === true,
    touchEnabled: frame.engine === "chrome" && frame.touchEnabled === true };
}

function pageChanged(error: unknown) {
  const message = error instanceof Error ? error.message : error;
  return typeof message === "string" && (message.startsWith("Browser [document_changed]")
    || message === "The page changed. Check the new page before entering more information."
    || message === browserFailureMessage("Browser [document_changed]"));
}

// Bound outstanding operations only. An unchanged page (including a sign-in
// waiting for MFA) is a healthy response. The host normally reports its own
// more specific failure first, including the 45 second Relay reply deadline.
type ViewerStep = "open" | "frame" | "draw" | "input" | "navigate" | "release";
const viewerTimeouts = {
  open: "The browser didn’t open in time. Check the Sprite’s desktop and try again.",
  frame: "The host didn’t return a browser preview in time. Check the connection and reopen the viewer.",
  draw: "Solar couldn’t display the preview image in time. Reopen the viewer.",
  input: "The browser didn’t confirm your action in time. Check the page before repeating it.",
  navigate: "The browser didn’t confirm the page change in time. Check the current tab before trying again.",
  release: "Solar couldn’t confirm the handoff in time. Check the Sprite before continuing.",
};
class ViewerTimeout extends Error {
  constructor(step: ViewerStep) { super(viewerTimeouts[step]); }
}

async function viewerReply<T>(step: ViewerStep, request: Promise<T>, remote: boolean, late?: (value: T) => void): Promise<T> {
  const budget = step === "draw" ? 5000 : remote ? 50000 : step === "frame" ? 12000 : 35000;
  let expired = false;
  let timer: number | undefined;
  try {
    return await Promise.race([
      request.then(value => {
        if (expired) late?.(value);
        return value;
      }),
      new Promise<never>((_, reject) => {
        timer = window.setTimeout(() => {
          expired = true;
          reject(new ViewerTimeout(step));
        }, budget);
      }),
    ]);
  } catch (error) {
    const message = error instanceof Error ? error.message : error;
    if (remote && message === "The remote Sprite did not respond. Refresh its history before retrying a message or action.") {
      throw new ViewerTimeout(step);
    }
    throw error;
  } finally {
    window.clearTimeout(timer);
  }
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
  const activeDelay = 70, idleDelay = hostId ? 650 : 350;
  let delay = idleDelay, queuedInputs = 0;
  let previous: string | undefined;
  let paused = false;
  let stopping = false;
  let discard = false;
  let failed = false;
  let sequence = Promise.resolve();
  let release: Promise<boolean> | undefined;
  let visibility = 0;
  let navigating = false;
  let inputRevision = 0;
  let frameChanges = 0;
  let recoveringNavigation = false;
  let displayedUrl: string | undefined;
  let displayedPage: string | undefined;
  let pageKey = "";
  let interaction = 0;
  let hoverVersion = 0;
  let hoverTimer: number | undefined;
  let hoverPending = false;
  let hoverPoint: Point | undefined;

  function stopHover() {
    hoverVersion++;
    window.clearTimeout(hoverTimer);
    hoverTimer = undefined;
    hoverPoint = undefined;
    canvas.style.cursor = "";
  }

  // One outstanding hit test, one replaceable location. Never queue every
  // pointer sample behind a slow relay or trust CSS supplied by the host.
  function scheduleHover() {
    if (hoverPending || hoverTimer !== undefined || !hoverPoint || stopping || navigating || document.hidden) return;
    hoverTimer = window.setTimeout(async () => {
      hoverTimer = undefined;
      if (!hoverPoint) return;
      const target = hoverPoint;
      hoverPoint = undefined;
      hoverPending = true;
      const version = hoverVersion;
      const result = await send({ kind: "hover", ...target });
      if (!stopping && version === hoverVersion && !hoverPoint && result && typeof result === "object" && "cursor" in result) {
        canvas.style.cursor = cursors.has(result.cursor) ? result.cursor : "default";
      }
      hoverPending = false;
      scheduleHover();
    }, hostId ? 130 : 60);
  }

  function hover(position: Point) {
    if (!documentId || paused || stopping || navigating || document.hidden) return;
    hoverPoint = position;
    scheduleHover();
  }

  function capture() {
    if (!lease || !documentId || paused || stopping || navigating || document.hidden) return;
    const version = visibility, revision = inputRevision, generation = interaction, target = documentId, address = displayedUrl;
    const samePage = () => revision === inputRevision && generation === interaction && !stopping && !navigating
      && !document.hidden && documentId === target && displayedUrl === address;
    return { lease, samePage, active: () => version === visibility && samePage() };
  }

  function clear() {
    stopHover();
    previous = undefined;
    paused = false;
    documentId = undefined;
    displayedPage = undefined;
    displayedUrl = undefined;
    pageKey = "";
    clearDraft();
    canvas.width = 0;
    canvas.blur();
    show();
  }

  function releaseLease(token: string) {
    return viewerReply("release", hostId ? remote<void>({ kind: "release", lease: token })
      : api<void>("browser_release", { spriteId, lease: token }), !!hostId);
  }

  // On Done, drain submitted actions before releasing. Dismissal and unmount
  // abandon unsent input and still release a lease that arrives late.
  function close(done = false) {
    if (!done) discard = true;
    stopping = true;
    stopHover();
    window.clearTimeout(timer);
    document.removeEventListener("visibilitychange", onVisibility);
    window.removeEventListener("pagehide", onPageHide);
    canvas.removeEventListener("wheel", onWheel);
    release ??= sequence.then(async () => {
      if (lease) await releaseLease(lease);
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
      fail(error instanceof ViewerTimeout ? error.message : browserFailureMessage(error) ?? (lease
        ? "Browser control stopped. Check the current page before repeating an action."
        : "Couldn’t open the browser. Check your connection and the Sprite’s browser access."));
      void close().catch(() => {});
    });
    return sequence;
  }

  async function draw(frame: Frame, version: number) {
    if (stopping || document.hidden || version !== visibility) return;
    if (!frame.documentId) throw new Error();
    let image: HTMLImageElement | undefined;
    if (frame.paused !== true) {
      if (!Number.isInteger(frame.width) || !Number.isInteger(frame.height)
        || frame.width <= 0 || frame.height <= 0 || frame.width > 4096 || frame.height > 4096) throw new Error();
      image = new Image();
      image.src = "data:image/jpeg;base64," + frame.jpeg;
      await viewerReply("draw", image.decode(), false);
      if (stopping || document.hidden || version !== visibility) return;
    }
    const page = pageInfo(frame);
    // Different tabs can share a URL. Keep drafts across a resize, never a
    // popup, profile switch, or a new document at the same address.
    const identity = JSON.stringify([page.pageId, page.tabs?.find(tab => tab.active)?.id,
      page.profiles?.find(profile => profile.active)?.id]);
    if (documentId && (paused !== !!page.paused || displayedPage !== identity || displayedUrl !== page.url)) {
      inputRevision++;
      stopHover();
      clearDraft();
      canvas.blur();
    } else if (documentId !== frame.documentId) stopHover();
    paused = !!page.paused;
    if (image) {
      if (canvas.width !== frame.width) canvas.width = frame.width;
      if (canvas.height !== frame.height) canvas.height = frame.height;
      canvas.getContext("2d")!.drawImage(image, 0, 0, frame.width, frame.height);
    } else {
      canvas.width = 0;
      canvas.height = 0;
    }
    documentId = frame.documentId;
    displayedPage = identity;
    displayedUrl = page.url;
    previous = page.streamEnabled && frame.frameId ? frame.frameId : undefined;
    delay = previous ? activeDelay : idleDelay;
    const key = JSON.stringify(page);
    if (key !== pageKey) show(page);
    pageKey = key;
  }

  async function refresh(version: number) {
    if (stopping || document.hidden || version !== visibility) return;
    const options = previous ? { lease, previous } : { lease };
    let frame: Frame | null;
    try {
      frame = await viewerReply("frame", hostId ? remote<Frame | null>({ kind: "frame", ...options })
        : api<Frame | null>("browser_frame", { spriteId, ...options }), !!hostId);
    } catch (error) {
      if (stopping || document.hidden || version !== visibility) return;
      if (!pageChanged(error)) {
        // A stalled navigation is reported once by the host. Keep the tabs
        // available if a fresh read succeeds, without repeating any input.
        const raw = error instanceof Error ? error.message : error;
        const warning = browserFailureMessage(error);
        if (recoveringNavigation || !warning || typeof raw !== "string"
          || !/^Browser \[(popup_timeout|redirect_timeout|navigation_timeout)\]/.test(raw)) throw error;
        recoveringNavigation = true;
        inputRevision++;
        clear();
        warn(warning);
        delay = activeDelay;
        return;
      }
      if (++frameChanges > 8) throw new Error("Browser [redirect_timeout]");
      // The host saw a redirect mid-capture. Drop the pixels and any input
      // aimed at them. Only the normal read-only frame loop may retry.
      inputRevision++;
      clear();
      delay = Math.min(idleDelay, activeDelay * 2 ** (frameChanges - 1));
      return;
    }
    if (stopping || document.hidden || version !== visibility) return;
    frameChanges = 0;
    recoveringNavigation = false;
    if (frame === null && previous) {
      // The entire frame (including its navigation controls) is unchanged.
      delay = Math.min(idleDelay, Math.ceil(delay * 1.7));
      return;
    }
    if (!frame) throw new Error();
    await draw(frame, version);
  }

  // Keep a minimized session's lease alive without streaming the hidden page.
  function schedule(wait = paused ? 10_000 : delay) {
    if (stopping || document.hidden || timer !== undefined || queuedInputs) return;
    const version = visibility;
    const request = window.setTimeout(() => enqueue(async () => {
      if (version !== visibility || timer !== request) return;
      timer = undefined;
      await refresh(version);
      schedule();
    }), wait);
    timer = request;
  }

  function onPageHide() {
    clear();
    fail("Browser control ended. Reopen the browser to continue.");
    void close().catch(() => {});
  }

  function onVisibility() {
    visibility++;
    frameChanges = 0;
    if (document.hidden) {
      window.clearTimeout(timer);
      timer = undefined;
      clear();
    } else schedule(0);
  }

  async function send(event: Input | Navigation, navigation = false, touchScroll = false): Promise<InputResult | undefined> {
    const target = documentId;
    const page = displayedPage, url = displayedUrl;
    const width = canvas.width, height = canvas.height;
    const version = visibility;
    const revision = inputRevision;
    const hover = hoverVersion;
    if (!target || stopping || navigating || document.hidden || (paused && event.kind !== "setForeground")) return;
    const prioritize = (paused || !!previous) && event.kind !== "hover";
    if (prioritize) {
      // Let queued typing, clicks and navigation go before the next frame.
      queuedInputs++;
      window.clearTimeout(timer);
      timer = undefined;
      delay = activeDelay;
    }
    if (event.kind !== "hover") {
      stopHover();
      if (event.kind !== "copy" && event.kind !== "copyAt" && event.kind !== "copyLink" && event.kind !== "focusedField") interaction++;
    }
    if (navigation) {
      navigating = true;
      setLoading(true);
      warn("");
      clearDraft();
    }
    let result: InputResult | undefined;
    function notifyDroppedInput() {
      if (event.kind === "text" || event.kind === "paste" || event.kind === "fillField") {
        warn("The page changed. Check the field before entering that content again.");
      }
    }
    await enqueue(async () => {
      try {
        if (version !== visibility || document.hidden) return;
        if (!documentId || revision !== inputRevision) {
          notifyDroppedInput();
          return;
        }
        // A keyboard opening on a phone can resize the viewer mid-word. Only
        // plain typing on the very same page can cross a geometry change.
        if (page !== displayedPage || url !== displayedUrl) return;
        if (event.kind !== "text" && (target !== documentId || width !== canvas.width || height !== canvas.height)) return;
        if (event.kind === "hover" && hover !== hoverVersion) return;
        try {
          const action = hostId
            ? remote<InputResult>({ kind: "input", lease, documentId, event, sequence: inputSequence++ })
            : api<InputResult>("browser_input", { spriteId, lease, documentId, event });
          result = await viewerReply(navigation ? "navigate" : "input", action, !!hostId);
          result ??= null;
        } catch (error) {
          if (!stopping && pageChanged(error)) {
            if (version !== visibility || document.hidden) return;
            inputRevision++;
            clear();
            notifyDroppedInput();
            await refresh(version);
            return;
          }
          const message = browserFailureMessage(error);
          if (!message || stopping) throw error;
          // A classified rejection consumes its sequence. Preserve the lease,
          // drop input that depended on this action and fetch the actual page.
          inputRevision++;
          stopHover();
          clearDraft();
          warn(message);
          await refresh(version);
          return;
        }
        if (touchScroll || navigation || event.kind === "resize" || (result && "handled" in result && result.handled)) await refresh(version);
      } finally {
        if (navigation) {
          navigating = false;
          if (!discard) setLoading(false);
        }
      }
    });
    if (prioritize) {
      queuedInputs--;
      schedule();
    }
    if (!stopping && version === visibility && revision === inputRevision && !document.hidden) return result;
  }

  function onWheel(event: WheelEvent) {
    event.preventDefault();
    const scale = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? canvas.height : 1;
    send({ kind: "scroll", ...point(canvas, event.clientX, event.clientY),
      deltaX: Math.round(event.deltaX * scale), deltaY: Math.round(event.deltaY * scale) });
  }

  // Keep one gesture anchored to its initial scroll area. While waiting for
  // the host and its fresh frame, combine motion instead of queuing samples.
  // Use wheel deltas even on Chrome. Synthetic touch scroll can drop movement
  // on headless hosts, and replaying short touch drags can trigger clicks.
  function swipe(anchor: Point) {
    let page = capture(), pending = false, deltaX = 0, deltaY = 0;
    async function flush() {
      if (pending || !page?.active() || (!deltaX && !deltaY)) return;
      pending = true;
      const done = send({ kind: "scroll", ...anchor, deltaX, deltaY }, false, true);
      page = capture(); // Include this input, invalidate on any later interaction.
      deltaX = deltaY = 0;
      await done;
      pending = false;
      void flush();
    }
    return {
      move(dx: number, dy: number) { deltaX += dx; deltaY += dy; void flush(); },
      cancel() { page = undefined; },
    };
  }

  canvas.addEventListener("wheel", onWheel, { passive: false });
  document.addEventListener("visibilitychange", onVisibility);
  window.addEventListener("pagehide", onPageHide);
  enqueue(async () => {
    const version = visibility;
    type Taken = { lease: string; frame: Frame };
    const opening = hostId ? remote<Taken>({ kind: "open", ...(approvalId && { approvalId }) })
      : api<Taken>("browser_take_over", { spriteId });
    const taken = await viewerReply("open", opening, !!hostId, late => {
      if (late?.lease) void releaseLease(late.lease).catch(() => {});
    });
    if (!taken.lease) throw new Error();
    lease = taken.lease;
    await draw(taken.frame, version);
    schedule();
  });
  return { send, hover, stopHover, capture, swipe, navigate: (action: Navigation) => send(action, true), close };
}

const keys = new Set(["Enter", "Backspace", "Delete", "Tab", "ArrowLeft", "ArrowRight", "ArrowUp",
  "ArrowDown", "Home", "End", "PageUp", "PageDown"]);
function blockDrop(event: DragEvent) {
  event.stopPropagation();
  event.preventDefault();
}

type Controller = ReturnType<typeof controlBrowser>;
type Capture = NonNullable<ReturnType<Controller["capture"]>>;

function useBrowserFit(controller: RefObject<Controller | null>, canvas: RefObject<HTMLCanvasElement | null>,
  documentId?: string) {
  useEffect(() => {
    const surface = canvas.current;
    const viewport = surface?.parentElement;
    if (!documentId || !surface || !viewport) return;
    let timer: number | undefined;
    let pending = false, sending = false, stopped = false;
    const fit = async () => {
      // Coalesce slow Relay round trips as well as bursts of OS resize events.
      if (sending) { pending = true; return; }
      const w = viewport.clientWidth, h = viewport.clientHeight;
      if (stopped || !w || !h) return;
      const scale = Math.min(2560 / w, 1600 / h, Math.max(1, 320 / w, 240 / h));
      const width = Math.max(320, Math.round(w * scale)), height = Math.max(240, Math.round(h * scale));
      if (surface.width === width && surface.height === height) return;
      sending = true;
      // Resizing reflows the current page. Keep draft text and keyboard focus.
      await controller.current?.send({ kind: "resize", width, height });
      sending = false;
      if (pending && !stopped) { pending = false; void fit(); }
    };
    const observer = new ResizeObserver(() => {
      window.clearTimeout(timer);
      timer = window.setTimeout(fit, 180);
    });
    observer.observe(viewport);
    return () => {
      stopped = true;
      window.clearTimeout(timer);
      observer.disconnect();
    };
  }, [controller, canvas, documentId]);
}

type ContextAction = "openLink" | "copyLink" | "copyAt" | "copy" | "paste" | "selectAll" | "back" | "forward" | "reload";
type ContextMenu = { at: Point; client: Point; page: Capture; target?: ContextTarget };

function PageMenu({ menu: { client, target }, page, choose, dismiss }: {
  menu: ContextMenu; page: Page; choose: (action: ContextAction) => void; dismiss: () => void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  useDialogFocus(panel, dismiss);
  useLayoutEffect(() => {
    const menu = panel.current!;
    const viewer = menu.parentElement!;
    function place() {
      const { left, top, width, height } = viewer.getBoundingClientRect();
      const align = (at: number, size: number, available: number) =>
        Math.max(8, Math.min(available - size - 8, at + size + 12 <= available ? at + 4 : at - size - 4));
      menu.style.left = align(client.x - left, menu.offsetWidth, width) + "px";
      menu.style.top = align(client.y - top, menu.offsetHeight, height) + "px";
    }
    place();
    const observer = new ResizeObserver(place);
    observer.observe(viewer);
    observer.observe(menu);
    return () => observer.disconnect();
  }, [client]);
  function move(event: KeyboardEvent<HTMLDivElement>) {
    const buttons = [...event.currentTarget.querySelectorAll("button")];
    const index = buttons.findIndex(button => button === document.activeElement);
    const next = event.key === "ArrowDown" ? index + 1 : event.key === "ArrowUp" ? index - 1
      : event.key === "Home" ? 0 : event.key === "End" ? buttons.length - 1 : undefined;
    if (next === undefined) return;
    event.preventDefault();
    buttons[(next + buttons.length) % buttons.length]?.focus();
  }
  function action(kind: ContextAction, label: string, Icon: typeof Copy) {
    return <button type="button" role="menuitem" onClick={event => {
      if (event.isTrusted) choose(kind);
    }}><Icon size={15} aria-hidden="true" />{label}</button>;
  }
  return <div className="browser-menu-shade" onContextMenu={event => { event.preventDefault(); dismiss(); }}
    onClick={event => { if (event.target === event.currentTarget) dismiss(); }}>
    <div className="browser-page-menu" ref={panel} role="dialog" aria-modal="true" aria-label="Page actions">
      <div role="menu" aria-label="Page actions" onKeyDown={move}>
        {target?.link && action("openLink", "Open link in new tab", ExternalLink)}
        {target?.link && action("copyLink", "Copy link address", Link)}
        {target?.media && action("copyAt", "Copy media", Copy)}
        {!target && action("copyAt", "Copy media or link", Copy)}
        {target?.selection && action("copy", "Copy selection", Copy)}
        {target?.editable && action("paste", "Paste", ClipboardPaste)}
        {target && action("selectAll", "Select all", TextSelect)}
        {target && <hr />}
        {target && page.canGoBack && action("back", "Back", ArrowLeft)}
        {target && page.canGoForward && action("forward", "Forward", ArrowRight)}
        {target && action("reload", "Reload", RotateCw)}
      </div>
    </div>
  </div>;
}

function useBrowserEditing(controller: RefObject<Controller | null>, canvas: RefObject<HTMLCanvasElement | null>,
  preview: Page | undefined, mobile: boolean, zoom: boolean, warn: (message: string) => void) {
  const enabled = !!preview?.clipboardEnabled;
  const picker = useRef<HTMLInputElement>(null);
  const pickerPage = useRef<Capture | undefined>(undefined);
  const picked = useRef<{ files: File[]; page: Capture } | undefined>(undefined);
  const pointer = useRef<{
    id: number; start: Point; client: Point; last: Point; page: Capture; timer?: number;
    touch: boolean; pan: boolean; swipe?: ReturnType<Controller["swipe"]>;
  } | undefined>(undefined);
  const suppressClick = useRef(false);
  const longPress = useRef(false);
  const [menu, setMenu] = useState<ContextMenu>();
  const [selecting, setSelecting] = useState(false);
  const [feedback, setFeedback] = useState("");
  const [busy, setBusy] = useState(false);
  const request = useRef(0);
  const fallback = useRef<CopyFallback | undefined>(undefined);
  const timer = useRef<number | undefined>(undefined);

  function cancelPointer() {
    if (!pointer.current) return;
    window.clearTimeout(pointer.current.timer);
    pointer.current.swipe?.cancel();
    pointer.current = undefined;
    suppressClick.current = true;
  }

  function discard() {
    request.current++;
    window.clearTimeout(timer.current);
    cancelPointer();
    picked.current = undefined;
    fallback.current = undefined;
  }

  function reset() {
    discard();
    setSelecting(false);
    setMenu(undefined);
    setFeedback("");
    setBusy(false);
  }
  useEffect(() => discard, []);
  useEffect(() => { setMenu(undefined); }, [preview?.documentId]);

  async function transfer(action: "copy" | "paste" | "finish" | (Point & { kind: "copyAt" | "copyLink" }), source?: DataTransfer | File[]) {
    const session = controller.current;
    const page = session?.capture();
    if (!enabled || !session || !page || busy) return;
    const next = fallback.current;
    const id = ++request.current;
    fallback.current = undefined;
    picked.current = undefined;
    window.clearTimeout(timer.current);
    setBusy(true);
    setFeedback(action === "paste" ? "Pasting…" : "Copying…");
    warn("");
    let message = "";
    try {
      if (action === "paste") {
        const items = await readBrowserClipboard(page.lease, mobile, source);
        if (!page.active() || id !== request.current) throw new ClipboardProblem("The target changed. Check the page before pasting.");
        if (await session.send({ kind: "paste", items }) !== undefined) message = "Pasted";
      } else if (action === "finish" && next) {
        message = await next.run();
      } else if (action !== "finish") {
        const result = await session.send(action === "copy" ? { kind: "copy" } : action);
        if (!page.active() || id !== request.current || result === undefined) return;
        if (!result || !("items" in result)) throw new ClipboardProblem("Select text or choose an image or link first.");
        const copied = await writeBrowserClipboard(page.lease, mobile, result.items);
        if (id !== request.current) return;
        if (typeof copied === "string") message = copied;
        else {
          fallback.current = copied;
          message = copied.label;
        }
      }
    } catch (error) {
      if (id === request.current) warn(error instanceof ClipboardProblem ? error.message : browserFailureMessage(error)
        ?? (action === "paste" ? "Couldn’t paste. Check clipboard access or choose Files." : "Couldn’t copy. Check the selection and clipboard access."));
    } finally {
      if (id === request.current) {
        setBusy(false);
        setFeedback(message);
        timer.current = window.setTimeout(() => {
          fallback.current = undefined;
          setFeedback("");
        }, fallback.current ? 20_000 : 1800);
      }
    }
  }

  async function context(at: Point, client: Point) {
    const session = controller.current;
    if (!enabled || !session || busy) return;
    cancelPointer();
    session.stopHover();
    // Older hosts cannot consume an unknown input sequence. Offer the
    // existing clipboard action without probing for unsupported commands.
    const result = preview?.contextMenuEnabled ? session.send({ kind: "contextMenu", ...at }) : undefined;
    const page = session.capture();
    if (!page) return;
    if (!result) { setMenu({ at, client, page }); return; }
    const target = await result;
    if (target && "handled" in target && !target.handled && page.active()) setMenu({ at, client, page, target });
  }

  function choose(action: ContextAction) {
    setMenu(undefined);
    if (!menu?.page.active()) return;
    if (action === "copyAt" || action === "copyLink") void transfer({ kind: action, ...menu.at });
    else if (action === "copy" || action === "paste") void transfer(action);
    else if (action === "selectAll") selectAll();
    else if (action === "openLink") void controller.current?.navigate({ kind: action, ...menu.at });
    else void controller.current?.navigate({ kind: action });
  }

  function selectAll() {
    canvas.current?.focus({ preventScroll: true });
    void controller.current?.send({ kind: "key", key: "a", modifiers: 2 });
  }

  // The native picker can background a phone, clearing the canvas. Keep the
  // input mounted and require a fresh tap once the same page is visible again.
  const fileInput = <input ref={picker} type="file" hidden multiple accept={browserFileTypes} onChange={event => {
    const page = pickerPage.current;
    pickerPage.current = undefined;
    const files = Array.from(event.currentTarget.files ?? []);
    event.currentTarget.value = "";
    if (!event.isTrusted || !page || !files.length) return;
    if (page.active()) { void transfer("paste", files); return; }
    window.clearTimeout(timer.current);
    picked.current = { files, page };
    setFeedback(files.length === 1 ? "Paste file" : "Paste files");
    timer.current = window.setTimeout(() => { picked.current = undefined; setFeedback(""); }, 20_000);
  }} />;

  function pointerDown(event: PointerEvent<HTMLCanvasElement>) {
    if (!event.isPrimary) { cancelPointer(); return; }
    suppressClick.current = false;
    longPress.current = false;
    const session = controller.current;
    const page = session?.capture();
    const touch = mobile && event.pointerType === "touch";
    if ((!enabled && !touch) || !page || !session || event.button !== 0) return;
    const start = point(event.currentTarget, event.clientX, event.clientY);
    session.stopHover();
    const client = { x: event.clientX, y: event.clientY };
    pointer.current = { id: event.pointerId, start, page, client, last: client, touch,
      pan: touch && !selecting && zoom,
      swipe: touch && !selecting && !zoom ? session.swipe(start) : undefined };
    if (enabled && event.pointerType === "touch") {
      pointer.current.timer = window.setTimeout(() => {
        if (!page.active()) return;
        longPress.current = true;
        void context(start, client);
      }, 550);
    }
    try { event.currentTarget.setPointerCapture(event.pointerId); } catch { /* The pointer may already be up. */ }
  }

  function pointerMove(event: PointerEvent<HTMLCanvasElement>) {
    const drag = pointer.current;
    if (drag?.id === event.pointerId) {
      if (!suppressClick.current) {
        if (Math.hypot(event.clientX - drag.client.x, event.clientY - drag.client.y) < (drag.touch ? 8 : 4)) return;
        window.clearTimeout(drag.timer);
        suppressClick.current = true;
      }
      if (drag.swipe) {
        const surface = event.currentTarget;
        const box = surface.getBoundingClientRect();
        if (!box.width || !box.height) { cancelPointer(); return; }
        drag.swipe.move((drag.last.x - event.clientX) * surface.width / box.width,
          (drag.last.y - event.clientY) * surface.height / box.height);
        drag.last = { x: event.clientX, y: event.clientY };
      }
    } else if (enabled && !event.buttons && event.pointerType !== "touch") {
      controller.current?.hover(point(event.currentTarget, event.clientX, event.clientY));
    }
  }

  function pointerUp(event: PointerEvent<HTMLCanvasElement>) {
    const drag = pointer.current;
    if (!drag || drag.id !== event.pointerId) return;
    pointerMove(event);
    window.clearTimeout(drag.timer);
    pointer.current = undefined;
    if (!drag.page.active()) { suppressClick.current = true; return; }
    if (!suppressClick.current) {
      if (drag.touch) {
        // Handle the tap here and swallow the WebView's compatibility click.
        suppressClick.current = true;
        event.currentTarget.focus({ preventScroll: true });
        void controller.current?.send({ kind: preview?.touchEnabled ? "tap" : "click", ...drag.start });
      }
      return;
    }
    if (drag.swipe || drag.pan) return;
    const end = point(event.currentTarget, event.clientX, event.clientY);
    event.currentTarget.focus({ preventScroll: true });
    void controller.current?.send({ kind: "select", ...drag.start, endX: end.x, endY: end.y });
  }

  const bindings = {
    onPointerDown: pointerDown, onPointerMove: pointerMove, onPointerUp: pointerUp,
    onPointerCancel: cancelPointer, onLostPointerCapture: cancelPointer,
    onPointerLeave: () => controller.current?.stopHover(),
    onContextMenu: (event: React.MouseEvent<HTMLCanvasElement>) => {
      event.preventDefault();
      if (!longPress.current) void context(point(event.currentTarget, event.clientX, event.clientY),
        { x: event.clientX, y: event.clientY });
    },
    onClick: (event: React.MouseEvent<HTMLCanvasElement>) => {
      if (suppressClick.current) { suppressClick.current = false; return; }
      event.currentTarget.focus({ preventScroll: true });
      void controller.current?.send({ kind: "click", ...point(event.currentTarget, event.clientX, event.clientY) });
    },
    onCopy: (event: React.ClipboardEvent<HTMLCanvasElement>) => {
      event.preventDefault();
      event.stopPropagation();
      if (enabled && event.isTrusted) void transfer("copy");
    },
    onPaste: (event: React.ClipboardEvent<HTMLCanvasElement>) => {
      event.preventDefault();
      event.stopPropagation();
      if (enabled) {
        if (event.isTrusted) void transfer("paste", event.clipboardData);
      } else {
        const text = event.clipboardData.getData("text/plain");
        if (text) void controller.current?.send({ kind: "text", text });
      }
    },
  };

  function toolbar(disabled: boolean) {
    if (!enabled) return null;
    return <>
      <fieldset className="browser-edit" disabled={disabled || busy} aria-label="Page selection and clipboard">
        <button type="button" title="Select all" onClick={selectAll}><TextSelect size={15} />Select all</button>
        <button type="button" title="Copy selection" onClick={event => { if (event.isTrusted) void transfer("copy"); }}><Copy size={15} />Copy</button>
        <button type="button" title="Paste from this device" onClick={event => { if (event.isTrusted) void transfer("paste"); }}><ClipboardPaste size={15} />Paste</button>
        <button type="button" title="Paste files into this page" onClick={event => {
          if (!event.isTrusted) return;
          pickerPage.current = controller.current?.capture();
          if (pickerPage.current) picker.current?.click();
        }}><FileUp size={15} />Files</button>
        {mobile && <button type="button" aria-label="Drag to select" aria-pressed={selecting}
          onClick={() => setSelecting(value => !value)}><TextSelect size={15} />Select</button>}
        <span>{mobile ? selecting ? "Drag to select" : zoom ? "Drag to pan" : "Swipe to scroll · Hold for options"
          : "Drag to select · Right-click for options"}</span>
      </fieldset>
      {feedback && <div className="browser-clipboard-feedback" role="status">
        {picked.current || fallback.current ? <button type="button" className="button button-primary" disabled={disabled}
          onClick={event => {
            if (!event.isTrusted) return;
            const selection = picked.current;
            if (!selection) void transfer("finish");
            else if (selection.page.samePage()) void transfer("paste", selection.files);
            else { reset(); warn("The page changed. Select the files again."); }
          }}>
          {feedback}
        </button> : feedback}
      </div>}
      {menu && preview && <PageMenu menu={menu} page={preview} choose={choose} dismiss={() => setMenu(undefined)} />}
    </>;
  }

  return { bindings, reset, selecting, toolbar, transfer, busy, fileInput };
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
        <p>{page.engine && <strong>{page.engine === "chrome" ? "Chrome" : "WebKit"}{page.browserVersion &&
          <> <bdi>{page.browserVersion}</bdi></>} · </strong>}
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

function ForegroundPrompt({ host, engine, restore, dismiss, confirm }: {
  host: string; engine: Page["engine"]; restore: boolean; dismiss: () => void; confirm: () => void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  useDialogFocus(panel, dismiss);
  return <div className="browser-media-shade" onClick={event => { if (event.target === event.currentTarget) dismiss(); }}>
    <div className="browser-foreground-prompt" ref={panel} role="alertdialog" aria-modal="true"
      aria-labelledby="foreground-title" aria-describedby="foreground-description" tabIndex={-1}>
      <h3 id="foreground-title">{restore ? "Restore Chrome" : "Show browser"} on <bdi>{host}</bdi>?</h3>
      <div id="foreground-description">
        <p>Anyone at that computer can see the browser window, including sign-in pages and private information.</p>
        <p>{restore ? "Solar will restore the minimized Chrome window with its tabs and sign-ins." : engine === "webkit"
          ? "WebKit will show the current tab and keep its sign-ins."
          : "Chrome uses separate tabs and sign-ins in this window. It starts with a blank tab the first time. Hide the window to return to your original tabs."}</p>
        <p>Handing back minimizes the window and lets the Sprite continue in this session.</p>
      </div>
      <div className="button-row">
        <button type="button" className="button button-quiet" data-dialog-initial-focus onClick={dismiss}>Cancel</button>
        <button type="button" className="button button-primary" onClick={event => { if (event.isTrusted) confirm(); }}>
          <Monitor size={15} /> Show browser
        </button>
      </div>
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
  const foreground = useRef(page.foreground);
  useLayoutEffect(() => {
    const field = address.current;
    if (field && !loading) field.value = page.url || "";
  }, [active, profile?.id, page.pageId, page.url, loading, address]);
  useLayoutEffect(() => {
    strip.current?.querySelector('[aria-current="page"]')?.scrollIntoView({ inline: "nearest", block: "nearest" });
  }, [active]);
  useEffect(() => {
    if (!loading && (newTab.current || foreground.current !== page.foreground)) {
      foreground.current = page.foreground;
      newTab.current = false;
      if (!page.url) address.current?.focus({ preventScroll: true });
    }
  }, [loading, page.url, page.foreground, address]);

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

export function BrowserTakeover({ spriteId, name, onClose, onDone, hostId, hostName, mobile, approvalId, standalone }: {
  hostId?: string; hostName?: string; mobile?: boolean; approvalId?: string; standalone?: boolean;
  spriteId: string; name: string; onClose: () => void; onDone?: () => void | Promise<void>;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const address = useRef<HTMLInputElement>(null);
  const draft = useRef<HTMLInputElement>(null);
  const [zoom, setZoom] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const closeButton = useRef<HTMLButtonElement>(null);
  const controller = useRef<ReturnType<typeof controlBrowser> | null>(null);
  const [preview, setPage] = useState<Page>();
  const paused = preview?.paused === true;
  const page = paused ? undefined : preview;
  const origin = page?.origin;
  const [warning, setWarning] = useState("");
  const [loading, setLoading] = useState(false);
  const [failure, setFailure] = useState("");
  const [finishing, setFinishing] = useState(false);
  const [filling, setFilling] = useState(false);
  const androidFill = mobile && page?.fieldInputEnabled && origin?.startsWith("https://") && /Android/i.test(navigator.userAgent);
  const closing = useRef(false);
  const [confirmWindow, setConfirmWindow] = useState(false);
  const host = hostId ? hostName || "Remote host" : "This computer";
  const location = hostId ? hostName || "the remote computer" : "this computer";
  const editing = useBrowserEditing(controller, canvas, failure ? undefined : page, !!mobile, zoom, setWarning);
  async function dismiss() {
    if (closing.current) return;
    if (!standalone) { onClose(); return; }
    // The popup's JS context disappears on destroy. Finish the release here
    // instead of relying on a fire-and-forget unmount handler.
    closing.current = true;
    setFinishing(true);
    await controller.current?.close().catch(() => {});
    onClose();
  }
  useDialogFocus(panel, dismiss);
  useViewerClose(standalone, dismiss);
  useBrowserFit(controller, canvas, page?.resizable && !zoom && !loading && !finishing && !failure && !filling ? page.documentId : undefined);
  useEffect(() => {
    const session = controlBrowser(spriteId, canvas.current!, {
      show: setPage, fail: setFailure, warn: setWarning, setLoading,
      clearDraft: () => {
        setConfirmWindow(false);
        editing.reset();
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
    if (!session || closing.current) return;
    closing.current = true;
    setFinishing(true);
    try {
      const ok = await session.close(true);
      if (controller.current !== session) return;
      if (ok) {
        if (standalone && onDone) {
          try { await onDone(); }
          catch {
            setFailure("The browser was released. Solar couldn’t confirm that your Sprite resumed. Check the chat before continuing.");
            return;
          }
        }
        onClose();
        if (!standalone) onDone?.();
      }
    } catch (error) {
      setFailure(error instanceof ViewerTimeout ? error.message : browserFailureMessage(error) ??
        "Solar could not confirm the browser was released. Close this view and check the page before continuing.");
    } finally {
      closing.current = false;
      setFinishing(false);
    }
  }

  function focusAddress() {
    address.current?.focus();
    address.current?.select();
  }

  function shortcut(event: KeyboardEvent<HTMLDivElement>) {
    if (!(event.metaKey || event.ctrlKey) || event.altKey || event.shiftKey || !page || failure || loading || finishing
      || panel.current?.querySelector('[aria-modal="true"]')) return;
    switch (event.key.toLowerCase()) {
      case "l":
        event.preventDefault();
        event.stopPropagation();
        if (expanded) {
          setExpanded(false);
          requestAnimationFrame(focusAddress);
        } else focusAddress();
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
    if (shortcut && !altKey && !shiftKey && page?.clipboardEnabled) {
      const action = key.toLowerCase();
      if (action === "c" || (action === "v" && (navigator.clipboard || (!mobile && /^Mac/.test(navigator.platform))))) {
        event.preventDefault();
        event.stopPropagation();
        if (event.isTrusted && !event.repeat) void editing.transfer(action === "c" ? "copy" : "paste");
        return;
      }
    }
    if (shortcut && key.toLowerCase() === "v") return; // Older hosts take plain text via paste events.
    event.preventDefault();
    // Tab moves between fields on the page. Escape returns to Solar's controls
    // so the user can reach Done with the keyboard or press Escape again to close.
    if (key === "Escape") {
      closeButton.current?.focus();
      return;
    }
    const selectAll = ctrlKey !== metaKey && !shiftKey && !altKey && key.toLowerCase() === "a";
    if (selectAll || keys.has(key)) {
      const modifiers = selectAll ? 2 : Number(altKey) + 2 * Number(ctrlKey) + 4 * Number(metaKey) + 8 * Number(shiftKey);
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

  async function fillField() {
    const session = controller.current;
    const capture = session?.capture();
    if (!session || !capture || !androidFill || !origin || filling || finishing) return;
    setFilling(true);
    setWarning("");
    try {
      const result = await session.send({ kind: "focusedField" });
      if (controller.current !== session) return;
      const field = result && "field" in result && result.field;
      if (!capture.active() || !field || field.origin !== origin || !field.id) {
        setWarning("Tap a secure text field on the page first.");
        return;
      }
      const text = await requestAndroidField(field);
      if (!text || controller.current !== session) return;
      if (!capture.active()) {
        setWarning("The page changed. Select the field again to fill it.");
        return;
      }
      await session.send({ kind: "fillField", fieldId: field.id, origin, text });
    } catch {
      if (controller.current === session) setWarning("Couldn’t fill this field. Check the current page before trying again.");
    } finally {
      setFilling(false);
    }
  }

  function scroll(deltaY: number) {
    const page = canvas.current!;
    controller.current?.send({ kind: "scroll", x: Math.floor(page.width / 2), y: Math.floor(page.height / 2), deltaX: 0, deltaY });
  }

  return createPortal(
    <div className={standalone ? "browser-window" : "modal-backdrop browser-backdrop"} onDragEnter={blockDrop} onDragOver={blockDrop}
      onDragLeave={blockDrop} onDrop={blockDrop}>
      <div className={standalone ? "browser-panel" : "modal browser-panel"} role={standalone ? "main" : "dialog"}
        data-expanded={expanded && !failure && !paused ? true : undefined}
        onKeyDownCapture={shortcut} aria-modal={standalone ? undefined : true} aria-labelledby="browser-title" ref={panel} tabIndex={-1}>
        <div className="browser-chrome">
          <header className="browser-toolbar">
            <Globe size={18} aria-hidden="true" />
            <h2 id="browser-title"><bdi>{name}</bdi><span className="browser-label">’s browser</span> <span>· <bdi>{host}</bdi></span></h2>
            {page && !failure && <span className="browser-control-status">{finishing ? "Handing back…" : "You’re in control"}</span>}
            <bdi className="browser-origin" dir="ltr">{origin}</bdi>
            {page?.foreground !== undefined && !failure && <button type="button" className="browser-foreground"
              aria-pressed={page.foreground} disabled={loading || finishing} title={(page.foreground ? "Hide" : "Show") + " the browser window on " + location}
              onClick={() => {
                setExpanded(false);
                if (page.foreground) void controller.current?.navigate({ kind: "setForeground", enabled: false });
                else setConfirmWindow(true);
              }}>
              <Monitor size={15} />{page.foreground ? "Hide" : "Show"} {hostId ? "on host" : "window"}
            </button>}
            {page && !failure && <button type="button" className="icon-button browser-expand"
              aria-label={expanded ? "Show browser controls" : "Expand page"} title={expanded ? "Show browser controls" : "Expand page"}
              disabled={loading || finishing || editing.busy}
              onClick={() => { setExpanded(value => !value); setZoom(false); }}>
              {expanded ? <Minimize2 size={17} /> : <Maximize2 size={17} />}
            </button>}
            <button ref={closeButton} type="button" className="icon-button" aria-label="Close browser view"
              title={onDone ? "Close without resuming" : "Close browser view"}
              disabled={finishing} onClick={dismiss}><X size={17} /></button>
          </header>
          {confirmWindow && preview?.foreground === false && !failure && <ForegroundPrompt host={location} engine={preview.engine} restore={paused}
            dismiss={() => setConfirmWindow(false)} confirm={() => {
              setConfirmWindow(false);
              void controller.current?.navigate({ kind: "setForeground", enabled: true });
            }} />}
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
          <canvas ref={canvas} role="application" aria-label={mobile
            ? `Live page. Tap to interact. ${editing.selecting ? "Drag to select" : zoom ? "Drag to pan" : "Swipe to scroll"}.`
            : "Live page. Click to interact. Escape returns to Solar’s controls."}
            tabIndex={origin && !failure ? 0 : -1} hidden={!origin || !!failure}
            style={!zoom && page?.resizable ? { width: `min(100cqw, 100cqh * ${page.aspectRatio})` } : undefined}
            className={(mobile || page?.clipboardEnabled) && (!zoom || editing.selecting) ? "drag-select" : undefined}
            onKeyDown={keyDown} {...editing.bindings} />
          {failure ? <p role="alert">{failure}</p> : paused ?
            <div className="browser-paused">
              <Monitor size={26} aria-hidden="true" />
              <h3>Chrome is minimized</h3>
              <p>Restore the window on <bdi>{location}</bdi> to continue where you left off, or switch to the Sprite’s separate background tabs.</p>
              <div className="button-row">
                <button type="button" className="button button-primary" disabled={loading || finishing}
                  onClick={() => setConfirmWindow(true)}>{hostId ? "Show on host" : "Show window"}</button>
                <button type="button" className="button button-secondary" disabled={loading || finishing}
                  onClick={() => controller.current?.navigate({ kind: "setForeground", enabled: false })}>Use background tabs</button>
              </div>
            </div> :
            !origin && <p role="status"><LoaderCircle className="spin" size={16} /> Connecting to the browser…</p>}
        </div>
        <div className="browser-actions">
          {!paused && editing.fileInput}
          {editing.toolbar(loading || finishing)}
          {mobile && origin && !failure && <fieldset disabled={loading || finishing || filling} className="browser-controls" aria-label="Page controls">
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
              {androidFill && <button type="button" className="browser-fill" title="Fill field with Android" aria-label="Fill field"
                onClick={event => { if (event.isTrusted) void fillField(); }}>
                {filling ? <LoaderCircle size={17} className="spin" /> : <KeyRound size={17} />}
              </button>}
              <input ref={draft} type="password" aria-label="Text for selected field" autoComplete="off" autoCorrect="off"
                autoCapitalize="off" spellCheck={false} maxLength={8192} disabled={finishing} enterKeyHint="send"
                placeholder="Tap a field, then type here" onKeyDown={event => {
                  if (event.key === "Enter" && !event.nativeEvent.isComposing) { event.preventDefault(); sendText(); }
                }}/>
              <button type="button" onClick={sendText} disabled={finishing} aria-label="Send text to page"><Send size={17} /></button>
            </div>
          </fieldset>}
          <footer className="browser-toolbar">
            <p>{failure ? onDone && "Check your Sprite’s chat before continuing." : !paused && <>
              {!mobile && <span>Browser tools pause here. </span>}
              Check the site before signing in. Your Sprite can use this page afterward.
              {!mobile && <span> Press Esc to return to Solar’s controls.</span>}
            </>}</p>
            {!failure && <button className="button button-primary" type="button" disabled={!preview || loading || finishing || editing.busy || filling}
              onClick={() => void finish()}><Check size={15} /> {onDone ? "Done and resume" : "Hand back"}</button>}
            {failure && <button className="button button-quiet" type="button" onClick={dismiss}>Close</button>}
          </footer>
        </div>
      </div>
    </div>, (mobile && document.querySelector(".mobile-companion")) || document.body);
}
