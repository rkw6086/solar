import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { listen } from "@tauri-apps/api/event";
import { ArrowLeft, ArrowUp, ChevronDown, FileText, GitCompareArrows, History, LoaderCircle, Paperclip, Square, X } from "lucide-react";
import { api, native } from "../api";
import { activeTask, errorText } from "../types";
import type { ChatAttachment, Conversation, Message, SendMessageReceipt, Task, ThreadTask } from "../types";
import { Planet } from "./Planet";
import { knownRecoveryIds, RunRecoveryAction } from "./RunRecovery";
import { VirtualMessages } from "./VirtualMessages";
import { ToolApprovalCard } from "./ToolActivityPanel";
import { attachmentSize, readAttachmentFile, validateAttachmentSelection } from "./chatAttachmentFiles";
import { useRemoteChatPresence } from "./remoteNotifications";
import { remoteUpdateEvent, type RemoteHistory, type RemoteOrbit, type RemoteUpdate } from "./remoteOrbits";
import { useChatScroll } from "./useChatScroll";
import { TeamObjective } from "./TeamObjective";
import { useTeamMentions } from "./TeamMentions";
import { ThreadPicker } from "./ThreadBrowser";
import { useThreadRead } from "./threadUnread";
import { ThreadTasksPopover } from "./ThreadTasks";
import { useRemoteThreads } from "./remoteThreads";
import { useMobileDialogHistory } from "./mobileNavigation";
import { ContainerSettingsButton } from "./ContainerOrbitSettings";
import { RemoteSecretsButton } from "./RemoteSecrets";
import { BrowserTunnelButton } from "./BrowserTunnel";
import { TerminalButton } from "./TerminalButton";
import "./remoteOrbits.css";

const MobileAttachment = lazy(() => import("./MobileAttachment").then(module => ({ default: module.MobileAttachment })));
const noRecoveryIds = new Set<string>();
const noLocalTasks: Task[] = [];
const noChecklistItems: ThreadTask[] = [];

