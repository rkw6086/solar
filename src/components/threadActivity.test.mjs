import test from "node:test";
import assert from "node:assert/strict";
import { ThreadActivity, lastReply, noticeKey, threadKey } from "./threadActivity.ts";

const iso = at => new Date(at).toISOString();
const thread = { id: "main", leadSpriteId: "nova", latestAssistantAt: iso(100) };
const remote = { hostId: "office", spriteId: "nova" };
const notice = { id: "relay:office:task:job", kind: "message", conversationId: "main",
  spriteId: "nova", createdAt: iso(120), remote };

test("first launch leaves existing history quiet and only assistant replies advance the dot", () => {
  const activity = new ThreadActivity();
  activity.since = 101;
  assert.equal(activity.unread(thread), false);
  const message = { conversationId: "main", content: "Ready", createdAt: iso(104) };
  for (const role of ["user", "system", "tool"]) assert.equal(activity.receiveMessage({ ...message, role }), false);
  assert.equal(activity.receiveMessage({ ...message, role: "assistant", content: "" }), false);
  assert.equal(activity.unread(thread), false);
  assert.equal(activity.receiveMessage({ ...message, role: "assistant" }), true);
  assert.equal(activity.unread(thread), true);
  assert.equal(activity.unread(thread, remote), false);
  assert.equal(activity.unread({ ...thread, id: "child" }), false);
  assert.equal(activity.mark(threadKey("main", "nova"), 104), true);
  assert.equal(activity.unread(thread), false);
});

test("reads are monotonic and scoped by host, Sprite and thread, even on a slow host clock", () => {
  const activity = new ThreadActivity();
  activity.since = 90;
  const key = threadKey("main", "nova", "office");
  assert.equal(activity.mark(key, 100), true);
  assert.equal(activity.mark(key, 99), false);
  assert.equal(activity.unread(thread, remote), false);
  assert.equal(activity.unread(thread), true);
  assert.equal(activity.unread(thread, { ...remote, spriteId: "halo" }), true);
  assert.equal(activity.unread(thread, { ...remote, hostId: "studio" }), true);
  assert.equal(activity.unread({ ...thread, id: "child" }, remote), true);
  activity.since = 1000;
  assert.equal(activity.unread({ ...thread, latestAssistantAt: iso(101) }, remote), true);
});

test("late completion notices neither re-dot a viewed reply nor mask a newer reply", () => {
  const activity = new ThreadActivity();
  const key = threadKey("main", "nova", "office");
  activity.mark(key, 100);
  assert.equal(activity.receiveNotice(notice), true);
  assert.equal(activity.unread(thread, remote), false);
  assert.equal(activity.unread({ ...thread, latestAssistantAt: undefined }, remote), true);
  activity.mark(noticeKey(key), 120);
  assert.equal(activity.unread({ ...thread, latestAssistantAt: undefined }, remote), false);
  assert.equal(activity.unread({ ...thread, latestAssistantAt: iso(110) }, remote), true);
  assert.equal(activity.receiveNotice({ ...notice, kind: "approval", createdAt: iso(121) }), true);
  assert.equal(activity.unread(thread, remote), true);
  assert.equal(activity.receiveNotice(notice), false);
});

test("an ahead-of-time remote clock needs activity until there is a source read", () => {
  const activity = new ThreadActivity();
  const future = Date.now() + 3_600_000;
  const ahead = { ...thread, latestAssistantAt: iso(future) };
  assert.equal(activity.unread(ahead, remote), false);
  activity.receiveNotice({ ...notice, createdAt: iso(future + 1) });
  assert.equal(activity.unread(ahead, remote), true);
  activity.mark(threadKey("main", "nova", "office"), future);
  assert.equal(activity.unread(ahead, remote), false);
  assert.equal(activity.unread({ ...ahead, latestAssistantAt: iso(future + 2) }, remote), true);
});

test("reading only advances to the last actual reply in this snapshot", () => {
  const reply = { conversationId: "main", role: "assistant", createdAt: iso(100), content: "Ready" };
  assert.equal(lastReply(undefined, "main"), 0);
  assert.equal(lastReply([reply, { ...reply, createdAt: iso(115), conversationId: "other" },
    { ...reply, role: "user", createdAt: iso(120) },
    { ...reply, content: "", createdAt: iso(125) }], "main"), 100);
});
