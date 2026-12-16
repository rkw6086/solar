import type { AttentionItem, Conversation, Message } from "../types";
import type { RemoteSprite } from "./remoteSprites";

export type ThreadHost = Pick<RemoteSprite, "hostId" | "spriteId">;

export function threadKey(conversationId: string, spriteId: string, hostId = "") {
  return JSON.stringify([hostId, spriteId, conversationId]);
}

export function lastReply(messages: readonly Message[] | undefined, conversationId: string) {
  if (!messages) return 0;
  for (let i = messages.length - 1; i >= 0; --i) {
    const message = messages[i];
    if (message.role === "assistant" && message.conversationId === conversationId && message.content.trim()) {
      return Date.parse(message.createdAt) || 0;
    }
  }
  return 0;
}

// Track notice times separately. A completion notice can arrive well after
// the corresponding reply and must never acknowledge a newer, unseen message.
export const noticeKey = (key: string) => "notice:" + key;

export class ThreadActivity {
  private reads = new Map<string, number>();
  private replies = new Map<string, number>();
  readonly notices = new Map<string, AttentionItem>();
  since = Date.now();

  mark(key: string, at: number) {
    if (!Number.isSafeInteger(at) || at <= (this.reads.get(key) ?? 0)) return false;
    this.reads.set(key, at);
    return true;
  }

  receiveMessage(message: Message) {
    if (message.role !== "assistant") return false;
    const at = Date.parse(message.createdAt);
    if (!at || at <= (this.replies.get(message.conversationId) ?? 0) || !message.content.trim()) return false;
    this.replies.set(message.conversationId, at);
    return true;
  }

  receiveNotice(item: AttentionItem) {
    if (!item.conversationId || item.id.startsWith("preview:") || !Date.parse(item.createdAt)) return false;
    // Local approvals come from live tasks, including those no longer in the bell.
    if (item.kind === "approval" && !item.remote) return false;
    const key = threadKey(item.conversationId, item.spriteId, item.remote?.hostId);
    const previous = this.notices.get(key);
    if (previous && Date.parse(previous.createdAt) >= Date.parse(item.createdAt)) return false;
    this.notices.set(key, item);
    return true;
  }

  unread(thread: Conversation, remote?: ThreadHost) {
    const key = threadKey(thread.id, remote?.spriteId ?? thread.leadSpriteId, remote?.hostId);
    // Keep source timestamps end-to-end. A read on a slow remote clock should
    // not mute subsequent messages until that host catches up to this device.
    const latest = Math.max(Date.parse(thread.latestAssistantAt ?? "") || 0, remote ? 0 : this.replies.get(thread.id) ?? 0);
    const read = this.reads.get(key);
    // A host ahead of this device can make its entire history appear new.
    // Until we have a read on that clock, require a live notification.
    const future = remote && read === undefined && latest > Date.now();
    if (!future && latest > (read ?? this.since)) return true;
    const notice = this.notices.get(key);
    if (!notice || (notice.kind === "message" && latest && !future)) return false;
    return Date.parse(notice.createdAt) > Math.max(this.reads.get(noticeKey(key)) ?? 0, read ?? 0);
  }
}
