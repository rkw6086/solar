import { isDirectThread } from "./components/conversationSidebar.ts";
import type { Conversation, Orbit } from "./types";

/** Adopt a legacy direct conversation in place, preserving all of its messages. */
export function ensurePreviewMainThread(conversations: Conversation[], sprite: Pick<Orbit, "id" | "name">): Conversation {
  const direct = conversations.filter(thread => isDirectThread(thread, sprite.id));
  const oldest = (left: Conversation, right: Conversation) => {
    const leftTime = Date.parse(left.createdAt);
    const rightTime = Date.parse(right.createdAt);
    const order = (Number.isFinite(leftTime) ? leftTime : Infinity) - (Number.isFinite(rightTime) ? rightTime : Infinity);
    return order || (left.id < right.id ? -1 : left.id > right.id ? 1 : 0);
  };
  const candidates = direct.sort(oldest);
  const main = candidates.find(thread => thread.mainThread) ?? candidates[0];
  if (main) {
    main.mainThread = true;
    main.title = sprite.name;
    return main;
  }
  const created = {
    id: crypto.randomUUID(), spriteIds: [sprite.id], leadSpriteId: sprite.id, title: sprite.name,
    mainThread: true, createdAt: new Date().toISOString(),
  };
  conversations.push(created);
  return created;
}
