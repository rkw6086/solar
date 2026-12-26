import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { ChevronDown, ChevronRight, FileDiff as FileDiffIcon, Folder, GitCompareArrows, LoaderCircle, RefreshCw } from "lucide-react";
import { api, native } from "../api";
import { errorText } from "../types";
import type { Bootstrap, ToolFileDiff } from "../types";
import type { ProjectDiffOverview, ProjectDiffRow } from "../useProjectDiffOverview";
import { DiffLineCounts } from "./DiffLineCounts";
import { Planet } from "./Planet";
import { FileDiff } from "./ToolActivityPanel";
import "./projectDiffs.css";

type Props = {
  data: Bootstrap;
  overview: ProjectDiffOverview | null;
  loading: boolean;
  error: string;
  refresh: () => void;
  orbitId?: string;
  onClearOrbit?: () => void;
};
type Detail = { isGit: boolean; checkouts: { orbitId?: string | null; files: ToolFileDiff[]; truncated: boolean }[] };
type Group = { orbitId: string | null; title: string; rows: ProjectDiffRow[]; added: number; removed: number };

function rowKey(row: ProjectDiffRow) { return JSON.stringify([row.orbitId, row.projectId]); }

function ProjectFileChanges({ row, revision }: { row: ProjectDiffRow; revision: number }) {
  const [attempt, setAttempt] = useState(0);
  const [result, setResult] = useState<Detail | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const { projectId, orbitId, additions, deletions, fileCount, truncated } = row;
  const mounted = useRef(false);
  const reading = useRef(false);
  const wanted = useRef(0);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  // Tool completions can arrive faster than Git can read a working tree.
  // Keep at most one read in flight for this open Orbit/project pair.
  const read = useCallback(async () => {
    wanted.current++;
    if (reading.current) return;
    reading.current = true;
    setLoading(true); setError("");
    try {
      while (mounted.current) {
        const generation = wanted.current;
        try {
          const value = await api<Detail>("get_project_diff", orbitId ? { projectId, orbitId } : { projectId, unattributed: true });
          if (mounted.current) { setResult(value); setError(""); }
        } catch (reason) {
          if (mounted.current) { setError(errorText(reason)); setResult(null); }
        }
        if (generation === wanted.current) break;
      }
    } finally {
      reading.current = false;
      if (mounted.current) setLoading(false);
    }
  }, [projectId, orbitId]);
  useEffect(() => { void read(); }, [read, additions, deletions, fileCount, truncated, row.revision, revision, attempt]);

  const count = result?.checkouts.reduce((total, checkout) => total + checkout.files.length, 0);
  return <div className="project-diff-project-body">
    {loading && <p className="resource-status" role="status"><LoaderCircle size={14} className="spin" /> Reading file changes…</p>}
    {error && <div role="alert" className="form-error">{error} <button type="button" className="button button-quiet button-small"
      onClick={() => setAttempt(value => value + 1)}>Try again</button></div>}
    {result && <>
      {count === 0 && <p className="project-diffs-note">{result.isGit ? "No remaining file changes in this group." : "This folder is no longer a Git working tree."}</p>}
      {result.checkouts.map((checkout, i) => <div key={checkout.orbitId ?? i}>
        {checkout.files.map((file, index) => <FileDiff key={JSON.stringify([file.path, index])} diff={file} initiallyOpen={false} />)}
        {checkout.truncated && <p className="project-diffs-note">The file preview is limited. Open the working folder in your Git client for the complete diff.</p>}
      </div>)}
    </>}
  </div>;
}

/** Opening a different Orbit starts a new review so an earlier selection
 * cannot issue an unfiltered request or display the previous Orbit's patch. */
export function ProjectDiffs(props: Props) {
  return <Review key={JSON.stringify(props.orbitId ?? null)} {...props} />;
}

