import { useEffect, useState } from "react";
import { api } from "../api";
import { errorText } from "../types";
import { useRelayProfiles, type RelayProfile } from "./relayProfiles";

function SharingToggle({ spriteId, relay }: { spriteId: string; relay: RelayProfile }) {
  const [shared, setShared] = useState<boolean>();
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    let current = true;
    void api<boolean>("relay_sprite_sharing", { spriteId, relayId: relay.id }).then(value => {
      if (current) setShared(value);
    }).catch(failure => { if (current) setError(errorText(failure)); });
    return () => { current = false; };
  }, [spriteId, relay.id]);

  async function change(next: boolean) {
    setSaving(true);
    setError("");
    try {
      const saved = await api<boolean>("relay_set_sprite_sharing", { spriteId, relayId: relay.id, shared: next });
      setShared(saved ?? next);
    } catch (failure) { setError(errorText(failure)); }
    finally { setSaving(false); }
  }

  return <div>
    <label className="sprite-relay-toggle">
      <input type="checkbox" checked={shared === true} disabled={shared === undefined || saving}
        onChange={event => void change(event.currentTarget.checked)} />
      <span>{relay.name ?? relay.url}</span>
      {saving && <small role="status">Saving…</small>}
    </label>
    {error && <p className="inline-error" role="alert">{error}</p>}
  </div>;
}

export function SpriteRelaySharing({ spriteId }: { spriteId: string }) {
  const { profiles, error } = useRelayProfiles();
  const paired = profiles.filter(relay => relay.paired);
  return <section className="orbit-settings-data">
    <h3>Relay sharing</h3>
    {paired.length ? <>
      <p>Share this Sprite and its direct conversations with devices paired to these Relays. Turning off access also makes any shared Team that uses this Sprite unavailable there.</p>
      {paired.map(relay => <SharingToggle key={relay.id} spriteId={spriteId} relay={relay} />)}
    </> : <p>{error || "Pair a Relay in Connections to share this Sprite."}</p>}
  </section>;
}
