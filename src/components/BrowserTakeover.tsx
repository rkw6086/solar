import { useEffect, useRef, useState } from "react";
import type { DragEvent, KeyboardEvent } from "react";
import { createPortal } from "react-dom";
import { Check, Globe, LoaderCircle, X } from "lucide-react";
import { api } from "../api";
import { errorText } from "../types";
import { useDialogFocus } from "./useDialogFocus";
import "./browserTakeover.css";

interface Frame {
  documentId: string;
  origin: string;
  width: number;
  height: number;
  jpeg: string;
}
type Input =
  | { kind: "click"; x: number; y: number }
  | { kind: "scroll"; x: number; y: number; deltaX: number; deltaY: number }
  | { kind: "text"; text: string }
  | { kind: "key"; key: string; modifiers: number };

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
  show: (origin: string) => void, fail: (message: string) => void) {
  let lease: string | undefined;
  let documentId: string | undefined;
  let timer: number | undefined;
  let stopping = false;
  let discard = false;
  let failed = false;
  let sequence = Promise.resolve();
  let release: Promise<boolean> | undefined;
  let visibility = 0;

  function clear() {
    documentId = undefined;
    canvas.width = 0;
    canvas.blur();
    show("");
  }

  // On Done, drain submitted actions before releasing. Dismissal and unmount
  // abandon unsent input and still release a lease that arrives late.
  function close(done = false) {
    if (!done) discard = true;
    stopping = true;
    window.clearTimeout(timer);
    document.removeEventListener("visibilitychange", onVisibility);
    canvas.removeEventListener("wheel", onWheel);
    release ??= sequence.then(async () => {
      if (lease) await api("browser_release", { spriteId, lease });
      return !failed;
    });
    return release;
  }

  function enqueue(action: () => Promise<void>) {
    if (stopping) return;
    sequence = sequence.then(() => { if (!discard) return action(); }).catch(error => {
      if (discard) return;
      failed = true;
      clear();
      fail(lease ? "Browser control stopped. Reopen the page to check what happened before trying again." : errorText(error));
      void close().catch(() => {});
    });
  }

  async function draw(frame: Frame, version: number) {
    if (stopping || document.hidden || version !== visibility) return;
    const image = new Image();
    image.src = "data:image/jpeg;base64," + frame.jpeg;
    await image.decode();
    if (stopping || document.hidden || version !== visibility) return;
    if (documentId && documentId !== frame.documentId) canvas.blur();
    canvas.width = frame.width;
    canvas.height = frame.height;
    canvas.getContext("2d")!.drawImage(image, 0, 0, frame.width, frame.height);
    documentId = frame.documentId;
    show(/^https?:\/\//i.test(frame.origin) ? new URL(frame.origin).origin : "Blank page");
  }

  function schedule() {
    if (stopping || document.hidden || timer !== undefined) return;
    const version = visibility;
    timer = window.setTimeout(() => enqueue(async () => {
      if (version !== visibility) return;
      timer = undefined;
      if (!document.hidden) await draw(await api<Frame>("browser_frame", { spriteId, lease }), version);
      schedule();
    }), 350);
  }

  function onVisibility() {
    visibility++;
    if (document.hidden) {
      window.clearTimeout(timer);
      timer = undefined;
      clear();
    } else schedule();
  }

  function send(event: Input) {
    const target = documentId;
    const version = visibility;
    if (!target || document.hidden) return;
    enqueue(async () => {
      if (target === documentId && version === visibility && !document.hidden) {
        await api("browser_input", { spriteId, lease, documentId: target, event });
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
  enqueue(async () => {
    const version = visibility;
    const taken = await api<{ lease: string; frame: Frame }>("browser_take_over", { spriteId });
    lease = taken.lease;
    await draw(taken.frame, version);
    schedule();
  });
  return { send, close };
}

const keys = new Set(["Enter", "Backspace", "Delete", "Tab", "ArrowLeft", "ArrowRight", "ArrowUp",
  "ArrowDown", "Home", "End", "PageUp", "PageDown"]);
function blockDrop(event: DragEvent) {
  event.stopPropagation();
  event.preventDefault();
}

export function BrowserTakeover({ spriteId, name, onClose, onDone }: {
  spriteId: string; name: string; onClose: () => void; onDone?: () => void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const closeButton = useRef<HTMLButtonElement>(null);
  const controller = useRef<ReturnType<typeof controlBrowser> | null>(null);
  const [origin, setOrigin] = useState("");
  const [failure, setFailure] = useState("");
  const [finishing, setFinishing] = useState(false);
  useDialogFocus(panel, finishing ? undefined : onClose);
  useEffect(() => {
    const session = controlBrowser(spriteId, canvas.current!, setOrigin, setFailure);
    controller.current = session;
    return () => {
      controller.current = null;
      void session.close().catch(() => {});
    };
  }, [spriteId]);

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
    } catch {
      setFailure("Solar could not confirm the browser was released. Close this view and check the page before continuing.");
    } finally {
      setFinishing(false);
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

  return createPortal(
    <div className="modal-backdrop browser-backdrop" onDragEnter={blockDrop} onDragOver={blockDrop}
      onDragLeave={blockDrop} onDrop={blockDrop}>
      <div className="modal browser-panel" role="dialog" aria-modal="true" aria-labelledby="browser-title" ref={panel} tabIndex={-1}>
        <header className="browser-toolbar">
          <Globe size={18} aria-hidden="true" />
          <h2 id="browser-title">{name}’s browser</h2>
          <bdi className="browser-origin" dir="ltr">{origin}</bdi>
          <button ref={closeButton} type="button" className="icon-button" aria-label="Close browser view"
            title={onDone ? "Close without resuming" : "Close browser view"}
            disabled={finishing} onClick={onClose}><X size={17} /></button>
        </header>
        <div className="browser-viewport">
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
        <footer className="browser-toolbar">
          <p>{failure ? onDone && "Your Sprite is still waiting." :
            "Browser tools pause here. Check the site before signing in. Your Sprite can use the page afterward. Press Esc to return to Solar’s controls."}</p>
          {!failure && <button className="button button-primary" type="button" disabled={!origin || finishing}
            onClick={() => void finish()}><Check size={15} /> {onDone ? "Done and resume" : "Hand back"}</button>}
          {failure && <button className="button button-quiet" type="button" onClick={onClose}>Close</button>}
        </footer>
      </div>
    </div>, document.body);
}
