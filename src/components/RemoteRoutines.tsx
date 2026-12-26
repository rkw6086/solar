import { useEffect, useState } from "react";
import { History } from "lucide-react";
import type { Routine } from "../types";
import { Modal } from "./Modal";
import { Planet } from "./Planet";
import { RemoteResourceMarkdown, RemoteResourceSource, remoteResourceSource } from "./remoteResources";
import { remoteOrbitKey, type RemoteOrbit } from "./remoteOrbits";
import { useRemoteThreads } from "./remoteThreads";
import { ThreadPicker } from "./ThreadBrowser";

export function remoteRoutineTitle(routine: Routine) {
  return routine.title || routine.prompt.split("\n", 1)[0] || "Routine";
}

function remoteRoutineSchedule(routine: Routine) {
  switch (routine.trigger) {
    case "cron": return "Scheduled";
    case "folder": return "When project files change";
    case "completion": return "After task completion";
    default: return `Every ${routine.intervalMinutes} ${routine.intervalMinutes === 1 ? "minute" : "minutes"}`;
  }
}

export function RemoteRoutineCard({ routine, orbit, onBrowse }: {
  routine: Routine;
  orbit: RemoteOrbit;
  onBrowse: () => void;
}) {
  const title = remoteRoutineTitle(routine);
  return <article className="surface-card routine-card remote-routine-card">
    <Planet identity={orbit.avatarSeed || orbit.orbitId} color={orbit.color} size={52} />
    <details className="routine-details">
      <summary>
        <strong>{title}</strong>
        <RemoteResourceSource orbits={[orbit]} />
        <span className="subtle-label">{remoteRoutineSchedule(routine)} · {routine.enabled ? "Enabled" : "Paused"}</span>
      </summary>
      <div className="routine-markdown"><RemoteResourceMarkdown text={routine.prompt} /></div>
      {routine.trigger === "cron" && routine.cron && <p className="subtle-label">
        Cron schedule <code>{routine.cron}</code> · Host local time
      </p>}
      {routine.lastRunAt && <p className="subtle-label">
        Last run <time dateTime={routine.lastRunAt}>{new Date(routine.lastRunAt).toLocaleString()}</time>
      </p>}
    </details>
    <button type="button" className="button button-quiet remote-routine-history" aria-label={`Run history for ${title}`} onClick={onBrowse}>
      <History size={15} aria-hidden="true" /> Run history
    </button>
  </article>;
}

interface HistoryProps {
  orbit?: RemoteOrbit;
  routineId: string;
  title: string;
  onOpen: (orbit: RemoteOrbit, threadId: string) => void;
  onClose: () => void;
}

export function RemoteRoutineHistory({ orbit, routineId, title, onOpen, onClose }: HistoryProps) {
  if (!orbit?.online) return <Modal title="Remote run history" onClose={onClose}>
    <p className="muted" role="status">This Orbit is unavailable on the Relay.</p>
  </Modal>;
  return <RemoteRoutineThreads key={JSON.stringify([remoteOrbitKey(orbit), routineId])} orbit={orbit} routineId={routineId}
    title={`${title} run history`} onOpen={onOpen} onClose={onClose} />;
}

function RemoteRoutineThreads({ orbit, routineId, title, onOpen, onClose }: HistoryProps & { orbit: RemoteOrbit }) {
  const [request, setRequest] = useState<{ before?: string }>({});
  const { threads, workingThreadIds, cursor, loading, failure, load } = useRemoteThreads(orbit, true, routineId);

  useEffect(() => {
    void load(request.before);
  }, [load, request]);

  return <ThreadPicker remote={orbit} title={title} subtitle={`Remote · ${orbit.name} · ${remoteResourceSource(orbit)}`} routineHistory
    threads={threads} workingThreadIds={workingThreadIds} loading={loading} loadError={failure} onClose={onClose}
    onMore={cursor ? () => setRequest({ before: cursor }) : undefined}
    onRetry={() => setRequest({ before: request.before })}
    onOpen={thread => onOpen(orbit, thread.id)} />;
}
