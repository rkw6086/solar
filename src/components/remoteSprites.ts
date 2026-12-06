import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, native } from "../api";
import type { Approval, Message, Task } from "../types";

export interface RemoteSprite {
  hostId: string;
  spriteId: string;
  name: string;
  role: string;
  color: string;
  avatarSeed?: string;
  hostName?: string;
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
  nextBefore?: string;
  providerConnected?: boolean;
}

export function remoteSpriteKey(sprite: Pick<RemoteSprite, "hostId" | "spriteId">) {
  return JSON.stringify([sprite.hostId, sprite.spriteId]);
}

export function useRemoteSprites() {
  const [sprites, setSprites] = useState<RemoteSprite[]>([]);
  useEffect(() => {
    if (!native) return;
    let disposed = false;
    let reading = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let unsubscribe: (() => void) | undefined;
    function schedule() {
      if (!disposed && !timer) timer = setTimeout(() => { timer = undefined; void load(); }, 200);
    }
    async function load() {
      if (disposed || reading) return;
      reading = true;
      try {
        const next = await api<RemoteSprite[]>("relay_remote_sprites");
        if (!disposed) setSprites(next);
      } catch {
        if (!disposed) setSprites(items => items.map(sprite => ({ ...sprite, online: false })));
      } finally {
        reading = false;
      }
    }
    void listen<RemoteUpdate>(remoteUpdateEvent, schedule).then(unlisten => {
      if (disposed) unlisten();
      else unsubscribe = unlisten;
    }).catch(() => {});
    const interval = setInterval(schedule, 12000);
    void load();
    return () => {
      disposed = true;
      clearTimeout(timer);
      clearInterval(interval);
      unsubscribe?.();
    };
  }, []);
  return sprites;
}
