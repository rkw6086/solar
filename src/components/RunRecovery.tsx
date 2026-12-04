import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Play } from "lucide-react";
import { api } from "../api";
import { errorText } from "../types";
import type { Task } from "../types";

type RecoveryState = { error?: string };
const available: RecoveryState = {};

function stopped(task: Task) {
  return task.status === "cancelled" || task.status === "interrupted";
}

export function knownRecoveryIds(tasks: Task[], conversationId: string, noticeTaskIds: ReadonlySet<string>) {
  const ids = new Set(noticeTaskIds);
  for (const task of tasks) if (task.conversationId === conversationId && stopped(task)) ids.add(task.id);
  return ids;
}

function dismiss(previous: Map<string, RecoveryState | null>, ids: Iterable<string>) {
  let next = previous;
  for (const id of ids) {
    if (next.get(id) === null) continue;
    if (next === previous) next = new Map(previous);
    next.set(id, null);
  }
  return next;
}

export function useRunRecovery({ tasks, conversationId, noticeTaskIds, latestUserMessageId, dismissedRecoveryIds, paused, onError }: {
  tasks: Task[];
  conversationId: string;
  noticeTaskIds: ReadonlySet<string>;
  latestUserMessageId?: string;
  dismissedRecoveryIds: ReadonlySet<string>;
  paused: boolean;
  onError: (message: string) => void;
}) {
  const pending = useRef(false);
  const mounted = useRef(true);
  const checked = useRef(new Map<string, string | undefined>());
  const [archived, setArchived] = useState(() => new Map<string, { task: Task; checkedAfter?: string }>());
  const [updates, setUpdates] = useState(() => new Map<string, RecoveryState | null>());
  const [resuming, setResuming] = useState(false);
  const [acceptedThrough, setAcceptedThrough] = useState(-Infinity);
  const recent = useMemo(() => new Set(tasks.map(task => task.id)), [tasks]);
  const { resumed, newestContinuation } = useMemo(() => {
    const resumed = new Set<string>();
    let newestContinuation = -Infinity;
    for (const task of tasks) {
      if (task.conversationId !== conversationId || !task.resumedFromTaskId) continue;
      resumed.add(task.resumedFromTaskId);
      const time = Date.parse(task.createdAt);
      if (Number.isFinite(time)) newestContinuation = Math.max(newestContinuation, time);
    }
    return { resumed, newestContinuation };
  }, [tasks, conversationId]);
  useEffect(() => {
    setAcceptedThrough(previous => Math.max(previous, newestContinuation));
    if (resumed.size) setUpdates(previous => dismiss(previous, resumed));
  }, [newestContinuation, resumed]);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  const lookup = useCallback(async (id: string) => {
    if (checked.current.has(id) && checked.current.get(id) === latestUserMessageId) return;
    checked.current.set(id, latestUserMessageId);
    try {
      const task = await api<Task | null>("get_resumable_task", { taskId: id });
      if (checked.current.get(id) !== latestUserMessageId) return;
      if (task?.id === id && task.conversationId === conversationId && task.canResume && stopped(task))
        setArchived(previous => new Map(previous).set(id, { task, checkedAfter: latestUserMessageId }));
    } catch {
      // A failed read does not establish that an archived run is eligible.
    }
  }, [conversationId, latestUserMessageId]);
  const records = useMemo(() => {
    const rows = new Map<string, RecoveryState>();
    if (paused || resuming) return rows;
    const cutoff = Math.max(acceptedThrough, newestContinuation);
    function offer(task: Task) {
      const update = updates.get(task.id);
      if (update === null || dismissedRecoveryIds.has(task.id) || resumed.has(task.id)
        || Date.parse(task.createdAt) < cutoff) return;
      rows.set(task.id, update ?? available);
    }
    for (const { task, checkedAfter } of archived.values()) {
      if (!recent.has(task.id) && checkedAfter === latestUserMessageId) offer(task);
    }
    for (const task of tasks) {
      if (task.conversationId === conversationId && task.canResume && stopped(task)) offer(task);
    }
    return rows;
  }, [acceptedThrough, archived, conversationId, dismissedRecoveryIds, latestUserMessageId,
    newestContinuation, paused, recent, resumed, resuming, tasks, updates]);

  const resume = useCallback(async (id: string) => {
    if (pending.current) return;
    pending.current = true;
    setResuming(true);
    const previousRecoveries = knownRecoveryIds(tasks, conversationId, noticeTaskIds);
    previousRecoveries.add(id);
    try {
      const continuation = await api<Task>("resume_task", { taskId: id });
      previousRecoveries.delete(continuation.id);
      setUpdates(previous => dismiss(previous, previousRecoveries));
      const time = Date.parse(continuation.createdAt);
      if (Number.isFinite(time)) setAcceptedThrough(previous => Math.max(previous, time));
    } catch (failure) {
      try {
        const eligible = await api<Task | null>("get_resumable_task", { taskId: id });
        if (!eligible?.canResume) {
          setUpdates(previous => dismiss(previous, [id]));
          if (mounted.current) onError(errorText(failure));
          return;
        }
      } catch {
        // Keep the retry when a current eligibility check is unavailable.
      }
      setUpdates(previous => previous.get(id) === null
        ? previous : new Map(previous).set(id, { error: errorText(failure) }));
    } finally {
      pending.current = false;
      setResuming(false);
    }
  }, [conversationId, noticeTaskIds, onError, tasks]);
  return { records, resume, recent, lookup };
}

export function RunRecoveryAction({ taskId, state, onResume }: {
  taskId: string; state: RecoveryState; onResume: (id: string) => void;
}) {
  return <div className="run-recovery-action">
    <button type="button" className="button button-secondary" aria-label="Resume this run" onClick={() => onResume(taskId)}>
      <Play size={14} /> Resume
    </button>
    {state.error && <span className="run-recovery-error" role="alert">{state.error}</span>}
  </div>;
}

export type { RecoveryState };
