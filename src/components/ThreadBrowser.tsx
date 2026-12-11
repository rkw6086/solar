import { useMemo, useState } from "react";
import { Check, ChevronRight, Clock3, Folder, ListChecks, MessageCircle, Pencil, Pin, Users, X } from "lucide-react";
import { Modal } from "./Modal";
import { associatedThreads, isRoutineRun, isTeamConversation, threadName } from "./conversationSidebar";
import type { ThreadScope } from "./conversationSidebar";
import type { Bootstrap, Conversation } from "../types";
import { errorText } from "../types";
import { api } from "../api";
import "./threadBrowser.css";

const pageSize = 12;
const runDate = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "medium" });

export function ThreadBrowser({ data, scope, title, selectedId, onOpen, onClose, onChanged }: {
  data: Bootstrap;
  scope: ThreadScope;
  title: string;
  selectedId?: string | null;
  onOpen: (thread: Conversation) => void;
  onClose: () => void;
  onChanged: () => Promise<void>;
}) {
  const [query, setQuery] = useState("");
  const [page, setPage] = useState(0);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [name, setName] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const threads = useMemo(() => associatedThreads(data.conversations, scope), [data.conversations, scope]);
  const routineHistory = "routineId" in scope;
  const search = query.trim().toLocaleLowerCase();
  const main = routineHistory ? undefined : threads.find(thread => thread.mainThread);
  const matches = useMemo(() => threads.filter(thread => thread.id !== main?.id &&
    (!search || thread.title.toLocaleLowerCase().includes(search))), [main?.id, search, threads]);
  const lastPage = Math.max(0, Math.ceil(matches.length / pageSize) - 1);
  const currentPage = Math.min(lastPage, page);
  const start = currentPage * pageSize;
  const visible = matches.slice(start, start + pageSize);
  if (main) visible.unshift(main);

  async function rename(threadId: string) {
    setSaving(true);
    setError("");
    try {
      await api("rename_thread", { conversationId: threadId, title: threadName(name) });
      await onChanged();
      setEditingId(null);
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      setSaving(false);
    }
  }

  return <Modal title={title} subtitle={routineHistory ? "Each run opens its own thread." : undefined} onClose={onClose} dismissible={!saving}>
    <div className="thread-browser">
      {!routineHistory && threads.length > 1 && <label className="field"><span>Find a thread</span>
        <input type="search" placeholder="Search by title" disabled={saving} value={query} onChange={event => { setEditingId(null); setError(""); setQuery(event.target.value); setPage(0); }} />
      </label>}
      {visible.length === 0 && <p className="muted">{search ? "No threads match your search." : routineHistory ? "No linked runs yet." : "No threads yet."}</p>}
      <ul className="thread-browser-list">{visible.map(thread => {
        const isRun = isRoutineRun(thread);
        const group = isTeamConversation(thread);
        const project = data.projects.find(item => item.id === thread.projectId);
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
          <Icon size={17} aria-hidden="true" />
          <span><strong>{thread.title || "Untitled thread"}</strong>
            <small>{[kind, project?.name, thread.mainThread ? "" : when].filter(Boolean).join(" · ")}</small>
          </span>
          <ChevronRight size={16} aria-hidden="true" />
        </button>{!thread.mainThread && <button type="button" className="icon-button" disabled={saving}
          aria-label={`Rename ${thread.title || "thread"}`} title="Rename thread"
          onClick={() => { setEditingId(thread.id); setName(thread.title); setError(""); }}><Pencil size={15} /></button>}</li>;
      })}</ul>
      {main && search && !matches.length && <p className="muted">No other threads match your search.</p>}
      {error && <p className="form-error" role="alert">{error}</p>}
      {lastPage > 0 && <nav className="thread-pages" aria-label="Thread pages">
        <button type="button" className="button button-quiet" disabled={saving || currentPage === 0} onClick={() => { setEditingId(null); setError(""); setPage(currentPage - 1); }}>Previous</button>
        <span>{start + 1}–{start + visible.length} of {matches.length}</span>
        <button type="button" className="button button-quiet" disabled={saving || currentPage === lastPage} onClick={() => { setEditingId(null); setError(""); setPage(currentPage + 1); }}>Next</button>
      </nav>}
    </div>
  </Modal>;
}
