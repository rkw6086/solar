import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../api";
import { errorText, type AttentionItem, type Conversation } from "../types";
import { associatedThreads } from "./conversationSidebar";
import { remoteUpdateEvent, type RemoteSprite, type RemoteUpdate } from "./remoteSprites";

interface ThreadPage {
  conversations: Conversation[];
  activeConversations?: Conversation[];
  nextCursor?: string;
}

export function useRemoteThreads({ hostId, spriteId, online }: RemoteSprite, browsing: boolean, routineId?: string) {
  const [history, setHistory] = useState<Conversation[]>([]);
  const [working, setWorking] = useState<Conversation[]>([]);
  const [cursor, setCursor] = useState<string>();
  const [loading, setLoading] = useState(false);
  const [failure, setFailure] = useState("");
  const readingPage = useRef(false);
  const readingActivity = useRef(false);
  const generation = useRef(0);
  const requestCount = useRef(0);
  const lastActivityRequest = useRef(0);
  const refreshReplies = useRef(false);

  useEffect(() => {
    if (!online) {
      setWorking([]);
      setLoading(false);
    }
    return () => {
      generation.current++;
      readingPage.current = false;
      readingActivity.current = false;
    };
  }, [hostId, online, routineId, spriteId]);

  const load = useCallback(async (before?: string, activityOnly = false) => {
    const reading = activityOnly ? readingActivity : readingPage;
    if (!online || reading.current || (activityOnly && readingPage.current)) return;
    reading.current = true;
    const epoch = generation.current;
    const request = ++requestCount.current;
    const updateRows = activityOnly && refreshReplies.current;
    if (!before) refreshReplies.current = false;
    if (!activityOnly) {
      setLoading(true);
      setFailure("");
    }
    try {
      const result = await api<ThreadPage>("relay_remote_threads", {
        hostId, spriteId, routineId, before, limit: activityOnly && !updateRows ? 1 : 50,
      });
      if (generation.current !== epoch) return;
      const inScope = (thread: Conversation) => !routineId || (thread.routineId === routineId && thread.spriteIds.includes(spriteId));
      if (lastActivityRequest.current < request) {
        lastActivityRequest.current = request;
        setWorking((result.activeConversations ?? []).filter(inScope));
        // Refresh reply timestamps when a run leaves the working set, without
        // replacing earlier pages that the reader may still be browsing.
        if (activityOnly) {
          const updates = new Map([...result.conversations, ...(result.activeConversations ?? [])]
            .filter(inScope).map(row => [row.id, row.latestAssistantAt]));
          setHistory(previous => previous.map(row => {
            const latestAssistantAt = updates.get(row.id);
            return latestAssistantAt && (!row.latestAssistantAt || Date.parse(latestAssistantAt) > Date.parse(row.latestAssistantAt))
              ? { ...row, latestAssistantAt } : row;
          }));
        }
      }
      if (!activityOnly) {
        setHistory(previous => {
          const rows = result.conversations.filter(inScope);
          const joined = before ? [...previous, ...rows] : rows;
          const unique = [...new Map(joined.map(thread => [thread.id, thread])).values()];
          return routineId ? associatedThreads(unique, { routineId }) : unique;
        });
        setCursor(result.nextCursor === before ? undefined : result.nextCursor);
      }
    } catch (reason) {
      if (generation.current === epoch && !activityOnly) {
        setFailure(errorText(reason));
        if (!before && lastActivityRequest.current < request) {
          lastActivityRequest.current = request;
          setWorking([]);
        }
      }
    } finally {
      if (generation.current === epoch) {
        reading.current = false;
        if (!activityOnly) setLoading(false);
      }
    }
  }, [hostId, online, routineId, spriteId]);

  useEffect(() => {
    if (!online || !browsing) return;
    let disposed = false;
    let unsubscribe: (() => void) | undefined;
    let unlistenAlerts: (() => void) | undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const schedule = () => {
      if (disposed || timer || document.visibilityState !== "visible") return;
      timer = setTimeout(() => { timer = undefined; void load(undefined, true); }, 250);
    };
    const refresh = () => {
      refreshReplies.current = true;
      schedule();
    };
    void listen<RemoteUpdate>(remoteUpdateEvent, ({ payload }) => {
      if (payload.hostId === hostId && (!payload.spriteId || payload.spriteId === spriteId)) schedule();
    }).then(unlisten => {
      if (disposed) unlisten();
      else unsubscribe = unlisten;
    }).catch(() => {});
    void listen<AttentionItem[]>("solar://thread-attention", ({ payload }) => {
      if (payload.some(item => item.remote?.hostId === hostId && item.spriteId === spriteId)) refresh();
    }).then(unlisten => {
      if (disposed) unlisten();
      else unlistenAlerts = unlisten;
    }).catch(() => {});
    const interval = setInterval(schedule, 8000);
    document.addEventListener("visibilitychange", refresh);
    return () => {
      disposed = true;
      clearTimeout(timer);
      clearInterval(interval);
      document.removeEventListener("visibilitychange", refresh);
      unsubscribe?.();
      unlistenAlerts?.();
    };
  }, [browsing, hostId, load, online, spriteId]);

  const workingThreadIds = useMemo(() => new Set(working.map(thread => thread.id)), [working]);
  const threads = useMemo(() => [...working, ...history.filter(thread => !workingThreadIds.has(thread.id))], [history, working, workingThreadIds]);
  return { threads, workingThreadIds, cursor, loading, failure, load };
}
