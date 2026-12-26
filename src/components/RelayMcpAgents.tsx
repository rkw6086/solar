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

interface OauthRequest {
  requestId: string;
  clientId: string;
  clientName: string;
  confirmationCode: string;
  expiresAt: number;
  deviceId: string;
}

interface OauthClient {
  clientId: string;
  clientName: string;
  createdAt: number;
  deviceId: string;
}

export function RelayMcpAgents({ orbits, relayId }: { orbits: Orbit[]; relayId?: string }) {
  const remote = useRemoteOrbitDirectory();
  const [agents, setAgents] = useState<McpAgent[]>([]);
  const [requests, setRequests] = useState<OauthRequest[]>([]);
  const [clients, setClients] = useState<OauthClient[]>([]);
  const [error, setError] = useState("");
  const [saving, setSaving] = useState("");

  async function load() {
    if (!native) return;
    try {
      const next = await api<McpAgent[]>("mcp_agents", { relayId });
      setAgents(Array.isArray(next) ? next : []);
      const pending = await api<OauthRequest[]>("mcp_oauth_requests", { relayId }).catch(() => []);
      setRequests(Array.isArray(pending) ? pending : []);
      const granted = await api<OauthClient[]>("mcp_oauth_clients", { relayId }).catch(() => []);
      setClients(Array.isArray(granted) ? granted : []);
      setError("");
    } catch (reason) {
      setError(errorText(reason));
    }
  }

  useEffect(() => {
    void load();
    const timer = setInterval(() => { void load(); }, 2500);
    return () => clearInterval(timer);
  }, [relayId]);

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

  async function decide(request: OauthRequest, allow: boolean) {
    setSaving(request.requestId);
    try {
      await api("mcp_oauth_decide", {
        relayId,
        deviceId: request.deviceId,
        requestId: request.requestId,
        allow,
        code: request.confirmationCode,
      });
      await load();
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      setSaving("");
    }
  }

  async function revokeClient(client: OauthClient) {
    setSaving(client.clientId);
    try {
      await api("mcp_oauth_revoke_client", {
        relayId,
        deviceId: client.deviceId,
        clientId: client.clientId,
      });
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
    <p>An MCP agent pairs like a device, then only sees the Orbits you select. Revoking it leaves your desktop and phone connected. Pair the agent first. After that, each new MCP client shows its own confirmation code here and must be approved separately before it receives a token.</p>
    {error && <p className="inline-error" role="alert">{error}</p>}
    {requests.length > 0 && <div className="relay-request-list">
      <h3>MCP client approvals</h3>
      {requests.map(request => <div className="relay-request" key={request.requestId} role="group" aria-label={`MCP client approval ${request.confirmationCode}`}>
        <code className="relay-comparison">{request.confirmationCode}</code>
        <p>{request.clientName} wants to connect. Compare this code with the sign-in page, then approve.</p>
        <div className="button-row">
          <button type="button" className="button button-primary button-small" disabled={!!saving} onClick={() => void decide(request, true)}>Approve</button>
          <button type="button" className="button button-quiet button-small" disabled={!!saving} onClick={() => void decide(request, false)}>Decline</button>
        </div>
      </div>)}
    </div>}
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
      {clients.filter(client => client.deviceId === agent.deviceId).map(client => <div key={client.clientId} className="button-row">
        <span>{client.clientName}</span>
        <button type="button" className="button button-quiet" disabled={saving === client.clientId} onClick={() => void revokeClient(client)}>Revoke client</button>
      </div>)}
      <div className="button-row">
        <button type="button" className="button button-primary" disabled={saving === agent.deviceId} onClick={() => void save(agent)}>Save access</button>
        <button type="button" className="button button-quiet" disabled={saving === agent.deviceId} onClick={() => void revoke(agent.deviceId)}>Revoke agent</button>
      </div>
    </article>)}
  </section>;
}
