import { useCallback, useLayoutEffect, useRef } from "react";
import type { HTMLAttributes } from "react";

const endTolerance = 2;

function atEnd(pane: HTMLElement) {
  return pane.scrollHeight - pane.clientHeight - pane.scrollTop <= endTolerance;
}

/** Both chat surfaces follow the actual scrollable pane, including footer cards
 * and dynamic virtual row heights. Only a reader's gesture pauses following. */
export function useChatScroll(threadKey: string) {
  const pane = useRef<HTMLDivElement>(null);
  const content = useRef<HTMLDivElement>(null);
  const following = useRef(true);
  const intent = useRef<{ direction: "up" | "down" | "drag" | null; until: number }>({ direction: null, until: 0 });
  const touchY = useRef(0);
  const frame = useRef(0);
  const pin = useCallback(() => {
    const node = pane.current;
    if (node && node.clientHeight > 0 && following.current && !atEnd(node)) node.scrollTop = node.scrollHeight;
  }, []);
  const schedule = useCallback(() => {
    if (!following.current || frame.current) return;
    frame.current = requestAnimationFrame(() => { frame.current = 0; pin(); });
  }, [pin]);
  const pauseFollow = useCallback(() => {
    following.current = false;
    intent.current = { direction: null, until: 0 };
  }, []);
  const followLatest = useCallback(() => {
    following.current = true;
    intent.current = { direction: null, until: 0 };
    pin();
    schedule();
  }, [pin, schedule]);

  // A single React commit can both append content and resize the composer.
  // Align before paint; the observer covers changes that happen after commit.
  useLayoutEffect(pin);
  useLayoutEffect(() => {
    followLatest();
    const node = pane.current;
    const body = content.current;
    if (!node || !body) return;
    // The virtualizer may replace an estimate after the chat render. Observe
    // both sides: the content can grow and the pane can shrink independently.
    const observer = new ResizeObserver(() => { pin(); schedule(); });
    observer.observe(node);
    observer.observe(body);
    function finishDrag() {
      if (intent.current.direction !== "drag") return;
      intent.current.until = performance.now() + 900;
      if (pane.current && atEnd(pane.current)) followLatest();
    }
    // The mouse may be released outside the scroll pane while dragging its
    // scrollbar. An abandoned drag must not reinterpret later layout changes.
    window.addEventListener("pointerup", finishDrag, true);
    window.addEventListener("pointercancel", finishDrag, true);
    return () => {
      observer.disconnect();
      window.removeEventListener("pointerup", finishDrag, true);
      window.removeEventListener("pointercancel", finishDrag, true);
      cancelAnimationFrame(frame.current);
      frame.current = 0;
    };
  }, [threadKey, followLatest, pin, schedule]);

  function gesture(direction: "up" | "down" | "drag", duration = 900) {
    if (direction === "up") following.current = false;
    intent.current = { direction, until: performance.now() + duration };
    if (direction === "down" && pane.current && atEnd(pane.current)) followLatest();
  }
  const paneProps: HTMLAttributes<HTMLDivElement> = {
    onWheel: event => { if (event.deltaY) gesture(event.deltaY < 0 ? "up" : "down"); },
    onTouchStart: event => { touchY.current = event.touches[0]?.clientY ?? 0; },
    onTouchMove: event => {
      const y = event.touches[0]?.clientY ?? touchY.current;
      if (y !== touchY.current) gesture(y > touchY.current ? "up" : "down");
      touchY.current = y;
    },
    onKeyDown: event => {
      if (event.target !== event.currentTarget) return;
      if (event.key === "End" || event.key === "Home") {
        event.preventDefault();
        if (event.key === "End") followLatest();
        else { pauseFollow(); event.currentTarget.scrollTop = 0; }
      } else if (["ArrowUp", "PageUp"].includes(event.key) || (event.key === " " && event.shiftKey)) gesture("up");
      else if (["ArrowDown", "PageDown", " "].includes(event.key)) gesture("down");
    },
    onPointerDown: event => {
      const node = event.currentTarget;
      if (event.pointerType === "mouse" && event.target === node && event.clientX >= node.getBoundingClientRect().right - 18) {
        following.current = false;
        gesture("drag", Number.POSITIVE_INFINITY);
      }
    },
    onScroll: event => {
      const node = event.currentTarget;
      const { direction, until } = intent.current;
      if (direction === "drag" && performance.now() <= until) following.current = atEnd(node);
      else if (!following.current && direction === "down" && performance.now() <= until && atEnd(node)) followLatest();
      else if (following.current && !atEnd(node)) schedule();
    },
  };
  return { pane, content, following, paneProps, pauseFollow, followLatest };
}
