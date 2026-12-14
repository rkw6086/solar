import { useEffect, useState } from "react";
import { ChevronDown, ChevronRight, Folder, GitCompareArrows, LoaderCircle, RefreshCw } from "lucide-react";
import { api } from "../api";
import { errorText, type RemoteProject, type ToolFileDiff } from "../types";
import { DiffLineCounts } from "./DiffLineCounts";
import { Planet } from "./Planet";
import { RemoteResourceControls, RemoteResourceSource, type useRemoteResources } from "./remoteResources";
import { remoteSpriteKey, type RemoteSprite } from "./remoteSprites";
import { FileDiff } from "./ToolActivityPanel";
import "./projectDiffs.css";

type ProjectFeed = ReturnType<typeof useRemoteResources<"projects">>;
type RemoteProjectReview = {
  isGit: boolean;
  checkouts: { spriteId?: string | null; files: ToolFileDiff[]; truncated: boolean }[];
};

export interface RemoteProjectFocus {
  spriteKey: string;
  projectId?: string;
}

export function RemoteProjectCard({ project, sprite, onReview }: {
  project: RemoteProject; sprite: RemoteSprite; onReview: () => void;
}) {
  return <article className="surface-card project-card remote-project-card">
    <div className="surface-card-title">
      <span className="surface-icon"><Folder size={21} aria-hidden="true" /></span>
      <RemoteResourceSource sprites={[sprite]} />
    </div>
    <h3>{project.name}</h3>
    <p>{project.source === "git" ? "Git repository" : "Host folder"}</p>
    <div className="resource-actions">
      <button type="button" className="button button-secondary button-small" aria-label={`Review changes in ${project.name}`}
        onClick={onReview}><GitCompareArrows size={14} aria-hidden="true" /> Review changes</button>
      {project.diff && <DiffLineCounts added={project.diff.additions} removed={project.diff.deletions} />}
    </div>
  </article>;
}

export function RemoteProjects({ feed, onReview }: {
  feed: ProjectFeed; onReview: (sprite: RemoteSprite, projectId: string) => void;
}) {
  if (!feed.active) return null;
  return <section className="remote-project-section" aria-label="Remote projects">
    <h2>Remote projects</h2>
    {feed.items.length > 0 && <div className="project-grid">
      {feed.items.map(({ key, item, sprites: [sprite] }) => <RemoteProjectCard key={key} project={item} sprite={sprite}
        onReview={() => onReview(sprite, item.id)} />)}
    </div>}
    {!feed.loading && !feed.error && !feed.items.length && <p className="muted">No projects from online Sprites.</p>}
    <RemoteResourceControls kind="projects" feed={feed} />
  </section>;
}

export function RemoteProjectDiff({ project, sprite }: { project: RemoteProject; sprite: RemoteSprite }) {
  if (!sprite.online || sprite.kind === "team" || sprite.spriteId !== project.spriteId) {
    return <p className="project-diffs-note" role="status">Project changes are unavailable for this Sprite.</p>;
  }
  return <RemoteProjectFiles key={JSON.stringify([remoteSpriteKey(sprite), project.id, project.diff?.revision])}
    hostId={sprite.hostId} spriteId={sprite.spriteId} project={project} />;
}

