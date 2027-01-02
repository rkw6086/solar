import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef } from "react";
import type { RefObject } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { Download } from "lucide-react";
import { api, native } from "../api";
import { errorText } from "../types";
import type { ChatAttachment, McpServer, Message, Orbit, Task } from "../types";
import { RunRecoveryAction, useRunRecovery } from "./RunRecovery";
import type { RecoveryState } from "./RunRecovery";
import { ChatAttachments } from "./ChatAttachments";
import { Planet } from "./Planet";
import { ToolActivityPanel } from "./ToolActivityPanel";
import { OrbitActivityRow } from "./OrbitActivityRow";
import { groupOrbitActivity, isOrbitActivity } from "./orbitActivity";
import "./virtualMessages.css";

type ErrorHandler = (reason: string) => void;
type MessageAuthor = Pick<Orbit, "id" | "name" | "color" | "avatarSeed">;
type RemoteAttachment = (attachment: ChatAttachment, conversationId: string) => void;
const time = new Intl.DateTimeFormat([], { hour: "2-digit", minute: "2-digit" });

const MessageRow = memo(function MessageRow({ message, author, servers, toolExpansion, recovery, lookup, onResume, onError, onRemoteAttachment, remoteAttachmentDisabled }: {
  message: Message;
  author?: MessageAuthor;
  servers?: McpServer[];
  toolExpansion: Map<string, boolean>;
  recovery?: RecoveryState;
  lookup?: (id: string) => void;
  onResume: (id: string) => void;
  onError: ErrorHandler;
  onRemoteAttachment?: RemoteAttachment;
  remoteAttachmentDisabled?: boolean;
}) {
  const noticeId = message.role === "system" ? message.taskId : undefined;
  useEffect(() => { if (noticeId && lookup) lookup(noticeId); }, [noticeId, lookup]);
  if (message.role === "tool")
    return <ToolActivityPanel message={message} servers={servers} expansion={toolExpansion} />;
  if (message.role === "system" && message.content.startsWith("Switched to "))
    return <div className="model-switch-row">{message.content}</div>;
  if (message.role === "system")
    return <div className="system-message">{message.content}
      {message.taskId && recovery && <RunRecoveryAction taskId={message.taskId} state={recovery} onResume={onResume} />}
    </div>;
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
          <strong>{message.role === "assistant" ? author?.name ?? "Orbit" : "You"}</strong>
          {Number.isFinite(timestamp) && <time dateTime={message.createdAt}>{time.format(timestamp)}</time>}
        </header>
        {onRemoteAttachment ? (message.attachments ?? []).map(attachment => <button
          className="button button-secondary button-small remote-attachment" key={attachment.id} type="button"
          aria-label={`Download ${attachment.name}`} disabled={remoteAttachmentDisabled}
          onClick={() => onRemoteAttachment(attachment, message.conversationId)}>
          <Download size={14} /> {attachment.name}
        </button>) : <ChatAttachments attachments={message.attachments ?? []} conversationId={message.conversationId} />}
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

export const VirtualMessages = memo(function VirtualMessages({ messages, scrollPane, following, orbits, leadOrbit, servers, onError,
  tasks, conversationId, noticeTaskIds, latestUserMessageId, dismissedRecoveryIds, recoveryPaused, loaded, onRemoteAttachment, remoteAttachmentDisabled, preservePrepend }: {
  messages: Message[];
  keys?: string[];
  scrollPane: RefObject<HTMLDivElement | null>;
  following: RefObject<boolean>;
  orbits: MessageAuthor[];
  leadOrbit?: MessageAuthor;
  servers?: McpServer[];
  onError: ErrorHandler;
  tasks: Task[];
  conversationId: string;
  noticeTaskIds: ReadonlySet<string>;
  latestUserMessageId?: string;
  dismissedRecoveryIds: ReadonlySet<string>;
  recoveryPaused: boolean;
  loaded: boolean;
  onRemoteAttachment?: RemoteAttachment;
  remoteAttachmentDisabled?: boolean;
  preservePrepend?: boolean;
}) {
  const { records, resume, recent, lookup } = useRunRecovery({
    tasks, conversationId, noticeTaskIds, latestUserMessageId, dismissedRecoveryIds, paused: recoveryPaused, onError,
  });
  // Older installations did not link the original notice to its task. Show
  // the latest actionable run separately so two identical notices cannot
  // accidentally resume the wrong task.
  const earlier = useMemo(() => loaded ? tasks.reduce<Task | undefined>((latest, task) =>
    task.conversationId === conversationId && records.has(task.id) &&
    !noticeTaskIds.has(task.id) && (!latest || task.createdAt > latest.createdAt) ? task : latest, undefined) : undefined,
  [conversationId, loaded, noticeTaskIds, records, tasks]);
  const toolExpansion = useRef(new Map<string, boolean>());
  const listElement = useRef<HTMLDivElement>(null);
  const grouped = useMemo(() => groupOrbitActivity(messages, orbits, leadOrbit?.id), [messages, orbits, leadOrbit?.id]);
  const groupedKeys = useMemo(() => grouped.map(item => isOrbitActivity(item) ? `orbit:${item.id}` : item.id), [grouped]);
  const getItemKey = useCallback((index: number) => groupedKeys[index], [groupedKeys]);
  // Child layout effects run before React assigns the parent pane's ref. A
  // cached transcript can mount with all its rows on that very first render,
  // so waiting for another render leaves the virtualizer without a viewport.
  const getScrollElement = useCallback(() => scrollPane.current ??
    listElement.current?.closest<HTMLDivElement>(".chat-messages") ?? null, [scrollPane]);
  const firstKey = groupedKeys[0];
  const previousFirstKey = useRef(firstKey);
  const anchorChanged = preservePrepend && previousFirstKey.current !== undefined && previousFirstKey.current !== firstKey;
  useLayoutEffect(() => { previousFirstKey.current = firstKey; }, [firstKey]);
  const list = useVirtualizer<HTMLDivElement, HTMLDivElement>({
    count: groupedKeys.length,
    getItemKey,
    getScrollElement,
    // For a prepended page, let the virtualizer keep the reader's existing
    // message key and offset. Aggregate height also includes any live reply or
    // status cards that changed concurrently; it can't identify that message.
    anchorTo: anchorChanged ? "end" : "start",
    estimateSize: () => 112,
    overscan: 4,
    useFlushSync: false,
  });
  // Markdown can already extend below the viewport before its new measured
  // height reaches the virtualizer. Compensating for the last message as if
  // it were entirely above the reader moves them down with every token.
  // The pane owns end following. Only earlier, fully scrolled-past messages
  // can require a size correction to preserve the reader's visible message.
  list.shouldAdjustScrollPositionOnItemSizeChange = (item, _delta, instance) =>
    !following.current && item.index < instance.options.count - 1 && item.end <= (instance.scrollElement?.scrollTop ?? 0);

  return <><div ref={listElement} className="virtual-message-list" style={{ height: list.getTotalSize() }}>
    {list.getVirtualItems().map(item => {
      const entry = grouped[item.index];
      if (isOrbitActivity(entry))
        return <div key={item.key} ref={list.measureElement} data-index={item.index} data-message-id={entry.id}
          className="virtual-message-row" style={{ top: item.start }}>
          <OrbitActivityRow group={entry} servers={servers} />
        </div>;
      const message = entry;
      const noticeId = message.role === "system" ? message.taskId : undefined;
      return <div key={item.key} ref={list.measureElement} data-index={item.index} data-message-id={message.id}
        className="virtual-message-row" style={{ top: item.start }}>
        <MessageRow message={message} author={orbits.find(orbit => orbit.id === message.orbitId) ?? leadOrbit}
          servers={servers} toolExpansion={toolExpansion.current} onError={onError}
          recovery={!onRemoteAttachment && noticeId ? records.get(noticeId) : undefined} onResume={resume}
          onRemoteAttachment={onRemoteAttachment} remoteAttachmentDisabled={remoteAttachmentDisabled}
          lookup={!onRemoteAttachment && noticeId && !recent.has(noticeId) && !records.has(noticeId) ? lookup : undefined} />
      </div>;
    })}
  </div>
    {earlier && <div className="system-message earlier-run-notice">
      Earlier {earlier.status === "cancelled" ? "stopped" : "interrupted"} run
      {Number.isFinite(Date.parse(earlier.createdAt)) && <time dateTime={earlier.createdAt}> · {new Date(earlier.createdAt).toLocaleString()}</time>}
      <RunRecoveryAction taskId={earlier.id} state={records.get(earlier.id)!} onResume={resume} />
    </div>}
  </>;
});
