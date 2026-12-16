import { useMemo, useState } from "react";
import { Check, ChevronRight, Clock3, Folder, ListChecks, LoaderCircle, MessageCircle, Pencil, Pin, Users, X } from "lucide-react";
import { Modal } from "./Modal";
import { associatedThreads, isRoutineRun, isTeamConversation, threadName } from "./conversationSidebar";
import type { ThreadScope } from "./conversationSidebar";
import type { Bootstrap, Conversation, Project } from "../types";
import { activeTask, errorText } from "../types";
import { api } from "../api";
import { useUnreadThreads } from "./threadUnread";
import type { ThreadHost } from "./threadActivity";
import "./threadBrowser.css";

const pageSize = 12;
const runDate = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "medium" });
const noWorkingThreads = new Set<string>();

export function ThreadBrowser({ data, scope, title, selectedId, onOpen, onClose, onChanged }: {
  data: Bootstrap;
  scope: ThreadScope;
  title: string;
  selectedId?: string | null;
  onOpen: (thread: Conversation) => void;
  onClose: () => void;
  onChanged: () => Promise<void>;
}) {
  const threads = useMemo(() => associatedThreads(data.conversations, scope), [data.conversations, scope]);
  const workingThreadIds = useMemo(() => new Set(data.tasks
    .filter(task => activeTask(task) && task.status !== "queued")
    .map(task => task.conversationId)), [data.tasks]);
  const pendingIds = useMemo(() => {
    const pending = new Set(data.approvals.map(approval => approval.taskId));
    return new Set(data.tasks.filter(task => pending.has(task.id)).map(task => task.conversationId));
  }, [data.tasks, data.approvals]);
  return <ThreadPicker threads={threads} projects={data.projects} routineHistory={"routineId" in scope}
    workingThreadIds={workingThreadIds} pendingIds={pendingIds} title={title} selectedId={selectedId} onOpen={onOpen} onClose={onClose} onRename={async (threadId, name) => {
      await api("rename_thread", { conversationId: threadId, title: name });
      await onChanged();
    }} />;
}

