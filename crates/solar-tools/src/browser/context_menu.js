// Runs in Solar's isolated world. A page that cancels contextmenu owns the
// menu. Native application menus cannot be captured in the page bitmap.
(({x, y, resolve}) => {
  const target = document.elementFromPoint(x, y);
  const anchor = target?.closest('a[href],area[href]');
  const address = () => {
    if (!anchor) return '';
    try {
      const url = new URL(anchor.getAttribute('href'), anchor.baseURI);
      return ['http:', 'https:'].includes(url.protocol) && !url.username && !url.password &&
        url.href.length <= 8192 ? url.href : '';
    } catch { return ''; }
  };
  if (resolve) {
    const saved = globalThis.solarMenuLink;
    globalThis.solarMenuLink = null;
    return saved && saved.anchor === anchor && saved.x === x && saved.y === y &&
      saved.href === address() ? saved.href : null;
  }
  globalThis.solarMenuLink = null;
  if (!target) return {};
  if (target.matches('iframe,frame')) return {frame: true};
  const init = {view: window, bubbles: true, composed: true, cancelable: true, button: 2,
    buttons: 2, clientX: x, clientY: y, pointerId: 1, pointerType: 'mouse', isPrimary: true};
  const pointer = window.PointerEvent || MouseEvent;
  const down = target.dispatchEvent(new pointer('pointerdown', init));
  if (down) target.dispatchEvent(new MouseEvent('mousedown', init));
  const handled = !target.dispatchEvent(new pointer('contextmenu', init));
  const up = {...init, buttons: 0};
  target.dispatchEvent(new pointer('pointerup', up));
  if (down) target.dispatchEvent(new MouseEvent('mouseup', up));
  if (handled || !target.isConnected) return {handled: true};

  const field = target.closest('textarea,input');
  const editable = target.isContentEditable || !!field && !field.disabled && !field.readOnly &&
    (field.tagName === 'TEXTAREA' || /^(text|email|search|number|url|tel|password)$/.test(field.type));
  if (editable && document.activeElement !== target && !(document.activeElement?.isContentEditable && document.activeElement.contains(target))) {
    target.focus({preventScroll: true});
  }
  const active = document.activeElement;
  const protectedField = active?.matches('input,textarea') && (active.type === 'password' ||
    /(?:password|one-time-code|cc-csc)/.test(active.autocomplete) || getComputedStyle(active).webkitTextSecurity === 'disc');
  const selection = !protectedField && (!!(active?.selectionEnd > active?.selectionStart) ||
    document.getSelection()?.isCollapsed === false);
  const href = address();
  if (href) globalThis.solarMenuLink = {x, y, anchor, href};
  return {handled: false, link: !!href, media: !!target.closest('img,video,audio,canvas'),
    selection, editable: editable && (document.activeElement === target ||
      target.isContentEditable && document.activeElement?.contains(target))};
})
