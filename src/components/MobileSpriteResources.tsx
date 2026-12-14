import { useState } from "react";
import type { Routine } from "../types";
import { Modal } from "./Modal";
import { useMobileDialogHistory } from "./mobileNavigation";
import { remoteRoutineTitle, RemoteRoutineCard, RemoteRoutineHistory } from "./RemoteRoutines";
import { RemoteSecretCard } from "./RemoteSecretCard";
import { remoteResourceSource, RemoteResourceControls, RemoteResourceMarkdown, RemoteResourceSource, useRemoteResources } from "./remoteResources";
import type { RemoteSprite } from "./remoteSprites";

const sections = { routines: "Routines", memories: "Memories", skills: "Skills", secrets: "Secrets" } as const;
type Section = keyof typeof sections;

export function MobileSpriteResources({ sprite, hostSprites, onClose, onOpenThread }: {
  sprite: RemoteSprite;
  hostSprites: RemoteSprite[];
  onClose: () => void;
  onOpenThread: (threadId: string) => void;
}) {
  const [section, setSection] = useState<Section>("routines");
  const [routine, setRoutine] = useState<Routine>();
  const closeHistory = useMobileDialogHistory(!!routine, () => setRoutine(undefined));

  return <>
    <div inert={!!routine}>
      <Modal title={`${sprite.name}’s details`} subtitle={remoteResourceSource(sprite)} onClose={onClose}>
        <div className="mobile-sprite-resources">
          <div className="mobile-resource-sections" role="group" aria-label="Shared Sprite details">
            {(Object.keys(sections) as Section[]).map(kind => <button key={kind} type="button"
              className="button button-quiet" aria-pressed={kind === section} onClick={() => setSection(kind)}>{sections[kind]}</button>)}
          </div>
          {sprite.online ? <MobileResourceFeed key={section} kind={section} sprite={sprite} hostSprites={hostSprites} onBrowse={setRoutine} />
            : <p className="muted" role="status">Shared details are unavailable while this Sprite is offline.</p>}
        </div>
      </Modal>
    </div>
    {routine && <RemoteRoutineHistory sprite={sprite} routineId={routine.id} title={remoteRoutineTitle(routine)}
      onClose={() => closeHistory()} onOpen={(_, id) => closeHistory(() => onOpenThread(id))} />}
  </>;
}

function MobileResourceFeed({ kind, sprite, hostSprites, onBrowse }: {
  kind: Section;
  sprite: RemoteSprite;
  hostSprites: RemoteSprite[];
  onBrowse: (routine: Routine) => void;
}) {
  const feed = useRemoteResources(kind, hostSprites, sprite);
  const [expanded, setExpanded] = useState<string>();
  const label = kind === "secrets" ? "secret references" : kind;

  return <section aria-label={`Remote ${label}`} className="mobile-resource-feed">
    {!feed.loading && !feed.error && !feed.items.length && <p className="muted">No shared {label} for this Sprite.</p>}
    {feed.items.map(({ key, item, sprites }) => {
      if ("trigger" in item) return <RemoteRoutineCard key={key} routine={item} sprite={sprite} onBrowse={() => onBrowse(item)} />;
      if ("kind" in item) return <RemoteSecretCard key={key} secret={item} sprite={sprite} />;
      const skill = "instructions" in item ? item : undefined;
      return <article className="mobile-resource-card" key={key}>
        <RemoteResourceSource sprites={sprites} />
        <details open={expanded === key} onToggle={event => {
          const open = event.currentTarget.open;
          setExpanded(current => open ? key : current === key ? undefined : current);
        }}>
          <summary>{skill?.title || ("content" in item && item.content.trim().split("\n", 1)[0].slice(0, 120)) || "Memory"}</summary>
          {expanded === key && <div className="routine-markdown">
            {skill?.description && <p>{skill.description}</p>}
            <RemoteResourceMarkdown text={"instructions" in item ? item.instructions : item.content} />
          </div>}
        </details>
      </article>;
    })}
    <RemoteResourceControls kind={kind} feed={feed} />
  </section>;
}
