import { useEffect, useId, useRef, useState } from "react";
import { ArrowUpRight, ChevronRight, ListChecks, LoaderCircle, Pause, Play, X } from "lucide-react";
import { api } from "../api";
import { errorText } from "../types";
import type { Bootstrap, Conversation, ThreadTask } from "../types";
import { useMobileDialogHistory } from "./mobileNavigation";
import "./threadTasks.css";

const labels: Record<ThreadTask["status"], string> = {
  pending: "Pending", in_progress: "In progress", completed: "Completed", blocked: "Blocked",
};
const pageSize = 10;

export function ThreadTasks({ conversationId, data, onOpenThread }: {
  conversationId: string; data: Bootstrap; onOpenThread: (thread: Conversation) => void;
}) {
  const [open, setOpen] = useState(false);
  const [items, setItems] = useState<ThreadTask[] | null>(null);
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState("");

  useEffect(() => {
    if (!open || saving) return;
    let current = true;
    void api<ThreadTask[]>("get_thread_tasks", { conversationId })
      .then(tasks => { if (current) { setItems(tasks); setError(""); } })
      .catch(reason => { if (current) setError(errorText(reason)); });
    return () => { current = false; };
  }, [conversationId, data, open, saving]);

  async function changeAutonomy(paused: boolean) {
    setSaveError("");
    setSaving(true);
    try {
      await api("set_task_autonomy_paused", { conversationId, paused });
      setItems(current => current?.map(item => item.jobId ? { ...item, jobPaused: paused } : item) ?? null);
    } catch (reason) {
      setSaveError(errorText(reason));
    } finally {
      setSaving(false);
    }
  }

  return <ThreadTasksPopover items={items} error={saveError || error} saving={saving}
    onPauseChange={data.settings.autonomousTasks === false ? undefined : changeAutonomy}
    onOpenChange={next => {
      if (next) { setItems(null); setError(""); setSaveError(""); }
      setOpen(next);
    }}
    ownerName={task => data.orbits.find(sprite => sprite.id === task.spriteId)?.name}
    taskLink={task => {
      const linked = task.threadId ? data.conversations.find(thread => thread.id === task.threadId) : undefined;
      return linked ? () => onOpenThread(linked) : undefined;
    }} />;
}

function TaskRow({ task, tasks, owner, onOpen }: {
  task: ThreadTask;
  tasks: readonly ThreadTask[];
  owner?: string;
  onOpen?: () => void;
}) {
  const [expanded, setExpanded] = useState(false);
  const detailsId = useId();
  const hasDetails = Boolean(task.prompt || task.successCriteria || task.progress || task.verification || task.dependsOn?.length);
  const toggleLabel = `${expanded ? "Hide" : "Show"} details for ${task.title}`;
  return <li>
    <div className="thread-task-heading">
      {onOpen ? <button type="button" className="thread-task-title" onClick={onOpen} title="Open task thread">
        <span>{task.title}</span><ArrowUpRight aria-hidden="true" size={14} />
      </button> : !hasDetails && <strong>{task.title}</strong>}
      {hasDetails && <button type="button" className="thread-task-toggle" aria-label={toggleLabel}
        aria-expanded={expanded} aria-controls={expanded ? detailsId : undefined} title={toggleLabel}
        onClick={() => setExpanded(!expanded)}>
        {!onOpen && <strong>{task.title}</strong>}
        <ChevronRight size={15} aria-hidden="true" />
      </button>}
    </div>
    <div className="thread-task-meta"><span className={`task-${task.status}`}>{labels[task.status]}</span>
      <span className={task.priority === "high" ? "task-high" : undefined}>{task.priority === "high" ? "High priority" : "Normal priority"}</span>
      {task.carryover && <span>Carried over</span>}
      {owner && <span>{owner}</span>}
    </div>
    {expanded && hasDetails && <dl id={detailsId} className="thread-task-details">
      {task.prompt && <><dt>Instructions</dt><dd>{task.prompt}</dd></>}
      {task.successCriteria && <><dt>Success criteria</dt><dd>{task.successCriteria}</dd></>}
      {Boolean(task.dependsOn?.length) && <><dt>Depends on</dt><dd>
        {task.dependsOn?.map(id => {
          const dependency = tasks.find(item => item.id === id && item.spriteId === task.spriteId);
          return <div key={id}>{dependency ? `${dependency.title} · ${labels[dependency.status]}` : "Task unavailable"}</div>;
        })}
      </dd></>}
      {task.progress && <><dt>Progress</dt><dd>{task.progress}</dd></>}
      {task.verification && <><dt>Verification</dt><dd>{task.verification}</dd></>}
    </dl>}
  </li>;
}

