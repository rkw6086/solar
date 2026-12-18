import { useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { ArrowUpRight, ChevronRight, ListChecks, LoaderCircle, MessageSquarePlus, Pause, Play, Target, X } from "lucide-react";
import { api } from "../api";
import { errorText } from "../types";
import type { Bootstrap, Conversation, ThreadGoal, ThreadTask } from "../types";
import { isDirectThread } from "./conversationSidebar";
import { useMobileDialogHistory } from "./mobileNavigation";
import "./threadTasks.css";

const labels: Record<ThreadTask["status"], string> = {
  pending: "Pending", in_progress: "In progress", completed: "Completed", blocked: "Blocked",
};
const pageSize = 10;

export function ThreadTasks({ conversationId, data, onOpenThread, bannerSlot }: {
  bannerSlot?: HTMLElement | null;
  conversationId: string; data: Bootstrap; onOpenThread: (thread: Conversation) => void;
}) {
  const [open, setOpen] = useState(false);
  const [items, setItems] = useState<ThreadTask[] | null>(null);
  const [bannerGoal, setBannerGoal] = useState<ThreadGoal | null>(null);
  const lastBannerRead = useRef(0);
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState("");

  useEffect(() => {
    if (saving) return;
    let current = true;
    async function load() {
      try {
        if (open) {
          const tasks = await api<ThreadTask[]>("get_thread_tasks", { conversationId });
          if (!current) return;
          setItems(tasks);
          setBannerGoal(tasks.find(item => item.goal?.current)?.goal ?? null);
        } else {
          lastBannerRead.current = Date.now();
          const goal = await api<ThreadGoal | null>("get_current_goal", { conversationId });
          if (!current) return;
          setBannerGoal(goal);
        }
        setError("");
      } catch (reason) {
        if (current) setError(errorText(reason));
      }
    }
    // Coalesce bursts of state changes from other runs without delaying the task panel.
    const wait = open ? 0 : lastBannerRead.current + 500 - Date.now();
    const timer = wait > 0 ? setTimeout(load, wait) : undefined;
    if (timer === undefined) void load();
    return () => { current = false; clearTimeout(timer); };
  }, [conversationId, data, open, saving]);

  async function updateGoal(change: () => Promise<unknown>) {
    setSaveError("");
    setSaving(true);
    try {
      await change();
    } catch (reason) {
      setSaveError(errorText(reason));
    } finally {
      setSaving(false);
    }
  }

  const thread = data.conversations.find(item => item.id === conversationId);
  const direct = thread && isDirectThread(thread, thread.leadSpriteId, thread.projectId);
  return <ThreadTasksPopover items={items} error={saveError || error} saving={saving}
    bannerSlot={bannerSlot} bannerGoal={bannerGoal}
    onSelectGoal={goalId => updateGoal(() => api("set_current_goal", { conversationId, goalId }))}
    onOpenGoalThread={direct ? goalId => updateGoal(async () => {
      const created = await api<Conversation>("open_goal_thread", { conversationId, goalId });
      onOpenThread(created);
    }) : undefined}
    autonomyOff={data.settings.autonomousTasks === false}
    onPauseChange={(goalId, paused) => updateGoal(() => api("set_task_autonomy_paused", { conversationId, goalId, paused }))}
    onOpenChange={next => {
      if (next) { setError(""); setSaveError(""); }
      else setItems(null);
      setOpen(next);
    }}
    ownerName={task => data.orbits.find(sprite => sprite.id === task.spriteId)?.name}
    threadLink={id => {
      const linked = id !== conversationId && data.conversations.find(thread => thread.id === id);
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
    <div className="thread-task-meta"><span className={`task-${task.status}`}>{labels[task.status]}
      {task.status === "completed" && task.completedDay && <> <time dateTime={task.completedDay}>{task.completedDay}</time></>}
    </span>
      <span className={task.priority === "high" ? "task-high" : undefined}>{task.priority === "high" ? "High priority" : "Normal priority"}</span>
      {task.carryover && <span>Carried over</span>}
      {owner && <span>{owner}</span>}
    </div>
    {expanded && hasDetails && <dl id={detailsId} className="thread-task-details">
      {task.prompt && <><dt>Instructions</dt><dd>{task.prompt}</dd></>}
      {task.successCriteria && <><dt>Success criteria</dt><dd>{task.successCriteria}</dd></>}
      {Boolean(task.dependsOn?.length) && <><dt>Depends on</dt><dd>
        {task.dependsOn?.map(id => {
          const dependency = tasks.find(item => item.id === id && item.spriteId === task.spriteId && item.goal?.id === task.goal?.id);
          return <div key={id}>{dependency ? `${dependency.title} · ${labels[dependency.status]}` : "Task unavailable"}</div>;
        })}
      </dd></>}
      {task.progress && <><dt>Progress</dt><dd>{task.progress}</dd></>}
      {task.verification && <><dt>Verification</dt><dd>{task.verification}</dd></>}
    </dl>}
  </li>;
}

const views = ["All goals", "Today", "Archive"] as const;
type View = typeof views[number];
type Group = { goal?: ThreadGoal; tasks: ThreadTask[] };
type BoardActions = {
  saving?: boolean;
  onSelectGoal?: (id: string) => void;
  onOpenGoalThread?: (id: string) => void;
  autonomyOff?: boolean;
  onPauseChange?: (id: string | undefined, paused: boolean) => void;
  ownerName: (task: ThreadTask) => string | undefined;
  threadLink: (id: string) => (() => void) | undefined;
};

const goalLabels = { active: "Active", paused: "Paused", blocked: "Blocked", completed: "Completed" };
function currentLabel(goal: ThreadGoal) {
  return goal.inherited ? "Parent goal" : goal.status === "completed" ? "Completed goal" : "Current goal";
}

function groupTasks(items: readonly ThreadTask[], view: View): Group[] {
  const groups = new Map<string | undefined, Group>();
  const now = new Date();
  const today = new Date(now.getTime() - now.getTimezoneOffset() * 60_000).toISOString().slice(0, 10);
  for (const task of items) {
    const goal = task.goal;
    if (view === "Today") {
      if (task.status === "completed" && task.completedDay !== today) continue;
    } else if (view === "Archive" && goal?.status !== "completed") continue;
    let group = groups.get(goal?.id);
    if (!group) {
      group = { goal, tasks: [] };
      groups.set(goal?.id, group);
    }
    group.tasks.push(task);
  }
  return [...groups.values()].sort(({ goal: a }, { goal: b }) => {
    if (!a || !b) return Number(!a) - Number(!b);
    return Number(b.current) - Number(a.current)
      || Number(a.status === "completed") - Number(b.status === "completed")
      || (a.status === "completed" ? 0 : Number(b.priority === "high") - Number(a.priority === "high"))
      || b.updatedAt.localeCompare(a.updatedAt);
  });
}

function GoalGroup({ group: { goal, tasks }, allTasks, defaultOpen, actions }: {
  group: Group; allTasks: readonly ThreadTask[]; defaultOpen: boolean; actions: BoardActions;
}) {
  const [expanded, setExpanded] = useState(defaultOpen);
  const [page, setPage] = useState(0);
  const id = useId();
  const { ownerName, threadLink, saving, onPauseChange, onSelectGoal, onOpenGoalThread } = actions;
  const origin = goal?.conversationId && threadLink(goal.conversationId);
  const legacyJobs = !goal ? tasks.filter(task => task.jobId && task.status !== "completed") : [];
  const paused = goal ? goal.status === "paused" : legacyJobs.length > 0 && legacyJobs.every(task => task.jobPaused);
  const editable = goal && !goal.inherited && goal.status !== "completed";
  const canPause = onPauseChange && (!actions.autonomyOff || paused) && (editable || legacyJobs.length > 0);
  const canSelect = editable && !goal.current && onSelectGoal;
  const canOpen = editable && onOpenGoalThread;
  const completed = goal?.completed ?? tasks.filter(task => task.status === "completed").length;
  const total = goal?.total ?? tasks.length;
  const count = `${completed} of ${total} complete`;
  const lastPage = Math.max(0, Math.ceil(tasks.length / pageSize) - 1);
  const currentPage = Math.min(page, lastPage);
  const start = currentPage * pageSize;
  return <section className={`thread-goal-group${goal?.current ? " is-current" : ""}`}>
    <button className="thread-goal-toggle" type="button" aria-expanded={expanded} aria-controls={expanded ? id : undefined}
      onClick={() => setExpanded(!expanded)}>
      <ChevronRight aria-hidden="true" size={16} />
      <span>
        <strong>{goal?.title || "Earlier tasks"}</strong>
        <span className="thread-task-meta">
          {goal?.current && goal.status !== "completed" && <span className="goal-current-label">{currentLabel(goal)}</span>}
          {goal && <span className={`task-${goal.status}`}>{goalLabels[goal.status]}</span>}
          {goal?.priority === "high" && <span className="task-high">High priority</span>}
          <span>{count}</span>
        </span>
      </span>
    </button>
    {expanded && <div id={id}>
      {goal && <>
        <progress value={completed} max={total || 1} aria-label={count} />
        <dl className="thread-task-details goal-details">
          {goal.objective && goal.objective !== goal.title && <><dt>Objective</dt><dd>{goal.objective}</dd></>}
          {goal.successCriteria && <><dt>Success criteria</dt><dd>{goal.successCriteria}</dd></>}
          {goal.summary && <><dt>Summary</dt><dd>{goal.summary}</dd></>}
        </dl>
      </>}
      {(origin || canSelect || canOpen || canPause || (!goal && paused)) && <div className="thread-task-autonomy">
        {!goal && paused && <span role="status">Autonomy paused</span>}
        {origin && <button className="button button-quiet" type="button" onClick={origin}>
          Open original thread <ArrowUpRight size={13} aria-hidden="true" />
        </button>}
        {canSelect && <button className="button button-secondary" type="button" disabled={saving} onClick={() => onSelectGoal(goal.id)}>
          <Target size={13} aria-hidden="true" /> Make current
        </button>}
        {canOpen && <button className="button button-secondary" type="button" disabled={saving}
          title="Start a separate chat with this goal selected. Work starts when you send a message."
          onClick={() => onOpenGoalThread(goal.id)}>
          <MessageSquarePlus size={13} aria-hidden="true" /> Open in new thread
        </button>}
        {canPause && <button type="button" className="button button-secondary"
          disabled={saving} onClick={() => onPauseChange(goal?.id, !paused)}>
          {paused ? <Play size={13} aria-hidden="true" /> : <Pause size={13} aria-hidden="true" />}
          {paused ? "Resume" : "Pause"} {goal ? "goal" : "autonomy"}
        </button>}
      </div>}
      <ul key={currentPage} className="thread-tasks-list">{tasks.slice(start, start + pageSize).map(task => {
        const linked = task.threadId ? threadLink(task.threadId) : undefined;
        return <TaskRow key={task.id} task={task} tasks={allTasks} owner={ownerName(task)} onOpen={linked} />;
      })}</ul>
      {lastPage > 0 && <nav className="thread-pages" aria-label="Task pages">
        <button type="button" className="button button-quiet" disabled={!currentPage} onClick={() => setPage(currentPage - 1)}>Previous</button>
        <span>{start + 1}–{Math.min(start + pageSize, tasks.length)} of {tasks.length}</span>
        <button type="button" className="button button-quiet" disabled={currentPage === lastPage} onClick={() => setPage(currentPage + 1)}>Next</button>
      </nav>}
    </div>}
  </section>;
}

export function ThreadTasksPopover({ items, error, disabled = false, remote = false, mobile = false,
  truncated, bannerSlot, bannerGoal, onOpenChange, ...actions }: BoardActions & {
  items: readonly ThreadTask[] | null;
  error?: string;
  disabled?: boolean;
  remote?: boolean;
  mobile?: boolean;
  truncated?: boolean;
  bannerSlot?: HTMLElement | null;
  bannerGoal?: ThreadGoal | null;
  onOpenChange?: (open: boolean) => void;
}) {
  const [open, setOpen] = useState(false);
  const [view, setView] = useState<View>("All goals");
  const [limit, setLimit] = useState(pageSize);
  const trigger = useRef<HTMLButtonElement>(null);
  const banner = useRef<HTMLButtonElement>(null);
  const opener = useRef<HTMLButtonElement | null>(null);
  const panel = useRef<HTMLElement>(null);
  const panelId = useId();
  const close = useMobileDialogHistory(open && mobile, () => {
    setOpen(false);
    onOpenChange?.(false);
  });
  const closeRef = useRef(close);
  closeRef.current = close;

  function restoreFocus() {
    (opener.current?.isConnected ? opener.current : trigger.current)?.focus();
  }

  useEffect(() => {
    if (!open) return;
    panel.current?.focus();
    const dismissOutside = (event: PointerEvent) => {
      if (event.target instanceof Node && !panel.current?.contains(event.target) && !trigger.current?.contains(event.target)
        && !banner.current?.contains(event.target)) closeRef.current();
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key === "Escape") { event.preventDefault(); closeRef.current(restoreFocus); }
    };
    document.addEventListener("pointerdown", dismissOutside);
    document.addEventListener("keydown", escape);
    return () => {
      document.removeEventListener("pointerdown", dismissOutside);
      document.removeEventListener("keydown", escape);
    };
  }, [open]);

  function switchView(next: View) {
    setView(next);
    setLimit(pageSize);
  }

  const current = bannerGoal ?? items?.find(task => task.goal?.current)?.goal;
  const dialogTrigger = {
    disabled, "aria-expanded": open, "aria-haspopup": "dialog" as const, "aria-controls": open ? panelId : undefined,
    onClick: (event: React.MouseEvent<HTMLButtonElement>) => {
      if (open) { close(); return; }
      opener.current = event.currentTarget;
      switchView(event.currentTarget === banner.current && current?.status === "completed" ? "Archive" : "All goals");
      setOpen(true);
      onOpenChange?.(true);
    },
  };
  const legacyOnly = open && !items?.some(task => task.goal);
  const groups = open && items ? groupTasks(items, legacyOnly ? "All goals" : view) : [];
  const boardActions = {
    ...actions,
    threadLink: (id: string) => {
      const linked = actions.threadLink(id);
      return linked ? () => close(linked) : undefined;
    },
  };
  return <>
    <button ref={trigger} type="button" className="button button-quiet chat-tasks-button" aria-label="Tasks" title="Tasks" {...dialogTrigger}>
      <ListChecks size={16} /><span>Tasks</span>
    </button>
    {bannerSlot && current && createPortal(<button ref={banner} type="button" className="thread-goal-banner"
      aria-label={`${currentLabel(current)} · ${current.title} · ${goalLabels[current.status]} · ${current.completed} of ${current.total} complete`}
      title={current.title} {...dialogTrigger}>
      <Target size={16} aria-hidden="true" />
      <span className="goal-current-label">{currentLabel(current)}</span>
      <strong>{current.title}</strong>
      {(current.status === "blocked" || current.status === "paused") && <span className="goal-state">{goalLabels[current.status]}</span>}
      <progress value={current.completed} max={current.total || 1} aria-hidden="true" />
      <span>{current.completed}/{current.total}</span>
      <ChevronRight size={15} aria-hidden="true" />
    </button>, bannerSlot)}
    {open && mobile && <div className="thread-tasks-backdrop" aria-hidden="true" />}
    {open && <section ref={panel} id={panelId} tabIndex={-1} className="thread-tasks-popover" role="dialog" aria-label="Goals and tasks"
      onPointerDown={event => event.stopPropagation()}>
      <div className="thread-tasks-heading"><h3>Goals &amp; tasks</h3>
        {remote && <span className="remote-sprite-badge">Remote</span>}
        {actions.saving && <LoaderCircle size={14} className="spin" aria-label="Saving" />}
        <button type="button" className="icon-button" aria-label="Close tasks" onClick={() => close(restoreFocus)}><X size={15} /></button>
      </div>
      {!legacyOnly && <div className="thread-goal-views" role="group" aria-label="Filter goals">
        {views.map(name => <button key={name} type="button"
          aria-pressed={view === name} onClick={() => switchView(name)}>{name}</button>)}
      </div>}
      {error && <p className="form-error" role="alert">{error}</p>}
      {view === "Today" && !legacyOnly && <p className="muted">Unfinished tasks and today’s completions. Counts cover the whole goal.</p>}
      {truncated && <p className="muted">Only some tasks are available here. Open the host for the full list.</p>}
      {!items && !error && <p className="muted" role="status">Loading tasks…</p>}
      {items && !groups.length && <p className="muted">{view === "Archive" ? "No completed goals yet."
        : view === "Today" ? "No tasks for today." : "No tasks yet."}</p>}
      <div className="thread-goal-groups" key={`${view}:${current?.id}`}>
        {groups.slice(0, limit).map(group => <GoalGroup key={group.goal?.id ?? "legacy"}
          group={group} allTasks={items ?? []} actions={boardActions} defaultOpen={!!group.goal?.current || legacyOnly} />)}
        {groups.length > limit && <button className="button button-quiet" type="button"
          onClick={() => setLimit(limit + pageSize)}>Show more goals</button>}
      </div>
    </section>}
  </>;
}
