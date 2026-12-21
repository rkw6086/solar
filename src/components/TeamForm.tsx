import { useEffect, useRef, useState } from "react";
import type { FormEvent } from "react";
import { LoaderCircle, Trash2 } from "lucide-react";
import { api, native } from "../api";
import type { Bootstrap, Conversation, Orbit } from "../types";
import { errorText } from "../types";
import { threadName } from "./conversationSidebar";
import { Modal } from "./Modal";
import { Planet } from "./Planet";
import "./teamForm.css";

export function TeamForm({ data, existing, onClose, onSaved, onDeleted }: {
  data: Bootstrap;
  existing?: Conversation;
  onClose: () => void;
  onSaved: (team: Conversation) => void;
  onDeleted: () => void;
}) {
  const [members, setMembers] = useState(() => existing?.spriteIds ?? data.orbits.filter(sprite => sprite.enabled).map(sprite => sprite.id));
  const [lead, setLead] = useState(existing?.leadSpriteId ?? members[0] ?? "");
  const [title, setTitle] = useState(existing?.title ?? "");
  const [objective, setObjective] = useState(existing?.objective ?? "");
  const [projectId, setProjectId] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const saving = useRef(false);
  const candidates = data.orbits.filter(sprite => sprite.enabled || existing?.spriteIds.includes(sprite.id));
  const unavailable = members.filter(id => !candidates.some(sprite => sprite.id === id));
  const needsObjective = !existing || Boolean(existing.objective);

  function setRoster(next: string[]) {
    setMembers(next);
    if (!next.includes(lead)) setLead(next[0] ?? "");
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (saving.current) return;
    saving.current = true;
    setBusy(true);
    setError("");
    try {
      const goal = objective.trim();
      if (members.length < 2 || !members.includes(lead)) throw new Error("Choose at least two Sprites and pick one to lead the team.");
      if (needsObjective && !goal) throw new Error("Enter an objective so the team knows what it is working toward.");
      const teamName = threadName(title);
      const roster = { spriteIds: members, leadSpriteId: lead, title: teamName };
      const team = existing ? await api<Conversation>("update_team", {
        ...roster, conversationId: existing.id, objective: goal === (existing.objective ?? "") ? undefined : goal,
      }) : await api<Conversation>("create_team", { ...roster, objective: goal, projectId: projectId || undefined });
      onSaved(team);
    } catch (failure) {
      setError(errorText(failure));
    } finally {
      saving.current = false;
      setBusy(false);
    }
  }

  async function deleteChat() {
    if (!existing || saving.current) return;
    saving.current = true;
    setBusy(true);
    setError("");
    try {
      await api("delete_team_chat", { conversationId: existing.id });
      onDeleted();
    } catch (failure) {
      setError(errorText(failure));
    } finally {
      saving.current = false;
      setBusy(false);
    }
  }

  if (confirmDelete && existing) {
    const back = () => { setError(""); setConfirmDelete(false); };
    return <Modal key="delete-team-chat" title="Delete team chat?" onClose={back} dismissible={!busy}>
      <div className="form-body">
        <p className="confirm-description">This permanently deletes {existing.title || "this team chat"}, including its messages, attachments, and delegated threads.</p>
        {error && <p className="form-error" role="alert">{error}</p>}
      </div>
      <footer className="form-footer">
        <button type="button" className="button button-quiet" data-dialog-initial-focus disabled={busy} onClick={back}>Cancel</button>
        <button type="button" className="button button-secondary danger-text" disabled={busy} onClick={() => void deleteChat()}>
          {busy ? <LoaderCircle size={15} className="spin" aria-hidden="true" /> : <Trash2 size={15} aria-hidden="true" />}
          Delete chat
        </button>
      </footer>
    </Modal>;
  }

  return <Modal title={existing ? "Team settings" : "New team"} onClose={onClose} dismissible={!busy}>
    <form onSubmit={submit}>
      <div className="form-body">
        <label className="field"><span>Team name</span>
          <input value={title} onChange={event => setTitle(event.target.value)} maxLength={200} placeholder="Release crew" required disabled={busy} />
        </label>
        <label className="field"><span>Objective</span>
          <textarea value={objective} onChange={event => setObjective(event.target.value)} maxLength={2000}
            placeholder="What should this team accomplish?" rows={4} required={needsObjective} disabled={busy} />
          <small>Team Sprites can update the objective as work progresses.</small>
        </label>
        <fieldset className="participant-options" disabled={busy}>
          <legend>Team Sprites</legend>
          {candidates.map(sprite => <label className="participant-option" key={sprite.id}>
            <input type="checkbox" checked={members.includes(sprite.id)} disabled={!sprite.enabled && !members.includes(sprite.id)}
              onChange={event => setRoster(event.target.checked ? [...members, sprite.id] : members.filter(id => id !== sprite.id))} />
            <Planet identity={sprite.avatarSeed || sprite.id} color={sprite.color} name={sprite.name} size={45} />
            <span><strong>{sprite.name}</strong><small>{sprite.enabled ? sprite.role : "Disabled"}</small></span>
          </label>)}
          {unavailable.length > 0 && <button type="button" className="button button-secondary"
            onClick={() => setRoster(members.filter(id => !unavailable.includes(id)))}>Remove unavailable Sprites</button>}
        </fieldset>
        <label className="field"><span>Lead Sprite</span>
          <select value={lead} required disabled={busy} onChange={event => setLead(event.target.value)}>
            {unavailable.includes(lead) && <option value={lead} disabled>Unavailable Sprite</option>}
            {candidates.filter(sprite => members.includes(sprite.id)).map(sprite => <option value={sprite.id} key={sprite.id}>
              {sprite.name} — {sprite.role}
            </option>)}
          </select>
          <small>The lead coordinates the team’s work.</small>
        </label>
        {!existing && <label className="field"><span>Shared project</span>
          <select value={projectId} onChange={event => setProjectId(event.target.value)} disabled={busy}>
            <option value="">No project</option>
            {data.projects.map(project => <option key={project.id} value={project.id}>{project.name}</option>)}
          </select>
        </label>}
      </div>
      {error && <p className="form-error" role="alert">{error}</p>}
      <footer className="form-footer">
        {existing && <button type="button" className="button button-quiet danger-text team-delete" disabled={busy}
          onClick={() => { setError(""); setConfirmDelete(true); }}><Trash2 size={15} aria-hidden="true" />Delete team chat</button>}
        <button type="button" className="button button-quiet" onClick={onClose} disabled={busy}>Cancel</button>
        <button type="submit" className="button button-primary" disabled={busy || members.length < 2 || !title.trim() || (needsObjective && !objective.trim())}>
          {busy && <LoaderCircle size={15} className="spin" aria-hidden="true" />}
          {existing ? "Save team" : "Create team"}
        </button>
      </footer>
    </form>
  </Modal>;
}

