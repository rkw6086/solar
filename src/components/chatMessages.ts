import type { Message } from "../types";

// Streaming events can be newer than the persisted 150 ms snapshot. Keep the
// event content when a concurrent history refresh finishes a little later.
export function mergeChatMessages(stored: Message[], live: Iterable<Message>, conversationId: string): Message[] {
  const merged = new Map(stored.filter(message => message.conversationId === conversationId).map(message => [message.id, message]));
  let latest = stored.at(-1)?.createdAt ?? "";
  let outOfOrder = false;
  for (const message of live) {
    if (message.conversationId !== conversationId) continue;
    if (!merged.has(message.id)) {
      if (message.createdAt < latest) outOfOrder = true;
      else latest = message.createdAt;
    }
    merged.set(message.id, message);
  }
  const rows = [...merged.values()];
  // A restored assistant reply may predate a newer, already-durable tool
  // result. Match SQLite's timestamp ordering while retaining ties.
  if (outOfOrder) rows.sort((a, b) => a.createdAt < b.createdAt ? -1 : a.createdAt > b.createdAt ? 1 : 0);
  return rows;
}
