(() => {
  // A plain HTTP link is not mixed content. Only look at subresources of
  // secure pages. A reference alone cannot tell us what the browser loaded.
  function insecure(value) {
    if (!value) return false;
    try {
      const url = new URL(value, document.baseURI);
      return url.protocol === 'http:' &&
        !/^(?:127(?:\.\d{1,3}){3}$|\[::1\]$|(?:.*\.)?localhost\.?$)/i.test(url.hostname);
    } catch { return false; }
  }
  let mixedContent;
  if (location.protocol === 'https:') {
    if (globalThis.solarMixedContentFailure === true) {
      mixedContent = 'failed';
    } else {
      for (const e of document.querySelectorAll('script[src],iframe[src],link[rel~="stylesheet" i][href],object[data],embed[src]')) {
        if (insecure(e.getAttribute('src') ?? e.getAttribute('href') ?? e.getAttribute('data'))) {
          mixedContent = 'referenced';
          break;
        }
      }
    }
  }
  const elements = Array.from(document.querySelectorAll('a,button,input,textarea,select,[role="button"],[contenteditable="true"]'))
    .filter(e => e.getBoundingClientRect().width > 0 && e.getBoundingClientRect().height > 0)
    .slice(0,150).map((e,i) => {
      e.setAttribute('data-solar-element',String(i));
      return {selector:'[data-solar-element="'+i+'"]', tag:e.tagName.toLowerCase(),
        text:(e.innerText || e.getAttribute('aria-label') || e.getAttribute('placeholder') || '').slice(0,250),
        type:e.getAttribute('type'), href:e.href || undefined};
    });
  return {url:location.href, title:document.title, readyState:document.readyState,
    text:(document.body?.innerText || '').slice(0,24000), elements, mixedContent};
})()
