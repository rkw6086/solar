import { memo, useCallback, useRef } from "react";
import type { RefObject } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { api, native } from "../api";
import { errorText } from "../types";
import type { McpServer, Message, Orbit } from "../types";
import { ChatAttachments } from "./ChatAttachments";
import { Planet } from "./Planet";
import { ToolActivityPanel } from "./ToolActivityPanel";
import "./virtualMessages.css";

type ErrorHandler = (reason: string) => void;
const time = new Intl.DateTimeFormat([], { hour: "2-digit", minute: "2-digit" });

const MessageRow = memo(function MessageRow({ message, author, servers, toolExpansion, onError }: {
  message: Message;
  author?: Orbit;
  servers?: McpServer[];
  toolExpansion: Map<string, boolean>;
  onError: ErrorHandler;
}) {
  if (message.role === "tool")
    return <ToolActivityPanel message={message} servers={servers} expansion={toolExpansion} />;
  if (message.role === "system")
    return <div className="system-message">{message.content}</div>;
  const timestamp = Date.parse(message.createdAt);
  return (
    <article className={`message message-${message.role}`}>
      <div className="message-avatar">
        {message.role === "assistant" ? (
          <Planet color={author?.color} name={author?.name} identity={author?.avatarSeed || author?.id} size={34} />
        ) : <span>You</span>}
      </div>
      <div className="message-body">
        <header>
          <strong>{message.role === "assistant" ? author?.name ?? "Sprite" : "You"}</strong>
          {Number.isFinite(timestamp) && <time dateTime={message.createdAt}>{time.format(timestamp)}</time>}
        </header>
        <ChatAttachments attachments={message.attachments ?? []} conversationId={message.conversationId} />
        <div className="markdown">
          <ReactMarkdown remarkPlugins={[remarkGfm]} components={{
            a: (props) => <a {...props} target="_blank" rel="noreferrer noopener"
              onClick={event => {
                if (!native || !props.href) return;
                event.preventDefault();
                void api("open_external_url", { url: props.href }).catch(failure => onError(errorText(failure)));
              }} />,
          }}>{message.content}</ReactMarkdown>
        </div>
      </div>
    </article>
  );
});

export const VirtualMessages = memo(function VirtualMessages({ messages, keys, scrollPane, orbits, leadOrbit, servers, onError }: {
  messages: Message[];
  keys: string[];
  scrollPane: RefObject<HTMLDivElement | null>;
  orbits: Orbit[];
  leadOrbit?: Orbit;
  servers?: McpServer[];
  onError: ErrorHandler;
}) {
  const toolExpansion = useRef(new Map<string, boolean>());
  const getItemKey = useCallback((index: number) => keys[index], [keys]);
  const list = useVirtualizer<HTMLDivElement, HTMLDivElement>({
    count: keys.length,
    getItemKey,
    getScrollElement: () => scrollPane.current,
    estimateSize: () => 112,
    overscan: 4,
    useFlushSync: false,
  });

  return <div className="virtual-message-list" style={{ height: list.getTotalSize() }}>
    {list.getVirtualItems().map(item => {
      const message = messages[item.index];
      return <div key={item.key} ref={list.measureElement} data-index={item.index}
        className="virtual-message-row" style={{ top: item.start }}>
        <MessageRow message={message} author={orbits.find(orbit => orbit.id === message.spriteId) ?? leadOrbit}
          servers={servers} toolExpansion={toolExpansion.current} onError={onError} />
      </div>;
    })}
  </div>;
});
