import { memo, useEffect, useRef, useState } from "react";
import { ArrowDown, Check, ChevronDown, CircleAlert, CircleStop, FileCode2, Files, Globe2, History, ListChecks, LoaderCircle, Network, Repeat2, ShieldCheck, Terminal, Users, Wrench, X } from "lucide-react";
import type { ComponentType } from "react";
import type { Approval, McpServer, Message, ToolFileDiff } from "../types";
import { diffCounts, diffLineKind, presentApproval, presentTool } from "./toolPresentation";
import type { ToolCategory, ToolPresentation } from "./toolPresentation";
import "./toolActivity.css";

const icons: Record<ToolCategory, ComponentType<{ size?: number; className?: string }>> = {
  shell: Terminal, web: Globe2, mcp: Network, files: Files, memory: FileCode2, team: Users, routine: Repeat2, checklist: ListChecks, computer: Wrench, generic: Wrench,
};

export const FileDiff = memo(function FileDiff({ diff, initiallyOpen = true }: { diff: ToolFileDiff; initiallyOpen?: boolean }) {
  const [open, setOpen] = useState(initiallyOpen);
  const count = diffCounts(diff.patch);
  const lines = open ? diff.patch.split("\n") : [];
  const shown = lines.slice(0, 1800);
  return <details className="tool-file-diff" open={open} onToggle={event => setOpen(event.currentTarget.open)}>
    <summary><FileCode2 size={14} /><span>{diff.path}</span><span className="diff-counts"><b>+{count.added}</b><i>−{count.removed}</i></span><ChevronDown size={13} /></summary>
    {open && <pre aria-label={`Changes in ${diff.path}`} tabIndex={0}>{diff.patch ? shown.map((line, index) => <span className={`diff-line diff-${diffLineKind(line)}`} key={index}>{line || " "}{"\n"}</span>) : "No text preview is available."}</pre>}
    {(diff.truncated || lines.length > shown.length) && <p className="tool-note">Preview shortened. Open the project to review the complete changes.</p>}
  </details>;
});

export function ToolActivityPanel({ message, servers = [], expansion }: { message: Message; servers?: McpServer[]; expansion?: Map<string, boolean> }) {
  const view = presentTool(message, servers);
  const running = view.status === "running";
  const [open, setOpen] = useState(() => expansion?.get(message.id) ?? (view.category === "shell" || view.diffs.length > 0));
  const [following, setFollowing] = useState(true);
  const output = useRef<HTMLPreElement>(null);
  const follow = useRef(true);
  const Icon = icons[view.category];
  const hasOutput = view.category === "shell";
  const failed = view.status === "failed" || view.status === "denied";
  const StateIcon = running ? LoaderCircle : failed ? X : view.status === "blocked" ? CircleAlert
    : view.status === "linked" ? History : ["cancelled", "interrupted"].includes(view.status) ? CircleStop : Check;
  useEffect(() => {
    if (open && follow.current && output.current) output.current.scrollTop = output.current.scrollHeight;
  }, [view.output, open]);
  function followOutput() {
    follow.current = true;
    setFollowing(true);
    if (output.current) output.current.scrollTop = output.current.scrollHeight;
  }
  return <details className={`tool-activity tool-${view.category} tool-status-${view.status}`} open={open}
    onToggle={(event) => {
      const expanded = event.currentTarget.open;
      expansion?.set(message.id, expanded);
      setOpen(expanded);
    }}>
    <summary>
      <span className="tool-kind-icon"><Icon size={16} /></span>
      <span className="tool-heading"><strong>{view.title}{view.diffs.length > 0 && <em className="tool-file-count">{view.diffs.length} {view.diffs.length === 1 ? "file changed" : "files changed"}</em>}</strong><span>{!open && view.category === "checklist" && view.failure ? view.failure : view.summary}</span></span>
      <span className={`tool-state ${failed ? "tool-state-error" : ""}`} aria-label={view.outcome}>
        <StateIcon size={13} className={running ? "spin" : undefined} />
        <span>{view.outcome}</span>
      </span>
      <ChevronDown className="tool-chevron" size={14} />
    </summary>
    {open && <div className="tool-activity-body">
      {view.command && <pre className="tool-command" aria-label="Shell command"><code>{view.command}</code></pre>}
      {view.directory && <p className="tool-directory"><span>Working folder</span>{view.directory}</p>}
      {view.secretRefs && <p className="tool-directory"><span>Vault references</span>{view.secretRefs.join(", ") || "Protected command"}</p>}
      {hasOutput ? <div className="tool-output-region">
        <div className="tool-output-label"><span>Output</span>{running && !view.secretRefs && <span role="status">Receiving output…</span>}</div>
        <pre className="tool-output" ref={output} tabIndex={0} aria-label="Command output" aria-live="off"
          onScroll={(event) => {
            const pane = event.currentTarget;
            follow.current = pane.scrollHeight - pane.scrollTop - pane.clientHeight < 28;
            setFollowing(follow.current);
          }}>{view.output || (running ? "Waiting for output…" : "No output.")}</pre>
        {!following && running && <button className="tool-follow" type="button" onClick={followOutput}><ArrowDown size={12} />Follow output</button>}
      </div> : view.steps?.length ? <ol className="tool-checklist" aria-label="Task steps">
        {view.steps.map((step, i) => <li key={i}><span>{step.status}</span>{step.title}</li>)}
      </ol> : <p className="tool-detail-summary">{view.summary}</p>}
      {view.failure && <p className="tool-failure">{view.failure}</p>}
      {view.truncated && <p className="tool-note">Output was shortened to keep this conversation responsive.</p>}
      {view.diffs.length > 0 && <section className="tool-diffs" aria-label="File changes">
        <h4>File changes <span>observed during this tool</span></h4>
        {view.diffs.map((diff, index) => <FileDiff key={`${diff.path}-${index}`} diff={diff} />)}
        {view.diffsPartial && <p className="tool-note">This preview may be incomplete. Review all changes in Projects.</p>}
      </section>}
    </div>}
  </details>;
}