export function ThreadTasksPopover({ items, error, disabled = false, remote = false, mobile = false,
  saving = false, onPauseChange, onOpenChange, ownerName, taskLink }: {
  items: readonly ThreadTask[] | null;
  error?: string;
  disabled?: boolean;
  remote?: boolean;
  mobile?: boolean;
  saving?: boolean;
  onPauseChange?: (paused: boolean) => void;
  onOpenChange?: (open: boolean) => void;
  ownerName: (task: ThreadTask) => string | undefined;
  taskLink: (task: ThreadTask) => (() => void) | undefined;
}) {
  const [open, setOpen] = useState(false);
  const [page, setPage] = useState(0);
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLElement>(null);
  const panelId = useId();
  const close = useMobileDialogHistory(open && mobile, () => {
    setOpen(false);
    onOpenChange?.(false);
  });
  const closeRef = useRef(close);
  closeRef.current = close;

  useEffect(() => {
    if (!open) return;
    panel.current?.focus();
    const dismissOutside = (event: PointerEvent) => {
      if (event.target instanceof Node && !panel.current?.contains(event.target) && !trigger.current?.contains(event.target)) closeRef.current();
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key === "Escape") { event.preventDefault(); closeRef.current(() => trigger.current?.focus()); }
    };
    document.addEventListener("pointerdown", dismissOutside);
    document.addEventListener("keydown", escape);
    return () => {
      document.removeEventListener("pointerdown", dismissOutside);
      document.removeEventListener("keydown", escape);
    };
  }, [open]);

  const lastPage = Math.max(0, Math.ceil((items?.length ?? 0) / pageSize) - 1);
  const currentPage = Math.min(page, lastPage);
  const start = currentPage * pageSize;
  const autonomous = open && items ? items.filter(task => task.jobId && task.status !== "completed") : [];
  const paused = autonomous.length > 0 && autonomous.every(task => task.jobPaused);
  return <>
    <button ref={trigger} type="button" className="button button-quiet chat-tasks-button" aria-label="Tasks" title="Tasks"
      disabled={disabled} aria-expanded={open} aria-haspopup="dialog" aria-controls={open ? panelId : undefined}
      onClick={() => {
        if (open) { close(); return; }
        setPage(0);
        setOpen(true);
        onOpenChange?.(true);
      }}>
      <ListChecks size={16} /><span>Tasks</span>
    </button>
    {open && mobile && <div className="thread-tasks-backdrop" aria-hidden="true" />}
    {open && <section ref={panel} id={panelId} tabIndex={-1} className="thread-tasks-popover" role="dialog" aria-label="Today’s tasks"
      onPointerDown={event => event.stopPropagation()}>
      <div className="thread-tasks-heading"><h3>Today’s tasks</h3>
        {remote && <span className="remote-sprite-badge">Remote</span>}
        <button type="button" className="icon-button" aria-label="Close tasks" onClick={() => close(() => trigger.current?.focus())}><X size={15} /></button>
      </div>
      {autonomous.length > 0 && (paused || onPauseChange) && <div className="thread-task-autonomy">
        <span role="status">{paused ? "Autonomy paused"
          : `${items?.filter(task => task.status === "completed").length} of ${items?.length} complete`}</span>
        {!remote && onPauseChange && <button type="button" className="button button-secondary"
          disabled={saving} aria-busy={saving} onClick={() => onPauseChange(!paused)}>
          {saving ? <LoaderCircle size={13} className="spin" aria-hidden="true" />
            : paused ? <Play size={13} aria-hidden="true" /> : <Pause size={13} aria-hidden="true" />}
          {paused ? "Resume autonomy" : "Pause autonomy"}
        </button>}
      </div>}
      {error && <p className="form-error" role="alert">{error}</p>}
      {!items && !error && <p className="muted" role="status">Loading tasks…</p>}
      {items?.length === 0 && <p className="muted">No tasks in this thread today.</p>}
      {items && items.length > 0 && <ul key={currentPage} className="thread-tasks-list">{items.slice(start, start + pageSize).map(task => {
        const linked = taskLink(task);
        return <TaskRow key={task.id} task={task} tasks={items} owner={ownerName(task)}
          onOpen={linked ? () => close(linked) : undefined} />;
      })}</ul>}
      {lastPage > 0 && <nav className="thread-pages" aria-label="Task pages">
        <button type="button" className="button button-quiet" disabled={!currentPage} onClick={() => setPage(currentPage - 1)}>Previous</button>
        <span>{start + 1}–{Math.min(start + pageSize, items?.length ?? 0)} of {items?.length}</span>
        <button type="button" className="button button-quiet" disabled={currentPage === lastPage} onClick={() => setPage(currentPage + 1)}>Next</button>
      </nav>}
    </section>}
  </>;
}
