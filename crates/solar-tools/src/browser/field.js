// Runs only in Solar's private scripting world. Never store an identifier on
// the DOM or read a field's current value. Focus verification and replacement
// must happen synchronously, without a page callback in between.
(({id, origin, text}) => {
  const slot = Symbol.for('solar.manualField');
  const previous = globalThis[slot];
  delete globalThis[slot];
  previous?.stop();

  if (self !== top || !isSecureContext || location.protocol !== 'https:' ||
      location.origin !== origin || globalThis.solarMixedContentFailure === true) return null;
  const field = document.activeElement;
  const multiline = field instanceof HTMLTextAreaElement;
  if ((!multiline && !(field instanceof HTMLInputElement)) ||
      field.matches(':disabled') || field.readOnly || !field.isConnected ||
      field.closest('[inert],[hidden],[aria-hidden="true" i]')) return null;
  const type = multiline ? 'text' : field.type;
  if (!['text','email','password','tel','number','search','url'].includes(type)) return null;
  const rect = field.getBoundingClientRect();
  const x = Math.max(0, rect.left), right = Math.min(innerWidth, rect.right);
  const y = Math.max(0, rect.top), bottom = Math.min(innerHeight, rect.bottom);
  if (right - x < 2 || bottom - y < 2 ||
      document.elementFromPoint((x + right) / 2, (y + bottom) / 2) !== field) return null;
  for (let node = field; node; node = node.parentElement) {
    const style = getComputedStyle(node);
    if (style.visibility !== 'visible' || style.opacity === '0' || style.contentVisibility === 'hidden') return null;
  }

  const action = field.form?.getAttribute('action');
  if (action) {
    try { if (new URL(action, document.baseURI).origin !== origin) return null; }
    catch { return null; }
  }
  const autocomplete = field.autocomplete.toLowerCase().split(/\s+/);
  const name = [field.name, field.id].find(s => /^[A-Za-z][A-Za-z0-9_.-]{0,63}$/.test(s));
  let kind = type;
  if (autocomplete.includes('one-time-code')) kind = 'otp';
  else if (type !== 'password') {
    if (autocomplete.includes('username')) kind = 'username';
    else if (autocomplete.includes('email')) kind = 'email';
    else if (autocomplete.includes('tel')) kind = 'tel';
    else if (type === 'text' && /^(username|user|login)$/i.test(name)) kind = 'username';
  }
  const signature = JSON.stringify([field.name, field.id, field.autocomplete, type, action]);
  if (text === undefined) {
    function clear() { delete globalThis[slot]; }
    field.addEventListener('blur', clear, {once: true});
    globalThis[slot] = {id, field, signature, stop: () => field.removeEventListener('blur', clear)};
    return {kind, name};
  }
  if (!previous || previous.id !== id || previous.field !== field ||
      previous.signature !== signature || (!multiline && /[\r\n]/.test(text)) ||
      (field.maxLength >= 0 && text.length > field.maxLength)) return null;

  // Reject values the browser would silently rewrite, e.g. an invalid number.
  const probe = document.createElement(multiline ? 'textarea' : 'input');
  if (!multiline) probe.type = type;
  probe.value = text;
  if (probe.value !== text) return null;
  const proto = multiline ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  Object.getOwnPropertyDescriptor(proto, 'value').set.call(field, text);
  field.dispatchEvent(new InputEvent('input', {bubbles:true, composed:true, inputType:'insertReplacementText'}));
  return true;
})
