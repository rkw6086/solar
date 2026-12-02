import { useMemo, useState } from "react";
import { ChevronRight, Clock3, Folder, MessageCircle, Users } from "lucide-react";
import { Modal } from "./Modal";
import { associatedThreads, isRoutineRun } from "./conversationSidebar";
import type { ThreadScope } from "./conversationSidebar";
import type { Bootstrap, Conversation } from "../types";
import "./threadBrowser.css";

const pageSize = 12;
const runDate = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "medium" });

export function ThreadBrowser({ data, scope, title, selectedId, onOpen, onClose }: {
  data: Bootstrap;
  scope: ThreadScope;
  title: string;
  selectedId?: string | null;
  onOpen: (thread: Conversation) => void;
  onClose: () => void;
}) {
  const [query, setQuery] = useState("");
  const [page, setPage] = useState(0);
  const threads = useMemo(() => associatedThreads(data.conversations, scope), [data.conversations, scope]);
  const routineHistory = "routineId" in scope;
  const search = query.trim().toLocaleLowerCase();
  const matches = useMemo(() => search
    ? threads.filter(thread => thread.title.toLocaleLowerCase().includes(search))
    : threads, [search, threads]);
  const lastPage = Math.max(0, Math.ceil(matches.length / pageSize) - 1);
  const currentPage = Math.min(lastPage, page);
  const start = currentPage * pageSize;
  const visible = matches.slice(start, start + pageSize);

  return <Modal title={title} subtitle={routineHistory ? "Each run opens its own thread." : undefined} onClose={onClose}>
    <div className="thread-browser">
      {!routineHistory && threads.length > 1 && <label className="field"><span>Find a thread</span>
        <input type="search" placeholder="Search by title" value={query} onChange={event => { setQuery(event.target.value); setPage(0); }} />
      </label>}
      {visible.length === 0 && <p className="muted">{search ? "No threads match your search." : routineHistory ? "No linked runs yet." : "No threads yet."}</p>}
      <ul className="thread-browser-list">{visible.map(thread => {
        const isRun = isRoutineRun(thread);
        const group = new Set(thread.spriteIds).size > 1;
        const project = data.projects.find(item => item.id === thread.projectId);
        const Icon = isRun ? Clock3 : group ? Users : project ? Folder : MessageCircle;
        const created = Date.parse(thread.createdAt);
        const when = Number.isFinite(created) ? runDate.format(created) : "";
        const kind = isRun ? "Routine run" : group ? "Group chat" : "Direct chat";
        return <li key={thread.id}><button type="button" className="thread-choice" aria-current={selectedId === thread.id ? "page" : undefined} onClick={() => onOpen(thread)}>
          <Icon size={17} aria-hidden="true" />
          <span><strong>{routineHistory && when ? when : thread.title || "Untitled thread"}</strong>
            <small>{[routineHistory ? thread.title : kind, project?.name, routineHistory ? "" : when].filter(Boolean).join(" · ")}</small>
          </span>
          <ChevronRight size={16} aria-hidden="true" />
        </button></li>;
      })}</ul>
      {lastPage > 0 && <nav className="thread-pages" aria-label="Thread pages">
        <button type="button" className="button button-quiet" disabled={currentPage === 0} onClick={() => setPage(currentPage - 1)}>Previous</button>
        <span>{start + 1}–{start + visible.length} of {matches.length}</span>
        <button type="button" className="button button-quiet" disabled={currentPage === lastPage} onClick={() => setPage(currentPage + 1)}>Next</button>
      </nav>}
    </div>
  </Modal>;
}
