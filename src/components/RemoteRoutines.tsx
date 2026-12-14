import { useEffect, useState } from "react";
import { History } from "lucide-react";
import { api } from "../api";
import { errorText, type Conversation, type Routine } from "../types";
import { associatedThreads } from "./conversationSidebar";
import { Modal } from "./Modal";
import { Planet } from "./Planet";
import { RemoteResourceMarkdown, RemoteResourceSource, remoteResourceSource } from "./remoteResources";
import { remoteSpriteKey, type RemoteSprite } from "./remoteSprites";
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

export function RemoteRoutineCard({ routine, sprite, onBrowse }: {
  routine: Routine;
  sprite: RemoteSprite;
  onBrowse: () => void;
}) {
  const title = remoteRoutineTitle(routine);
  return <article className="surface-card routine-card remote-routine-card">
    <Planet identity={sprite.avatarSeed || sprite.spriteId} color={sprite.color} size={52} />
    <details className="routine-details">
      <summary>
        <strong>{title}</strong>
        <RemoteResourceSource sprites={[sprite]} />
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
  sprite?: RemoteSprite;
  routineId: string;
  title: string;
  onOpen: (sprite: RemoteSprite, threadId: string) => void;
  onClose: () => void;
}

export function RemoteRoutineHistory({ sprite, routineId, title, onOpen, onClose }: HistoryProps) {
  if (!sprite?.online) return <Modal title="Remote run history" onClose={onClose}>
    <p className="muted" role="status">This Sprite is unavailable on the Relay.</p>
  </Modal>;
  return <RemoteRoutineThreads key={JSON.stringify([remoteSpriteKey(sprite), routineId])} sprite={sprite} routineId={routineId}
    title={`${title} run history`} onOpen={onOpen} onClose={onClose} />;
}

function RemoteRoutineThreads({ sprite, routineId, title, onOpen, onClose }: HistoryProps & { sprite: RemoteSprite }) {
  const { hostId, spriteId } = sprite;
  const [request, setRequest] = useState<{ before?: string }>({});
  const [threads, setThreads] = useState<Conversation[]>([]);
  const [cursor, setCursor] = useState<string>();
  const [loading, setLoading] = useState(true);
  const [failure, setFailure] = useState<string>();

  useEffect(() => {
    let active = true;
    const { before } = request;
    setLoading(true);
    setFailure(undefined);
    void api<{ conversations: Conversation[]; nextCursor?: string }>("relay_remote_threads", {
      hostId, spriteId, routineId, before, limit: 50,
    }).then(result => {
      if (!active) return;
      const owned = result.conversations.filter(thread => thread.spriteIds.includes(spriteId));
      setThreads(previous => {
        const joined = before ? [...previous, ...owned] : owned;
        return associatedThreads([...new Map(joined.map(thread => [thread.id, thread])).values()], { routineId });
      });
      setCursor(result.nextCursor === before ? undefined : result.nextCursor);
    }).catch(reason => {
      if (active) setFailure(errorText(reason));
    }).finally(() => {
      if (active) setLoading(false);
    });
    return () => { active = false; };
  }, [hostId, request, routineId, spriteId]);

  return <ThreadPicker title={title} subtitle={`Remote · ${sprite.name} · ${remoteResourceSource(sprite)}`} routineHistory
    threads={threads} loading={loading} loadError={failure} onClose={onClose}
    onMore={cursor ? () => setRequest({ before: cursor }) : undefined}
    onRetry={() => setRequest({ before: request.before })}
    onOpen={thread => onOpen(sprite, thread.id)} />;
}