function Review({ data, overview, loading, error, refresh, orbitId, onClearOrbit }: Props) {
  const [selection, select] = useState<string | null | undefined>(undefined);
  const [revision, setRevision] = useState(0);
  const listId = useId();
  const orbits = useMemo(() => new Map(data.orbits.map(orbit => [orbit.id, orbit])), [data.orbits]);
  const projects = useMemo(() => new Map(data.projects.map(project => [project.id, project])), [data.projects]);
  const groups = useMemo(() => {
    const byOwner = new Map<string | null, Group>();
    for (const row of overview?.rows ?? []) {
      if ((orbitId && row.orbitId !== orbitId) || !(row.fileCount || row.additions || row.deletions || row.truncated)) continue;
      let group = byOwner.get(row.orbitId);
      if (!group) {
        group = { orbitId: row.orbitId, title: row.orbitId ? (orbits.get(row.orbitId)?.name ?? "Unknown Orbit") : "Unattributed changes",
          rows: [], added: 0, removed: 0 };
        byOwner.set(row.orbitId, group);
      }
      group.rows.push(row);
      group.added += row.additions;
      group.removed += row.deletions;
    }
    for (const group of byOwner.values()) group.rows.sort((a, b) =>
      (projects.get(a.projectId)?.name ?? a.projectId).localeCompare(projects.get(b.projectId)?.name ?? b.projectId));
    return [...byOwner.values()].sort((a, b) => Number(!a.orbitId) - Number(!b.orbitId) || a.title.localeCompare(b.title));
  }, [overview, projects, orbitId, orbits]);
  const selected = selection === undefined && orbitId && groups[0]?.rows.length ? rowKey(groups[0].rows[0]) : selection;
  const focusedName = orbitId ? orbits.get(orbitId)?.name ?? "this Orbit" : null;
  return <section aria-label={focusedName ? `Git changes for ${focusedName}` : "Git changes by Orbit"} className="project-diffs">
    <div className="project-diffs-intro">
      <p>{focusedName ? `Review uncommitted changes associated with ${focusedName}, grouped by project.`
        : "Review uncommitted changes across projects, grouped by Orbit."} Staged and unstaged edits are counted separately.</p>
      <div className="resource-actions">
        {orbitId && onClearOrbit && <button type="button" className="button button-secondary button-small" onClick={onClearOrbit}>Show all Orbits</button>}
        {native && <button type="button" className="button button-secondary button-small" disabled={loading}
          onClick={() => { refresh(); setRevision(value => value + 1); }}>
          {loading ? <LoaderCircle size={14} className="spin" /> : <RefreshCw size={14} />}{loading ? "Refreshing…" : "Refresh diffs"}</button>}
      </div>
    </div>
    {!native ? <p className="project-diffs-empty"><GitCompareArrows size={20} />Open the desktop app to check your working trees.</p> : <>
      {error && <p className="form-error" role="alert">{error}{overview && " Showing the last available counts."}</p>}
      {loading && !overview && <p className="resource-status" role="status"><LoaderCircle size={14} className="spin" /> Checking working trees…</p>}
      {overview?.partial && <p className="project-diffs-note" role="status">Some changes could not be counted. Refresh to check again.</p>}
      {overview && !groups.length && !loading && <p className="project-diffs-empty"><GitCompareArrows size={20} />{overview.partial
        ? "No changes were reported in the available results." : !data.projects.length ? "Add a project to review Git changes here."
        : focusedName ? `No uncommitted changes are currently attributed to ${focusedName}.` : "No uncommitted changes to review."}</p>}
      {groups.map((group, groupIndex) => {
        const orbit = group.orbitId ? orbits.get(group.orbitId) : undefined;
        return <section className="project-diff-group" key={JSON.stringify(group.orbitId)}
          aria-label={group.orbitId ? `${group.title} changes by project` : "Unattributed changes by project"}>
          <header>{orbit ? <Planet identity={orbit.avatarSeed || orbit.id} name={orbit.name} color={orbit.color} size={25} /> : <FileDiffIcon size={18} />}
            <h3>{group.title}</h3><DiffLineCounts added={group.added} removed={group.removed} /></header>
          {!group.orbitId && <p className="project-diff-attribution">These working-folder changes have no confirmed Orbit attribution.</p>}
          {group.rows.map((row, rowIndex) => {
            const key = rowKey(row);
            const open = key === selected;
            const project = projects.get(row.projectId);
            const label = project?.name ?? "Unknown project";
            const contentId = `${listId}-${groupIndex}-${rowIndex}`;
            return <div key={key} className="project-diff-project"><button type="button" className="project-diff-opener"
              aria-expanded={open} aria-controls={open ? contentId : undefined} onClick={() => select(open ? null : key)}>
              {open ? <ChevronDown size={14} aria-hidden="true" /> : <ChevronRight size={14} aria-hidden="true" />}
              <Folder size={15} aria-hidden="true" /><span className="review-project-title">{label}</span>
              <span className="review-project-files">{row.fileCount.toLocaleString()} {row.fileCount === 1 ? "file" : "files"}{row.truncated ? " · partial" : ""}</span>
              <DiffLineCounts added={row.additions} removed={row.deletions} />
            </button>{open && <div id={contentId}>
              {group.orbitId && <p className="project-diff-attribution">{project?.gitUrl
                ? `Current changes in ${group.title}’s checkout.`
                : "Current changes in shared project files Solar observed this Orbit editing."}</p>}
              <ProjectFileChanges key={key} row={row} revision={revision} /></div>}</div>;
          })}
        </section>;
      })}
    </>}
  </section>;
}
