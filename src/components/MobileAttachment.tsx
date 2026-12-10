import { useCallback, useEffect, useId, useRef, useState } from "react";
import { Download, FileText, Share2 } from "lucide-react";
import { MAX_CHAT_ATTACHMENT_BYTES, attachmentSize } from "./chatAttachmentFiles";
import { Modal } from "./Modal";

type RemoteFile = { name: string; mimeType?: string; dataBase64: string };
export function decodeMobileAttachment({ name, mimeType, dataBase64 }: RemoteFile): File {
  if (!dataBase64 || dataBase64.length > 4 * Math.ceil(MAX_CHAT_ATTACHMENT_BYTES / 3)) throw new Error("This attachment is empty or exceeds the size limit.");
  const raw = atob(dataBase64.replaceAll("-", "+").replaceAll("_", "/"));
  if (raw.length > MAX_CHAT_ATTACHMENT_BYTES) throw new Error("This attachment exceeds the size limit.");
  const bytes = Uint8Array.from(raw, char => char.charCodeAt(0));
  const fileName = name.split(/[\\/]/).at(-1)?.replace(/[\u0000-\u001f\u007f]/g, "").trim() || "attachment";
  return new File([bytes], fileName, { type: mimeType?.toLowerCase() || "application/octet-stream" });
}

export function MobileAttachment({ file, close }: { file: File; close: () => void }) {
  const onClose = useRef(close);
  onClose.current = close;
  const marker = useId();
  useEffect(() => {
    // The system Back gesture closes the local preview before it can leave
    // the thread. No filename or attachment bytes enter navigation history.
    const id = marker;
    if (history.state?.solarFilePreview !== id) history.pushState({ ...history.state, solarFilePreview: id }, "");
    const back = () => { if (history.state?.solarFilePreview !== id) onClose.current(); };
    window.addEventListener("popstate", back);
    return () => window.removeEventListener("popstate", back);
  }, [marker]);
  const dismiss = useCallback(() => {
    if (history.state?.solarFilePreview === marker) history.back();
    else onClose.current();
  }, [marker]);
  const [url, setUrl] = useState("");
  const [text, setText] = useState("");
  const [error, setError] = useState("");
  const [sharing, setSharing] = useState(false);
  const image = /^image\/(png|jpe?g|gif|webp|avif|bmp)$/.test(file.type);
  const readable = file.type.startsWith("text/") || ["application/json", "application/xml"].includes(file.type)
    || /\.(txt|md|csv|toml|log|py|ts|tsx|js|rs|json|yaml|yml)$/i.test(file.name);
  useEffect(() => {
    let active = true;
    // A WebView may navigate to a download URL. Serve non-images as bytes so
    // an HTML or SVG attachment can never become a document on Solar’s origin.
    const blobUrl = URL.createObjectURL(image ? file : file.slice(0, file.size, "application/octet-stream"));
    setUrl(blobUrl);
    if (readable) void file.slice(0, 32 * 1024).text().then(value => { if (active) setText(value); })
      .catch(() => { if (active) setError("The text preview could not be read."); });
    return () => { active = false; URL.revokeObjectURL(blobUrl); };
  }, [file, image, readable]);
  let canShare = false;
  try { canShare = Boolean(navigator.canShare?.({ files: [file] })); } catch { /* WebView does not offer file sharing. */ }
  async function share() {
    setSharing(true); setError("");
    try { await navigator.share({ files: [file] }); }
    catch (reason) { if (!(reason instanceof DOMException && reason.name === "AbortError")) setError("Sharing did not finish. Try again or save a copy."); }
    finally { setSharing(false); }
  }
  return <Modal title={file.name} subtitle={attachmentSize(file.size)} onClose={dismiss}>
    <div className="mobile-file">
      {image && url ? <img src={url} alt={file.name} onError={() => setError("This image could not be previewed.")} />
        : readable ? <>{file.size > 32 * 1024 && <small>Showing the first 32 KB.</small>}<pre>{text}</pre></>
        : <p><FileText size={20} aria-hidden="true" /> Open a copy of this file in a compatible app.</p>}
      {error && <p className="mobile-alert" role="alert">{error}</p>}
      <div className="button-row">
        {canShare && <button type="button" className="button button-primary" disabled={sharing} onClick={() => void share()}><Share2 size={16} /> Share file</button>}
        {url && <a className="button button-secondary" href={url} download={file.name}><Download size={16} /> Save a copy</a>}
      </div>
    </div>
  </Modal>;
}
