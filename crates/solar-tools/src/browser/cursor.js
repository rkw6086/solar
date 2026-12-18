((x, y) => {
  let hit = document.elementFromPoint(x, y);
  while (hit?.shadowRoot) {
    const child = hit.shadowRoot.elementFromPoint?.(x, y);
    if (!child || child === hit) break;
    hit = child;
  }
  if (!hit) return 'default';
  if (hit.closest(':disabled,[aria-disabled="true" i]')) return 'not-allowed';
  const style = getComputedStyle(hit), css = style.cursor;
  // Never return a custom image, even if followed by a standard fallback.
  if (css !== 'auto' && css !== 'default') return /^[a-z-]{1,24}$/.test(css) ? css : 'default';
  if (hit.isContentEditable || hit.matches('textarea,input:not([type]),input:is([type=text],[type=password],[type=tel],[type=url],[type=email],[type=search],[type=number])')) return 'text';
  if (hit.closest('a[href],button,summary,select,[role=button],[role=link],input:is([type=checkbox],[type=radio],[type=button],[type=submit])')) return 'pointer';
  // Computed 'auto' also covers selectable body text. A caret can snap
  // to the nearest line even over whitespace, so check the actual glyphs.
  if (css === 'auto' && style.userSelect !== 'none' && style.webkitUserSelect !== 'none') {
    const pos = document.caretPositionFromPoint?.(x, y);
    const range = pos ? document.createRange() : document.caretRangeFromPoint?.(x, y);
    const node = pos?.offsetNode ?? range?.startContainer;
    if (node?.nodeType === Node.TEXT_NODE && hit.contains(node)) {
      const offset = pos?.offset ?? range.startOffset;
      range.setStart(node, Math.max(0, offset - 1));
      range.setEnd(node, Math.min(node.length, offset + 1));
      for (const rect of range.getClientRects()) {
        if (x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom) return 'text';
      }
    }
  }
  return 'default';
})
