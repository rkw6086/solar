import { useEffect, useMemo, useSyncExternalStore, type RefObject } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, native } from "../api";
import { activeTask, type Approval, type AttentionItem, type Bootstrap, type Message, type Task } from "../types";
import { lastReply, noticeKey, threadKey, ThreadActivity } from "./threadActivity";

// One store per webview. Native read events also cover the separate widget
// chat windows, whose storage is isolated from the main window.
const activity = new ThreadActivity();
const subscribers = new Set<() => void>();
let version = 0;
let connected = false;
function subscribe(callback: () => void) {
  subscribers.add(callback);
  return () => { subscribers.delete(callback); };
}
function publish() {
  ++version;
  subscribers.forEach(callback => callback());
}
function receive(items?: readonly AttentionItem[]) {
  let changed = false;
  for (const item of items ?? []) if (activity.receiveNotice(item)) changed = true;
  if (changed) publish();
}

function connect() {
  if (!native || connected) return;
  connected = true;
  void listen<Message>("solar://message", ({ payload }) => {
    if (activity.receiveMessage(payload)) publish();
  }).catch(() => {});
  void listen<AttentionItem[]>("solar://thread-attention", ({ payload }) => receive(payload)).catch(() => {});
  // Subscribe before fetching to avoid losing concurrent reads in another window.
  void listen<{ key: string; at: number }>("solar://thread-read", ({ payload }) => {
    if (activity.mark(payload.key, payload.at)) publish();
  }).catch(() => {}).then(() => api<Record<string, number>>("get_thread_reads")).then(markers => {
    for (const [key, at] of Object.entries(markers)) {
      if (key === "since") activity.since = at;
      else activity.mark(key, at);
    }
    publish();
  }).catch(() => {});
}

export function useThreadActivity(data?: Bootstrap, remoteNotices?: readonly AttentionItem[]) {
  useEffect(connect, []);
  useEffect(() => receive(data?.attentionItems), [data?.attentionItems]);
  useEffect(() => receive(remoteNotices), [remoteNotices]);
}

export function useUnreadThreads() {
  useEffect(connect, []);
  useSyncExternalStore(subscribe, () => version);
  return activity;
}

function mark(key: string, at: number) {
  if (!activity.mark(key, at)) return;
  publish();
  if (native) void api("mark_thread_read", { key, at }).catch(() => {});
}

export function useThreadRead({ hostId, spriteId, conversationId, messages, approvals, tasks, pane }: {
  hostId?: string;
  spriteId: string;
  conversationId?: string;
  messages?: readonly Message[];
  approvals: readonly Approval[];
  tasks: readonly Task[];
  pane: RefObject<HTMLDivElement | null>;
}) {
  const key = conversationId ? threadKey(conversationId, spriteId, hostId) : "";
  const notice = useSyncExternalStore(subscribe, () => activity.notices.get(key));
  const replyAt = useMemo(() => conversationId ? lastReply(messages, conversationId) : 0, [conversationId, messages]);
  const noticeAt = notice && (notice.kind === "approval"
    ? approvals.some(item => notice.id.endsWith("approval:" + item.id))
    : tasks.some(task => task.conversationId === conversationId && !activeTask(task)
      && (task.id === notice.taskId || notice.id.endsWith("task:" + task.id))))
    ? Date.parse(notice.createdAt) : 0;

  useEffect(() => {
    const node = pane.current;
    if (!node || !key || (!replyAt && !noticeAt)) return;
    // A stale history response, a covered tab or a reader browsing earlier
    // messages shouldn't consume activity that hasn't actually been seen.
    function check() {
      if (!node?.isConnected || !node.clientHeight || document.visibilityState !== "visible" || !document.hasFocus()
        || document.querySelector('[aria-modal="true"]') || node.scrollHeight - node.scrollTop - node.clientHeight > 2) return;
      mark(key, replyAt);
      if (noticeAt) mark(noticeKey(key), noticeAt);
    }
    let frame = 0;
    function schedule() {
      if (!frame) frame = requestAnimationFrame(() => { frame = 0; check(); });
    }
    schedule();
    window.addEventListener("focus", schedule);
    document.addEventListener("visibilitychange", schedule);
    document.addEventListener("focusin", schedule);
    node.addEventListener("scroll", schedule);
    return () => {
      cancelAnimationFrame(frame);
      window.removeEventListener("focus", schedule);
      document.removeEventListener("visibilitychange", schedule);
      document.removeEventListener("focusin", schedule);
      node.removeEventListener("scroll", schedule);
    };
  }, [key, replyAt, noticeAt, pane]);
}
