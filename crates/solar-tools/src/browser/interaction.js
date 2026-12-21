((selector, text) => {
  let e;
  try { e = document.querySelector(selector); }
  catch { return {failure:'invalid_selector'}; }
  if (!e) return {failure:'element_missing'};
  if (e.type === 'file' || e.control?.type === 'file') return {failure:'interaction_unavailable'};
  if (e.disabled || e.matches(':disabled') || e.getAttribute('aria-disabled') === 'true')
    return {failure:'field_readonly'};
  if (text === null) {
    if (typeof e.click !== 'function') return {failure:'interaction_unavailable'};
    e.scrollIntoView({block:'center'});
    e.click();
    return {clicked:true};
  }
  if (e.readOnly) return {failure:'field_readonly'};
  if (e.isContentEditable) {
    e.focus();
    e.textContent = text;
  } else {
    if (!(e instanceof HTMLInputElement || e instanceof HTMLTextAreaElement || e instanceof HTMLSelectElement)
         || e.type === 'file') return {failure:'interaction_unavailable'};
    const p = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(e),'value');
    e.focus();
    if (p?.set) p.set.call(e,text);
    else e.value = text;
  }
  e.dispatchEvent(new Event('input',{bubbles:true}));
  e.dispatchEvent(new Event('change',{bubbles:true}));
  return {typed:true};
})
