import { useEffect, useRef, useState } from "react";
import { FileText, ImageOff, LoaderCircle, X } from "lucide-react";
import { api } from "../api";
import type { ChatAttachment } from "../types";
import { Modal } from "./Modal";
import { attachmentSize } from "./chatAttachmentFiles";
import "./chatAttachments.css";

function AttachmentCard({ attachment, conversationId, onRemove, disabled = false, draft = false }: {
  attachment: ChatAttachment;
  conversationId: string;
  onRemove?: () => void;
  disabled?: boolean;
  draft?: boolean;
}) {
  const card = useRef<HTMLDivElement>(null);
  const [visible, setVisible] = useState(draft);
  const [preview, setPreview] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const isImage = attachment.kind === "image";

  useEffect(() => {
    if (visible || !isImage || !card.current) return;
    if (typeof IntersectionObserver === "undefined") { setVisible(true); return; }
    const observer = new IntersectionObserver(entries => {
      if (entries.some(entry => entry.isIntersecting)) { setVisible(true); observer.disconnect(); }
    }, { rootMargin: "120px" });
    observer.observe(card.current);
    return () => observer.disconnect();
  }, [visible, isImage]);

  useEffect(() => {
    if (!visible || !isImage) return;
    let active = true;
    setPreview(null); setFailed(false);
    void api<string | null>("get_chat_attachment_preview", { conversationId, attachmentId: attachment.id })
      .then(value => { if (active) { setPreview(value); setFailed(!value); } })
      .catch(() => { if (active) setFailed(true); });
    return () => { active = false; };
  }, [attachment.id, conversationId, isImage, visible]);

  return <div ref={card} className={`chat-attachment ${isImage ? "chat-attachment-image" : "chat-attachment-file"} ${draft ? "chat-attachment-draft" : ""}`}>
    {isImage ? <button type="button" className="chat-attachment-thumbnail" disabled={!preview}
      onClick={() => setExpanded(true)} aria-label={`View ${attachment.name}`}>
      {preview ? <img src={preview} alt={attachment.name} loading="lazy" onError={() => { setPreview(null); setFailed(true); }} />
        : failed ? <span><ImageOff size={21} /><small>Preview unavailable</small></span>
          : <LoaderCircle size={20} className="spin" />}
    </button> : <div className="chat-attachment-file-icon"><FileText size={23} /></div>}
    <div className="chat-attachment-details"><strong title={attachment.name}>{attachment.name}</strong><small>{attachmentSize(attachment.size)}</small></div>
    {onRemove && <button type="button" className="chat-attachment-remove" disabled={disabled} onClick={onRemove} aria-label={`Remove ${attachment.name}`} title="Remove attachment"><X size={13} /></button>}
    {expanded && preview && <Modal title={attachment.name} subtitle={attachmentSize(attachment.size)} wide onClose={() => setExpanded(false)}>
      <div className="chat-image-preview"><img src={preview} alt={attachment.name} /></div>
    </Modal>}
  </div>;
}

export function ChatAttachments({ attachments, conversationId, onRemove, disabled = false, draft = false }: {
  attachments: ChatAttachment[];
  conversationId: string;
  onRemove?: (attachment: ChatAttachment) => void;
  disabled?: boolean;
  draft?: boolean;
}) {
  if (!attachments.length) return null;
  return <div className={`chat-attachments ${draft ? "chat-attachments-draft" : ""}`} aria-label={draft ? "Attachments ready to send" : "Message attachments"}>
    {attachments.map(attachment => <AttachmentCard key={attachment.id} attachment={attachment} conversationId={conversationId}
      draft={draft} disabled={disabled} onRemove={onRemove ? () => onRemove(attachment) : undefined} />)}
  </div>;
}
