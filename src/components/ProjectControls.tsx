import { useEffect, useState } from "react";
import { GitCompareArrows, LoaderCircle, RefreshCw, Users } from "lucide-react";
import { api, native } from "../api";
import { errorText } from "../types";
import type { Bootstrap, Project, ToolFileDiff } from "../types";
import { Modal } from "./Modal";
import { FileDiff } from "./ToolActivityPanel";

interface ProjectDiff {
  isGit: boolean;
  checkouts: { orbitId?: string | null; files: ToolFileDiff[]; truncated: boolean }[];
}

export function ProjectControls({ project, data, refresh }: {
  project: Project; data: Bootstrap; refresh: () => Promise<void>;
}) {
  const [panel, setPanel] = useState<"access" | "changes" | null>(null);
  return <div className="resource-actions">
    <button type="button" className="button button-secondary button-small" aria-label={`Orbit access for ${project.name}`} onClick={() => setPanel("access")}><Users size={14} /> Orbit access</button>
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
  async function update(orbitId: string, allowed: boolean) {
    if (busy) return;
    setBusy(orbitId); setError("");
    try { await api("set_project_orbit_access", { projectId: project.id, orbitId, allowed }); await refresh(); }
    catch (reason) { setError(errorText(reason)); }
    finally { setBusy(""); }
  }
  return <Modal title={`Orbit access · ${project.name}`} onClose={onClose} dismissible={!busy}
    subtitle="Automatic access lets an Orbit add this project when asked to work on it. Choose Block to prevent it from using the project.">
    <div className="form-body">
      {!data.orbits.length && <p className="resource-status">Create an Orbit to manage its project access.</p>}
      {data.orbits.length > 0 && <p className="resource-status">Blocking a project also stops active runs involving that Orbit.</p>}
      {data.orbits.map(orbit => {
        const blocked = data.projectDenials?.some(deny => deny.projectId === project.id && deny.orbitId === orbit.id);
        const access = blocked ? "block" : orbit.projectIds.includes(project.id) ? "allow" : "auto";
        return <label className="resource-access-row" key={orbit.id}>
          <strong>{orbit.name}</strong>
          {busy === orbit.id && <LoaderCircle className="spin" size={14} aria-label="Saving access" />}
          <select aria-label={`Project access for ${orbit.name}`} value={access} disabled={!!busy}
            onChange={event => void update(orbit.id, event.target.value === "allow")}>
            {access === "auto" && <option value="auto" disabled>Automatic</option>}
            <option value="allow">Allowed</option><option value="block">Blocked</option>
          </select>
        </label>;
      })}
      <details className="vault-guide"><summary>How project blocks work</summary>
        <p>File tools enforce project blocks. For shell commands, Auto and Sandbox enforce blocks with macOS sandboxing or Linux Bubblewrap. Choosing Account access in Orbit settings lets that shell reach files in blocked projects.</p>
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
          : !review.checkouts.length ? <p className="resource-status">No Orbit has checked out this repository yet.</p>
          : review.checkouts.map((checkout, index) => <section key={checkout.orbitId ?? index} className="resource-checkout">
            <h3>{checkout.orbitId ? `${data.orbits.find(orbit => orbit.id === checkout.orbitId)?.name ?? "Orbit"}’s checkout` : "Local working folder"}</h3>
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
