import { useEffect, useState } from "react";
import { api } from "../api";
import { errorText } from "../types";
import { useRelayProfiles, type RelayProfile } from "./relayProfiles";

function SharingToggle({ spriteId, relay }: { spriteId: string; relay: RelayProfile }) {
  const [shared, setShared] = useState<boolean>();
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let current = true;
    setError("");
    void api<boolean>("relay_sprite_sharing", { spriteId, relayId: relay.id }).then(value => {
      if (current) setShared(value);
    }).catch(failure => { if (current) setError(errorText(failure)); });
    return () => { current = false; };
  }, [spriteId, relay.id, attempt]);

  async function change(next: boolean) {
    setSaving(true);
    setError("");
    try {
      const saved = await api<boolean>("relay_set_sprite_sharing", { spriteId, relayId: relay.id, shared: next });
      setShared(saved ?? next);
    } catch (failure) { setError(errorText(failure)); }
    finally { setSaving(false); }
  }

  const name = relay.name ?? relay.url;
  return <li className="sprite-relay-row">
    <div><strong>{name}</strong>
      <small role="status">{savedStatus(shared, saving, !!error)}</small>
      {error && <p className="inline-error" role="alert">{error}</p>}
    </div>
    {shared === undefined && error ? <button type="button" className="button button-quiet" onClick={() => setAttempt(value => value + 1)}>Retry</button>
      : <button type="button" className="button button-secondary" disabled={shared === undefined || saving}
          aria-label={shared ? `Stop sharing with ${name}` : `Share with ${name}`}
          onClick={() => void change(!shared)}>{shared ? "Stop sharing" : "Share"}</button>}
  </li>;
}

function savedStatus(shared: boolean | undefined, saving: boolean, failed: boolean) {
  if (saving) return "Saving…";
  if (shared === undefined) return failed ? "Status unavailable" : "Checking…";
  return shared ? "Shared" : "Private";
}

export function SpriteRelaySharing({ spriteId, onConnections }: { spriteId: string; onConnections?: () => void }) {
  const { profiles, error, loaded, refresh } = useRelayProfiles();
  const paired = profiles.filter(relay => relay.paired);
  return <section className="orbit-settings-data sprite-relay-sharing">
    <h3>Relay sharing</h3>
    {paired.length ? <>
      <p>Paired devices can open this Sprite’s chats and its shared memories and skills. Stopping access also unshares Teams that use this Sprite on that Relay.</p>
      <ul>{paired.map(relay => <SharingToggle key={relay.id} spriteId={spriteId} relay={relay} />)}</ul>
    </> : error ? <><p role="alert">{error}</p><button type="button" className="button button-secondary" onClick={refresh}>Retry</button></>
      : !loaded ? <p role="status">Checking Relay connections…</p> : <>
        <p>Pair a Relay in Connections to share this Sprite.</p>
        {onConnections && <button type="button" className="button button-secondary" onClick={onConnections}>Open Connections</button>}
      </>}
  </section>;
}