function RemoteProjectFiles({ hostId, spriteId, project }: {
  hostId: string; spriteId: string; project: RemoteProject;
}) {
  const [revision, setRevision] = useState(0);
  const [snapshot, setSnapshot] = useState<{ revision: number; review: RemoteProjectReview } | { revision: number; error: string }>();
  const projectId = project.id;
  useEffect(() => {
    let active = true;
    void api<RemoteProjectReview>("relay_remote_project_diff", { hostId, spriteId, projectId })
      .then(review => { if (active) setSnapshot({ revision, review }); })
      .catch(reason => { if (active) setSnapshot({ revision, error: errorText(reason) }); });
    return () => { active = false; };
  }, [hostId, spriteId, projectId, revision]);
  const current = snapshot?.revision === revision ? snapshot : undefined;
  const review = current && "review" in current ? current.review : undefined;
  const checkouts = review?.checkouts.filter(checkout => checkout.spriteId === spriteId) ?? [];
  const hasChanges = checkouts.some(checkout => checkout.files.length > 0 || checkout.truncated);

  return <div className="remote-project-files">
    <div className="resource-actions">
      <button type="button" className="button button-secondary button-small" disabled={!current}
        onClick={() => setRevision(value => value + 1)}>
        {!current ? <LoaderCircle size={14} className="spin" /> : <RefreshCw size={14} />}
        {!current ? "Reading remote changes…" : "Refresh remote changes"}
      </button>
    </div>
    {!current && <p className="project-diffs-note" role="status">Checking the Sprite’s working files…</p>}
    {current && "error" in current && <p className="form-error" role="alert">{current.error}</p>}
    {review && !hasChanges && <p className="project-diffs-note">{!review.isGit ? "This host folder has no Git working tree."
      : !checkouts.length && project.source === "git" ? "This Sprite has no checkout to review yet." : "No uncommitted changes for this Sprite."}</p>}
    {checkouts.map((checkout, index) => <div key={index}>
      {checkout.files.map((file, fileIndex) => <FileDiff key={JSON.stringify([file.path, fileIndex])} diff={file} initiallyOpen={false} />)}
      {checkout.truncated && <p className="project-diffs-note">This preview is limited. Open the project on its host for the complete diff.</p>}
    </div>)}
  </div>;
}

export function RemoteProjectDiffs({ feed, focus, onClearFocus }: {
  feed: ProjectFeed; focus?: RemoteProjectFocus; onClearFocus: () => void;
}) {
  const [selection, setSelection] = useState<string | null>();
  if (!feed.active && !focus) return null;
  const groups = new Map<string, ProjectFeed["items"]>();
  for (const row of feed.items) {
    const key = remoteSpriteKey(row.sprites[0]);
    if (focus && key !== focus.spriteKey) continue;
    const group = groups.get(key);
    if (group) group.push(row);
    else groups.set(key, [row]);
  }
  return <section className="remote-project-section project-diffs" aria-label="Remote changes by Sprite">
    <div className="project-diffs-intro">
      <h2>Remote changes</h2>
      {focus && <button type="button" className="button button-secondary button-small" onClick={onClearFocus}>Show all Sprites</button>}
    </div>
    {!feed.loading && !feed.error && !groups.size && <p className="project-diffs-empty">
      <GitCompareArrows size={20} aria-hidden="true" /> No shared projects to review.
    </p>}
    {[...groups].map(([spriteKey, rows]) => {
      const { sprites: [sprite] } = rows[0];
      return <section className="project-diff-group" key={spriteKey} aria-label={`${sprite.name}’s remote project changes`}>
        <header><Planet identity={sprite.avatarSeed || sprite.spriteId} name={sprite.name} color={sprite.color} size={25} />
          <RemoteResourceSource sprites={[sprite]} />
        </header>
        {rows.map(({ key, item }) => {
          const open = selection === undefined ? focus?.projectId === item.id : selection === key;
          return <div className="project-diff-project" key={key}>
            <button type="button" className="project-diff-opener" aria-expanded={open}
              onClick={() => setSelection(open ? null : key)}>
              {open ? <ChevronDown size={14} aria-hidden="true" /> : <ChevronRight size={14} aria-hidden="true" />}
              <Folder size={15} aria-hidden="true" /><span className="review-project-title">{item.name}</span>
              {item.diff && <><span className="review-project-files">{item.diff.fileCount.toLocaleString()} {item.diff.fileCount === 1 ? "file" : "files"}
                {item.diff.truncated ? " · partial" : ""}</span><DiffLineCounts added={item.diff.additions} removed={item.diff.deletions} /></>}
            </button>
            {open && <div className="project-diff-project-body"><RemoteProjectDiff project={item} sprite={sprite} /></div>}
          </div>;
        })}
      </section>;
    })}
    <RemoteResourceControls kind="projects" feed={feed} />
  </section>;
}
