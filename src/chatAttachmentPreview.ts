import type { ChatAttachment } from "./types";

const MAX_FILE = 10 * 1024 * 1024;
const MAX_TOTAL = 20 * 1024 * 1024;

interface PreviewFile {
  conversationId: string;
  attachment: ChatAttachment;
  dataUrl: string | null;
  sent: boolean;
}

/** Browser demo only. File bytes stay in memory, never in localStorage. */
export class ChatAttachmentPreviewStore {
  private files = new Map<string, PreviewFile>();

  stage(conversationId: string, files: { name: string; dataBase64: string }[]): ChatAttachment[] {
    if (!files.length || files.length > 8) throw new Error("Choose up to 8 files at a time.");
    let total = 0;
    const prepared = files.map(file => {
      if (typeof file.name !== "string" || !file.name.trim() || file.name.length > 200
          || /[\x00-\x1f/\\]/.test(file.name)) throw new Error("Choose a file with a valid name.");
      if (typeof file.dataBase64 !== "string" || file.dataBase64.length > Math.ceil(MAX_FILE / 3) * 4
          || !/^[A-Za-z0-9+/]*={0,2}$/.test(file.dataBase64)) throw new Error("Choose a valid file no larger than 10 MB.");
      let raw: string;
      try { raw = atob(file.dataBase64); } catch { throw new Error("This file could not be read. Choose it again."); }
      total += raw.length;
      if (!raw.length || raw.length > MAX_FILE || total > MAX_TOTAL) throw new Error("Files must be under 10 MB each and 20 MB combined.");
      const starts = (prefix: string) => raw.startsWith(prefix);
      const mimeType = starts("\x89PNG\r\n\x1a\n") ? "image/png"
        : starts("\xff\xd8\xff") ? "image/jpeg"
        : starts("GIF87a") || starts("GIF89a") ? "image/gif"
        : starts("RIFF") && raw.slice(8, 12) === "WEBP" ? "image/webp"
        : starts("%PDF-") ? "application/pdf" : "text/plain";
      if (mimeType === "text/plain") {
        let text: string;
        try { text = new TextDecoder("utf-8", { fatal: true }).decode(Uint8Array.from(raw, character => character.charCodeAt(0))); }
        catch { throw new Error("Use PNG, JPEG, GIF, WebP, PDF, or a UTF-8 text file."); }
        if (/[\x00-\x08\x0e-\x1f]/.test(text)) throw new Error("Use PNG, JPEG, GIF, WebP, PDF, or a UTF-8 text file.");
      }
      const attachment: ChatAttachment = { id: crypto.randomUUID(), name: file.name, mimeType, size: raw.length,
        kind: mimeType.startsWith("image/") ? "image" : "text" };
      return { conversationId, attachment, sent: false,
        dataUrl: attachment.kind === "image" ? `data:${mimeType};base64,${file.dataBase64}` : null };
    });
    for (const file of prepared) this.files.set(file.attachment.id, file);
    return prepared.map(file => file.attachment);
  }

  preview(conversationId: string, attachmentId: string): string | null {
    const file = this.files.get(attachmentId);
    return file?.conversationId === conversationId ? file.dataUrl : null;
  }

  discard(conversationId: string, attachmentId: string): void {
    const file = this.files.get(attachmentId);
    if (file?.conversationId === conversationId && !file.sent) this.files.delete(attachmentId);
  }

  commit(conversationId: string, attachmentIds: string[]): ChatAttachment[] {
    if (attachmentIds.length > 8 || new Set(attachmentIds).size !== attachmentIds.length) throw new Error("Attach up to 8 different files per message.");
    const files = attachmentIds.map(id => {
      const file = this.files.get(id);
      if (!file || file.conversationId !== conversationId || file.sent) throw new Error("Choose these files again before sending.");
      return file;
    });
    if (files.reduce((total, file) => total + file.attachment.size, 0) > MAX_TOTAL) throw new Error("Keep attachments under 20 MB per message.");
    for (const file of files) file.sent = true;
    return files.map(file => file.attachment);
  }

  clear(): void { this.files.clear(); }

  clearThreads(conversationIds: ReadonlySet<string>): void {
    for (const [id, file] of this.files) {
      if (conversationIds.has(file.conversationId)) this.files.delete(id);
    }
  }
}
