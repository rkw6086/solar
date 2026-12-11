import { useEffect, useId, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { RefreshCw } from "lucide-react";
import { api } from "../api";
import { errorText } from "../types";
import { Modal } from "./Modal";
import { useRelayProfiles } from "./relayProfiles";
import "./relaySync.css";

type Direction = "send" | "receive" | "both";
type SyncPhase = "unpaired" | "connecting" | "ready" | "checking" | "publishing" | "pulling" | "complete" | "partial" | "unavailable";

interface SyncStatus {
  revision: number;
  relayId?: string;
  phase: SyncPhase;
  message: string;
  completed?: number;
  total?: number;
  lastSyncedAt?: string;
}

const timestamp = new Intl.DateTimeFormat([], { dateStyle: "medium", timeStyle: "short" });

export function RelaySyncControls({ onConnections }: { onConnections: () => void }) {
  const { profiles } = useRelayProfiles();
  const paired = profiles.filter(profile => profile.paired);
  const [selectedId, setSelectedId] = useState("");
  const relayId = paired.find(profile => profile.id === selectedId)?.id ?? paired[0]?.id;
  return <>
    {paired.length > 1 && <label className="field"><span>Sync Relay</span>
      <select value={relayId} onChange={event => setSelectedId(event.target.value)}>
        {paired.map(profile => <option key={profile.id} value={profile.id}>{profile.name ?? profile.url}</option>)}
      </select>
    </label>}
    <RelaySyncStatus key={relayId} relayId={relayId} onConnections={onConnections} />
  </>;
}

function RelaySyncStatus({ relayId, onConnections }: { relayId?: string; onConnections: () => void }) {
  const [status, setStatus] = useState<SyncStatus>();
  const [error, setError] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [choosingDirection, setChoosingDirection] = useState(false);
  const [direction, setDirection] = useState<Direction>("both");
  const heading = useId();
  const working = submitting || status?.phase === "checking" || status?.phase === "publishing" || status?.phase === "pulling";
  const progress = working || status?.phase === "connecting";
  const disabled = working || !status || status.phase === "unpaired";

  useEffect(() => {
    let current = true;
    let unsubscribe: (() => void) | undefined;
    function update(next: SyncStatus) {
      if (current && next && (!relayId || next.relayId === relayId)) setStatus(previous => !previous || next.revision >= previous.revision ? next : previous);
    }
    function readStatus() {
      return api<SyncStatus>("relay_sync_status", { relayId }).then(update);
    }
    void listen<SyncStatus>("solar://relay-sync-status", ({ payload }) => update(payload)).then(unlisten => {
      if (current) unsubscribe = unlisten;
      else unlisten();
    }).catch(() => {});
    void readStatus().catch(failure => { if (current) setError(errorText(failure)); });
    const poll = setInterval(() => void readStatus().catch(() => {}), 5000);
    return () => { current = false; clearInterval(poll); unsubscribe?.(); };
  }, [relayId]);

  async function sync(force?: Direction) {
    if (disabled) return;
    setError("");
    setChoosingDirection(false);
    setSubmitting(true);
    try {
      await api("relay_sync", { direction: force, relayId });
      const next = await api<SyncStatus>("relay_sync_status", { relayId });
      if (next) setStatus(previous => !previous || next.revision >= previous.revision ? next : previous);
    } catch (failure) {
      setError(errorText(failure));
    } finally {
      setSubmitting(false);
    }
  }

  const lastSync = status?.lastSyncedAt ? Date.parse(status.lastSyncedAt) : NaN;
  return <section className="surface-card relay-sync" aria-labelledby={heading}>
    <div className="relay-sync-info">
      <h3 id={heading}>Sync Sprites</h3>
      <p role="status" className={status?.phase === "partial" || status?.phase === "unavailable" ? "relay-sync-attention" : undefined}>
        {status?.message ?? "Checking Relay sync status…"}
      </p>
      {progress && <progress aria-label="Relay sync progress" max={status?.total || 1}
        value={status?.total ? status.completed : undefined} />}
      {Number.isFinite(lastSync) && <small>Last sync {timestamp.format(lastSync)}</small>}
      {error && <p className="relay-sync-attention" role="alert">{error}</p>}
    </div>
    <div className="relay-sync-actions">
      {status?.phase === "unpaired" ?
        <button type="button" className="button button-secondary button-small" onClick={onConnections}>Pair a computer</button> : <>
      <button type="button" className="button button-secondary button-small" disabled={disabled} onClick={() => void sync()}>
        <RefreshCw size={14} className={working ? "spin" : undefined} aria-hidden="true" /> Sync
      </button>
      <button type="button" className="button button-quiet button-small" disabled={disabled} onClick={() => {
        setDirection("both");
        setChoosingDirection(true);
      }}>Force Resync</button>
      </>}
    </div>
    {choosingDirection && <Modal title="Force Resync" subtitle="Choose which shared Sprite lists to refresh." onClose={() => setChoosingDirection(false)}>
      <form onSubmit={event => { event.preventDefault(); void sync(direction); }}>
        <div className="form-body">
          <fieldset className="relay-sync-directions">
            <legend>Direction</legend>
            <label><input type="radio" name={heading} value="both" checked={direction === "both"} onChange={() => setDirection("both")} /> Both directions</label>
            <label><input type="radio" name={heading} value="send" checked={direction === "send"} onChange={() => setDirection("send")} /> Send this computer’s full Sprite list through Relay</label>
            <label><input type="radio" name={heading} value="receive" checked={direction === "receive"} onChange={() => setDirection("receive")} /> Rebuild the remote Sprite list from paired devices</label>
          </fieldset>
          <p className="relay-sync-note">Open remote chats refresh from the computer hosting the Sprite.</p>
        </div>
        <footer className="form-footer">
          <button type="button" className="button button-quiet" onClick={() => setChoosingDirection(false)}>Cancel</button>
          <button type="submit" className="button button-primary" disabled={disabled}>Force Resync</button>
        </footer>
      </form>
    </Modal>}
  </section>;
}
