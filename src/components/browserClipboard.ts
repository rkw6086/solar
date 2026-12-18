import { api, native } from "../api";

export interface BrowserClipboardItem {
  name: string;
  mime: string;
  data: string;
}

export class ClipboardProblem extends Error {}
const MiB = 1024 * 1024;
const extensions = "txt md json csv tsv yaml yml log xml pdf doc docx xls xlsx ppt pptx rtf zip gz png jpg jpeg gif webp avif heic heif bmp tif tiff wav mp3 m4a aac ogg flac mp4 mov webm m4v mkv avi".split(" ");
export const browserFileTypes = extensions.map(extension => "." + extension).join(",");
const clipboardFiles: Record<string, string> = {
  "image/png": "png", "image/jpeg": "jpg", "image/gif": "gif", "image/webp": "webp", "image/avif": "avif",
  "image/heic": "heic", "image/heif": "heif", "image/bmp": "bmp", "image/tiff": "tiff",
  "video/mp4": "mp4", "video/webm": "webm", "video/quicktime": "mov", "audio/mpeg": "mp3",
  "audio/wav": "wav", "audio/mp4": "m4a", "audio/ogg": "ogg", "application/pdf": "pdf",
};

function validName(name: string) {
  return typeof name === "string" && name.trim() === name && !name.startsWith(".") && new TextEncoder().encode(name).length <= 240
    && !/[\\/:*?"<>|\u0000-\u001f\u007f\u202a-\u202e\u2066-\u2069]/.test(name)
    && name.lastIndexOf(".") > 0 && extensions.includes(name.split(".").at(-1)!.toLowerCase());
}

function validate(items: { name: string; mime: string; size: number }[]) {
  if (!items.length) throw new ClipboardProblem("Nothing to transfer. Select text or choose a file first.");
  if (items.length > 8 || items.reduce((sum, item) => sum + item.size, 0) > 10 * MiB) {
    throw new ClipboardProblem("Choose up to 8 files totaling 10 MiB or less.");
  }
  for (const { name, mime, size } of items) {
    if (!name && mime === "text/plain" && items.length === 1) {
      if (size > MiB) throw new ClipboardProblem("Choose up to 1 MiB of text.");
      if (!size) throw new ClipboardProblem("Nothing to transfer. Select some text first.");
    } else if (!validName(name)) {
      throw new ClipboardProblem("Choose an image, video, audio file, document or archive with a supported filename.");
    }
  }
}

function checkPayload(items: BrowserClipboardItem[]) {
  validate(items.map(({ name, mime, data }) => {
    if (typeof data !== "string" || data.length % 4) throw new ClipboardProblem("Invalid clipboard data.");
    return { name, mime, size: data.length / 4 * 3 - (data.endsWith("==") ? 2 : data.endsWith("=") ? 1 : 0) };
  }));
  return items;
}

function encode(blob: Blob) {
  return new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result).split(",")[1]);
    reader.onerror = reader.onabort = () => reject(new ClipboardProblem("Couldn’t read the selected file."));
    reader.readAsDataURL(blob);
  });
}

async function encodeFiles(files: File[]) {
  const items = files.map(file => ({ name: file.name, mime: file.type || "application/octet-stream", size: file.size }));
  validate(items);
  return Promise.all(items.map(async ({ name, mime }, index) => ({ name, mime, data: await encode(files[index]) })));
}

function textFile(text: string) { return new File([text], "", { type: "text/plain" }); }
function macClipboard(mobile: boolean) { return native && !mobile && /^Mac/.test(navigator.platform); }
const nativeMessages = new Set([
  "Paste cancelled.", "Save cancelled.", "The clipboard changed. Paste again to review its new contents.",
  "Choose a new filename in a local folder without symbolic links.",
]);
function nativeFailure(error: unknown): never {
  if (typeof error === "string" && nativeMessages.has(error)) throw new ClipboardProblem(error);
  throw error;
}

