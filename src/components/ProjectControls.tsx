import { useEffect, useState } from "react";
import { GitCompareArrows, LoaderCircle, RefreshCw, Users } from "lucide-react";
import { api, native } from "../api";
import { errorText } from "../types";
import type { Bootstrap, Project, ToolFileDiff } from "../types";
import { Modal } from "./Modal";
import { FileDiff } from "./ToolActivityPanel";

interface ProjectDiff {
  isGit: boolean;
  checkouts: { spriteId?: string | null; files: ToolFileDiff[]; truncated: boolean }[];
}

export function ProjectControls({ project, data, refresh }: {
  project: Project; data: Bootstrap; refresh: () => Promise<void>;
}) {
  const [panel, setPanel] = useState<"access" | "changes" | null>(null);
  return <div className="resource-actions">
    <button type="button" className="button button-secondary button-small" aria-label={`Sprite access for ${project.name}`} onClick={() => setPanel("access")}><Users size={14} /> Sprite access</button>
    <button type="button" className="button button-secondary button-small" aria-label={`Review changes in ${project.name}`} onClick={() => setPanel("changes")}><GitCompareArrows size={14} /> Review changes</button>
    {panel === "access" && <ProjectAccess project={project} data={data} refresh={refresh} onClose={() => setPanel(null)} />}
    {panel === "changes" && <ProjectChanges project={project} data={data} onClose={() => setPanel(null)} />}
  </div>;
}

function ProjectAccess({ project, data, refresh, onClose }: {
  project: Project; data: Bootstrap; refresh: () => Promise<void>; onClose: () => void;
}) {
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  async function update(spriteId: string, allowed: boolean) {
    if (busy) return;
    setBusy(spriteId); setError("");
    try { await api("set_project_sprite_access", { projectId: project.id, spriteId, allowed }); await refresh(); }
    catch (reason) { setError(errorText(reason)); }
    finally { setBusy(""); }
  }
  return <Modal title={`Sprite access · ${project.name}`} onClose={onClose} dismissible={!busy}
    subtitle="Automatic access lets a Sprite add this project when asked to work on it. Choose Block to prevent it from using the project.">
    <div className="form-body">
      {!data.orbits.length && <p className="resource-status">Create a Sprite to manage its project access.</p>}
      {data.orbits.length > 0 && <p className="resource-status">Blocking a project also stops active runs involving that Sprite.</p>}
      {data.orbits.map(sprite => {
        const blocked = data.projectDenials?.some(deny => deny.projectId === project.id && deny.spriteId === sprite.id);
        const access = blocked ? "block" : sprite.projectIds.includes(project.id) ? "allow" : "auto";
        return <label className="resource-access-row" key={sprite.id}>
          <strong>{sprite.name}</strong>
          {busy === sprite.id && <LoaderCircle className="spin" size={14} aria-label="Saving access" />}
          <select aria-label={`Project access for ${sprite.name}`} value={access} disabled={!!busy}
            onChange={event => void update(sprite.id, event.target.value === "allow")}>
            {access === "auto" && <option value="auto" disabled>Automatic</option>}
            <option value="allow">Allowed</option><option value="block">Blocked</option>
          </select>
        </label>;
      })}
      <details className="vault-guide"><summary>How project blocks work</summary>
        <p>Solar checks blocks in its file tools. When a Sprite has a blocked project, shell commands need operating-system protection. Solar uses macOS sandboxing or Bubblewrap on Linux and declines a restricted command if it cannot enforce the block.</p>
      </details>
      {error && <p className="form-error" role="alert">{error}</p>}
    </div>
  </Modal>;
}

function ProjectChanges({ project, data, onClose }: { project: Project; data: Bootstrap; onClose: () => void }) {
  const [revision, setRevision] = useState(0);
  const [review, setReview] = useState<ProjectDiff>();
  const [loading, setLoading] = useState(native);
  const [error, setError] = useState("");
  useEffect(() => {
    if (!native) return;
    let active = true;
    setLoading(true); setError("");
    void api<ProjectDiff>("get_project_diff", { projectId: project.id })
      .then(result => { if (active) setReview(result); })
      .catch(reason => { if (active) { setError(errorText(reason)); setReview(undefined); } })
      .finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [project.id, revision]);
  return <Modal wide title={`Project changes · ${project.name}`} subtitle="Review the current working files and staged Git changes before committing." onClose={onClose}>
    <div className="form-body">
      {!native ? <p className="resource-status">Open the Solar desktop app to inspect Git changes on this computer.</p> : <>
        <div className="resource-actions"><button type="button" className="button button-secondary button-small" disabled={loading}
          onClick={() => setRevision(value => value + 1)}>{loading ? <LoaderCircle size={14} className="spin" /> : <RefreshCw size={14} />}
          {loading ? "Reading changes…" : "Refresh changes"}</button></div>
        {error && <p className="form-error" role="alert">{error}</p>}
        {review && (!review.isGit ? <p className="resource-status">This folder is not a Git repository.</p>
          : !review.checkouts.length ? <p className="resource-status">No Sprite has checked out this repository yet.</p>
          : review.checkouts.map((checkout, index) => <section key={checkout.spriteId ?? index} className="resource-checkout">
            <h3>{checkout.spriteId ? `${data.orbits.find(sprite => sprite.id === checkout.spriteId)?.name ?? "Sprite"}’s checkout` : "Local working folder"}</h3>
            {checkout.files.length > 0 ? <>
              <p className="resource-status">{checkout.files.length} {checkout.files.length === 1 ? "changed file" : "changed files"} in this preview. Expand a file to review it.</p>
              {checkout.files.map(file => <FileDiff key={file.path} diff={file} initiallyOpen={false} />)}
            </> : !checkout.truncated && <p className="resource-status">No uncommitted changes.</p>}
            {checkout.truncated && <p className="resource-status" role="note">This preview is limited. Review the remaining changes in your Git client.</p>}
          </section>))}
      </>}
    </div>
  </Modal>;
}
