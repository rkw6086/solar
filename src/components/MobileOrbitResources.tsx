import { useState } from "react";
import type { RemoteProject, Routine } from "../types";
import { Modal } from "./Modal";
import { BrowserVpnPanel, useBrowserVpn } from "./AndroidVpn";
import { useMobileDialogHistory } from "./mobileNavigation";
import { RemoteProjectCard, RemoteProjectDiff } from "./RemoteProjects";
import { remoteRoutineTitle, RemoteRoutineCard, RemoteRoutineHistory } from "./RemoteRoutines";
import { RemoteSecrets } from "./RemoteSecrets";
import { remoteResourceSource, RemoteResourceControls, RemoteResourceMarkdown, RemoteResourceSource, useRemoteResources } from "./remoteResources";
import type { RemoteOrbit } from "./remoteOrbits";
import { OrbitStandInSettings } from "./OrbitStandInSettings";

const sections = { routines: "Routines", memories: "Memories", skills: "Skills", secrets: "Secrets", projects: "Projects" } as const;
type Section = keyof typeof sections | "vpn";
type ResourceDetail = { routine: Routine } | { project: RemoteProject };

export function MobileOrbitResources({ orbit, hostOrbits, tunnelEnabled, onClose, onOpenThread }: {
  orbit: RemoteOrbit;
  hostOrbits: RemoteOrbit[];
  tunnelEnabled?: boolean;
  onClose: () => void;
  onOpenThread: (threadId: string) => void;
}) {
  const [section, setSection] = useState<Section>("routines");
  const vpn = useBrowserVpn(orbit);
  const [detail, setDetail] = useState<ResourceDetail>();
  const closeDetail = useMobileDialogHistory(!!detail, () => setDetail(undefined));

  return <>
    <div inert={!!detail}>
      <Modal title={`${orbit.name}’s details`} subtitle={remoteResourceSource(orbit)} onClose={onClose}>
        <div className="mobile-orbit-resources">
          <div className="mobile-resource-sections" role="group" aria-label="Shared Orbit details">
            {(Object.keys(sections) as (keyof typeof sections)[]).map(kind => <button key={kind} type="button"
              className="button button-quiet" aria-pressed={kind === section} onClick={() => setSection(kind)}>{sections[kind]}</button>)}
            {vpn && <button type="button" className="button button-quiet" aria-pressed={section === "vpn"} onClick={() => setSection("vpn")}>
              {vpn.here && <span className="mobile-light on" />}Browser VPN</button>}
          </div>
          {section === "vpn" ? <BrowserVpnPanel orbit={orbit} enabled={tunnelEnabled} />
            : !orbit.online ? <p className="muted" role="status">Shared details are unavailable while this Orbit is offline.</p>
            : section === "projects" ? <MobileProjectFeed orbit={orbit} hostOrbits={hostOrbits} onReview={project => setDetail({ project })} />
            : section === "secrets" ? <RemoteSecrets orbits={hostOrbits} target={orbit} mobile />
            : <MobileResourceFeed key={section} kind={section} orbit={orbit} hostOrbits={hostOrbits} onBrowse={routine => setDetail({ routine })} />}
          {orbit.online && orbit.kind !== "team" && <OrbitStandInSettings orbitId={orbit.orbitId} hostId={orbit.hostId} name={orbit.name} />}
        </div>
      </Modal>
    </div>
    {detail && "routine" in detail && <RemoteRoutineHistory orbit={orbit} routineId={detail.routine.id} title={remoteRoutineTitle(detail.routine)}
      onClose={() => closeDetail()} onOpen={(_, id) => closeDetail(() => onOpenThread(id))} />}
    {detail && "project" in detail && <Modal title={orbit.online ? detail.project.name : "Project changes"}
      subtitle={`Remote · ${orbit.name} · ${remoteResourceSource(orbit)}`} onClose={() => closeDetail()} wide>
      <div className="mobile-project-review">
        {orbit.online ? <RemoteProjectDiff project={detail.project} orbit={orbit} />
          : <p className="muted" role="status">Project changes are unavailable while this Orbit is offline.</p>}
      </div>
    </Modal>}
  </>;
}

function MobileProjectFeed({ orbit, hostOrbits, onReview }: {
  orbit: RemoteOrbit;
  hostOrbits: RemoteOrbit[];
  onReview: (project: RemoteProject) => void;
}) {
  const feed = useRemoteResources("projects", hostOrbits, orbit);
  return <section aria-label="Remote projects" className="mobile-resource-feed">
    {!feed.loading && !feed.error && !feed.items.length && <p className="muted">No shared projects for this Orbit.</p>}
    {feed.items.map(({ key, item }) => <RemoteProjectCard key={key} project={item} orbit={orbit} onReview={() => onReview(item)} />)}
    <RemoteResourceControls kind="projects" feed={feed} />
  </section>;
}

function MobileResourceFeed({ kind, orbit, hostOrbits, onBrowse }: {
  kind: Exclude<keyof typeof sections, "projects" | "secrets">;
  orbit: RemoteOrbit;
  hostOrbits: RemoteOrbit[];
  onBrowse: (routine: Routine) => void;
}) {
  const feed = useRemoteResources(kind, hostOrbits, orbit);
  const [expanded, setExpanded] = useState<string>();
  return <section aria-label={`Remote ${kind}`} className="mobile-resource-feed">
    {!feed.loading && !feed.error && !feed.items.length && <p className="muted">No shared {kind} for this Orbit.</p>}
    {feed.items.map(({ key, item, orbits }) => {
      if ("trigger" in item) return <RemoteRoutineCard key={key} routine={item} orbit={orbit} onBrowse={() => onBrowse(item)} />;
      const skill = "instructions" in item ? item : undefined;
      return <article className="mobile-resource-card" key={key}>
        <RemoteResourceSource orbits={orbits} />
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