// Start device reads synchronously from the user's Paste gesture. A paste event
// or file picker supplies only what the user handed to this view.
export async function readBrowserClipboard(lease: string, mobile: boolean, source?: DataTransfer | File[]) {
  if (Array.isArray(source)) return encodeFiles(source);
  if (macClipboard(mobile)) {
    const result = await api<{ items: BrowserClipboardItem[] }>("browser_clipboard_read", { lease }).catch(nativeFailure);
    return checkPayload(result.items);
  }
  if (source) {
    if (source.files.length) return encodeFiles(Array.from(source.files));
    if (source.types.includes("text/plain")) return encodeFiles([textFile(source.getData("text/plain"))]);
    throw new ClipboardProblem("This format can’t be pasted here. Try Files.");
  }
  if (navigator.clipboard?.read) {
    const files: File[] = [];
    const items = await navigator.clipboard.read();
    if (items.length > 8) throw new ClipboardProblem("Choose up to 8 files.");
    for (const item of items) {
      const mime = item.types.find(type => Object.hasOwn(clipboardFiles, type)) ?? "text/plain";
      if (!item.types.includes(mime)) throw new ClipboardProblem("This format can’t be pasted here. Try Files.");
      const blob = await item.getType(mime);
      const name = mime === "text/plain" ? "" : "clipboard-" + (files.length + 1) + "." + clipboardFiles[mime];
      files.push(new File([blob], name, { type: mime }));
    }
    return encodeFiles(files);
  }
  if (navigator.clipboard?.readText) return encodeFiles([textFile(await navigator.clipboard.readText())]);
  throw new ClipboardProblem("Clipboard access is unavailable. Use the keyboard paste command or choose Files.");
}

export interface CopyFallback {
  label: string;
  run: () => Promise<string>;
}

// Some webviews require a fresh tap after the round trip. Never retry a write
// automatically or save a file without an explicit user action.
export async function writeBrowserClipboard(lease: string, mobile: boolean, items: BrowserClipboardItem[]): Promise<string | CopyFallback> {
  checkPayload(items);
  if (macClipboard(mobile)) {
    await api("browser_clipboard_write", { lease, items }).catch(nativeFailure);
    return items.some(item => item.name && !item.mime.startsWith("image/")) ? "Saved and copied" : "Copied";
  }
  const files = items.map(({ data, mime, name }) => {
    const decoded = atob(data);
    const bytes = new Uint8Array(decoded.length);
    for (let index = 0; index < bytes.length; index++) bytes[index] = decoded.charCodeAt(index);
    return new File([bytes], name, { type: Object.hasOwn(clipboardFiles, mime) ? mime : "application/octet-stream" });
  });
  const file = files[0];
  let write: (() => Promise<void>) | undefined;
  if (!file.name) {
    if (!navigator.clipboard?.writeText) throw new ClipboardProblem("This device doesn’t allow clipboard writes.");
    const text = new TextDecoder("utf-8", { fatal: true }).decode(await file.arrayBuffer());
    write = () => navigator.clipboard.writeText(text);
  } else if (files.length === 1 && navigator.clipboard?.write && typeof ClipboardItem !== "undefined"
      && (file.type === "image/png" || ClipboardItem.supports?.(file.type))) {
    write = () => navigator.clipboard.write([new ClipboardItem({ [file.type]: file })]);
  }
  if (write) {
    try { await write(); return "Copied"; }
    catch { return { label: "Copy now", run: async () => { await write(); return "Copied"; } }; }
  }
  if (navigator.canShare?.({ files })) {
    return { label: "Share file", run: async () => { await navigator.share({ files }); return "Shared"; } };
  }
  if (files.length !== 1) throw new ClipboardProblem("This device only supports saving one file at a time.");
  return { label: "Save file", run: async () => {
    const link = document.createElement("a");
    link.href = URL.createObjectURL(file);
    link.download = file.name;
    link.click();
    window.setTimeout(() => URL.revokeObjectURL(link.href), 1000);
    return "Save requested";
  } };
}
