import { ArrowDownToLine, Check, ExternalLink, LoaderCircle, RefreshCw, RotateCw } from "lucide-react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { api } from "../api";
import { Modal } from "./Modal";
import { hasAvailableUpdate, safeUpdateReleaseUrl, updateChannelLabel, updateProgress, updateStatusText } from "./updatePresentation";
import type { UpdatesController } from "./useUpdates";
import "./updates.css";

function UpdateProgress({ updates }: { updates: UpdatesController }) {
  const percent = updateProgress(updates.state.progress);
  return <div className="solar-update-progress">
    <progress aria-label="Update download progress" max={100} value={percent ?? undefined} />
    <span>{percent === null ? "Preparing your update…" : `${percent}% downloaded`}</span>
  </div>;
}

export function UpdatesPanel({ updates, onReview }: { updates: UpdatesController; onReview?: () => void }) {
  const { state } = updates;
  const busy = ["checking", "downloading", "installing"].includes(state.status);
  const releaseUrl = safeUpdateReleaseUrl(state.releaseUrl);
  return <div className="solar-updates-panel">
    <div className="solar-updates-copy">
      <strong>Software updates</strong>
      <span className="solar-update-channel">{updateChannelLabel(state.channel)} · {state.currentVersion}{state.currentCommit ? ` · ${state.currentCommit.slice(0, 8)}` : ""}</span>
      <p role="status">{updateStatusText(state)}</p>
    </div>
    <div className="solar-update-actions">
      {state.manualRecovery && releaseUrl && <button type="button" className="button button-primary" onClick={() => { void api("open_external_url", { url: releaseUrl }).catch(() => {}); }}>
        <ExternalLink size={15} /> Restore from Releases
      </button>}
      {state.restartRequired && !state.manualRecovery && <button type="button" className="button button-primary" onClick={() => void updates.restart()} disabled={busy}>
        <RotateCw size={15} /> Restart Solar
      </button>}
      {!state.restartRequired && hasAvailableUpdate(state) && <button type="button" className="button button-primary" onClick={onReview ?? updates.review} disabled={busy}>
        <ArrowDownToLine size={15} /> Review update
      </button>}
      {!state.restartRequired && state.status === "error" && !hasAvailableUpdate(state) && releaseUrl && <button type="button" className="button button-secondary" onClick={() => { void api("open_external_url", { url: releaseUrl }).catch(() => {}); }}>
        <ExternalLink size={15} /> View releases
      </button>}
      <button type="button" className="button button-secondary" disabled={busy || state.restartRequired || state.manualRecovery || state.status === "disabled"} onClick={() => void updates.check()}>
        {busy ? <LoaderCircle size={15} className="spin" /> : state.status === "upToDate" ? <Check size={15} /> : <RefreshCw size={15} />}
        {state.status === "checking" ? "Checking…" : "Check for updates"}
      </button>
    </div>
    {state.status === "downloading" && <UpdateProgress updates={updates} />}
  </div>;
}

export function UpdateDialog({ updates, activeWork }: { updates: UpdatesController; activeWork: boolean }) {
  const { state } = updates;
  if (!updates.open || !hasAvailableUpdate(state)) return null;
  const installing = ["downloading", "installing"].includes(state.status);
  const manualRecovery = state.manualRecovery === true;
  const beta = state.channel === "beta";
  const releaseUrl = safeUpdateReleaseUrl(state.releaseUrl);
  return <Modal title={manualRecovery ? "Restore Solar to continue" : state.restartRequired ? "Restart Solar to continue" : beta ? "A new Solar beta is ready" : `Solar ${state.version} is ready`}
    subtitle={manualRecovery ? "Your saved data is unchanged." : state.restartRequired ? "Your data is safe. Solar needs a fresh start." : beta && state.commit ? `Beta ${state.commit.slice(0, 8)} · Version ${state.version}` : "Keep your little universe up to date."}
    onClose={updates.dismiss} dismissible={!installing && !state.restartRequired}>
    <div className="form-body solar-update-dialog">
      <p>{manualRecovery ? "The installer could not restore the previous app. Download Solar from Releases and replace the app in Applications before reopening it. Your Sprites, conversations, and settings stay in place." : state.restartRequired ? "The update could not finish. Restart Solar to continue using your current installation, then try updating again. Your Sprites, conversations, and settings stay in place." : "Install this update and restart Solar. Your Sprites, conversations, and settings stay in place."}</p>
      <span className="solar-update-channel">{updateChannelLabel(state.channel)}</span>
      {!state.restartRequired && state.notes && <details className="solar-update-notes" open><summary>What’s new</summary><div><ReactMarkdown remarkPlugins={[remarkGfm]} components={{ a: ({ href, children }) => <a href={href} onClick={event => { event.preventDefault(); if (href) void api("open_external_url", { url: href }).catch(() => {}); }}>{children}</a> }}>{state.notes}</ReactMarkdown></div></details>}
      {activeWork && !installing && !state.restartRequired && <div className="notice"><p>Let your Sprites finish their active tasks before installing. You can come back here from Settings.</p></div>}
      {state.status === "error" && <p className="solar-update-error" role="alert">{updateStatusText(state)}</p>}
      {state.status === "downloading" && <UpdateProgress updates={updates} />}
      {state.status === "installing" && <p className="solar-update-installing" role="status"><LoaderCircle size={17} className="spin" /> {state.restartRequired ? "Restarting Solar…" : updateStatusText(state)}</p>}
      <div className="button-row solar-update-dialog-actions">
        {!state.restartRequired && <button type="button" className="button button-quiet" disabled={installing} onClick={updates.dismiss}>Later</button>}
        {manualRecovery ? releaseUrl && <button type="button" className="button button-primary" onClick={() => { void api("open_external_url", { url: releaseUrl }).catch(() => {}); }}>
          <ExternalLink size={16} /> Restore from Releases
        </button> : state.restartRequired ? <button type="button" className="button button-primary" disabled={installing} onClick={() => void updates.restart()}>
          {installing ? <LoaderCircle size={16} className="spin" /> : <RotateCw size={16} />}
          {installing ? "Restarting…" : "Restart Solar"}
        </button> : <button type="button" className="button button-primary" disabled={installing || activeWork} onClick={() => void updates.install()}>
          {installing ? <LoaderCircle size={16} className="spin" /> : <ArrowDownToLine size={16} />}
          {state.status === "downloading" ? "Downloading…" : state.status === "installing" ? "Installing…" : "Install & restart"}
        </button>}
      </div>
      {!state.restartRequired && releaseUrl && <button type="button" className="solar-update-release-link" disabled={installing} onClick={() => { void api("open_external_url", { url: releaseUrl }).catch(() => {}); }}>View release on GitHub</button>}
    </div>
  </Modal>;
}