interface RelayConnection {
  id: string;
  url: string;
  name?: string;
  paired: boolean;
  state: string;
}

interface TeamShareState {
  shared: boolean;
  unsharedSpriteIds: string[];
}

interface RelayChoice extends RelayConnection, TeamShareState {}

async function sharingChoices(conversationId: string): Promise<RelayChoice[]> {
  if (!native) return [];
  const connections = await api<RelayConnection[]>("relay_connections");
  return Promise.all(connections.filter(relay => relay.paired).map(async relay => ({
    ...relay, ...await api<TeamShareState>("relay_team_sharing", { conversationId, relayId: relay.id }),
  })));
}

export function TeamRelaySharing({ teamId, orbits, onConnections, onClose }: {
  teamId: string;
  orbits: Orbit[];
  onConnections: () => void;
  onClose: () => void;
}) {
  const [choices, setChoices] = useState<RelayChoice[]>();
  const [permission, setPermission] = useState<RelayChoice>();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const working = useRef(false);
  const names = new Map(orbits.map(sprite => [sprite.id, sprite.name]));
  const permissionNames = permission?.unsharedSpriteIds.map(id => names.get(id)) ?? [];

  useEffect(() => {
    let current = true;
    void sharingChoices(teamId).then(rows => { if (current) setChoices(rows); }, failure => { if (current) setError(errorText(failure)); });
    return () => { current = false; };
  }, [teamId]);

  async function change(relay: RelayChoice, shared: boolean, approveSpriteIds: string[] = []) {
    if (working.current) return;
    working.current = true;
    setBusy(true);
    setError("");
    try {
      if (shared && !approveSpriteIds.length) {
        const latest = await api<TeamShareState>("relay_team_sharing", { conversationId: teamId, relayId: relay.id });
        if (latest.unsharedSpriteIds.length) {
          setPermission({ ...relay, ...latest });
          return;
        }
      }
      const updated = await api<TeamShareState>("relay_set_team_sharing", { conversationId: teamId, relayId: relay.id, shared, approveSpriteIds });
      setPermission(undefined);
      setChoices(rows => rows?.map(row => row.id === relay.id ? { ...row, ...updated } : row));
    } catch (failure) {
      setError(errorText(failure));
      setPermission(undefined);
    } finally {
      working.current = false;
      setBusy(false);
    }
  }

  return <Modal title={permission ? "Share these Sprites?" : "Team Relay sharing"} onClose={onClose} dismissible={!busy}>
    <div className="form-body team-relay-sharing">
      {permission ? <>
        <p>People paired with <strong>{permission.name || permission.url}</strong> will be able to open this team’s chat history and the direct chats of these Sprites.</p>
        <p>They can also reveal passwords and text, download files and generate one-time codes for secrets granted to just one of these Sprites.</p>
        {permissionNames.every(Boolean) ? <ul className="team-share-permissions">{permissionNames.map((name, i) => <li key={permission.unsharedSpriteIds[i]}>{name}</li>)}</ul>
          : <p role="status">The team has changed. Reopen sharing to review its current Sprites.</p>}
        <div className="button-row">
          <button type="button" className="button button-quiet" onClick={() => setPermission(undefined)} disabled={busy}>Go back</button>
          <button type="button" className="button button-primary" disabled={busy || !permissionNames.every(Boolean)}
            onClick={() => void change(permission, true, permission.unsharedSpriteIds)}>Share Sprites and team</button>
        </div>
      </> : choices ? choices.length ? <>
        <p>Choose which Relays can open this team and its chat history.</p>
        <ul className="team-relay-choices">{choices.map(relay => <li key={relay.id}>
          <div><strong>{relay.name || relay.url}</strong><small>{relay.shared ? "Shared" : "Sharing off"}</small></div>
          <button type="button" className="button button-secondary" disabled={busy}
            aria-label={relay.shared ? `Stop sharing with ${relay.name || relay.url}` : `Share with ${relay.name || relay.url}`}
            onClick={() => void change(relay, !relay.shared)}>{relay.shared ? "Stop sharing" : "Share"}</button>
        </li>)}</ul>
      </> : <>
        <p>Connect Solar to a Relay to share this team.</p>
        <button type="button" className="button button-secondary" onClick={onConnections}>Open Connections</button>
      </> : !error && <p role="status">Loading Relays…</p>}
    </div>
    {error && <p className="form-error" role="alert">{error}</p>}
  </Modal>;
}
