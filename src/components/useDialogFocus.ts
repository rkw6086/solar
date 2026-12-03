import { useLayoutEffect, useRef } from "react";
import type { RefObject } from "react";

type Dialog = { panel: HTMLElement; opener: HTMLElement | null; lastFocused: HTMLElement | null };
const dialogs = new WeakMap<Document, Dialog[]>();

function available(element: HTMLElement | null): element is HTMLElement {
  return !!element?.isConnected && !element.matches(":disabled") && !element.closest("[hidden], [inert]")
    && element.getClientRects().length > 0 && getComputedStyle(element).visibility !== "hidden";
}

function tabbable(panel: HTMLElement): HTMLElement[] {
  return Array.from(panel.querySelectorAll<HTMLElement>("button, input, select, textarea, a[href], [tabindex], [contenteditable=true]"))
    .filter(element => element.tabIndex >= 0 && available(element));
}

function initial(panel: HTMLElement): HTMLElement {
  const preferred = panel.querySelector<HTMLElement>("[data-dialog-initial-focus]");
  return available(preferred) ? preferred : (tabbable(panel)[0] ?? panel);
}

/** Enter focus once per mounted dialog. The latest dismissal policy can change while typing. */
export function useDialogFocus(ref: RefObject<HTMLDivElement | null>, dismiss?: () => void) {
  const latestDismiss = useRef(dismiss);
  useLayoutEffect(() => { latestDismiss.current = dismiss; }, [dismiss]);

  useLayoutEffect(() => {
    const panel = ref.current;
    if (!panel) return;
    const doc = panel.ownerDocument;
    const stack = dialogs.get(doc) ?? [];
    dialogs.set(doc, stack);
    const dialog: Dialog = { panel, opener: doc.activeElement instanceof HTMLElement ? doc.activeElement : null, lastFocused: null };
    stack.push(dialog);
    const focus = (event: FocusEvent) => {
      if (event.target instanceof HTMLElement) dialog.lastFocused = event.target;
    };
    panel.addEventListener("focusin", focus);
    if (!panel.contains(doc.activeElement)) initial(panel).focus({ preventScroll: true });
    const keydown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || stack.at(-1) !== dialog) return;
      if (event.key === "Escape") {
        event.preventDefault();
        latestDismiss.current?.();
        return;
      }
      if (event.key !== "Tab") return;
      const elements = tabbable(panel);
      const first = elements[0] ?? panel;
      const last = elements.at(-1) ?? panel;
      const active = doc.activeElement;
      if (!panel.contains(active) || active === panel || (event.shiftKey ? active === first : active === last)) {
        event.preventDefault();
        (event.shiftKey ? last : first).focus({ preventScroll: true });
      }
    };
    doc.addEventListener("keydown", keydown);
    return () => {
      panel.removeEventListener("focusin", focus);
      doc.removeEventListener("keydown", keydown);
      const index = stack.indexOf(dialog);
      const above = stack[index + 1];
      stack.splice(index, 1);
      if (above) {
        // The editor and its progress overlay may close in the same render.
        above.opener = dialog.opener;
        return;
      }
      const parent = stack.at(-1);
      if (parent) {
        // React can remove the overlay before it clears inert and disabled
        // from the form. Wait for the current commit to finish before restoring.
        const opener = parent.panel.contains(dialog.opener) ? dialog.opener : parent.lastFocused;
        queueMicrotask(() => {
          if (stack.at(-1) !== parent || parent.panel.contains(doc.activeElement)) return;
          (available(opener) ? opener : initial(parent.panel)).focus({ preventScroll: true });
        });
      } else if (available(dialog.opener)) {
        dialog.opener.focus({ preventScroll: true });
      }
    };
  }, [ref]);
}
