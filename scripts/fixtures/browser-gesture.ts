// Ask the isolated Chromium fixture to issue a trusted user key press.
// The production clipboard controls deliberately ignore synthetic clicks.
export async function gesture(target: HTMLElement, key: "Enter" | "c" | "v" = "Enter") {
  target.focus({ preventScroll: true });
  if (document.activeElement !== target) throw new Error("Gesture target was not focusable");
  document.body.dataset.testKey = key;
  for (let i = 0; i < 250; i++) {
    if (!document.body.dataset.testKey) return;
    await new Promise(resolve => setTimeout(resolve, 10));
  }
  throw new Error("Timed out waiting for a trusted browser gesture");
}
