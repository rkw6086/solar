import { useEffect, useState } from "react";
import { api, native } from "../api";
import { errorText } from "../types";

interface StandInPolicy {
  orbitId: string;
  enabled: boolean;
  away: boolean;
  timeoutSecs: number;
}

interface StandInDecision {
  id: string;
  agentName: string;
  allow: boolean;
  reason: string;
  decidedAt: string;
}

export function OrbitStandInSettings({ orbitId, hostId, name }: {
  orbitId: string;
  hostId?: string;
  name: string;
}) {
  const [policy, setPolicy] = useState<StandInPolicy>();
  const [history, setHistory] = useState<StandInDecision[]>([]);
  const [timeoutMinutes, setTimeoutMinutes] = useState(15);
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);

  async function load() {
    if (!native) return;
    try {
      const next = await api<StandInPolicy>("standin_status", { orbitId, hostId });
      setPolicy(next);
      setTimeoutMinutes(Math.max(1, Math.round(next.timeoutSecs / 60)));
      setHistory(await api<StandInDecision[]>("standin_history", { orbitId, hostId }));
      setError("");
    } catch (reason) {
      setError(errorText(reason));
    }
  }

  useEffect(() => { void load(); }, [orbitId, hostId]);

  async function save(update: Partial<{ enabled: boolean; away: boolean; timeoutSecs: number }>) {
    setSaving(true);
    try {
      const next = await api<StandInPolicy>("standin_update", { orbitId, hostId, update });
      setPolicy(next);
      setTimeoutMinutes(Math.max(1, Math.round(next.timeoutSecs / 60)));
      setError("");
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      setSaving(false);
    }
  }

  if (!native) return null;
  return <section className="orbit-settings-data" aria-label={`Stand-in for ${name}`}>
    <h3>Stand-in approvals</h3>
    <p>Approvals still go to you first. After the timeout, or immediately while you are away, an authorized MCP agent can approve or deny eligible requests. Secrets, pairing, and permission changes stay blocked.</p>
    {error && <p className="inline-error" role="alert">{error}</p>}
    {policy && <>
      <label className="mobile-setting">
        <span><strong>Allow stand-in</strong><small>{policy.enabled ? "On" : "Off"}</small></span>
        <input type="checkbox" role="switch" checked={policy.enabled} disabled={saving}
          onChange={event => void save({ enabled: event.target.checked, away: event.target.checked ? policy.away : false })} />
      </label>
      <label className="mobile-setting">
        <span><strong>Away / stand-in active now</strong><small>Skip the wait while you are away.</small></span>
        <input type="checkbox" role="switch" checked={policy.away} disabled={saving || !policy.enabled}
          onChange={event => void save({ away: event.target.checked })} />
      </label>
      <label className="field">
        <span>Timeout minutes</span>
        <input type="number" min={1} max={1440} value={timeoutMinutes} disabled={saving || !policy.enabled}
          onChange={event => setTimeoutMinutes(Number(event.target.value) || 15)}
          onBlur={() => void save({ timeoutSecs: Math.min(1440, Math.max(1, timeoutMinutes)) * 60 })} />
      </label>
      <button type="button" className="button button-secondary" disabled={saving || !policy.enabled}
        onClick={() => void save({ enabled: false, away: false })}>Turn stand-in off</button>
    </>}
    {history.length > 0 && <div>
      <h4>Stand-in history</h4>
      <ul>{history.slice(0, 8).map(item => <li key={item.id}>
        <strong>{item.agentName}</strong> {item.allow ? "approved" : "denied"} · {item.reason}
      </li>)}</ul>
    </div>}
  </section>;
}
