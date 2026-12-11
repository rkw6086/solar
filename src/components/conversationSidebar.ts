import type { Conversation, Orbit } from "../types";

function compareId(left: string, right: string): number {
  return left < right ? -1 : left > right ? 1 : 0;
}

function newestFirst(left: Conversation, right: Conversation): number {
  const leftDate = Date.parse(left.createdAt);
  const rightDate = Date.parse(right.createdAt);
  const leftTime = Number.isFinite(leftDate) ? leftDate : -Infinity;
  const rightTime = Number.isFinite(rightDate) ? rightDate : -Infinity;
  return leftTime === rightTime ? compareId(left.id, right.id) : leftTime > rightTime ? -1 : 1;
}

export function isRoutineRun(thread: Conversation): boolean {
  return Boolean(thread.routineRun || thread.routineId);
}

export function threadName(value: string): string {
  const name = value.trim();
  if (!name || Array.from(name).length > 200 || /\p{Cc}/u.test(name)) {
    throw new Error("Choose a single-line thread name between 1 and 200 characters.");
  }
  return name;
}

export function isDirectThread(thread: Conversation, spriteId: string, projectId?: string): boolean {
  return !thread.parentConversationId && !isRoutineRun(thread) && (thread.projectId || undefined) === (projectId || undefined)
    && thread.spriteIds.length > 0 && thread.spriteIds.every(id => id === spriteId);
}

export function isTeamConversation(thread: Conversation): boolean {
  return !thread.mainThread && !thread.parentConversationId && !isRoutineRun(thread) && new Set(thread.spriteIds).size > 1;
}

export type ThreadScope = { spriteId: string } | { routineId: string };

export function associatedThreads(conversations: Conversation[], scope: ThreadScope): Conversation[] {
  return conversations.filter(thread => "spriteId" in scope
    ? thread.spriteIds.includes(scope.spriteId)
    : thread.routineId === scope.routineId
  ).sort((left, right) => Number(Boolean(right.mainThread)) - Number(Boolean(left.mainThread)) || newestFirst(left, right));
}

/** Keep direct messages person-based and Teams independently selectable. */
export function conversationSidebar(orbits: Orbit[], conversations: Conversation[]) {
  const uniqueConversations = new Map<string, Conversation>();
  for (const conversation of [...conversations].sort(newestFirst)) {
    if (!uniqueConversations.has(conversation.id)) uniqueConversations.set(conversation.id, conversation);
  }

  const directByOrbit = new Map<string, Conversation>();
  const groups: Conversation[] = [];
  for (const conversation of uniqueConversations.values()) {
    const participants = [...new Set(conversation.spriteIds)];
    if (isTeamConversation(conversation)) groups.push(conversation);
    else if (conversation.mainThread && participants.length === 1 && isDirectThread(conversation, participants[0])) {
      directByOrbit.set(participants[0], conversation);
    }
  }

  const uniqueOrbits = new Map(orbits.map(orbit => [orbit.id, orbit]));
  const directMessages = [...uniqueOrbits.values()]
    .sort((left, right) => left.name.localeCompare(right.name, "en", { sensitivity: "base", numeric: true }) || compareId(left.id, right.id))
    .map(orbit => ({ orbit, conversation: directByOrbit.get(orbit.id) }));

  return { directMessages, groups };
}
