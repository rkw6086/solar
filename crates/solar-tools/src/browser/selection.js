(({mode, x, y, endX, endY}) => {
  if (mode === 'target') {
    // Retain a reference only in Solar's isolated world for explicit Copy.
    globalThis.solarCopyTarget = document.elementFromPoint(x, y);
    return true;
  }

  globalThis.solarCopyTarget = null;
  const selection = window.getSelection();
  if (!selection) return false;
  if (mode === 'all') {
    const active = document.activeElement;
    if (active?.matches('iframe,frame')) return 'embedded_frame';
    if (active?.matches('input,textarea')) {
      active.select();
      return true;
    }
    let root = active?.isContentEditable ? active : document.body;
    while (root?.parentElement?.isContentEditable) root = root.parentElement;
    if (!root) return false;
    const range = document.createRange();
    range.selectNodeContents(root);
    selection.removeAllRanges();
    selection.addRange(range);
    return true;
  }

  // Resolve text endpoints without pressing a link, dragging an image,
  // or synthesizing a drop event. WebKit also supports the older range API.
  function caret(px, py) {
    const pos = document.caretPositionFromPoint?.(px, py);
    if (pos) return [pos.offsetNode, pos.offset];
    const range = document.caretRangeFromPoint?.(px, py);
    return range && [range.startContainer, range.startOffset];
  }

  const start = document.elementFromPoint(x, y);
  const end = document.elementFromPoint(endX, endY);
  for (const hit of [start, end]) {
    if (!hit) return false;
    if (hit.matches('iframe,frame')) return 'embedded_frame';
    const style = getComputedStyle(hit);
    if (style.userSelect === 'none' || style.webkitUserSelect === 'none') return false;
  }
  const a = caret(x, y), b = caret(endX, endY);
  if (!a || !b || a[0].getRootNode() !== b[0].getRootNode()) return false;
  if (start.matches('input,textarea') || end.matches('input,textarea')) {
    if (start !== end || a[0] !== start || b[0] !== start || start.selectionStart === null) return false;
    start.focus({preventScroll: true});
    start.setSelectionRange(Math.min(a[1], b[1]), Math.max(a[1], b[1]), a[1] > b[1] ? 'backward' : 'forward');
    return true;
  }
  // WebKit can retain input focus even after selecting text elsewhere.
  // Release it so subsequent keyboard actions target the visible selection.
  if (document.activeElement?.matches('input,textarea')) document.activeElement.blur();
  selection.setBaseAndExtent(a[0], a[1], b[0], b[1]);
  return true;
})
