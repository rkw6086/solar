import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { ArrowLeft, ArrowUp, History, LoaderCircle, Paperclip, Play, Square, X } from "lucide-react";
import { api } from "../api";
import { activeTask, errorText } from "../types";
import type { ChatAttachment, Conversation, Message, Task } from "../types";
import { Planet } from "./Planet";
import { VirtualMessages } from "./VirtualMessages";
import { ToolApprovalDetails } from "./ToolActivityPanel";
import { attachmentSize, readAttachmentFile, validateAttachmentSelection } from "./chatAttachmentFiles";
import { remoteUpdateEvent, type RemoteHistory, type RemoteSprite, type RemoteUpdate } from "./remoteSprites";
import "./remoteSprites.css";

const noRecoveryIds = new Set<string>();
const noLocalTasks: Task[] = [];

export function RemoteChat({ sprite, hostSprites, onBack }: { sprite: RemoteSprite; hostSprites: RemoteSprite[]; onBack: () => void }) {
  const [selectedThread, setSelectedThread] = useState<string>();
  const [browsing, setBrowsing] = useState(false);
  const [threads, setThreads] = useState<Conversation[]>([]);
  const [cursor, setCursor] = useState<string>();
  const [threadsBusy, setThreadsBusy] = useState(false);
  const [threadError, setThreadError] = useState("");
  const threadReading = useRef(false);
  const host = useMemo(() => ({ hostId: sprite.hostId, spriteId: sprite.spriteId }), [sprite.hostId, sprite.spriteId]);

  async function loadThreads(before?: string) {
    if (threadReading.current) return;
    threadReading.current = true;
    setThreadsBusy(true);
    setThreadError("");
    try {
      const result = await api<{ conversations: Conversation[]; nextCursor?: string }>("relay_remote_threads", { ...host, before, limit: 50 });
      setThreads(items => before ? [...items, ...result.conversations.filter(thread => !items.some(item => item.id === thread.id))] : result.conversations);
      setCursor(result.nextCursor);
    } catch (failure) {
      setThreadError(errorText(failure));
    } finally {
      threadReading.current = false;
      setThreadsBusy(false);
    }
  }

  return <section className="chat-view remote-chat">
    <header className="chat-header">
      <button type="button" className="icon-button" onClick={onBack} aria-label="Back to Solar system"><ArrowLeft size={18} /></button>
      <Planet color={sprite.color} name={sprite.name} identity={sprite.avatarSeed || sprite.spriteId} size={42} />
      <div className="chat-heading">
        <h2>{threads.find(thread => thread.id === selectedThread)?.title || sprite.name}</h2>
        <p>{sprite.role || "Sprite"}{sprite.hostName && ` · ${sprite.hostName}`}</p>
      </div>
      <span className="remote-sprite-badge" title={sprite.hostName || "Runs on a paired device"}>Remote</span>
      <button type="button" className="button button-quiet chat-threads-button" aria-expanded={browsing}
        aria-label="Browse remote threads" disabled={!sprite.online && !browsing} onClick={() => {
          setBrowsing(!browsing);
          if (!browsing) void loadThreads();
        }}><History size={16} /><span>Threads</span></button>
      <span className={`connection-dot ${sprite.online ? "online" : ""}`} title={sprite.online ? "Host online" : "Host offline"} />
    </header>
    {browsing && <div className="remote-thread-picker">
      <label>Remote threads
        <select value={selectedThread || ""} disabled={threadsBusy} onChange={event => {
          setSelectedThread(event.target.value || undefined);
          setBrowsing(false);
        }}>
          <option value="">Main chat</option>
          {threads.filter(thread => !thread.mainThread).map(thread => <option key={thread.id} value={thread.id}>{thread.title || "Untitled thread"}</option>)}
        </select>
      </label>
      {threadsBusy && <LoaderCircle className="spin" size={16} aria-label="Loading threads" />}
      {cursor && <button className="button button-quiet button-small" type="button" disabled={threadsBusy || !sprite.online} onClick={() => void loadThreads(cursor)}>More threads</button>}
      {threadError && <p role="alert">{threadError}</p>}
    </div>}
    <RemoteConversation key={selectedThread || "main"} sprite={sprite} hostSprites={hostSprites} requestedThread={selectedThread} />
  </section>;
}

