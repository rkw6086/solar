import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  ArrowLeft,
  ArrowUp,
  Compass,
  Check,
  Expand,
  Globe,
  History,
  ListEnd,
  LoaderCircle,
  Monitor,
  Paperclip,
  Radio,
  Settings2,
  ShieldCheck,
  Square,
  Users,
} from "lucide-react";
import { api, native } from "../api";
import { activeTask, errorText, isProviderConfigured } from "../types";
import type { Bootstrap, ChatAttachment, Conversation, SendMessageReceipt } from "../types";
import { Planet } from "./Planet";
import { useConversationMessages } from "./useConversationMessages";
import { VirtualMessages } from "./VirtualMessages";
import { useChatScroll } from "./useChatScroll";
import { useThreadActivity, useThreadRead } from "./threadUnread";
import { knownRecoveryIds } from "./RunRecovery";
import { OrbitSettingsPanel } from "./OrbitSettingsPanel";
import { ToolApprovalDetails } from "./ToolActivityPanel";
import { ChatAttachments } from "./ChatAttachments";
import { BrowserTakeover } from "./BrowserTakeover";
import { TerminalButton } from "./TerminalButton";
import { ThreadTasks } from "./ThreadTasks";
import { DiffLineCounts } from "./DiffLineCounts";
import { readAttachmentFile, validateAttachmentSelection } from "./chatAttachmentFiles";
import { isDirectThread, isTeamConversation } from "./conversationSidebar";
import { TeamObjective } from "./TeamObjective";
import { useTeamMentions } from "./TeamMentions";
import "./chatDiffStats.css";

let presenceRevision = Date.now() * 1_000;
const nextPresenceRevision = () => (presenceRevision = Math.max(presenceRevision + 1, Date.now() * 1_000));
const diffNumber = new Intl.NumberFormat();

export interface ChatDiffStats {
  additions: number;
  deletions: number;
  files: number;
  partial?: boolean;
}

function ChatDiffButton({ stats, onClick }: { stats: ChatDiffStats; onClick: () => void }) {
  const additions = diffNumber.format(stats.additions);
  const deletions = diffNumber.format(stats.deletions);
  const files = `${diffNumber.format(stats.files)} changed ${stats.files === 1 ? "file" : "files"}`;
  const label = `Review changes. ${files}, ${additions} ${stats.additions === 1 ? "addition" : "additions"}, ` +
    `${deletions} ${stats.deletions === 1 ? "deletion" : "deletions"}.${stats.partial ? " Counts are incomplete." : ""}`;

  return <button type="button" className="chat-diff-button" onClick={onClick} aria-label={label} title={label}>
    <span aria-hidden="true"><DiffLineCounts added={stats.additions} removed={stats.deletions} /></span>
    {stats.partial && <span className="chat-diff-partial" aria-hidden="true">…</span>}
  </button>;
}