interface MobileChatOptions {
  relayOnline: boolean;
  backToInbox: boolean;
  threadId?: string;
  onThread: (threadId?: string) => void;
  onDetails?: () => void;
  renderDetails?: (tunnelEnabled?: boolean) => ReactNode;
  enterToSend: boolean;
}
export function RemoteChat({ orbit, hostOrbits, initialThreadId, navigationId, onBack, onOpenDiffs, mobile }: {
  orbit: RemoteOrbit;
  hostOrbits: RemoteOrbit[];
  initialThreadId?: string;
  navigationId?: number;
  mobile?: MobileChatOptions;
  onBack: () => void;
  onOpenDiffs?: () => void;
}) {
  const [desktopThread, setSelectedThread] = useState(initialThreadId);
  const selectedThread = mobile ? mobile.threadId : desktopThread;
  const [tunnelSlot, setTunnelSlot] = useState<HTMLSpanElement | null>(null);
  const [goalSlot, setGoalSlot] = useState<HTMLDivElement | null>(null);
  const [checklist, setChecklist] = useState<{
    threadId?: string; items: ThreadTask[]; itemsJson: string; truncated?: boolean; terminalEnabled?: boolean;
  }>();
  const [browsing, setBrowsing] = useState(false);
  const desktop = !mobile;
  useEffect(() => {
    if (desktop) {
      setSelectedThread(initialThreadId);
      setBrowsing(false);
    }
  }, [desktop, initialThreadId, navigationId]);
  const { threads, workingThreadIds, cursor, loading: threadsBusy, failure: threadError, load: loadThreads } = useRemoteThreads(orbit, browsing);
  const closePicker = useMobileDialogHistory(browsing && !!mobile, () => setBrowsing(false));
  const thread = threads.find(item => item.id === selectedThread);
  const isTeam = orbit.kind === "team";
  const title = thread?.title || (selectedThread && mobile ? `${orbit.name} thread` : orbit.name);
  const checklistItems = checklist?.threadId === selectedThread ? checklist?.items : undefined;
  const updateThreadState = useCallback((threadId: string | undefined, snapshot: RemoteHistory) => {
    const { checklistItems: items = noChecklistItems, checklistTruncated: truncated, terminalEnabled } = snapshot;
    const itemsJson = JSON.stringify(items);
    setChecklist(current => current && current.threadId === threadId && current.itemsJson === itemsJson && current.truncated === truncated
      && current.terminalEnabled === terminalEnabled ? current : { threadId, items, itemsJson, truncated, terminalEnabled });
  }, []);
  function selectThread(id?: string) {
    if (mobile) mobile.onThread(id); else setSelectedThread(id);
  }
  // Older hosts and shared Teams do not always return a main thread row.
  const pinned = threads.find(item => item.mainThread);
  const defaultThread: Conversation = {
    id: isTeam ? orbit.orbitId : "", title: orbit.name, orbitIds: orbit.orbitIds ?? [orbit.orbitId],
    leadOrbitId: orbit.orbitId, createdAt: "", mainThread: true,
  };
  const teammates = (thread?.orbitIds ?? orbit.orbitIds ?? []).filter(id => id !== orbit.orbitId)
    .map(id => hostOrbits.find(member => member.orbitId === id)).filter(member => member !== undefined);
  const team = isTeam && teammates.length ? teammates : [orbit, ...teammates];

  const restoredThread = useRef<string>(undefined);
  useEffect(() => {
    if (!selectedThread || !orbit.online || threads.some(row => row.id === selectedThread)
      || restoredThread.current === selectedThread) return;
    restoredThread.current = selectedThread;
    void loadThreads();
  }, [selectedThread, orbit.online, threads, loadThreads]);

  return <section className="chat-view remote-chat">
    <header className="chat-header">
      <button type="button" className="icon-button" onClick={onBack} aria-label={mobile ? (selectedThread && !mobile.backToInbox ? `Back to ${orbit.name} main chat` : "Back to Orbit inbox") : "Back to Solar system"} title={mobile ? "Back" : "Back to Solar system"}>
        <ArrowLeft size={18} />
      </button>
      <div className="chat-team-avatar">
        {team.slice(0, 3).map(member => <Planet key={member.orbitId} color={member.color} name={member.name}
          identity={member.avatarSeed || member.orbitId} size={42} />)}
      </div>
      <div className="chat-heading">
        <h2>{mobile?.onDetails ? <button type="button" className="mobile-chat-details" aria-label="View shared Orbit details"
          aria-haspopup="dialog" onClick={mobile.onDetails}><span>{title}</span><ChevronDown size={12} aria-hidden="true" /></button> : title}</h2>
        <p>{mobile && "Remote · "}{team.length > 1 ? team.map(member => member.name).join(", ") : orbit.role || "Orbit"}
          {orbit.relayName && ` · ${orbit.relayName}`}{orbit.hostName && ` · ${orbit.hostName}`}</p>
      </div>
      <span className="remote-orbit-badge" title={orbit.hostName || "Runs on a paired device"}>{orbit.container ? "Docker" : "Remote"}</span>
      <ContainerSettingsButton orbit={orbit} mobile={!!mobile} />
      {desktop && native && !isTeam && orbit.hostId && getCurrentWindow().label === "main" &&
        <RemoteSecretsButton key={JSON.stringify([orbit.hostId, orbit.orbitId])} orbit={orbit} />}
      {desktop && !isTeam && !orbit.container && orbit.hostId && native && getCurrentWindow().label === "main" &&
        <span className="remote-tunnel-slot" ref={setTunnelSlot} />}
      {!isTeam && orbit.hostId && <TerminalButton key={JSON.stringify([orbit.hostId, orbit.orbitId])}
        orbitId={orbit.orbitId} name={orbit.name} hostId={orbit.hostId} hostName={orbit.hostName} relayName={orbit.relayName}
        enabled={checklist?.threadId === selectedThread && checklist?.terminalEnabled === true}
        online={orbit.online && mobile?.relayOnline !== false} mobile={!!mobile} />}
      {onOpenDiffs && <button type="button" className="button button-quiet chat-threads-button"
        title="Review remote project changes" aria-label="Review remote project changes" onClick={onOpenDiffs}>
        <GitCompareArrows size={16} aria-hidden="true" /><span>Diffs</span>
      </button>}
      <ThreadTasksPopover key={selectedThread ?? "main"} items={checklistItems ?? null} disabled={!checklistItems} remote mobile={!!mobile}
        bannerSlot={goalSlot} truncated={checklist?.truncated}
        ownerName={task => task.orbitId === orbit.orbitId ? orbit.name : hostOrbits.find(member => member.orbitId === task.orbitId)?.name}
        threadLink={id => id !== (selectedThread ?? pinned?.id) && orbit.online && !isTeam ? () => selectThread(id) : undefined} />
      <button type="button" className="button button-quiet chat-threads-button" aria-haspopup="dialog"
        title="Browse threads" aria-label="Browse threads" disabled={!orbit.online} onClick={() => {
          setBrowsing(true);
          void loadThreads();
        }}><History size={16} /><span>Threads</span></button>
      <span className={`connection-dot ${orbit.online ? "online" : ""}`} title={orbit.online ? "Host online" : mobile?.relayOnline === false ? "Relay offline" : "Host offline"} />
    </header>
    <div className="thread-goal-slot" ref={setGoalSlot} />
    {isTeam && <TeamObjective objective={orbit.objective} />}
    {browsing && <ThreadPicker remote={orbit} title={`${orbit.name}’s threads`}
      threads={pinned ? threads : [defaultThread, ...threads.filter(row => row.id !== defaultThread.id)]}
      workingThreadIds={workingThreadIds} selectedId={selectedThread ?? pinned?.id ?? defaultThread.id} loading={threadsBusy} loadError={threadError}
      onMore={orbit.online && cursor ? () => void loadThreads(cursor) : undefined}
      onRetry={orbit.online ? () => void loadThreads() : undefined} onClose={() => closePicker()}
      onOpen={row => closePicker(() => selectThread(row.mainThread ? undefined : row.id))} />}
    <RemoteConversation key={selectedThread || "main"} orbit={orbit} hostOrbits={hostOrbits} requestedThread={selectedThread}
      enterToSend={mobile?.enterToSend ?? true} mobile={!!mobile} relayOffline={mobile?.relayOnline === false}
      tunnelSlot={tunnelSlot} renderDetails={mobile?.renderDetails} onThreadState={updateThreadState} />
  </section>;
}

