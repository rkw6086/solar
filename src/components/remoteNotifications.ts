import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, native } from "../api";
import type { AttentionItem } from "../types";

export function useRemoteNotifications() {
  const [items, setItems] = useState<AttentionItem[]>([]);
  useEffect(() => {
    if (!native) return;
    let disposed = false;
    let updated = false;
    let unlisten: (() => void) | undefined;
    void listen<AttentionItem[]>("solar://relay-attention", ({ payload }) => {
      if (!disposed) {
        updated = true;
        setItems(payload);
      }
    }).then(cleanup => {
      if (disposed) cleanup();
      else unlisten = cleanup;
      return api<AttentionItem[]>("get_remote_attention");
    }).then(snapshot => {
      if (!disposed && !updated && Array.isArray(snapshot)) setItems(snapshot);
    }).catch(() => {});
    return () => { disposed = true; unlisten?.(); };
  }, []);
  return items;
}

let revision = 0;
function nextRevision() {
  revision = Math.max(revision + 1, Date.now() * 1_000);
  return revision;
}

export function useRemoteChatPresence(hostId: string, conversationId?: string) {
  useEffect(() => {
    if (!native || !conversationId) return;
    void api("set_active_remote_chat", { hostId, conversationId, revision: nextRevision() }).catch(() => {});
    return () => {
      void api("set_active_remote_chat", { hostId: null, conversationId: null, revision: nextRevision() }).catch(() => {});
    };
  }, [hostId, conversationId]);
}