function RemoteConversation({ sprite, hostSprites, requestedThread }: {
  sprite: RemoteSprite;
  hostSprites: RemoteSprite[];
  requestedThread?: string;
}) {
  const [snapshot, setSnapshot] = useState<RemoteHistory>();
  const [older, setOlder] = useState<Message[]>([]);
  const [olderCursor, setOlderCursor] = useState<string | null>();
  const [readingEarlier, setReadingEarlier] = useState(false);
  const [queuedFiles, setQueuedFiles] = useState<File[]>([]);
  const [draftPresent, setDraftPresent] = useState(false);
  const [sending, setSending] = useState(false);
  const [working, setWorking] = useState<string>();
  const [retiredResumes, setRetiredResumes] = useState(() => new Set<string>());
  const [error, setError] = useState("");
  const [readError, setReadError] = useState("");
  const pane = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLTextAreaElement>(null);
  const files = useRef<HTMLInputElement>(null);
  const follow = useRef(true);
  const resize = useRef<{ height: number; top: number }>(undefined);
  const read = useRef(false);
  const readRevision = useRef(0);
  const lastSnapshot = useRef<RemoteHistory>(undefined);
  const olderReading = useRef(false);
  const refreshTimer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const command = useRef(false);
  const downloadInProgress = useRef(new Set<string>());
  const target = useMemo(() => ({ hostId: sprite.hostId, spriteId: sprite.spriteId }), [sprite.hostId, sprite.spriteId]);
  const author = useMemo(() => ({ id: sprite.spriteId, name: sprite.name, color: sprite.color, avatarSeed: sprite.avatarSeed }),
    [sprite.spriteId, sprite.name, sprite.color, sprite.avatarSeed]);
  const authors = useMemo(() => [author, ...hostSprites.filter(item => item.spriteId !== author.id)
    .map(item => ({ id: item.spriteId, name: item.name, color: item.color, avatarSeed: item.avatarSeed }))], [author, hostSprites]);
  const currentId = snapshot?.conversationId || requestedThread;

  const refresh = useCallback(async () => {
    if (read.current || olderReading.current) return;
    read.current = true;
    const revision = ++readRevision.current;
    try {
      const next = await api<RemoteHistory>("relay_remote_history", { ...target, conversationId: requestedThread, limit: 50 });
      if (revision === readRevision.current) {
        const previous = lastSnapshot.current;
        if (previous?.conversationId === next.conversationId) {
          const visible = new Set(next.messages.map(message => message.id));
          if (previous.messages.some(message => visible.has(message.id))) {
            const displaced = previous.messages.filter(message => !visible.has(message.id));
            if (displaced.length) {
              setOlder(items => {
                const known = new Set(items.map(message => message.id));
                return [...items, ...displaced.filter(message => !known.has(message.id))];
              });
              setOlderCursor(cursor => cursor === undefined ? previous.nextBefore || null : cursor);
            }
          } else if (previous.messages.length) {
            setOlder([]);
            setOlderCursor(undefined);
          }
        }
        lastSnapshot.current = next;
        setSnapshot(next);
        setReadError("");
      }
    } catch (failure) {
      if (revision === readRevision.current) setReadError(errorText(failure));
    } finally {
      read.current = false;
    }
  }, [requestedThread, target]);

  const scheduleRefresh = useCallback(() => {
    if (!sprite.online || refreshTimer.current) return;
    refreshTimer.current = setTimeout(() => {
      refreshTimer.current = undefined;
      void refresh();
    }, 250);
  }, [refresh, sprite.online]);

  useEffect(() => {
    if (!sprite.online) return;
    let disposed = false;
    let unsubscribe: (() => void) | undefined;
    void listen<RemoteUpdate>(remoteUpdateEvent, ({ payload }) => {
      if (payload.hostId === target.hostId && (!payload.spriteId || payload.spriteId === target.spriteId)) scheduleRefresh();
    }).then(unlisten => {
      if (disposed) unlisten();
      else unsubscribe = unlisten;
    }).catch(() => {});
    const interval = setInterval(scheduleRefresh, 8000);
    scheduleRefresh();
    return () => {
      disposed = true;
      readRevision.current++;
      clearTimeout(refreshTimer.current);
      refreshTimer.current = undefined;
      clearInterval(interval);
      unsubscribe?.();
    };
  }, [scheduleRefresh, sprite.online, target]);

  const messages = useMemo(() => {
    const latest = snapshot?.messages || [];
    const fresh = new Set(latest.map(message => message.id));
    return [...older.filter(message => !fresh.has(message.id)), ...latest];
  }, [older, snapshot?.messages]);
  const keys = useMemo(() => messages.map(message => message.id), [messages]);
  const nextBefore = olderCursor === undefined ? snapshot?.nextBefore : olderCursor;
  const scrollToLatest = useCallback(() => {
    if (pane.current && follow.current) pane.current.scrollTop = pane.current.scrollHeight;
  }, []);

  useLayoutEffect(() => {
    const node = pane.current;
    if (resize.current && node) {
      node.scrollTop = resize.current.top + Math.max(0, node.scrollHeight - resize.current.height);
      resize.current = undefined;
    } else scrollToLatest();
  }, [messages, scrollToLatest]);

  async function loadEarlier() {
    if (!nextBefore || olderReading.current || !currentId) return;
    olderReading.current = true;
    setReadingEarlier(true);
    setError("");
    try {
      const result = await api<RemoteHistory>("relay_remote_history", { ...target, conversationId: currentId, before: nextBefore, limit: 50 });
      if (pane.current) {
        follow.current = false;
        resize.current = { height: pane.current.scrollHeight, top: pane.current.scrollTop };
      }
      setOlder(items => {
        const known = new Set(items.map(message => message.id));
        return [...result.messages.filter(message => !known.has(message.id)), ...items];
      });
      setOlderCursor(result.nextBefore || null);
    } catch (failure) { setError(errorText(failure)); }
    finally { olderReading.current = false; setReadingEarlier(false); }
  }

  async function send() {
    const text = input.current?.value.trim() || "";
    if (command.current || !sprite.online || !currentId || (!text && !queuedFiles.length)) return;
    command.current = true;
    setSending(true);
    setError("");
    try {
      const files = await Promise.all(queuedFiles.map(readAttachmentFile));
      await api("relay_remote_send", { ...target, conversationId: currentId, text, files });
      const taskIds = snapshot?.tasks.filter(task => task.conversationId === currentId && task.canResume).map(task => task.id) || [];
      if (taskIds.length) setRetiredResumes(items => new Set([...items, ...taskIds]));
      if (input.current?.value.trim() === text) { input.current.value = ""; setDraftPresent(false); }
      setQueuedFiles([]);
      follow.current = true;
      scheduleRefresh();
      input.current?.focus();
    } catch (failure) { setError(errorText(failure)); }
    finally { command.current = false; setSending(false); }
  }

  async function act(id: string, command: string, detail: Record<string, string | boolean>) {
    if (working || !sprite.online) return;
    setWorking(id);
    setError("");
    try {
      await api(command, { ...target, ...detail });
      if (detail.action === "resume") setRetiredResumes(items => new Set([...items, id]));
      scheduleRefresh();
    } catch (failure) { setError(errorText(failure)); }
    finally { setWorking(undefined); }
  }

  const download = useCallback(async (attachment: ChatAttachment, conversationId: string) => {
    if (!sprite.online || downloadInProgress.current.has(attachment.id)) return;
    downloadInProgress.current.add(attachment.id);
    setError("");
    try {
      await api("relay_remote_attachment", { ...target, conversationId, attachmentId: attachment.id });
    } catch (failure) { setError(errorText(failure)); }
    finally { downloadInProgress.current.delete(attachment.id); }
  }, [sprite.online, target]);

  const tasks = snapshot?.tasks.filter(task => task.conversationId === currentId) || [];
  const approvals = snapshot?.approvals.filter(approval => tasks.some(task => task.id === approval.taskId)) || [];
  return <>
    {!sprite.online && <div className="remote-chat-status" role="status">This Sprite’s computer is offline.</div>}
    {snapshot?.providerConnected === false && sprite.online && <div className="remote-chat-status" role="status">This Sprite needs a model connection on its computer.</div>}
    {nextBefore && <div className="remote-history-control">
      <button type="button" className="button button-quiet button-small" disabled={readingEarlier || !sprite.online} onClick={() => void loadEarlier()}>
        {readingEarlier ? "Loading…" : "Load earlier messages"}
      </button>
    </div>}
    <div className="chat-messages" ref={pane} role="log" aria-label="Remote chat messages" tabIndex={0} onScroll={() => {
      const element = pane.current;
      if (element) follow.current = element.scrollHeight - element.scrollTop - element.clientHeight < 150;
    }}>
      {!snapshot && sprite.online && !readError && <div className="remote-chat-status" role="status"><LoaderCircle size={16} className="spin" /> Loading remote chat…</div>}
      <VirtualMessages messages={messages} keys={keys} scrollPane={pane} orbits={authors}
        onError={setError} tasks={noLocalTasks} conversationId={currentId || ""} noticeTaskIds={noRecoveryIds}
        dismissedRecoveryIds={noRecoveryIds} recoveryPaused loaded={Boolean(snapshot)} onRemoteAttachment={download}
        remoteAttachmentDisabled={!sprite.online} />
    </div>
    {approvals.map(approval => <div className="remote-approval" key={approval.id}>
      <strong>Tool approval</strong>
      <ToolApprovalDetails name={approval.tool} args={approval.arguments} />
      <div className="button-row">
        <button type="button" className="button button-primary button-small" disabled={Boolean(working) || !sprite.online}
          onClick={() => void act(approval.id, "relay_remote_approval", { approvalId: approval.id, allow: true })}>Allow</button>
        <button type="button" className="button button-quiet button-small" disabled={Boolean(working) || !sprite.online}
          onClick={() => void act(approval.id, "relay_remote_approval", { approvalId: approval.id, allow: false })}>Decline</button>
      </div>
    </div>)}
    {tasks.filter(task => activeTask(task) || (task.canResume && !draftPresent && working !== task.id && !retiredResumes.has(task.id))).map(task => <div className="remote-run-row" key={task.id}>
      <span>{activeTask(task) ? (task.status === "queued" ? "Run queued" : "Sprite working") : "Run stopped"}</span>
      <button type="button" className="button button-quiet button-small" disabled={Boolean(working) || !sprite.online}
        onClick={() => void act(task.id, "relay_remote_action", { taskId: task.id, action: activeTask(task) ? "stop" : "resume" })}>
        {activeTask(task) ? <><Square size={13} /> Stop</> : <><Play size={13} /> Resume</>}
      </button>
    </div>)}
    {(error || readError) && <div className="remote-chat-error inline-error" role="alert">{error || readError}</div>}
    <form className="remote-composer" onSubmit={event => { event.preventDefault(); void send(); }}>
      <textarea ref={input} placeholder={`Message ${sprite.name}…`} aria-label={`Message ${sprite.name}`}
        onChange={event => setDraftPresent(Boolean(event.target.value.trim()))} disabled={!sprite.online}
        onKeyDown={event => {
          if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) { event.preventDefault(); void send(); }
        }} />
      {queuedFiles.length > 0 && <ul className="remote-draft-files">
        {queuedFiles.map((file, index) => <li key={`${file.name}-${index}`}>
          <span>{file.name} · {attachmentSize(file.size)}</span>
          <button type="button" className="icon-button" disabled={sending}
            onClick={() => setQueuedFiles(items => items.filter((_, item) => item !== index))} aria-label={`Remove ${file.name}`}><X size={14} /></button>
        </li>)}
      </ul>}
      <div className="remote-composer-footer">
        <input ref={files} type="file" hidden multiple onChange={event => {
          const added = [...(event.target.files || [])];
          event.target.value = "";
          try {
            validateAttachmentSelection(added, queuedFiles);
            setQueuedFiles([...queuedFiles, ...added]);
            setError("");
          } catch (failure) { setError(errorText(failure)); }
        }} />
        <button type="button" className="button button-quiet button-small" disabled={!sprite.online || sending}
          onClick={() => files.current?.click()}><Paperclip size={16} /> Attach files</button>
        <button type="submit" className="button button-primary" aria-label="Send remote message"
          disabled={!sprite.online || !currentId || sending || (!draftPresent && !queuedFiles.length)}>
          {sending ? <LoaderCircle size={17} className="spin" /> : <ArrowUp size={17} />}
        </button>
      </div>
    </form>
  </>;
}
