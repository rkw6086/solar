import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, native } from "../api";
import { errorText } from "../types";
import type { Message } from "../types";
import { isChatMessageVisible, mergeChatMessages } from "./chatMessages";

interface History {
  conversationId: string;
  messages: Message[];
  keys: string[];
  noticeTaskIds: ReadonlySet<string>;
  latestUserMessageId?: string;
  loaded: boolean;
}
const empty: History = { conversationId: "", messages: [], keys: [], noticeTaskIds: new Set(), loaded: false };

export function useConversationMessages(conversationId: string, onError: (message: string) => void) {
  const [history, setHistory] = useState<History>(empty);

  useEffect(() => {
    let disposed = false;
    let frame = 0;
    let sequence = 0;
    let duringRead: Map<string, Message> | undefined;
    let messages: Message[] = [];
    let keys: string[] = [];
    let noticeTaskIds = new Set<string>();
    let latestUserMessageId: string | undefined;
    let loaded = false;
    const indices = new Map<string, number>();
    const pending = new Map<string, Message>();
    const streamedText = new Set<string>();
    const cleanups: (() => void)[] = [];

    function flush() {
      frame = 0;
      if (disposed || !pending.size) return;
      messages = messages.slice();
      const appended: string[] = [];
      for (const message of pending.values()) {
        if (message.role === "system" && message.taskId && !noticeTaskIds.has(message.taskId)) {
          noticeTaskIds = new Set(noticeTaskIds).add(message.taskId);
        }
        const index = indices.get(message.id);
        if (index === undefined) {
          indices.set(message.id, messages.length);
          messages.push(message);
          appended.push(message.id);
          if (message.role === "user") latestUserMessageId = message.id;
        } else {
          messages[index] = message;
        }
      }
      pending.clear();
      if (appended.length) keys = keys.concat(appended);
      setHistory({ conversationId, messages, keys, noticeTaskIds, latestUserMessageId, loaded });
    }

    function receive(message: Message) {
      if (disposed || message.conversationId !== conversationId || !isChatMessageVisible(message)) return;
      if (message.role === "assistant") streamedText.add(message.id);
      duringRead?.set(message.id, message);
      pending.set(message.id, message);
      if (!frame) frame = requestAnimationFrame(flush);
    }

    async function refresh() {
      const request = ++sequence;
      const concurrent = new Map<string, Message>();
      duringRead = concurrent;
      try {
        const stored = await api<Message[]>("get_messages", { conversationId });
        if (disposed || sequence !== request) return;
        // Assistant updates can precede their database insert or checkpoint.
        // Prefer the stored result once it catches up, and let events arriving
        // during this read win over either version.
        const persisted = new Map(stored.map(message => [message.id, message]));
        const newerText: Message[] = [];
        for (const id of streamedText) {
          const index = indices.get(id);
          const live = pending.get(id) ?? (index === undefined ? undefined : messages[index]);
          const saved = persisted.get(id);
          if (live && (!saved || (live.content.length > saved.content.length && live.content.startsWith(saved.content)))) {
            newerText.push(live);
          } else if (!concurrent.has(id)) {
            streamedText.delete(id);
          }
        }
        messages = mergeChatMessages(stored, [...newerText, ...concurrent.values()], conversationId);
        keys = messages.map(message => message.id);
        indices.clear();
        keys.forEach((key, index) => indices.set(key, index));
        pending.clear();
        noticeTaskIds = new Set();
        latestUserMessageId = undefined;
        for (const message of messages) {
          if (message.role === "system" && message.taskId) noticeTaskIds.add(message.taskId);
          if (message.role === "user") latestUserMessageId = message.id;
        }
        loaded = true;
        setHistory({ conversationId, messages, keys, noticeTaskIds, latestUserMessageId, loaded });
      } catch (failure) {
        if (!disposed && sequence === request) onError(errorText(failure));
      } finally {
        if (sequence === request) duringRead = undefined;
      }
    }

    async function start() {
      if (native) {
        // Install both listeners before taking the initial snapshot so no
        // update is lost between opening a thread and starting its live feed.
        const register = async (listener: Promise<() => void>) => {
          const unlisten = await listener;
          if (disposed) unlisten();
          else cleanups.push(unlisten);
        };
        try {
          await Promise.all([
            register(listen<Message>("solar://message", ({ payload }) => receive(payload))),
            register(listen("solar://messages-invalidated", () => { if (!disposed) void refresh(); })),
          ]);
        } catch (failure) {
          if (!disposed) onError(errorText(failure));
        }
      } else {
        window.addEventListener("solar-preview-change", refresh);
        cleanups.push(() => window.removeEventListener("solar-preview-change", refresh));
      }
      if (!disposed) await refresh();
    }

    void start();
    return () => {
      disposed = true;
      cancelAnimationFrame(frame);
      cleanups.forEach(cleanup => cleanup());
    };
  }, [conversationId, onError]);

  return history.conversationId === conversationId ? history : empty;
}