export function Chat({
  conversation,
  data,
  onBack,
  compact = false,
  onExpand,
  onConnections,
  onOrbitChanged,
  onEditTeam,
  onShareTeam,
  onBrowseThreads,
  diffStats,
  onOpenDiffs,
  onOpenThread,
}: {
  conversation: Conversation;
  data: Bootstrap;
  onBack?: () => void;
  compact?: boolean;
  onExpand?: () => void;
  onConnections?: () => void;
  onOrbitChanged?: () => void;
  onEditTeam?: () => void;
  onShareTeam?: () => void;
  onBrowseThreads?: () => void;
  diffStats?: ChatDiffStats;
  onOpenDiffs?: () => void;
  onOpenThread: (thread: Conversation) => void;
}) {
  const parentThread = conversation.parentConversationId
    ? data.conversations.find(thread => thread.id === conversation.parentConversationId)
    : undefined;
  const [hasDraft, setHasDraft] = useState(false);
  const [goalSlot, setGoalSlot] = useState<HTMLDivElement | null>(null);
  const [sending, setSending] = useState(false);
  const [sendFailed, setSendFailed] = useState(false);
  const [dismissedRecoveryIds, setDismissedRecoveryIds] = useState(() => new Set<string>());
  const [deliveryNotice, setDeliveryNotice] = useState<{ text: string } | null>(null);
  const [attachments, setAttachments] = useState<ChatAttachment[]>([]);
  const [addingAttachments, setAddingAttachments] = useState(false);
  const [removingAttachment, setRemovingAttachment] = useState<string | null>(null);
  const [draggingFiles, setDraggingFiles] = useState(false);
  const [sharingBusy, setSharingBusy] = useState(false);
  const [error, setError] = useState("");
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [browser, setBrowser] = useState<{ spriteId: string; approvalId?: string }>();
  const { messages, keys, noticeTaskIds, latestUserMessageId, loaded } = useConversationMessages(conversation.id, setError);
  const { pane: messagePane, content: messageContent, following, paneProps } = useChatScroll(conversation.id);
  const headerDrag = useRef<{ x: number; y: number } | null>(null);
  const textarea = useRef<HTMLTextAreaElement>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  const activeConversation = useRef(conversation.id);
  activeConversation.current = conversation.id;
  const mounted = useRef(true);
  const attachmentRequest = useRef(0);
  const attachmentBusy = useRef(false);
  const sendingRequest = useRef<string | null>(null);
  const sendRevision = useRef(0);
  const dragDepth = useRef(0);
  const stagedAttachments = useRef<{ conversationId: string; items: ChatAttachment[] }>({ conversationId: conversation.id, items: [] });
  const orbit = data.orbits.find(
    (item) => item.id === conversation.leadSpriteId,
  );
  const team = data.orbits.filter((item) =>
    conversation.spriteIds.includes(item.id),
  );
  const teamChat = isTeamConversation(conversation);
  const localTerminal = native && !compact && orbit && orbit.enabled !== false && isDirectThread(conversation, orbit.id, conversation.projectId)
    && /Macintosh|Linux/i.test(navigator.userAgent) && !/Android|Mobile/i.test(navigator.userAgent)
    && getCurrentWindow().label === "main";
  const mentions = useTeamMentions(textarea, teamChat ? team.filter(member => member.enabled) : [], setDraft);
  const running = data.tasks.filter(
    (task) => task.conversationId === conversation.id && activeTask(task),
  );
  const working = running.filter(task => task.status !== "queued");
  const queuedCount = running.length - working.length;
  const preferSteer = data.settings.busyMessageMode === "steer";
  const steerTarget = teamChat ? mentions.recipient?.id : conversation.leadSpriteId;
  const steering = preferSteer && working.some(task => steerTarget ? task.spriteId === steerTarget : conversation.spriteIds.includes(task.spriteId));
  // The native worker can accept steering before its public status changes
  // from queued. Don't promise to queue a message when the route is uncertain.
  const queueReply = !preferSteer || (teamChat && mentions.recipient && working.length > 0 && !steering);
  const busyAction = steering ? "Steer" : queueReply ? "Queue" : "Send";
  const sendLabel = running.length ? (steering ? (teamChat ? "Steer current Team reply" : "Steer current run")
    : queueReply ? "Queue message" : "Send follow-up") : "Send message";
  const approvals = data.approvals.filter((approval) =>
    running.some((task) => task.id === approval.taskId),
  );
  useThreadActivity(compact ? data : undefined);
  useThreadRead({ spriteId: conversation.leadSpriteId, conversationId: loaded ? conversation.id : undefined,
    messages, tasks: data.tasks, approvals, pane: messagePane });
  const browserSprite = browser && data.orbits.find(item => item.id === browser.spriteId);
  const handoff = (spriteId: string) => approvals.find(item => item.tool === "browser_handoff" && item.spriteId === spriteId);
  const sharing = data.sharingConversationId === conversation.id;
  const sharingSpriteId = sharing
    ? data.sharingSpriteIds?.[0] ?? conversation.leadSpriteId
    : conversation.leadSpriteId;
  const connected = data.providers.some(
    (provider) =>
      isProviderConfigured(provider) && (teamChat ? team.some(member => member.enabled && member.model?.trim()
        && member.providerId === provider.id) : provider.id === orbit?.providerId),
  );

  useEffect(() => {
    if (!deliveryNotice) return;
    const timer = window.setTimeout(() => setDeliveryNotice(null), 8000);
    return () => window.clearTimeout(timer);
  }, [deliveryNotice]);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      attachmentRequest.current += 1;
      const staged = stagedAttachments.current;
      if (sendingRequest.current === staged.conversationId) return;
      staged.items.forEach(attachment => {
        void api("discard_chat_attachment", { conversationId: staged.conversationId, attachmentId: attachment.id }).catch(() => {});
      });
    };
  }, []);

  useEffect(() => {
    if (!native) return;
    void api("set_active_chat", {
      conversationId: conversation.id,
      revision: nextPresenceRevision(),
    }).catch(() => {});
    return () => {
      void api("set_active_chat", {
        conversationId: null,
        revision: nextPresenceRevision(),
      }).catch(() => {});
    };
  }, [conversation.id]);

  useLayoutEffect(() => {
    const staged = stagedAttachments.current;
    if (staged.conversationId !== conversation.id) {
      if (sendingRequest.current !== staged.conversationId) {
        staged.items.forEach(attachment => {
          void api("discard_chat_attachment", { conversationId: staged.conversationId, attachmentId: attachment.id }).catch(() => {});
        });
      }
      stagedAttachments.current = { conversationId: conversation.id, items: [] };
    }
    attachmentRequest.current += 1;
    attachmentBusy.current = false;
    sendingRequest.current = null;
    sendRevision.current += 1;
    dragDepth.current = 0;
    setAttachments([]);
    setAddingAttachments(false);
    setRemovingAttachment(null);
    setDraggingFiles(false);
    setSending(false);
    setDismissedRecoveryIds(new Set());
    setDeliveryNotice(null);
    setDraft("");
    mentions.reset();
    setError("");
  }, [conversation.id]);
  // Let the textarea handle keystrokes locally. React only needs to know
  // whether the send button can be enabled.
  function setDraft(value: string) {
    if (textarea.current && textarea.current.value !== value) textarea.current.value = value;
    setHasDraft(Boolean(value.trim()));
    setSendFailed(false);
  }

  async function send() {
    const draft = textarea.current?.value ?? "";
    const content = draft.trim();
    if ((!content && !attachments.length) || sendingRequest.current === conversation.id || attachmentBusy.current || removingAttachment) return;
    const conversationId = conversation.id;
    const attachmentIds = attachments.map(attachment => attachment.id);
    const request = ++sendRevision.current;
    const recipient = mentions.targetFor(draft);
    sendingRequest.current = conversationId;
    const previousRecoveries = knownRecoveryIds(data.tasks, conversationId, noticeTaskIds);
    setSending(true);
    setSendFailed(false);
    setDeliveryNotice(null);
    setError("");
    try {
      const receipt = await api<SendMessageReceipt>("send_message", {
        conversationId, content, attachmentIds, ...(recipient && { recipientSpriteId: recipient.id }),
      });
      if (!mounted.current || activeConversation.current !== conversationId || request !== sendRevision.current) return;
      previousRecoveries.delete(receipt.taskId);
      if (previousRecoveries.size) setDismissedRecoveryIds(dismissed => new Set([...dismissed, ...previousRecoveries]));
      if (receipt.delivery === "steered") setDeliveryNotice({ text: teamChat ? "The current responder will use your guidance on its next turn."
        : "Accepted for the current run. The Sprite will use your message on its next turn." });
      else if (receipt.delivery === "queued") setDeliveryNotice({ text: recipient
        ? `Queued for ${recipient.name}’s reply when they’re available.` : teamChat ? "Queued for a separate run when the Team can reply."
        : "Queued for a separate run when the Sprite is available." });
      else if (teamChat) setDeliveryNotice({ text: recipient ? `${recipient.name} is starting a reply.` : "A Team Sprite is starting a reply." });
      else if (running.length) setDeliveryNotice({ text: "Started a new run for your message." });
      if (textarea.current?.value.trim() === content) { setDraft(""); mentions.reset(); }
      stagedAttachments.current = { conversationId, items: [] };
      setAttachments([]);
      textarea.current?.focus();
    } catch (failure) {
      if (mounted.current && activeConversation.current === conversationId && request === sendRevision.current) {
        setSendFailed(true);
        setError(errorText(failure));
      }
    } finally {
      if (request === sendRevision.current) {
        sendingRequest.current = null;
        if (mounted.current && activeConversation.current === conversationId) setSending(false);
      }
    }
  }

  async function addFiles(files: File[]) {
    if (!files.length) return;
    if (attachmentBusy.current || sendingRequest.current === conversation.id) {
      setError("Wait for the current attachments to finish before adding more.");
      return;
    }
    const conversationId = conversation.id;
    const request = ++attachmentRequest.current;
    attachmentBusy.current = true;
    setAddingAttachments(true);
    setError("");
    try {
      validateAttachmentSelection(files, stagedAttachments.current.items);
      const prepared = [];
      for (const file of files) prepared.push(await readAttachmentFile(file));
      if (!mounted.current || activeConversation.current !== conversationId || request !== attachmentRequest.current) return;
      const added = await api<ChatAttachment[]>("stage_chat_attachments", { conversationId, files: prepared });
      acceptAttachments(added, conversationId, request);
    } catch (failure) {
      if (mounted.current && activeConversation.current === conversationId && request === attachmentRequest.current) setError(errorText(failure));
    } finally {
      if (request === attachmentRequest.current) {
        attachmentBusy.current = false;
        if (mounted.current) setAddingAttachments(false);
      }
    }
  }

  function acceptAttachments(added: ChatAttachment[], conversationId: string, request: number) {
    const discard = () => added.forEach(attachment => {
      void api("discard_chat_attachment", { conversationId, attachmentId: attachment.id }).catch(() => {});
    });
    if (!mounted.current || activeConversation.current !== conversationId || request !== attachmentRequest.current) { discard(); return; }
    try { validateAttachmentSelection(added, stagedAttachments.current.items); }
    catch (failure) { discard(); throw failure; }
    const items = [...stagedAttachments.current.items, ...added];
    stagedAttachments.current = { conversationId, items };
    setAttachments(items);
    textarea.current?.focus();
  }

  async function chooseFiles() {
    if (!native) { fileInput.current?.click(); return; }
    if (attachmentBusy.current || sendingRequest.current === conversation.id) return;
    const conversationId = conversation.id;
    const request = ++attachmentRequest.current;
    attachmentBusy.current = true;
    setAddingAttachments(true);
    setError("");
    try {
      // The native picker holds popup dismissal while its system dialog is open.
      const added = await api<ChatAttachment[] | null>("choose_chat_attachments", { conversationId });
      if (added) acceptAttachments(added, conversationId, request);
    } catch (failure) {
      if (mounted.current && activeConversation.current === conversationId && request === attachmentRequest.current) setError(errorText(failure));
    } finally {
      if (request === attachmentRequest.current) {
        attachmentBusy.current = false;
        if (mounted.current) setAddingAttachments(false);
      }
    }
  }

  async function removeAttachment(attachment: ChatAttachment) {
    if (removingAttachment || sending || attachmentBusy.current) return;
    const conversationId = conversation.id;
    setRemovingAttachment(attachment.id);
    try {
      await api("discard_chat_attachment", { conversationId, attachmentId: attachment.id });
      if (!mounted.current || activeConversation.current !== conversationId) return;
      const items = stagedAttachments.current.items.filter(item => item.id !== attachment.id);
      stagedAttachments.current = { conversationId, items };
      setAttachments(items);
    } catch (failure) {
      if (mounted.current && activeConversation.current === conversationId) setError(errorText(failure));
    } finally {
      if (mounted.current && activeConversation.current === conversationId) setRemovingAttachment(null);
    }
  }

  async function action(command: string, args: Record<string, unknown>) {
    try {
      setError("");
      await api(command, args);
    } catch (failure) {
      setError(errorText(failure));
    }
  }

  async function toggleSharing() {
    if (sharingBusy) return;
    setSharingBusy(true);
    try {
      await action(sharing ? "stop_screen_share" : "start_screen_share", {
        spriteId: sharingSpriteId,
        conversationId: conversation.id,
      });
    } finally {
      setSharingBusy(false);
    }
  }

  return (
    <section className={`chat-view ${compact ? "chat-compact" : ""}`}
      onDragEnter={event => {
        if (!event.dataTransfer.types.includes("Files")) return;
        event.preventDefault(); dragDepth.current += 1; setDraggingFiles(true);
      }}
      onDragOver={event => {
        if (!event.dataTransfer.types.includes("Files")) return;
        event.preventDefault(); event.dataTransfer.dropEffect = addingAttachments || sending ? "none" : "copy";
      }}
      onDragLeave={event => {
        event.preventDefault(); dragDepth.current = Math.max(0, dragDepth.current - 1);
        if (!dragDepth.current) setDraggingFiles(false);
      }}
      onDrop={event => {
        if (!event.dataTransfer.types.includes("Files")) return;
        event.preventDefault(); dragDepth.current = 0; setDraggingFiles(false);
        void addFiles([...event.dataTransfer.files]);
      }}>
      {draggingFiles && <div className="chat-drop-overlay"><Paperclip size={30} /><strong>Drop files into this chat</strong><span>Images, PDFs, text, and code files</span></div>}
      {browser && browserSprite && (!browser.approvalId || approvals.some(item => item.id === browser.approvalId)) &&
        <BrowserTakeover key={browser.spriteId} spriteId={browser.spriteId} name={browserSprite.name}
          onClose={() => setBrowser(undefined)}
          onDone={browser.approvalId ? () => void action("resolve_approval", { id: browser.approvalId, allow: true }) : undefined} />}
      <header className={`chat-header ${compact ? "chat-drag-handle" : ""}`}
        onPointerDown={(event) => {
          if (!compact || !native || event.button !== 0 || (event.target as HTMLElement).closest("button,a,input,textarea,select")) return;
          headerDrag.current = { x: event.screenX, y: event.screenY };
        }}
        onPointerMove={(event) => {
          const start = headerDrag.current;
          if (!(event.buttons & 1)) { headerDrag.current = null; return; }
          if (start && Math.hypot(event.screenX - start.x, event.screenY - start.y) > 5) {
            headerDrag.current = null;
            void getCurrentWindow().startDragging().catch(() => {});
          }
        }}
        onPointerUp={() => { headerDrag.current = null; }}
        title={compact ? "Drag here to move this conversation" : undefined}>
        {(onBack || parentThread) && (
          <button
            className="icon-button"
            onClick={parentThread ? () => onOpenThread(parentThread) : onBack}
            aria-label={parentThread ? "Back to parent thread" : "Back to Solar system"}
            title={parentThread ? `Back to ${parentThread.title}` : "Back to Solar system"}
          >
            <ArrowLeft size={18} />
          </button>
        )}
        <div className="chat-team-avatar">
          {team.slice(0, 3).map((item) => (
            <Planet
              key={item.id}
              name={item.name}
              identity={item.avatarSeed || item.id}
              color={item.color}
              size={42}
            />
          ))}
        </div>
        <div className="chat-heading">
          <h2>{conversation.title}</h2>
          <p>
            {teamChat
              ? `${team.map((item) => item.name).join(", ")}${orbit ? ` · ${orbit.name} first when available` : ""}`
              : (orbit?.role ?? "Sprite conversation")}
          </p>
        </div>
        {diffStats && diffStats.files > 0 && onOpenDiffs && (
          <ChatDiffButton stats={diffStats} onClick={onOpenDiffs} />
        )}
        {native && !compact && !teamChat && orbit && <button type="button" className="icon-button browser-view-button"
          title={`Open ${orbit.name}’s browser`} aria-label={`Open ${orbit.name}’s browser`} aria-haspopup="dialog"
          onClick={() => setBrowser({ spriteId: orbit.id, approvalId: handoff(orbit.id)?.id })}>
          <Globe size={17} />
        </button>}
        {localTerminal && <TerminalButton key={orbit.id} spriteId={orbit.id} name={orbit.name} />}
        <ThreadTasks key={conversation.id} conversationId={conversation.id} data={data} onOpenThread={onOpenThread}
          bannerSlot={goalSlot} />
        {onBrowseThreads && <button type="button" className="button button-quiet chat-threads-button" onClick={onBrowseThreads}
          title="Browse threads" aria-label="Browse threads"><History size={16} /><span>Threads</span></button>}
        {teamChat && onShareTeam && <button type="button" className="icon-button"
          onClick={onShareTeam} aria-label="Team Relay sharing" title="Team Relay sharing"><Radio size={17} /></button>}
        {teamChat && onEditTeam ? <button type="button" className="icon-button"
          onClick={onEditTeam} aria-label="Team settings" title="Team settings"><Settings2 size={17} /></button>
          : orbit && <button
          type="button"
          className="icon-button"
          onClick={() => setSettingsOpen(true)}
          aria-label={`Settings for ${orbit.name}`}
          title={`Settings for ${orbit.name}`}
        ><Settings2 size={17} /></button>}
        {onExpand && (
          <button
            className="icon-button"
            onClick={onExpand}
            aria-label="Expand conversation"
          >
            <Expand size={16} />
          </button>
        )}
        <span
          className={`connection-dot ${connected ? "online" : ""}`}
          title={connected ? "Model connected" : "Model connection needed"}
        />
      </header>
      <div className="thread-goal-slot" ref={setGoalSlot} />
      {teamChat && <TeamObjective objective={conversation.objective} />}
      <div
        className="chat-messages"
        ref={messagePane}
        tabIndex={0}
        role="log"
        aria-live="polite"
        aria-relevant="additions text"
        {...paneProps}
      >
        <div ref={messageContent} className="chat-message-content">
        {messages.length === 0 && (
          <div className="chat-welcome">
            <div className="chat-welcome-planet">
              <Planet
                color={orbit?.color}
                name={orbit?.name}
                identity={orbit?.avatarSeed || orbit?.id}
                size={compact ? 90 : 128}
              />
            </div>
            <h3>
              {team.length > 1
                ? "A team for your next idea"
                : `Say hello to ${orbit?.name ?? "your Sprite"}`}
            </h3>
            <p>
              {team.length > 1
                ? "Share the goal and an available Sprite will reply. Use @ to choose who replies."
                : orbit?.personality ||
                  "Start with a question, a task, or something you’re thinking about."}
            </p>
            <div className="suggestion-chips">
              {(team.length > 1
                ? [
                    "Help me plan a project",
                    "Research an idea together",
                    "Review our current work",
                  ]
                : ["What can you help me with?", "Help me plan my next steps"]
              ).map((suggestion) => (
                <button
                  key={suggestion}
                  onClick={() => {
                    setDraft(suggestion);
                    mentions.reset();
                    textarea.current?.focus();
                  }}
                >
                  {suggestion}
                </button>
              ))}
            </div>
          </div>
        )}
        <VirtualMessages key={conversation.id}
          messages={messages} keys={keys} scrollPane={messagePane} following={following}
          orbits={data.orbits} leadOrbit={orbit} servers={data.mcpServers}
          conversationId={conversation.id} tasks={data.tasks} noticeTaskIds={noticeTaskIds} loaded={loaded}
          latestUserMessageId={latestUserMessageId} dismissedRecoveryIds={dismissedRecoveryIds}
          recoveryPaused={sending || (!sendFailed && (hasDraft || attachments.length > 0))}
          onError={setError} />
        {running.length > 0 && (
          <div className="thinking-indicator">
            <LoaderCircle size={14} className="spin" />
            <span>
              {working.length > 0 && `${[...new Set(working.map(task =>
                data.orbits.find(item => item.id === task.spriteId)?.name ?? "Sprite"))].join(", ")} ${approvals.length ? "waiting for your approval" : "working"}`}
              {queuedCount > 0 && `${working.length ? " · " : ""}${queuedCount} ${queuedCount === 1 ? "run" : "runs"} queued`}
            </span>
          </div>
        )}
        {approvals.map((approval) => (
          <div className="approval-card" key={approval.id}>
            <div className="approval-title">
              <ShieldCheck size={17} />
              <strong>
                {data.orbits.find((item) => item.id === approval.spriteId)?.name}{" "}
                {approval.tool === "browser_handoff" ? "needs your help in the browser" : "would like permission"}
              </strong>
            </div>
            <ToolApprovalDetails name={approval.tool} args={approval.arguments} servers={data.mcpServers} />
            {approval.tool === "browser_handoff" && compact && <p className="browser-instruction">Open this chat in Solar’s main window to take over.</p>}
            <div className="button-row">
              <button
                className="button button-quiet"
                onClick={() =>
                  void action("resolve_approval", {
                    id: approval.id,
                    allow: false,
                  })
                }
              >
                Decline
              </button>
              {approval.tool === "browser_handoff" && compact && onExpand &&
                <button type="button" className="button button-primary" onClick={onExpand}>Open in Solar</button>}
              {approval.tool === "browser_handoff" && !compact && (
                <button type="button" className="button button-primary" aria-haspopup="dialog"
                  onClick={() => setBrowser({ spriteId: approval.spriteId, approvalId: approval.id })}>
                  <Globe size={15} /> Take over
                </button>
              )}
              {approval.tool !== "browser_handoff" && <button
                className="button button-primary"
                onClick={() =>
                  void action("resolve_approval", {
                    id: approval.id,
                    allow: true,
                  })
                }
              >
                <Check size={14} /> {approval.tool === "browser_mixed_content" ? "Continue" : "Allow once"}
              </button>}
            </div>
          </div>
        ))}
        </div>
      </div>
      <div className="composer-region">
        {error && (
          <div className="inline-error" role="alert">
            {error}
            <button onClick={() => setError("")} aria-label="Dismiss error">
              ×
            </button>
          </div>
        )}
        {!connected && onConnections && (
          <div className="connection-hint">
            <span>
              {teamChat ? "Connect a model and assign it to an enabled Team Sprite to begin."
                : `Connect a model and assign it to ${orbit?.name ?? "this Sprite"} to begin.`}
            </span>
            <button onClick={onConnections}>
              Set up connection <ArrowUp size={12} />
            </button>
          </div>
        )}
        {sharing && (
          <div className="sharing-banner">
            <Monitor size={14} />
            <span>Screen sharing is active in this thread</span>
            <button disabled={sharingBusy} onClick={() => void toggleSharing()}>
              Stop sharing
            </button>
          </div>
        )}
        <form
          className="composer"
          onSubmit={(event) => {
            event.preventDefault();
            void send();
          }}
        >
          <input ref={fileInput} className="chat-attachment-input" type="file" multiple aria-label="Choose files to attach"
            disabled={sending || addingAttachments || !!removingAttachment}
            onChange={event => { const files = [...(event.target.files ?? [])]; event.target.value = ""; void addFiles(files); }} />
          <ChatAttachments attachments={attachments} conversationId={conversation.id} draft disabled={sending || addingAttachments || !!removingAttachment}
            onRemove={attachment => void removeAttachment(attachment)} />
          {addingAttachments && <div className="chat-attachment-progress" role="status"><LoaderCircle size={13} className="spin" />Adding attachments…</div>}
          <textarea
            ref={textarea}
            rows={compact ? 2 : 3}
            aria-label={teamChat ? "Message your Team" : "Message your Sprite"}
            {...mentions.inputProps}
            placeholder={
              team.length > 1
                ? "Tell your team what you have in mind…"
                : `Message ${orbit?.name ?? "your Sprite"}…`
            }
            onChange={event => {
              const filled = Boolean(event.target.value.trim());
              if (deliveryNotice) setDeliveryNotice(null);
              if (filled !== hasDraft) setHasDraft(filled);
              if (sendFailed) setSendFailed(false);
              mentions.update(event.currentTarget);
            }}
            onSelect={event => mentions.update(event.currentTarget)}
            onBlur={mentions.dismiss}
            onPaste={event => {
              const files = [...event.clipboardData.items].filter(item => item.kind === "file").map(item => item.getAsFile()).filter((file): file is File => !!file);
              if (!files.length) return;
              event.preventDefault(); void addFiles(files);
            }}
            onKeyDown={(event) => {
              if (mentions.onKeyDown(event)) return;
              if (
                event.key === "Enter" &&
                !event.shiftKey &&
                !event.nativeEvent.isComposing
              ) {
                event.preventDefault();
                void send();
              }
            }}
          />
          {mentions.picker}
          {mentions.recipient && <span className="team-mention-recipient">Reply requested from {mentions.recipient.name}</span>}
          <div className="composer-actions">
            <div className="button-row">
              <button type="button" className="composer-tool" disabled={sending || addingAttachments || !!removingAttachment}
                title="Attach images, PDFs, text, or code · Up to 8 files, 10 MB each" aria-label="Attach images or files" onClick={() => void chooseFiles()}>
                <Paperclip size={17} /><span>Attach files</span>
              </button>
              <button
                type="button"
                className={`composer-tool ${sharing ? "active" : ""}`}
                disabled={sharingBusy}
                title={
                  sharing
                    ? "Stop screen sharing"
                    : "Share your screen for this task"
                }
                aria-label={sharing ? "Stop screen sharing" : "Share screen"}
                onClick={() => void toggleSharing()}
              >
                <Monitor size={17} />
                <span>Share screen</span>
              </button>
              {team.length > 1 && (
                <span className="composer-members">
                  <Users size={14} />
                  {team.length}
                </span>
              )}
            </div>
            <div className="composer-send-controls">
              {running.length > 0 && <button
                type="button"
                className="stop-button"
                aria-label="Stop active and queued work in this thread"
                title="Stop active and queued work in this thread"
                onClick={() => {
                  setDeliveryNotice(null);
                  void Promise.all(
                    running.map((task) =>
                      action("stop_task", { taskId: task.id }),
                    ),
                  );
                }}
              >
                <Square size={13} />
              </button>}
              <button
                type="submit"
                className={`send-button${running.length ? " send-busy" : ""}`}
                disabled={(!hasDraft && !attachments.length) || sending || addingAttachments || !!removingAttachment}
                aria-label={sendLabel}
                title={sendLabel}
              >
                {sending ? (
                  <LoaderCircle size={17} className="spin" />
                ) : running.length && busyAction !== "Send" ? (steering ? <Compass size={15} /> : <ListEnd size={15} />) : <ArrowUp size={19} />}
                {running.length > 0 && <span>{busyAction}</span>}
              </button>
            </div>
          </div>
        </form>
        <p className={deliveryNotice || running.length ? "composer-delivery-hint" : "composer-caption"} role="status">
          {deliveryNotice?.text ?? (running.length ? (steering
            ? "Steer interrupts the current tool and redirects the Sprite on its next turn."
            : teamChat ? (queueReply ? "Queue saves your message for a separate Team reply." : "The current responder can receive guidance at its next model turn.")
            : preferSteer ? "Solar will steer this thread’s active run if it can accept the message, or start a separate run."
            : "Queue sends your message as a separate run after the current work.") : teamChat
            ? "An available Sprite replies. Type @ to choose a teammate."
            : compact
            ? "Enter to send · Shift + Enter for a new line"
            : "Tools use your account access. Your approval preferences still apply. Verify important work.")}
        </p>
      </div>
      {settingsOpen && orbit && <OrbitSettingsPanel orbit={orbit} data={data}
        onClose={() => setSettingsOpen(false)} onChanged={(change) => { if (change !== "edit") { setSettingsOpen(false); onOrbitChanged?.(); } }} />}
    </section>
  );
}