function RemoteConversation({ orbit, hostOrbits, requestedThread, enterToSend, mobile, relayOffline, tunnelSlot, renderDetails, onThreadState }: {
  orbit: RemoteOrbit;
  hostOrbits: RemoteOrbit[];
  requestedThread?: string;
  enterToSend: boolean;
  mobile: boolean;
  relayOffline: boolean;
  tunnelSlot: HTMLSpanElement | null;
  renderDetails?: MobileChatOptions["renderDetails"];
  onThreadState: (threadId: string | undefined, snapshot: RemoteHistory) => void;
}) {
  const [snapshot, setSnapshot] = useState<RemoteHistory>();
  const [older, setOlder] = useState<Message[]>([]);
  const [olderCursor, setOlderCursor] = useState<string | null>();
  const [readingEarlier, setReadingEarlier] = useState(false);
  const [previewFile, setPreviewFile] = useState<File>();
  const [readingFile, setReadingFile] = useState(false);
  const [queuedFiles, setQueuedFiles] = useState<File[]>([]);
  const [draftPresent, setDraftPresent] = useState(false);
  const [sending, setSending] = useState(false);
  const [sendFailed, setSendFailed] = useState(false);
  const [working, setWorking] = useState(false);
  const [deliveryNotice, setDeliveryNotice] = useState("");
  const [retiredResumes, setRetiredResumes] = useState(() => new Set<string>());
  const [error, setError] = useState("");
  const [readError, setReadError] = useState("");
  const readErrorRef = useRef("");
  readErrorRef.current = readError;
  const { pane, content, following, paneProps, pauseFollow } = useChatScroll(
    JSON.stringify([orbit.hostId, orbit.orbitId, requestedThread ?? ""]));
  const input = useRef<HTMLTextAreaElement>(null);
  const files = useRef<HTMLInputElement>(null);
  const readingEnabled = useRef(false);
  const read = useRef(false);
  const readRevision = useRef(0);
  const refreshNeeded = useRef(false);
  const lastSnapshot = useRef<RemoteHistory>(undefined);
  const olderReading = useRef(false);
  const refreshTimer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const command = useRef(false);
  const acting = useRef(false);
  const downloadInProgress = useRef(new Set<string>());
  const target = useMemo(() => ({ hostId: orbit.hostId, orbitId: orbit.orbitId }), [orbit.hostId, orbit.orbitId]);
  const author = useMemo(() => ({ id: orbit.orbitId, name: orbit.name, color: orbit.color, avatarSeed: orbit.avatarSeed }),
    [orbit.orbitId, orbit.name, orbit.color, orbit.avatarSeed]);
  const authors = useMemo(() => [author, ...hostOrbits.filter(item => item.orbitId !== author.id)
    .map(item => ({ id: item.orbitId, name: item.name, color: item.color, avatarSeed: item.avatarSeed }))], [author, hostOrbits]);
  const isTeam = orbit.kind === "team";
  const members = isTeam ? orbit.orbitIds ?? [] : [orbit.orbitId];
  const mentions = useTeamMentions(input, isTeam && orbit.online ? authors.filter(member => members.includes(member.id)) : [], value => {
    setDraftPresent(Boolean(value.trim()));
    setSendFailed(false);
  });
  const ownerName = (id: string) => isTeam ? authors.find(member => member.id === id)?.name ?? "Orbit" : orbit.name;
  const currentId = snapshot?.conversationId || requestedThread;
  useRemoteChatPresence(orbit.hostId, currentId);
  const tasks = snapshot?.tasks.filter(task => task.conversationId === currentId && members.includes(task.orbitId)) || [];
  const approvals = snapshot?.approvals.filter(approval => tasks.some(task => task.id === approval.taskId)) || [];
  const tunnelEnabled = !isTeam && !orbit.container && snapshot?.tunnelEnabled === true;
  useThreadRead({ ...target, conversationId: snapshot?.conversationId, messages: snapshot?.messages, tasks, approvals, pane });
  const activeRuns = tasks.filter(activeTask);
  const queuedCount = activeRuns.filter(task => task.status === "queued").length;
  const running = activeRuns.length > queuedCount;
  const latestStopped = tasks.reduce<Task | undefined>((latest, task) =>
    task.canResume && task.userMessageId && (task.status === "cancelled" || task.status === "interrupted")
      && (!latest || task.createdAt > latest.createdAt) ? task : latest, undefined);
  const recoveryPaused = sending || working || (!sendFailed && (draftPresent || queuedFiles.length > 0));
  const recovery = orbit.online && !recoveryPaused && !activeRuns.length && latestStopped
    && !retiredResumes.has(latestStopped.id) && !tasks.some(task => task.resumedFromTaskId === latestStopped.id)
    ? latestStopped : undefined;

  const refresh = useCallback(async function refreshLatest() {
    if (!readingEnabled.current) return;
    if (read.current || olderReading.current) {
      refreshNeeded.current = true;
      return;
    }
    read.current = true;
    refreshNeeded.current = false;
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
        onThreadState(requestedThread, next);
        setReadError("");
      }
    } catch (failure) {
      if (revision === readRevision.current) setReadError(errorText(failure));
    } finally {
      read.current = false;
      if (refreshNeeded.current && !olderReading.current) void refreshLatest();
    }
  }, [onThreadState, requestedThread, target]);

  const scheduleRefresh = useCallback((delay = 250) => {
    if (!readingEnabled.current || readErrorRef.current) return;
    if (read.current || olderReading.current) {
      refreshNeeded.current = true;
      return;
    }
    // Coalesce activity bursts, but don't make an explicit user action wait
    // behind the background refresh timer.
    if (refreshTimer.current && delay) return;
    clearTimeout(refreshTimer.current);
    refreshTimer.current = setTimeout(() => {
      refreshTimer.current = undefined;
      void refresh();
    }, delay);
  }, [refresh]);

  useEffect(() => {
    if (!orbit.online) return;
    readingEnabled.current = true;
    let disposed = false;
    let unsubscribe: (() => void) | undefined;
    void listen<RemoteUpdate>(remoteUpdateEvent, ({ payload }) => {
      if (document.visibilityState === "visible" && !readErrorRef.current && payload.hostId === target.hostId && (!payload.orbitId || payload.orbitId === target.orbitId)) scheduleRefresh();
    }).then(unlisten => {
      if (disposed) unlisten();
      else unsubscribe = unlisten;
    }).catch(() => {});
    const visible = () => { if (document.visibilityState === "visible" && !readErrorRef.current) scheduleRefresh(); };
    const interval = setInterval(visible, 8000);
    document.addEventListener("visibilitychange", visible);
    scheduleRefresh(0);
    return () => {
      disposed = true;
      readingEnabled.current = false;
      readRevision.current++;
      refreshNeeded.current = false;
      clearTimeout(refreshTimer.current);
      refreshTimer.current = undefined;
      clearInterval(interval);
      document.removeEventListener("visibilitychange", visible);
      unsubscribe?.();
    };
  }, [scheduleRefresh, orbit.online, target]);

  const messages = useMemo(() => {
    const latest = snapshot?.messages || [];
    const fresh = new Set(latest.map(message => message.id));
    return [...older.filter(message => !fresh.has(message.id)), ...latest];
  }, [older, snapshot?.messages]);
  const keys = useMemo(() => messages.map(message => message.id), [messages]);
  const nextBefore = olderCursor === undefined ? snapshot?.nextBefore : olderCursor;

  async function loadEarlier() {
    if (!nextBefore || olderReading.current || !currentId) return;
    olderReading.current = true;
    pauseFollow();
    setReadingEarlier(true);
    setError("");
    try {
      const result = await api<RemoteHistory>("relay_remote_history", { ...target, conversationId: currentId, before: nextBefore, limit: 50 });
      setOlder(items => {
        const known = new Set(items.map(message => message.id));
        return [...result.messages.filter(message => !known.has(message.id)), ...items];
      });
      setOlderCursor(result.nextBefore || null);
    } catch (failure) { setError(errorText(failure)); }
    finally {
      olderReading.current = false;
      setReadingEarlier(false);
      if (refreshNeeded.current) void refresh();
    }
  }

  async function send() {
    const draft = input.current?.value ?? "";
    const text = draft.trim();
    if (command.current || !orbit.online || !currentId || (!text && !queuedFiles.length)) return;
    const recipient = mentions.targetFor(draft);
    command.current = true;
    const previousRecoveries = knownRecoveryIds(tasks, currentId, noRecoveryIds);
    setSending(true);
    setSendFailed(false);
    setDeliveryNotice("");
    setError("");
    try {
      const attachments = await Promise.all(queuedFiles.map(readAttachmentFile));
      const receipt = await api<{ submission?: SendMessageReceipt }>("relay_remote_send", {
        ...target, conversationId: currentId, text, files: attachments, ...(recipient && { recipientOrbitId: recipient.id }),
      });
      if (receipt?.submission?.taskId) previousRecoveries.delete(receipt.submission.taskId);
      if (previousRecoveries.size) setRetiredResumes(items => new Set([...items, ...previousRecoveries]));
      if (receipt?.submission?.delivery === "steered") setDeliveryNotice(isTeam ? "The current responder will use your guidance on its next turn."
        : "Accepted for the current run. The Orbit will use your message on its next turn.");
      else if (receipt?.submission?.delivery === "queued") setDeliveryNotice(recipient
        ? `Queued for ${recipient.name}’s reply when they’re available.` : isTeam ? "Queued for a separate run when the Team can reply."
        : "Queued for a separate run when the Orbit is available.");
      else if (receipt?.submission?.delivery === "started" && isTeam) setDeliveryNotice(recipient
        ? `${recipient.name} is starting a reply.` : "A Team Orbit is starting a reply.");
      else if (receipt?.submission?.delivery === "started" && activeRuns.length) setDeliveryNotice("Started a new run for your message.");
      if (input.current?.value.trim() === text) { input.current.value = ""; setDraftPresent(false); mentions.reset(); }
      setQueuedFiles([]);
      scheduleRefresh(0);
      input.current?.focus();
    } catch (failure) {
      setSendFailed(true);
      setError(errorText(failure));
    }
    finally { command.current = false; setSending(false); }
  }

  async function act(operation: () => Promise<unknown>, resumeId?: string) {
    if (acting.current || !orbit.online) return;
    const previousRecoveries = resumeId && currentId
      ? knownRecoveryIds(tasks, currentId, noRecoveryIds) : undefined;
    acting.current = true;
    setWorking(true);
    setError("");
    try {
      await operation();
      if (resumeId && previousRecoveries) {
        previousRecoveries.add(resumeId);
        setRetiredResumes(items => new Set([...items, ...previousRecoveries]));
      }
    } catch (failure) {
      setError(errorText(failure));
    }
    finally {
      acting.current = false;
      setWorking(false);
      scheduleRefresh(0);
    }
  }

  function stopRuns() {
    void act(async () => {
      setDeliveryNotice("");
      const outcomes = await Promise.allSettled(activeRuns.map(({ id }) =>
        api("relay_remote_action", { ...target, taskId: id, action: "stop" })));
      const failure = outcomes.find(result => result.status === "rejected");
      if (failure) throw failure.reason;
    });
  }

  const download = useCallback(async (attachment: ChatAttachment, conversationId: string) => {
    if (!orbit.online || downloadInProgress.current.has(attachment.id) || (mobile && downloadInProgress.current.size > 0)) return;
    downloadInProgress.current.add(attachment.id);
    setError("");
    try {
      const args = { ...target, conversationId, attachmentId: attachment.id };
      if (mobile) {
        setReadingFile(true);
        const [{ decodeMobileAttachment }, data] = await Promise.all([import("./MobileAttachment"),
          api<{name: string; mimeType?: string; dataBase64: string}>("relay_remote_attachment_data", args)]);
        setPreviewFile(decodeMobileAttachment(data));
      } else await api("relay_remote_attachment", args);
    } catch (failure) { setError(errorText(failure)); }
    finally { downloadInProgress.current.delete(attachment.id); if (mobile) setReadingFile(false); }
  }, [mobile, orbit.online, target]);

  return <>
    {renderDetails?.(!snapshot && !readError ? undefined : tunnelEnabled && !relayOffline && !readError)}
    {!mobile && !!tunnelSlot && tunnelEnabled && createPortal(<BrowserTunnelButton key={JSON.stringify([orbit.hostId, orbit.orbitId])}
      orbit={orbit} online={orbit.online && !readError} />, tunnelSlot)}
    {nextBefore && <div className="remote-history-control">
      <button type="button" className="button button-quiet button-small" disabled={readingEarlier || !orbit.online} onClick={() => void loadEarlier()}>
        {readingEarlier ? "Loading…" : "Load earlier messages"}
      </button>
    </div>}
    <div className="chat-messages" ref={pane} {...paneProps} role="log" aria-label="Remote chat messages" aria-live="polite"
      aria-relevant="additions text" tabIndex={0}>
      <div ref={content} className="chat-message-content">
        {!snapshot && orbit.online && !readError && <div className="thinking-indicator" role="status">
          <LoaderCircle size={14} className="spin" /> <span>Loading remote chat…</span>
        </div>}
        {snapshot && !messages.length && orbit.online && <div className="chat-welcome">
          <div className="chat-welcome-planet">
            <Planet color={orbit.color} name={orbit.name} identity={orbit.avatarSeed || orbit.orbitId} size={128} />
          </div>
          <h3>Say hello to {orbit.name}</h3>
          <p>{isTeam ? "Share the goal and an available Orbit will reply. Use @ to choose who replies."
            : "Start with a question, a task, or something you’re thinking about."}</p>
          <div className="suggestion-chips">
            {["What can you help me with?", "Help me plan my next steps"].map(suggestion => <button
              key={suggestion} type="button" onClick={() => {
                if (!input.current) return;
                input.current.value = suggestion;
            mentions.reset();
                setDraftPresent(true);
                setSendFailed(false);
                input.current.focus();
              }}>{suggestion}</button>)}
          </div>
        </div>}
        <VirtualMessages preservePrepend messages={messages} keys={keys} scrollPane={pane} following={following} orbits={authors}
          onError={setError} tasks={noLocalTasks} conversationId={currentId || ""} noticeTaskIds={noRecoveryIds}
          dismissedRecoveryIds={noRecoveryIds} recoveryPaused loaded={Boolean(snapshot)} onRemoteAttachment={download}
          remoteAttachmentDisabled={!orbit.online || readingFile} />
        {recovery && <div className="system-message earlier-run-notice">
          {recovery.status === "cancelled" ? "Earlier stopped run" : "Earlier interrupted run"}
          {Number.isFinite(Date.parse(recovery.createdAt)) && <time dateTime={recovery.createdAt}> · {new Date(recovery.createdAt).toLocaleString()}</time>}
          <RunRecoveryAction taskId={recovery.id} state={{}} onResume={taskId => void act(
            () => api("relay_remote_action", { ...target, taskId, action: "resume" }), taskId)} />
        </div>}
        {activeRuns.length > 0 && <div className="thinking-indicator">
          <LoaderCircle size={14} className="spin" />
          <span>
            {running && `${[...new Set(activeRuns.filter(task => task.status !== "queued")
              .map(task => ownerName(task.orbitId)))].join(", ")} ${approvals.length ? "waiting for your approval" : "working"}`}
            {queuedCount > 0 && `${running ? " · " : ""}${queuedCount} ${queuedCount === 1 ? "run" : "runs"} queued`}
          </span>
        </div>}
        {approvals.map(approval => <ToolApprovalCard key={approval.id} approval={approval}
          name={ownerName(approval.orbitId)} host={orbit.hostName || "the Orbit’s computer"}
          disabled={working || !orbit.online || relayOffline}
          onResolve={decision => void act(() => api("relay_remote_approval", { ...target, approvalId: approval.id, ...decision }))} />)}
      </div>
    </div>
    {previewFile && <Suspense fallback={null}><MobileAttachment file={previewFile} close={() => setPreviewFile(undefined)} /></Suspense>}
    <div className="composer-region">
      {readingFile && <p className="thinking-indicator" role="status"><LoaderCircle size={14} className="spin" /> Loading attachment…</p>}
      {(error || readError) && <div className="inline-error" role="alert">
        {error || readError}
        {readError && !snapshot && <button type="button" className="button button-quiet button-small" onClick={() => { setReadError(""); void refresh(); }}>Retry history</button>}
        <button type="button" aria-label="Dismiss error" onClick={() => { setError(""); setReadError(""); }}>×</button>
      </div>}
      {!orbit.online && <div className="connection-hint" role="status">{relayOffline ? "Relay offline. Reconnect this device to send a message."
        : isTeam ? "The Team’s computer is offline." : "This Orbit’s computer is offline."}</div>}
      {snapshot?.providerConnected === false && orbit.online && <div className="connection-hint" role="status">
        {isTeam ? "Connect a model for an enabled Orbit on the Team’s computer." : orbit.container
          ? "Open Orbit settings to set up this container’s AI connection."
          : "This Orbit needs a model connection on its computer."}
      </div>}
      <form className="composer" onSubmit={event => { event.preventDefault(); void send(); }}>
        <input ref={files} className="chat-attachment-input" type="file" multiple aria-label="Choose files to attach"
          disabled={!orbit.online || sending} onChange={event => {
          const added = [...(event.target.files || [])];
          event.target.value = "";
          try {
            validateAttachmentSelection(added, queuedFiles);
            setQueuedFiles([...queuedFiles, ...added]);
            setSendFailed(false);
            setError("");
          } catch (failure) { setError(errorText(failure)); }
        }} />
        {queuedFiles.length > 0 && <div className="chat-attachments chat-attachments-draft" aria-label="Attachments ready to send">
          {queuedFiles.map((file, index) => <div className="chat-attachment chat-attachment-file chat-attachment-draft" key={`${file.name}-${index}`}>
            <div className="chat-attachment-file-icon"><FileText size={23} /></div>
            <div className="chat-attachment-details"><strong title={file.name}>{file.name}</strong><small>{attachmentSize(file.size)}</small></div>
            <button type="button" className="chat-attachment-remove" disabled={sending}
              onClick={() => {
                setQueuedFiles(items => items.filter((_, item) => item !== index));
                setSendFailed(false);
              }} aria-label={`Remove ${file.name}`} title="Remove attachment"><X size={13} /></button>
          </div>)}
        </div>}
        <textarea ref={input} rows={3} enterKeyHint={enterToSend ? "send" : "enter"} placeholder={`Message ${orbit.name}…`} aria-label={`Message ${orbit.name}`}
          {...mentions.inputProps}
          onChange={event => {
            setDraftPresent(Boolean(event.target.value.trim()));
            setSendFailed(false);
            mentions.update(event.currentTarget);
          }} disabled={!orbit.online} onKeyDown={event => {
            if (mentions.onKeyDown(event)) return;
            if (enterToSend && event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) { event.preventDefault(); void send(); }
          }} onSelect={event => mentions.update(event.currentTarget)} onBlur={mentions.dismiss} />
        {mentions.picker}
        {mentions.recipient && <span className="team-mention-recipient">Reply requested from {mentions.recipient.name}</span>}
        <div className="composer-actions">
          <div className="button-row">
            <button type="button" className="composer-tool" disabled={!orbit.online || sending} aria-label="Attach images or files"
              title="Attach images, PDFs, text, or code · Up to 8 files, 10 MB each" onClick={() => files.current?.click()}>
              <Paperclip size={17} /><span>Attach files</span>
            </button>
          </div>
          <div className="composer-send-controls">
            {activeRuns.length > 0 && <button type="button" className="stop-button" disabled={working || !orbit.online} onClick={stopRuns}
              aria-label="Stop active and queued work in this thread" title="Stop active and queued work in this thread">
              <Square size={13} />
            </button>}
            <button type="submit" className={`send-button${activeRuns.length ? " send-busy" : ""}`} aria-label="Send remote message" title="Send message"
              disabled={!orbit.online || !currentId || sending || (!draftPresent && !queuedFiles.length)}>
              {sending ? <LoaderCircle size={17} className="spin" /> : <ArrowUp size={19} />}
              {activeRuns.length > 0 && <span>Send</span>}
            </button>
          </div>
        </div>
      </form>
      <p className={deliveryNotice ? "composer-delivery-hint" : "composer-caption"} role="status">
        {deliveryNotice || (isTeam ? "An available Orbit replies. Type @ to choose a teammate."
          : "Tools run on the Orbit’s computer. Its approval preferences still apply.")}
      </p>
    </div>
  </>;
}