export function ThreadPicker({ threads, projects, workingThreadIds = noWorkingThreads, routineHistory = false, title, subtitle, selectedId, onOpen, onClose, onRename,
  loading, loadError, onMore, onRetry, remote, pendingIds }: {
  threads: Conversation[];
  remote?: ThreadHost;
  pendingIds?: ReadonlySet<string>;
  projects?: Project[];
  workingThreadIds?: ReadonlySet<string>;
  routineHistory?: boolean;
  title: string;
  subtitle?: string;
  selectedId?: string | null;
  onOpen: (thread: Conversation) => void;
  onClose: () => void;
  onRename?: (threadId: string, name: string) => Promise<void>;
  loading?: boolean;
  loadError?: string;
  onMore?: () => void;
  onRetry?: () => void;
}) {
  const [query, setQuery] = useState("");
  const [page, setPage] = useState(0);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [name, setName] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const activity = useUnreadThreads();
  const search = query.trim().toLocaleLowerCase();
  const main = routineHistory ? undefined : threads.find(thread => thread.mainThread);
  const matches = useMemo(() => threads.filter(thread => thread.id !== main?.id &&
    (!search || thread.title.toLocaleLowerCase().includes(search))).sort((left, right) =>
    Number(workingThreadIds.has(right.id)) - Number(workingThreadIds.has(left.id))), [main?.id, search, threads, workingThreadIds]);
  const lastPage = Math.max(0, Math.ceil(matches.length / pageSize) - 1);
  const currentPage = Math.min(lastPage, page);
  const start = currentPage * pageSize;
  const visible = matches.slice(start, start + pageSize);
  const firstIdle = visible.findIndex(thread => !workingThreadIds.has(thread.id));
  const mainIndex = main && workingThreadIds.has(main.id) ? 0 : firstIdle < 0 ? visible.length : firstIdle;
  const rows = main ? [...visible.slice(0, mainIndex), main, ...visible.slice(mainIndex)] : visible;

  async function rename(threadId: string) {
    setSaving(true);
    setError("");
    try {
      await onRename?.(threadId, threadName(name));
      setEditingId(null);
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      setSaving(false);
    }
  }

  return <Modal title={title} subtitle={subtitle ?? (routineHistory ? "Each run opens its own thread." : undefined)} onClose={onClose} dismissible={!saving}>
    <div className="thread-browser">
      {!routineHistory && (threads.length > 1 || onMore) && <label className="field"><span>Find a thread</span>
        <input type="search" placeholder="Search by title" disabled={saving} value={query} onChange={event => { setEditingId(null); setError(""); setQuery(event.target.value); setPage(0); }} />
      </label>}
      {!main && !visible.length && !loading && !loadError && <p className="muted">{search ? "No threads match your search." : routineHistory ? "No linked runs yet." : "No threads yet."}</p>}
      <ul className="thread-browser-list">{rows.map(thread => {
        const working = workingThreadIds.has(thread.id);
        const indicator = pendingIds?.has(thread.id) ? "Awaiting approval" : activity.unread(thread, remote) ? "Unread" : "";
        const isRun = isRoutineRun(thread);
        const group = isTeamConversation(thread);
        const project = projects?.find(item => item.id === thread.projectId);
        const Icon = thread.mainThread ? Pin : thread.parentConversationId ? ListChecks : isRun ? Clock3 : group ? Users : project ? Folder : MessageCircle;
        const created = Date.parse(thread.createdAt);
        const when = Number.isFinite(created) ? runDate.format(created) : "";
        const kind = thread.mainThread ? "Pinned main thread" : thread.parentConversationId ? "Task thread" : isRun ? "Routine run" : group ? "Team chat" : "Direct chat";
        if (editingId === thread.id) return <li key={thread.id}><form className="thread-rename" aria-label="Rename thread"
          onSubmit={event => { event.preventDefault(); void rename(thread.id); }}>
          <input aria-label="Thread name" autoFocus required value={name} disabled={saving}
            onFocus={event => event.currentTarget.select()} onChange={event => setName(event.target.value)}
            onKeyDown={event => { if (event.key === "Escape") { event.stopPropagation(); setError(""); setEditingId(null); } }} />
          <button type="submit" className="icon-button" aria-label="Save thread name" title="Save name" disabled={saving || !name.trim()}><Check size={16} /></button>
          <button type="button" className="icon-button" aria-label="Cancel rename" title="Cancel" disabled={saving}
            onClick={() => { setEditingId(null); setError(""); }}><X size={16} /></button>
        </form></li>;
        return <li key={thread.id} className={thread.mainThread ? "thread-pinned" : undefined}><button type="button" className="thread-choice" disabled={saving} aria-current={selectedId === thread.id ? "page" : undefined} onClick={() => onOpen(thread)}>
          {working ? <LoaderCircle className="thread-working-icon spin" size={17} aria-hidden="true" /> : <Icon size={17} aria-hidden="true" />}
          <span><strong>{thread.title || "Untitled thread"}</strong>
            <small>{[working ? "Working" : "", kind, project?.name, thread.mainThread ? "" : when].filter(Boolean).join(" · ")}</small>
          </span>
          {indicator && <i className="thread-unread-dot" role="img" aria-label={indicator} title={indicator} />}
          <ChevronRight size={16} aria-hidden="true" />
        </button>{onRename && !thread.mainThread && <button type="button" className="icon-button" disabled={saving}
          aria-label={`Rename ${thread.title || "thread"}`} title="Rename thread"
          onClick={() => { setEditingId(thread.id); setName(thread.title); setError(""); }}><Pencil size={15} /></button>}</li>;
      })}</ul>
      {main && search && !matches.length && !loading && !loadError &&
        <p className="muted">{onMore ? "No matches in the threads loaded so far." : "No other threads match your search."}</p>}
      {error && <p className="form-error" role="alert">{error}</p>}
      {lastPage > 0 && <nav className="thread-pages" aria-label="Thread pages">
        <button type="button" className="button button-quiet" disabled={saving || currentPage === 0} onClick={() => { setEditingId(null); setError(""); setPage(currentPage - 1); }}>Previous</button>
        <span>{start + 1}–{start + visible.length} of {matches.length}</span>
        <button type="button" className="button button-quiet" disabled={saving || currentPage === lastPage} onClick={() => { setEditingId(null); setError(""); setPage(currentPage + 1); }}>Next</button>
      </nav>}
      {loading && <p className="thread-load-status" role="status"><LoaderCircle size={14} className="spin" aria-hidden="true" />Loading threads…</p>}
      {loadError && <div className="thread-load-status">
        <p className="form-error" role="alert">{loadError}</p>
        {onRetry && <button type="button" className="button button-quiet" onClick={onRetry}>Retry</button>}
      </div>}
      {onMore && !loadError && <button type="button" className="button button-quiet thread-more" disabled={loading} onClick={onMore}>More threads</button>}
    </div>
  </Modal>;
}
