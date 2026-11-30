export const MAX_CHAT_ATTACHMENTS = 8;
export const MAX_CHAT_ATTACHMENT_BYTES = 10 * 1024 * 1024;
export const MAX_CHAT_ATTACHMENT_TOTAL_BYTES = 20 * 1024 * 1024;

export function attachmentSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024))} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(bytes < 10 * 1024 * 1024 ? 1 : 0)} MB`;
}

export function validateAttachmentSelection(
  incoming: readonly { name: string; size: number }[],
  current: readonly { size: number }[],
): void {
  if (incoming.length + current.length > MAX_CHAT_ATTACHMENTS) throw new Error(`You can add up to ${MAX_CHAT_ATTACHMENTS} attachments per message.`);
  for (const file of incoming) {
    if (!file.size) throw new Error(`“${file.name}” is empty. Choose a file with something to read.`);
    if (file.size > MAX_CHAT_ATTACHMENT_BYTES) throw new Error(`“${file.name}” is too large. Choose a file smaller than ${attachmentSize(MAX_CHAT_ATTACHMENT_BYTES)}.`);
  }
  if ([...incoming, ...current].reduce((sum, file) => sum + file.size, 0) > MAX_CHAT_ATTACHMENT_TOTAL_BYTES) {
    throw new Error(`Keep the attachments for one message under ${attachmentSize(MAX_CHAT_ATTACHMENT_TOTAL_BYTES)} in total.`);
  }
}

export function readAttachmentFile(file: File): Promise<{ name: string; dataBase64: string }> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(new Error(`Solar couldn’t read “${file.name}”. Try choosing it again.`));
    reader.onabort = () => reject(new Error("Adding the attachment was cancelled."));
    reader.onload = () => {
      const value = reader.result;
      if (typeof value !== "string" || !value.includes(",")) {
        reject(new Error(`Solar couldn’t read “${file.name}”. Try choosing it again.`));
        return;
      }
      resolve({ name: file.name, dataBase64: value.slice(value.indexOf(",") + 1) });
    };
    reader.readAsDataURL(file);
  });
}
