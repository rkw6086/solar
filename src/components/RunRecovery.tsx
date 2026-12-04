import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Play } from "lucide-react";
import { api } from "../api";
import { errorText } from "../types";
import type { Task } from "../types";

type RecoveryState = { error?: string };
const available: RecoveryState = {};

export function useRunRecovery(tasks: Task[], conversationId: string) {
  const submitted = useRef(new Set<string>());
  const checked = useRef(new Set<string>());
  const [archived, setArchived] = useState(() => new Set<string>());
  // Hide a submitted action immediately. A failed submission can restore it.
  const [updates, setUpdates] = useState(() => new Map<string, RecoveryState | null>());
  const recent = useMemo(() => new Set(tasks.map(task => task.id)), [tasks]);
  const resumed = useMemo(() => new Set(tasks.flatMap(task =>
    task.conversationId === conversationId && task.resumedFromTaskId ? [task.resumedFromTaskId] : [])),
  [tasks, conversationId]);
  useEffect(() => {
    if (!resumed.size) return;
    // A continuation from another window also consumes the original action.
    // Keep it hidden if the continuation later drops out of the recent list.
    setUpdates(previous => {
      let next = previous;
      for (const id of resumed) {
        if (next.get(id) === null) continue;
        if (next === previous) next = new Map(previous);
        next.set(id, null);
      }
      return next;
    });
  }, [resumed]);
  const lookup = useCallback(async (id: string) => {
    if (checked.current.has(id)) return;
    checked.current.add(id);
    try {
      const task = await api<Task | null>("get_resumable_task", { taskId: id });
      if (task?.id === id && task.conversationId === conversationId && task.canResume &&
        (task.status === "cancelled" || task.status === "interrupted"))
        setArchived(previous => new Set(previous).add(id));
    } catch {
      // Reopening the thread retries the read. Never offer to run work on an
      // unknown eligibility result or repeatedly query as a Sprite streams.
    }
  }, [conversationId]);
  const records = useMemo(() => {
    const rows = new Map<string, RecoveryState>();
    function offer(id: string) {
      const update = updates.get(id);
      if (update !== null && !resumed.has(id)) rows.set(id, update ?? available);
    }
    for (const id of archived) if (!recent.has(id)) offer(id);
    for (const task of tasks) {
      if (task.conversationId !== conversationId) continue;
      if (task.canResume && (task.status === "cancelled" || task.status === "interrupted")) {
        offer(task.id);
      }
    }
    return rows;
  }, [tasks, conversationId, updates, archived, recent, resumed]);

  const resume = useCallback(async (id: string) => {
    if (submitted.current.has(id)) return;
    submitted.current.add(id);
    setUpdates(old => new Map(old).set(id, null));
    try {
      await api<Task>("resume_task", { taskId: id });
    } catch (failure) {
      submitted.current.delete(id);
      setUpdates(old => new Map(old).set(id, { error: errorText(failure) }));
    }
  }, []);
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