export function ToolApprovalCard({ approval, name, servers, host = "this computer", disabled, onResolve }: {
  approval: Approval;
  name: string;
  servers?: McpServer[];
  host?: string;
  disabled?: boolean;
  onResolve: (decision: { allow: false } | { allow: true; reviewedCommand?: true }) => void;
}) {
  const handoff = approval.tool === "browser_handoff";
  const risky = approval.tool === "risky_command";
  const view = presentApproval(approval.tool, approval.arguments, servers);
  const review = view.commandReview;
  return <div className={`approval-card${risky ? " command-review" : ""}`}>
    <div className="approval-title">
      {risky ? <CircleAlert size={17} /> : <ShieldCheck size={17} />}
      <strong>{risky ? "Risky command" : `${name} ${handoff ? "needs your help in Chrome" : "would like permission"}`}</strong>
    </div>
    {risky && <p className="command-review-host"><bdi>{name}</bdi> wants to run this once on <bdi>{host}</bdi>.</p>}
    {risky && !review
      ? <p className="tool-failure" role="alert">Solar can’t display the full request safely. Deny it and ask the Sprite for a new proposal.</p>
      : <ToolApprovalDetails name={approval.tool} args={approval.arguments} view={view} />}
    {handoff && <p className="browser-instruction">Finish this step in the Sprite’s Chrome window on {host}, then choose Continue.</p>}
    {risky && <p className="command-review-hint">Denying this command stops the run.</p>}
    <div className="button-row">
      <button type="button" className="button button-quiet" disabled={disabled} onClick={() => onResolve({ allow: false })}>
        {risky ? "Deny" : handoff ? "Cancel" : "Decline"}
      </button>
      <button type="button" className="button button-primary" disabled={disabled || (risky && !review)}
        onClick={() => onResolve(review ? { allow: true, reviewedCommand: true } : { allow: true })}>
        <Check size={14} /> {risky ? "Approve and run" : handoff || approval.tool === "browser_mixed_content" ? "Continue" : "Allow once"}
      </button>
    </div>
  </div>;
}

function ToolApprovalDetails({ name, args, view }: { name: string; args: unknown; view: ToolPresentation }) {
  const review = view.commandReview;
  const importReview = name === "pull_from_user_home" && args && typeof args === "object" ? args as {
    links?: { source: string; destination: string; directory: boolean; writable?: boolean; replace?: boolean }[];
    files?: { source: string; destination: string; bytes: number; replace: boolean; dependency: boolean }[];
    warnings?: string[]; notice?: string;
  } : undefined;
  return <div className="tool-approval-details">
    {review
      ? <p><strong>Why the Sprite is asking</strong><bdi>{review.reason}</bdi></p>
      : <p><strong>{view.title}</strong>{view.category === "shell" ? "" : <span>{view.summary}</span>}</p>}
    {view.command && <pre className="tool-command" aria-label="Command awaiting approval" tabIndex={0} dir="ltr"><code>{view.command}</code></pre>}
    {view.directory && <p className="tool-directory"><span>Working folder</span>{view.directory}</p>}
    {review?.shell && <p className="tool-directory"><span>Shell</span>{review.shell}</p>}
    {review?.timeoutSeconds && <p className="tool-directory"><span>Time limit</span>{review.timeoutSeconds} s</p>}
    {view.secretRefs && <p className="tool-directory"><span>Vault references requested</span>{view.secretRefs.join(", ") || "Protected command"}</p>}
    {importReview && <section className="home-import-review" aria-label="Workspace links awaiting approval">
      <p>{importReview.notice}</p>
      {importReview.links && <p><strong>Your approval is required for every request.</strong> These links give this Sprite access to the original items on your computer.</p>}
      <ul>{importReview.links?.map(link => <li key={link.destination}>
        <strong>{link.source}</strong><span>{link.directory ? "Folder" : "File"} · {link.writable ? "Edits allowed · changes originals" : "Reference only · ask before changes"}</span><small>{link.destination}</small>
      </li>)}</ul>
      <ul>{importReview.files?.map(file => <li key={file.destination}>
        <strong>{file.source}</strong><span>{file.replace ? "Replace existing copy" : "New private copy"}{file.dependency ? " · linked dependency" : ""} · {(file.bytes / 1024).toFixed(1)} KB</span>
        <small>{file.destination}</small>
      </li>)}</ul>
      {Boolean(importReview.warnings?.length) && <details><summary>References that need attention ({importReview.warnings?.length})</summary><ul>{importReview.warnings?.map(warning => <li key={warning}>{warning}</li>)}</ul></details>}
    </section>}
  </div>;
}
