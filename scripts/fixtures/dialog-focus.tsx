import { StrictMode, useState } from "react";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { Modal } from "../../src/components/Modal";
import { OrbitProgress } from "../../src/components/OrbitProgress";

let refresh: () => void;
let finish: (success: boolean) => void;
let closedAt = -1;

function Editor() {
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [revision, setRevision] = useState(0);
  refresh = () => setRevision(n => n + 1);
  finish = success => { setBusy(false); if (success) setOpen(false); };
  return <><button id="open" onClick={() => setOpen(true)}>Open editor</button>
    {open && <><Modal title="Edit Sprite" dismissible={!busy} onClose={() => { closedAt = revision; setOpen(false); }}>
      <form inert={busy}>
        <input id="name" data-dialog-initial-focus disabled={busy} />
        <textarea id="notes" disabled={busy} />
        <button id="save" type="button" disabled={busy} onClick={() => setBusy(true)}>Save</button>
      </form>
    </Modal>{busy && <OrbitProgress name="Test Sprite" color="#f0be82" creating />}</>}
  </>;
}

const element = (selector: string) => document.querySelector<HTMLElement>(selector)!;
function focused(selector: string) {
  if (document.activeElement !== element(selector)) throw new Error(`Expected focus on ${selector}`);
}
function click(selector: string) {
  const button = element(selector);
  button.focus(); // Programmatic click alone doesn't reproduce a focused opener.
  flushSync(() => button.click());
}
function key(key: string, shiftKey = false) {
  flushSync(() => document.activeElement?.dispatchEvent(new KeyboardEvent("keydown", { key, shiftKey, bubbles: true, cancelable: true })));
}

async function check() {
  const root = createRoot(element("#root"));
  flushSync(() => root.render(<StrictMode><Editor /></StrictMode>));
  click("#open");
  focused("#name");
  const notes = element("#notes") as HTMLTextAreaElement;
  notes.focus();
  notes.value = "keep my draft";
  notes.setSelectionRange(2, 5);
  flushSync(() => refresh());
  focused("#notes");
  if (notes.selectionStart !== 2 || notes.selectionEnd !== 5 || notes.value !== "keep my draft") throw new Error("Lost draft selection");

  click("#save");
  focused(".orbit-progress-dialog");
  flushSync(() => refresh());
  key("Escape");
  key("Tab");
  key("Tab", true);
  focused(".orbit-progress-dialog");
  flushSync(() => finish(false));
  await Promise.resolve(); // The editor becomes interactive at the end of the commit.
  focused("#save");
  key("Tab");
  focused('[aria-label="Close dialog"]');
  key("Tab", true);
  focused("#save");
  key("Escape");
  focused("#open");
  if (closedAt !== 2) throw new Error("Escape called a stale handler");

  click("#open");
  focused("#name");
  click("#save");
  flushSync(() => finish(true));
  await Promise.resolve();
  focused("#open");
}

void check().then(
  () => { document.body.dataset.focusResult = "passed"; },
  error => { document.body.dataset.focusResult = String(error); },
);
