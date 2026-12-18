(async ([items, point, maxBytes, maxText]) => {
  // Run in the selected document's isolated world. The site never gets
  // navigator.clipboard privileges or a handle to either machine's files.
  const error = failure => ({failure});
  const field = e => e instanceof HTMLTextAreaElement || e instanceof HTMLInputElement;
  const active = document.activeElement;
  const target = point ? document.elementFromPoint(...point) :
    (globalThis.solarCopyTarget?.isConnected ? globalThis.solarCopyTarget : active);
  function encode(bytes) {
    const chunks = [];
    for (let i = 0; i < bytes.length; i += 16384) {
      chunks.push(String.fromCharCode(...bytes.subarray(i, i + 16384)));
    }
    return btoa(chunks.join(''));
  }
  function plain(value) {
    if (!value) return error('clipboard_empty');
    if (value.length > maxText) return error('clipboard_size');
    const bytes = new TextEncoder().encode(value);
    if (bytes.length > maxText) return error('clipboard_size');
    return {items: [{name:'', mime:'text/plain', data:encode(bytes)}]};
  }
  if (items) {
    const transfer = new DataTransfer();
    const textOnly = items.length === 1 && !items[0].name;
    let text;
    for (const item of items) {
      const raw = atob(item.data);
      const bytes = new Uint8Array(raw.length);
      for (let i=0; i<raw.length; i++) bytes[i] = raw.charCodeAt(i);
      if (textOnly) {
        text = new TextDecoder().decode(bytes);
        transfer.setData('text/plain', text);
      } else transfer.items.add(new File([bytes], item.name, {type:item.mime}));
    }
    const dest = active || document.body;
    if (!dest || dest.tagName === 'IFRAME' || dest.matches(':disabled') || (field(dest) && dest.readOnly)) {
      return error('clipboard_target');
    }
    const paste = new ClipboardEvent('paste', {clipboardData:transfer, bubbles:true, cancelable:true, composed:true});
    if (!paste.clipboardData) Object.defineProperty(paste, 'clipboardData', {value:transfer});
    // A web editor may consume paste itself. Never insert a second copy.
    if (!dest.dispatchEvent(paste)) return {pasted:true};
    if (document.activeElement !== dest || !dest.isConnected) return error('clipboard_target');
    if (!textOnly) {
      if (!(dest instanceof HTMLInputElement && dest.type === 'file')) return error('clipboard_target');
      if (!dest.multiple && transfer.files.length > 1) return error('clipboard_multiple');
      const allowed = dest.accept.toLowerCase().split(',').map(t => t.trim()).filter(Boolean);
      if (allowed.length && !Array.from(transfer.files).every(file => allowed.some(t =>
          t.startsWith('.') ? file.name.toLowerCase().endsWith(t) :
          t.endsWith('/*') ? file.type.startsWith(t.slice(0,-1)) : file.type === t))) return error('clipboard_format');
      dest.files = transfer.files;
      dest.dispatchEvent(new Event('input', {bubbles:true, composed:true}));
      dest.dispatchEvent(new Event('change', {bubbles:true}));
      return {pasted:true};
    }
    if (field(dest) && dest.selectionStart != null) {
      const start = dest.selectionStart, end = dest.selectionEnd;
      if (dest.maxLength >= 0 && dest.value.length - (end-start) + text.length > dest.maxLength) return error('clipboard_target');
      const opts = {inputType:'insertFromPaste', data:text, bubbles:true, composed:true};
      if (!dest.dispatchEvent(new InputEvent('beforeinput',{...opts,cancelable:true}))) return {pasted:true};
      dest.setRangeText(text, start, end, 'end');
      dest.dispatchEvent(new InputEvent('input',opts));
      return {pasted:true};
    }
    if ((dest.isContentEditable || field(dest) && ['email','number'].includes(dest.type)) &&
        document.execCommand('insertText',false,text)) return {pasted:true};
    return error('clipboard_target');
  }

  const protectedField = e => field(e) && (e.type === 'password' ||
    /(?:password|one-time-code|cc-csc)/.test(e.autocomplete) || getComputedStyle(e).webkitTextSecurity === 'disc');
  if (protectedField(target) || (!point && protectedField(active))) return error('clipboard_protected');
  if (!point && field(active) && active.selectionEnd > active.selectionStart) {
    return plain(active.value.slice(active.selectionStart,active.selectionEnd));
  }
  const selected = document.getSelection();
  if (!point && selected && !selected.isCollapsed && selected.toString()) return plain(selected.toString());
  const media = target?.closest?.('img,video,audio,canvas');
  if (!media) {
    const link = target?.closest?.('a[href]');
    if (link) {
      try {
        const url = new URL(link.href);
        if (['https:','http:'].includes(url.protocol) && !url.username && !url.password) return plain(url.href);
      } catch {}
    }
    return point && selected && !selected.isCollapsed ? plain(selected.toString()) : error('clipboard_empty');
  }
  const extensions = {
    'image/jpeg':'jpg','image/png':'png','image/webp':'webp','image/gif':'gif',
    'image/avif':'avif','image/heic':'heic','image/heif':'heif','image/bmp':'bmp','image/tiff':'tiff',
    'video/mp4':'mp4','video/webm':'webm','video/quicktime':'mov','video/x-m4v':'m4v',
    'video/x-matroska':'mkv','video/x-msvideo':'avi','audio/wav':'wav','audio/mpeg':'mp3',
    'audio/mp4':'m4a','audio/aac':'aac','audio/ogg':'ogg','audio/flac':'flac'
  };
  function binary(mime, bytes) {
    if (!Object.hasOwn(extensions,mime)) return error('clipboard_format');
    if (!bytes.length) return error('clipboard_empty');
    if (bytes.length > maxBytes) return error('clipboard_size');
    return {items:[{name:'Clipboard.' + extensions[mime],mime,data:encode(bytes)}]};
  }
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 12000);
  try {
    if (media instanceof HTMLCanvasElement) {
      if (media.width * media.height > 16777216) return error('clipboard_size');
      const image = await new Promise(resolve => media.toBlob(resolve,'image/png'));
      if (!image) return error('clipboard_media');
      if (image.size > maxBytes) return error('clipboard_size');
      return binary('image/png',new Uint8Array(await image.arrayBuffer()));
    }
    const src = media.currentSrc || media.src;
    if (!src || media.mediaKeys || media.srcObject) return error('clipboard_media');
    if (src.length > Math.ceil(maxBytes/3)*4 + 512) return error('clipboard_size');
    const url = new URL(src, document.baseURI);
    if (!['http:', 'https:', 'blob:', 'data:'].includes(url.protocol) || url.username || url.password) {
      return error('clipboard_media');
    }
    // Read only directly accessible media. Respect CORS, CSP and content
    // restrictions, never forward cookies to a third-party resource.
    const response = await fetch(url, {mode:'cors', credentials:'same-origin', redirect:'error',
      cache:'force-cache', signal:controller.signal});
    if (!response.ok || !response.body || response.status===206) return error('clipboard_media');
    if (Number(response.headers.get('content-length')) > maxBytes) return error('clipboard_size');
    const mime = response.headers.get('content-type')?.split(';')[0].trim().toLowerCase();
    if (!Object.hasOwn(extensions,mime)) return error('clipboard_format');
    const reader = response.body.getReader();
    const chunks = [];
    let size = 0;
    while (true) {
      const {value,done} = await reader.read();
      if (done) break;
      size += value.byteLength;
      if (size > maxBytes) {
        controller.abort();
        return error('clipboard_size');
      }
      chunks.push(value);
    }
    const bytes = new Uint8Array(size);
    let offset = 0;
    for (const chunk of chunks) { bytes.set(chunk,offset); offset+=chunk.length; }
    return binary(mime,bytes);
  } catch { return error('clipboard_media'); }
  finally { clearTimeout(timer); }
})
