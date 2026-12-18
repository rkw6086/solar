import { useEffect, useRef, useState } from "react";
import type { FormEvent } from "react";
import { FileKey2, KeyRound, LoaderCircle, Pencil, Plus, Trash2 } from "lucide-react";
import { api, native } from "../api";
import { errorText } from "../types";
import type { Orbit } from "../types";
import { Modal } from "./Modal";
import { readAttachmentFile } from "./chatAttachmentFiles";
import { RemoteResourceControls, useRemoteResources } from "./remoteResources";
import { RemoteSecretCard, secretReference } from "./RemoteSecretCard";
import type { RemoteSprite } from "./remoteSprites";
import "./secretsVault.css";

export interface VaultSecret {
  id: string;
  name: string;
  kind: "text" | "file";
  fileName?: string | null;
  spriteIds: string[];
}
const maxFile = 2 * 1024 * 1024;
const maxText = 64 * 1024;

function SecretForm({ secret, sprites, onClose, onSaved }: {
  secret?: VaultSecret; sprites: Orbit[]; onClose: () => void; onSaved: () => void;
}) {
  const [name, setName] = useState(secret?.name ?? "");
  const [kind, setKind] = useState<VaultSecret["kind"]>(secret?.kind ?? "text");
  const [grants, setGrants] = useState<string[]>(secret?.spriteIds ?? []);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const textInput = useRef<HTMLTextAreaElement>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  const saving = useRef(false);

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (saving.current) return;
    saving.current = true; setBusy(true); setError("");
    try {
      const draft: {id?: string; name: string; kind: VaultSecret["kind"]; spriteIds: string[];
        value?: string; dataBase64?: string; fileName?: string} = { id: secret?.id, name, kind, spriteIds: grants };
      if (kind === "text") {
        const value = textInput.current?.value;
        if (value && new TextEncoder().encode(value).byteLength > maxText) throw new Error("Text secrets can contain up to 64 KiB. For larger credentials, choose File.");
        if (value) draft.value = value;
      } else {
        const file = fileInput.current?.files?.[0];
        if (file) {
          if (!file.size || file.size > maxFile) throw new Error("Choose a nonempty file up to 2 MiB.");
          const prepared = await readAttachmentFile(file);
          draft.dataBase64 = prepared.dataBase64;
          draft.fileName = prepared.name;
        }
      }
      await api("save_vault_secret", { draft });
      if (textInput.current) textInput.current.value = "";
      if (fileInput.current) fileInput.current.value = "";
      onSaved();
    } catch (reason) { setError(errorText(reason)); }
    finally { saving.current = false; setBusy(false); }
  }

  return <Modal title={secret ? "Edit secret" : "Add a secret"} subtitle="Save a value on this computer and choose which Sprites may use its reference."
    onClose={onClose} dismissible={!busy}>
    <form onSubmit={event => void submit(event)}><div className="form-body">
      <label className="field"><span>Reference name</span>
        <input data-dialog-initial-focus required pattern="[A-Z][A-Z0-9_]{0,47}" maxLength={48} value={name} disabled={busy}
          autoComplete="off" spellCheck={false} placeholder="DEPLOY_TOKEN"
          onChange={event => setName(event.target.value.toUpperCase())} />
        <small>Start with a letter. Use letters, numbers, and underscores.</small>
      </label>
      {!secret && <fieldset className="project-source" disabled={busy}><legend>Secret type</legend>
        <label><input type="radio" name="secret-kind" checked={kind === "text"} onChange={() => setKind("text")} />Text</label>
        <label><input type="radio" name="secret-kind" checked={kind === "file"} onChange={() => setKind("file")} />File</label>
      </fieldset>}
      {kind === "text" ? <label className="field"><span>{secret ? "Replace value (optional)" : "Secret value"}</span>
        <textarea ref={textInput} rows={3} className="vault-value" required={!secret} disabled={busy} spellCheck={false}
          autoComplete="off" autoCapitalize="off" placeholder={secret ? "Leave empty to keep the saved value" : "Paste your secret here"} />
        <small>Up to 64 KiB. Saved values cannot be viewed here.</small>
      </label> : <label className="field"><span>{secret ? "Replace file (optional)" : "Secret file"}</span>
        <input type="file" ref={fileInput} required={!secret} disabled={busy} />
        <small>{secret?.fileName ? `Saved file: ${secret.fileName}. Leave empty to keep it. ` : ""}Up to 2 MiB.</small>
      </label>}
      <fieldset className="vault-grants" disabled={busy}><legend>Sprites that may use this secret</legend>
        <small>Access is off until you choose a Sprite. Every participating Sprite needs access to use the secret in a team chat.</small>
        {sprites.length ? sprites.map(sprite => <label key={sprite.id}><input type="checkbox" checked={grants.includes(sprite.id)}
          onChange={event => setGrants(previous => event.target.checked ? [...previous, sprite.id] : previous.filter(id => id !== sprite.id))} />{sprite.name}</label>)
          : <small>You can grant access after creating your first Sprite.</small>}
      </fieldset>
    </div>
    {error && <p className="form-error" role="alert">{error}</p>}
    <footer className="form-footer"><button type="button" className="button button-secondary" disabled={busy} onClick={onClose}>Cancel</button>
      <button type="submit" className="button button-primary" disabled={busy}>{busy && <LoaderCircle size={14} className="spin" />} Save secret</button>
    </footer></form>
  </Modal>;
}

