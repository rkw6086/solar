import { useCallback, useMemo, useRef, useState } from "react";
import { Check, LoaderCircle, Play } from "lucide-react";
import { api } from "../api";
import { errorText } from "../types";
import type { Task } from "../types";

type RecoveryState = { status: "available" | "pending" | "resumed"; error?: string };

export function useRunRecovery(tasks: Task[], conversationId: string) {
  const inFlight = useRef(new Set<string>());
  const checked = useRef(new Set<string>());
  const [archived, setArchived] = useState(() => new Set<string>());
  const [updates, setUpdates] = useState(() => new Map<string, RecoveryState>());
  const recent = useMemo(() => new Set(tasks.map(task => task.id)), [tasks]);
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
    for (const id of archived) if (!recent.has(id)) rows.set(id, updates.get(id) ?? { status: "available" });
    for (const task of tasks) {
      if (task.conversationId !== conversationId) continue;
      if (task.canResume && (task.status === "cancelled" || task.status === "interrupted")) {
        rows.set(task.id, updates.get(task.id) ?? { status: "available" });
      }
    }
    // A native receipt can arrive before or after the next bootstrap update.
    for (const [id, recent] of updates) if (recent.status !== "available") rows.set(id, recent);
    for (const task of tasks) {
      if (task.conversationId === conversationId && task.resumedFromTaskId)
        rows.set(task.resumedFromTaskId, { status: "resumed" });
    }
    return rows;
  }, [tasks, conversationId, updates, archived, recent]);

  const resume = useCallback(async (id: string) => {
    if (inFlight.current.has(id)) return;
    inFlight.current.add(id);
    setUpdates(old => new Map(old).set(id, { status: "pending" }));
    try {
      await api<Task>("resume_task", { taskId: id });
      setUpdates(old => new Map(old).set(id, { status: "resumed" }));
    } catch (failure) {
      inFlight.current.delete(id);
      setUpdates(old => new Map(old).set(id, { status: "available", error: errorText(failure) }));
    }
  }, []);
  return { records, resume, recent, lookup };
}

export function RunRecoveryAction({ taskId, state, onResume }: {
  taskId: string; state: RecoveryState; onResume: (id: string) => void;
}) {
  return <div className="run-recovery-action">
    {state.status === "resumed" ? <span className="run-recovery-status" role="status"><Check size={14} /> Resumed in a new run</span>
      : <button type="button" className="button button-secondary"
          aria-label="Resume this run" disabled={state.status === "pending"} onClick={() => onResume(taskId)}>
          {state.status === "pending" ? <><LoaderCircle size={14} className="spin" /> Resuming…</> : <><Play size={14} /> Resume</>}
        </button>}
    {state.error && <span className="run-recovery-error" role="alert">{state.error}</span>}
  </div>;
}

export type { RecoveryState };
