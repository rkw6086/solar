import type { Message } from "../types";

export function isChatMessageVisible(message: Message): boolean {
  // Earlier versions persisted this internal continuation marker as a chat row.
  return !(message.role === "system" && !message.taskId && message.content === "Resuming the stopped run.");
}

// Streaming events can be newer than the persisted 150 ms snapshot. Keep the
// event content when a concurrent history refresh finishes a little later.
export function mergeChatMessages(stored: Message[], live: Iterable<Message>, conversationId: string): Message[] {
  const merged = new Map(stored.filter(message => message.conversationId === conversationId && isChatMessageVisible(message)).map(message => [message.id, message]));
  let latest = stored.at(-1)?.createdAt ?? "";
  let outOfOrder = false;
  for (const message of live) {
    if (message.conversationId !== conversationId || !isChatMessageVisible(message)) continue;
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