export function SecretsVault({ sprites, remoteSprites }: { sprites: Orbit[]; remoteSprites: RemoteSprite[] }) {
  const remote = useRemoteResources("secrets", remoteSprites);
  const [revision, setRevision] = useState(0);
  const [secrets, setSecrets] = useState<VaultSecret[]>([]);
  const [loading, setLoading] = useState(native);
  const [error, setError] = useState("");
  const [editing, setEditing] = useState<VaultSecret | "new" | null>(null);
  const [removing, setRemoving] = useState<VaultSecret | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [deleteError, setDeleteError] = useState("");
  useEffect(() => {
    if (!native) return;
    let active = true;
    setLoading(true); setError("");
    void api<VaultSecret[]>("list_vault_secrets").then(result => { if (active) setSecrets(result); })
      .catch(reason => { if (active) setError(errorText(reason)); }).finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [revision]);
  async function remove() {
    if (!removing || deleting) return;
    setDeleting(true); setDeleteError("");
    try { await api("delete_vault_secret", { secretId: removing.id }); setRemoving(null); setRevision(value => value + 1); }
    catch (reason) { setDeleteError(errorText(reason)); }
    finally { setDeleting(false); }
  }
  return <section aria-label="Secrets vault" className="secrets-vault">
    {!native ? <div className="surface-card"><KeyRound size={21} /><h3>Use the desktop app to manage secrets</h3>
      <p>The browser preview does not accept or store secret values.</p></div> : <>
      <button type="button" className="button button-primary" onClick={() => setEditing("new")}><Plus size={15} /> Add secret</button>
      {loading && <p className="resource-status" role="status"><LoaderCircle size={14} className="spin" /> Loading references…</p>}
      {error && <p className="form-error" role="alert">{error} <button className="button button-quiet" onClick={() => setRevision(value => value + 1)}>Try again</button></p>}
      {!loading && !error && !secrets.length && <div className="surface-card vault-empty"><KeyRound size={21} /><h3>No local secrets yet</h3>
        <p>Add a password, API key, or sensitive file. Sprites you select can use its name in code without seeing its value in chat.</p></div>}
      <div className="project-grid">{secrets.map(secret => {
        const names = sprites.filter(sprite => secret.spriteIds.includes(sprite.id)).map(sprite => sprite.name);
        return <article key={secret.id} className="surface-card vault-card">
          <div className="surface-card-title"><span>{secret.kind === "file" ? <FileKey2 size={18} /> : <KeyRound size={18} />} {secret.kind === "file" ? "Secret file" : "Secret text"}</span>
            <div className="resource-actions"><button className="icon-button" aria-label={`Edit ${secret.name}`} onClick={() => setEditing(secret)}><Pencil size={15} /></button>
              <button className="icon-button" aria-label={`Delete ${secret.name}`} onClick={() => { setDeleteError(""); setRemoving(secret); }}><Trash2 size={15} /></button></div></div>
          <h3>{secret.name}</h3><code>{secretReference(secret.name)}</code>
          {secret.kind === "file" && secret.fileName && <p>{secret.fileName}</p>}
          <p>{names.length ? `Shared with ${names.join(", ")}` : "No Sprites have access."}</p>
        </article>;
      })}</div>
      {remote.active && <section className="remote-vault" aria-labelledby="remote-vault-title">
        <h2 id="remote-vault-title">Remote secret references</h2>
        <p className="muted">Shared Sprites use their granted references on the host where the credentials are stored.</p>
        {remote.items.length > 0 && <div className="project-grid">
          {remote.items.map(({ key, item, sprites: [sprite] }) => <RemoteSecretCard key={key} secret={item} sprite={sprite} />)}
        </div>}
        {!remote.loading && !remote.error && !remote.items.length && <p className="muted">No references from online Sprites.</p>}
        <RemoteResourceControls kind="secrets" feed={remote} />
      </section>}
      {editing && <SecretForm key={editing === "new" ? "new" : editing.id} secret={editing === "new" ? undefined : editing} sprites={sprites}
        onClose={() => setEditing(null)} onSaved={() => { setEditing(null); setRevision(value => value + 1); }} />}
      {removing && <Modal title={`Delete ${removing.name}?`} subtitle="The saved value and all Sprite grants will be removed. Commands using this reference will no longer receive it."
        dismissible={!deleting} onClose={() => setRemoving(null)}>{deleteError && <p className="form-error" role="alert">{deleteError}</p>}
        <footer className="form-footer"><button className="button button-secondary" disabled={deleting} onClick={() => setRemoving(null)}>Cancel</button>
          <button className="button button-secondary danger-text" disabled={deleting} onClick={() => void remove()}>Delete secret</button></footer>
      </Modal>}
    </>}
    <details className="vault-guide"><summary>Using references</summary>
      <p>Tell your Sprite the reference name and what to do with it. An authorized command can use the environment variable, such as <code>$SOLAR_SECRET_DEPLOY_TOKEN</code> in a Unix shell or <code>$env:SOLAR_SECRET_DEPLOY_TOKEN</code> in PowerShell. A file reference contains a temporary file path.</p>
      <p>Choose Sprites you trust. Keep secret values out of chat, command text, and output.</p>
      <p>Commands using vault references always require sandboxing, even with Account access. They run on macOS and on Linux with Bubblewrap installed.</p>
    </details>
  </section>;
}
