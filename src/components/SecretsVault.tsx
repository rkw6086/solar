import { useEffect, useState } from "react";
import { KeyRound, LoaderCircle, Plus } from "lucide-react";
import { api, native } from "../api";
import { errorText, type Orbit, type SecretKind } from "../types";
import { RemoteSecrets } from "./RemoteSecrets";
import { SecretCard } from "./SecretCard";
import { SecretDialog } from "./SecretDialog";
import type { RemoteOrbit } from "./remoteOrbits";
import "./secretsVault.css";

export interface VaultSecret {
  id: string;
  name: string;
  kind: SecretKind;
  fileName?: string | null;
  orbitIds: string[];
}

export function SecretsVault({ orbits, remoteOrbits }: { orbits: Orbit[]; remoteOrbits: RemoteOrbit[] }) {
  const [revision, setRevision] = useState(0);
  const [secrets, setSecrets] = useState<VaultSecret[]>([]);
  const [loading, setLoading] = useState(native);
  const [error, setError] = useState("");
  const [dialog, setDialog] = useState<{ secret?: VaultSecret; deleting?: boolean }>();
  useEffect(() => {
    if (!native) return;
    let active = true;
    setLoading(true); setError("");
    void api<VaultSecret[]>("list_vault_secrets").then(result => { if (active) setSecrets(result); })
      .catch(reason => { if (active) setError(errorText(reason)); }).finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [revision]);
  return <section aria-label="Secrets vault" className="secrets-vault">
    {!native ? <div className="surface-card"><KeyRound size={21} /><h3>Use the desktop app to manage secrets</h3>
      <p>The browser preview does not accept or store secret values.</p></div> : <>
      <button type="button" className="button button-primary" onClick={() => setDialog({})}><Plus size={15} /> Add secret</button>
      {loading && <p className="resource-status" role="status"><LoaderCircle size={14} className="spin" /> Loading references…</p>}
      {error && <p className="form-error" role="alert">{error} <button className="button button-quiet" onClick={() => setRevision(value => value + 1)}>Try again</button></p>}
      {!loading && !error && !secrets.length && <div className="surface-card vault-empty"><KeyRound size={21} /><h3>No local secrets yet</h3>
        <p>Add a password, API key, one-time code or sensitive file. Orbits can use its name in code without seeing its value in chat.</p></div>}
      <div className="project-grid">{secrets.map(secret => <SecretCard key={JSON.stringify([secret.id, revision])} secret={secret}
        sharedWith={orbits.filter(orbit => secret.orbitIds.includes(orbit.id)).map(orbit => orbit.name)}
        onEdit={() => setDialog({ secret })} onDelete={() => setDialog({ secret, deleting: true })} />)}</div>
      <RemoteSecrets orbits={remoteOrbits} />
      {dialog && <SecretDialog destination={{ remote: false, orbits, secret: dialog.secret }} deleting={dialog.deleting}
        onClose={() => setDialog(undefined)} onSaved={() => { setDialog(undefined); setRevision(value => value + 1); }} />}
    </>}
    <details className="vault-guide"><summary>Using references</summary>
      <p>Tell your Orbit the reference name and what to do with it. An authorized command can use the environment variable, such as <code>$SOLAR_SECRET_DEPLOY_TOKEN</code> in a Unix shell or <code>$env:SOLAR_SECRET_DEPLOY_TOKEN</code> in PowerShell. A file reference contains a temporary file path. An OTP reference provides the current one-time code.</p>
      <p>Choose Orbits you trust. Keep secret values out of chat, command text, and output.</p>
      <p>Commands using vault references always require sandboxing, even with Account access. They run on macOS and on Linux with Bubblewrap installed.</p>
    </details>
  </section>;
}
