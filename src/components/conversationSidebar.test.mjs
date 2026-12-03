import assert from "node:assert/strict";
import test from "node:test";
import { associatedThreads, conversationSidebar, threadName } from "./conversationSidebar.ts";
import { ensurePreviewMainThread } from "../previewMainThread.ts";

const orbit = (id, name = id) => ({ id, name });
const conversation = (id, spriteIds, createdAt = "2026-11-21T12:00:00Z") => ({ id, spriteIds, createdAt, title: id });

test("direct messages list every Sprite and select its pinned main conversation", () => {
  const orbits = [orbit("c", "Zora"), orbit("b", "Nova"), orbit("a", "Aster")];
  const conversations = [
    { ...conversation("old-a", ["a"], "2026-11-19T12:00:00Z"), mainThread: true },
    conversation("group", ["a", "b"]),
    conversation("new-a", ["a"], "2026-11-20T12:00:00Z"),
    { ...conversation("b", ["b"]), mainThread: true },
    conversation("orphan", ["deleted"]),
  ];
  const result = conversationSidebar(orbits, conversations);
  assert.deepEqual(result.directMessages.map(item => [item.orbit.id, item.conversation?.id]), [["a", "old-a"], ["b", "b"], ["c", undefined]]);
  assert.deepEqual(result.groups.map(item => item.id), ["group"]);
  assert.equal(result.directMessages[0].orbit, orbits[2]);
  assert.equal(result.directMessages[0].conversation, conversations[0]);
  assert.deepEqual(orbits.map(item => item.id), ["c", "b", "a"]);
  assert.deepEqual(conversations.map(item => item.id), ["old-a", "group", "new-a", "b", "orphan"]);
});

test("group ordering and direct selection have stable ties and invalid date fallbacks", () => {
  const conversations = [
    conversation("z", ["a", "b"], "invalid"),
    conversation("c", ["a", "b"]),
    conversation("b", ["a", "b"]),
    conversation("a", ["a", "b"], "invalid"),
    conversation("dm-z", ["a"]),
    { ...conversation("dm-a", ["a"]), mainThread: true },
  ];
  const first = conversationSidebar([orbit("a")], conversations);
  const reversed = conversationSidebar([orbit("a")], [...conversations].reverse());
  assert.deepEqual(first.groups.map(item => item.id), ["b", "c", "a", "z"]);
  assert.equal(first.directMessages[0].conversation.id, "dm-a");
  assert.deepEqual(first, reversed);
});

test("duplicate records and repeated participants never create duplicate or mistaken group rows", () => {
  const rows = [
    conversation("same-group", ["a", "b"], "2026-11-20T12:00:00Z"),
    conversation("same-group", ["a", "b"], "2026-11-21T12:00:00Z"),
    { ...conversation("repeated-dm", ["a", "a"]), mainThread: true },
    conversation("empty", []),
  ];
  const result = conversationSidebar([orbit("a"), orbit("a")], rows);
  assert.equal(result.directMessages.length, 1);
  assert.equal(result.directMessages[0].conversation.id, "repeated-dm");
  assert.equal(result.groups.length, 1);
  assert.equal(result.groups[0], rows[1]);
});

test("empty workspaces stay empty and large teams are never truncated", () => {
  assert.deepEqual(conversationSidebar([], []), { directMessages: [], groups: [] });
  const orbits = Array.from({ length: 18 }, (_, index) => orbit(String(index), `Sprite ${index}`));
  const rows = conversationSidebar(orbits.reverse(), []).directMessages;
  assert.equal(rows.length, 18);
  assert.deepEqual(rows.map(item => item.orbit.name), Array.from({ length: 18 }, (_, index) => `Sprite ${index}`));
  const ties = conversationSidebar([orbit("z", "nova"), orbit("a", "Nova")], []).directMessages;
  assert.deepEqual(ties.map(item => item.orbit.id), ["a", "z"]);
});

test("routine, project and group threads stay discoverable without replacing a Sprite’s DM", () => {
  const rows = [
    { ...conversation("direct", ["halo"], "2026-11-19"), mainThread: true },
    { ...conversation("project", ["halo"], "2026-11-20"), projectId: "docs" },
    { ...conversation("last-run", ["halo"], "2026-11-24"), routineId: "deploy", routineRun: true },
    { ...conversation("first-run", ["halo"], "2026-11-23"), routineId: "deploy", routineRun: true },
    { ...conversation("unlinked-run", ["halo"], "2026-11-21"), routineRun: true },
    conversation("meeting", ["gary", "halo"], "2026-11-22"),
    conversation("gary-direct", ["gary"], "2026-11-25"),
  ];
  assert.equal(conversationSidebar([orbit("halo")], rows).directMessages[0].conversation.id, "direct");
  assert.deepEqual(associatedThreads(rows, { spriteId: "halo" }).map(row => row.id),
    ["direct", "last-run", "first-run", "meeting", "unlinked-run", "project"]);
  assert.deepEqual(associatedThreads(rows, { routineId: "deploy" }).map(row => row.id), ["last-run", "first-run"]);
});

test("preview adopts the oldest eligible DM by stable ID and preserves secondary titles", () => {
  const rows = [
    { ...conversation("run", ["halo"], "2020-01-01"), routineRun: true },
    { ...conversation("project", ["halo"], "2020-01-02"), projectId: "p" },
    conversation("tie-b", ["halo"], "2024-01-01"), conversation("tie-a", ["halo"], "2024-01-01"),
  ];
  const main = ensurePreviewMainThread(rows, orbit("halo", "Gary"));
  assert.equal(main.id, "tie-a");
  assert.equal(main.title, "Gary");
  assert.equal(ensurePreviewMainThread(rows, orbit("halo", "Halo")).id, main.id);
  assert.equal(main.title, "Halo");
  assert.equal(rows.find(thread => thread.id === "tie-b").title, "tie-b");
  const newMain = ensurePreviewMainThread(rows, orbit("mira", "Mira"));
  assert.equal(newMain.mainThread, true);
  assert.equal(ensurePreviewMainThread(rows, orbit("mira", "Mira")).id, newMain.id);
  assert.equal(rows.length, 5);
});

test("thread titles trim surrounding whitespace and accept up to 200 Unicode characters", () => {
  assert.equal(threadName("  Triage follow-up  "), "Triage follow-up");
  assert.equal(threadName("🌞".repeat(200)), "🌞".repeat(200));
  for (const value of [" ", "review\nnotes", "🌞".repeat(201)]) assert.throws(() => threadName(value));
});

test("linked work threads appear in Threads without becoming main chats or sidebar groups", () => {
  const child = { ...conversation("review-work", ["a"], "2024-01-01"), parentConversationId: "dm", parentItemId: "task-1" };
  const groupChild = { ...conversation("team-work", ["a", "b"]), parentConversationId: "team", parentItemId: "task-2" };
  const rows = [child, groupChild, conversation("team", ["a", "b"]), conversation("dm", ["a"], "2026-01-01")];
  assert.equal(ensurePreviewMainThread(rows, orbit("a")).id, "dm");
  const sidebar = conversationSidebar([orbit("a"), orbit("b")], rows);
  assert.deepEqual(sidebar.groups.map(thread => thread.id), ["team"]);
  assert.equal(sidebar.directMessages[0].conversation.id, "dm");
  assert.deepEqual(associatedThreads(rows, { spriteId: "a" }).map(thread => thread.id), ["dm", "team", "team-work", "review-work"]);
});
