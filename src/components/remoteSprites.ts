import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, native } from "../api";
import { errorText, type Approval, type Message, type Task, type ThreadTask } from "../types";

export interface RemoteSprite {
  hostId: string;
  spriteId: string;
  name: string;
  role: string;
  color: string;
  avatarSeed?: string;
  hostName?: string;
  relayId?: string;
  relayName?: string;
  kind?: "team";
  container?: boolean;
  configurable?: boolean;
  version?: string;
  objective?: string;
  spriteIds?: string[];
  online: boolean;
}

export interface RemoteUpdate {
  hostId: string;
  spriteId?: string;
}

export const remoteUpdateEvent = "solar://relay-remote-updated";

export interface RemoteHistory {
  conversationId: string;
  messages: Message[];
  tasks: Task[];
  approvals: Approval[];
  checklistItems?: ThreadTask[];
  checklistTruncated?: boolean;
  browserEnabled?: boolean;
  tunnelEnabled?: boolean;
  terminalEnabled?: boolean;
  nextBefore?: string;
  providerConnected?: boolean;
}

export function remoteSpriteKey(sprite: Pick<RemoteSprite, "hostId" | "spriteId">) {
  return JSON.stringify([sprite.hostId, sprite.spriteId]);
}

export function useRemoteSpriteDirectory(enabled = true) {
  const [sprites, setSprites] = useState<RemoteSprite[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const trigger = useRef<() => void>(() => {});
  const refresh = useCallback(() => trigger.current(), []);
  useEffect(() => {
    if (!native || !enabled) return;
    let disposed = false;
    let reading = false;
    let again = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let unsubscribe: (() => void) | undefined;
    function schedule() {
      if (!disposed && !timer) timer = setTimeout(() => { timer = undefined; void load(); }, 200);
    }
    async function load() {
      if (disposed) return;
      if (reading) { again = true; return; }
      reading = true;
      setLoading(true);
      try {
        const next = await api<RemoteSprite[]>("relay_remote_sprites");
        if (!disposed) { setSprites(next); setError(""); }
      } catch (failure) {
        if (!disposed) {
          setSprites(items => items.map(sprite => ({ ...sprite, online: false })));
          setError(errorText(failure));
        }
      } finally {
        reading = false;
        if (!disposed) {
          setLoading(false); setLoaded(true);
          if (again) { again = false; schedule(); }
        }
      }
    }
    trigger.current = load;
    void listen<RemoteUpdate>(remoteUpdateEvent, schedule).then(unlisten => {
      if (disposed) unlisten();
      else unsubscribe = unlisten;
    }).catch(() => {});
    const visible = () => { if (document.visibilityState === "visible") schedule(); };
    document.addEventListener("visibilitychange", visible);
    const interval = setInterval(visible, 12000);
    void load();
    return () => {
      disposed = true;
      trigger.current = () => {};
      clearTimeout(timer); clearInterval(interval);
      document.removeEventListener("visibilitychange", visible);
      unsubscribe?.();
    };
  }, [enabled]);
  return { sprites, loaded, loading, error, refresh };
}

export function useRemoteSprites() {
  return useRemoteSpriteDirectory().sprites;
}
