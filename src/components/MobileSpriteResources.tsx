import { useState } from "react";
import type { RemoteProject, Routine } from "../types";
import { Modal } from "./Modal";
import { BrowserVpnPanel, useBrowserVpn } from "./AndroidVpn";
import { useMobileDialogHistory } from "./mobileNavigation";
import { RemoteProjectCard, RemoteProjectDiff } from "./RemoteProjects";
import { remoteRoutineTitle, RemoteRoutineCard, RemoteRoutineHistory } from "./RemoteRoutines";
import { RemoteSecrets } from "./RemoteSecrets";
import { remoteResourceSource, RemoteResourceControls, RemoteResourceMarkdown, RemoteResourceSource, useRemoteResources } from "./remoteResources";
import type { RemoteSprite } from "./remoteSprites";

const sections = { routines: "Routines", memories: "Memories", skills: "Skills", secrets: "Secrets", projects: "Projects" } as const;
type Section = keyof typeof sections | "vpn";
type ResourceDetail = { routine: Routine } | { project: RemoteProject };

export function MobileSpriteResources({ sprite, hostSprites, tunnelEnabled, onClose, onOpenThread }: {
  sprite: RemoteSprite;
  hostSprites: RemoteSprite[];
  tunnelEnabled?: boolean;
  onClose: () => void;
  onOpenThread: (threadId: string) => void;
}) {
  const [section, setSection] = useState<Section>("routines");
  const vpn = useBrowserVpn(sprite);
  const [detail, setDetail] = useState<ResourceDetail>();
  const closeDetail = useMobileDialogHistory(!!detail, () => setDetail(undefined));

  return <>
    <div inert={!!detail}>
      <Modal title={`${sprite.name}’s details`} subtitle={remoteResourceSource(sprite)} onClose={onClose}>
        <div className="mobile-sprite-resources">
          <div className="mobile-resource-sections" role="group" aria-label="Shared Sprite details">
            {(Object.keys(sections) as (keyof typeof sections)[]).map(kind => <button key={kind} type="button"
              className="button button-quiet" aria-pressed={kind === section} onClick={() => setSection(kind)}>{sections[kind]}</button>)}
            {vpn && <button type="button" className="button button-quiet" aria-pressed={section === "vpn"} onClick={() => setSection("vpn")}>
              {vpn.here && <span className="mobile-light on" />}Browser VPN</button>}
          </div>
          {section === "vpn" ? <BrowserVpnPanel sprite={sprite} enabled={tunnelEnabled} />
            : !sprite.online ? <p className="muted" role="status">Shared details are unavailable while this Sprite is offline.</p>
            : section === "projects" ? <MobileProjectFeed sprite={sprite} hostSprites={hostSprites} onReview={project => setDetail({ project })} />
            : section === "secrets" ? <RemoteSecrets sprites={hostSprites} target={sprite} mobile />
            : <MobileResourceFeed key={section} kind={section} sprite={sprite} hostSprites={hostSprites} onBrowse={routine => setDetail({ routine })} />}
        </div>
      </Modal>
    </div>
    {detail && "routine" in detail && <RemoteRoutineHistory sprite={sprite} routineId={detail.routine.id} title={remoteRoutineTitle(detail.routine)}
      onClose={() => closeDetail()} onOpen={(_, id) => closeDetail(() => onOpenThread(id))} />}
    {detail && "project" in detail && <Modal title={sprite.online ? detail.project.name : "Project changes"}
      subtitle={`Remote · ${sprite.name} · ${remoteResourceSource(sprite)}`} onClose={() => closeDetail()} wide>
      <div className="mobile-project-review">
        {sprite.online ? <RemoteProjectDiff project={detail.project} sprite={sprite} />
          : <p className="muted" role="status">Project changes are unavailable while this Sprite is offline.</p>}
      </div>
    </Modal>}
  </>;
}

function MobileProjectFeed({ sprite, hostSprites, onReview }: {
  sprite: RemoteSprite;
  hostSprites: RemoteSprite[];
  onReview: (project: RemoteProject) => void;
}) {
  const feed = useRemoteResources("projects", hostSprites, sprite);
  return <section aria-label="Remote projects" className="mobile-resource-feed">
    {!feed.loading && !feed.error && !feed.items.length && <p className="muted">No shared projects for this Sprite.</p>}
    {feed.items.map(({ key, item }) => <RemoteProjectCard key={key} project={item} sprite={sprite} onReview={() => onReview(item)} />)}
    <RemoteResourceControls kind="projects" feed={feed} />
  </section>;
}

function MobileResourceFeed({ kind, sprite, hostSprites, onBrowse }: {
  kind: Exclude<keyof typeof sections, "projects" | "secrets">;
  sprite: RemoteSprite;
  hostSprites: RemoteSprite[];
  onBrowse: (routine: Routine) => void;
}) {
  const feed = useRemoteResources(kind, hostSprites, sprite);
  const [expanded, setExpanded] = useState<string>();
  return <section aria-label={`Remote ${kind}`} className="mobile-resource-feed">
    {!feed.loading && !feed.error && !feed.items.length && <p className="muted">No shared {kind} for this Sprite.</p>}
    {feed.items.map(({ key, item, sprites }) => {
      if ("trigger" in item) return <RemoteRoutineCard key={key} routine={item} sprite={sprite} onBrowse={() => onBrowse(item)} />;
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
