import { useEffect, useState } from "react";
import { api, native } from "../api";
import { errorText } from "../types";
import type { Orbit } from "../types";
import { useRemoteOrbitDirectory } from "./remoteOrbits";

interface McpAgent {
  deviceId: string;
  name: string;
  orbitIds: string[];
  enabled: boolean;
  paired: boolean;
}

export function RelayMcpAgents({ orbits, relayId }: { orbits: Orbit[]; relayId?: string }) {
  const remote = useRemoteOrbitDirectory();
  const [agents, setAgents] = useState<McpAgent[]>([]);
  const [error, setError] = useState("");
  const [saving, setSaving] = useState("");

  async function load() {
    if (!native) return;
    try {
      const next = await api<McpAgent[]>("mcp_agents", { relayId });
      setAgents(Array.isArray(next) ? next : []);
      setError("");
    } catch (reason) {
      setError(errorText(reason));
    }
  }

  useEffect(() => { void load(); }, [relayId]);

  async function save(agent: McpAgent) {
    setSaving(agent.deviceId);
    try {
      const hosts = remote.orbits
        .filter(orbit => agent.orbitIds.includes(orbit.orbitId))
        .map(orbit => [orbit.hostId, orbit.orbitId] as [string, string]);
      await api("mcp_save_agent", {
        grant: { deviceId: agent.deviceId, name: agent.name, orbitIds: agent.orbitIds, enabled: agent.enabled },
        hosts,
      });
      await load();
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      setSaving("");
    }
  }

  async function revoke(deviceId: string) {
    setSaving(deviceId);
    try {
      await api("mcp_revoke_agent", { deviceId, relayId });
      await load();
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      setSaving("");
    }
  }

  if (!native) return null;
  const choices = [
    ...orbits.map(orbit => ({ id: orbit.id, name: orbit.name })),
    ...remote.orbits.map(orbit => ({ id: orbit.orbitId, name: `${orbit.name} · remote` })),
  ];
  return <section className="relay-pairing" aria-labelledby="mcp-agents-heading">
    <h2 id="mcp-agents-heading">MCP agents</h2>
    <p>An MCP agent pairs like a device, then only sees the Orbits you select. Revoking it leaves your desktop and phone connected.</p>
    {error && <p className="inline-error" role="alert">{error}</p>}
    {!agents.length && <p>No MCP agent is paired yet. Start the Relay MCP sidecar, then approve its confirmation code under pairing requests.</p>}
    {agents.map(agent => <article key={agent.deviceId} className="surface-card">
      <label className="field"><span>Name</span>
        <input value={agent.name} onChange={event => setAgents(items => items.map(item => item.deviceId === agent.deviceId ? { ...item, name: event.target.value } : item))} />
      </label>
      <fieldset>
        <legend>Orbits this agent can use</legend>
        {choices.map(orbit => <label key={orbit.id}>
          <input type="checkbox" checked={agent.orbitIds.includes(orbit.id)}
            onChange={event => setAgents(items => items.map(item => item.deviceId === agent.deviceId ? {
              ...item,
              orbitIds: event.target.checked ? [...item.orbitIds, orbit.id] : item.orbitIds.filter(id => id !== orbit.id),
            } : item))} />
          {orbit.name}
        </label>)}
      </fieldset>
      <div className="button-row">
        <button type="button" className="button button-primary" disabled={saving === agent.deviceId} onClick={() => void save(agent)}>Save access</button>
        <button type="button" className="button button-quiet" disabled={saving === agent.deviceId} onClick={() => void revoke(agent.deviceId)}>Revoke agent</button>
      </div>
    </article>)}
  </section>;
}
