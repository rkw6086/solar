import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import { Eye, EyeOff, File, LoaderCircle } from "lucide-react";
import { api } from "../api";
import { errorText, type Orbit, type RemoteSecretReference, type SecretKind } from "../types";
import { Modal } from "./Modal";
import { readAttachmentFile } from "./chatAttachmentFiles";
import { remoteResourceSource } from "./remoteResources";
import { remoteSpriteKey, type RemoteSprite } from "./remoteSprites";
import type { VaultSecret } from "./SecretsVault";
import "./projectForm.css";
import "./secretsVault.css";

type Destination =
  | { remote: false; sprites: Orbit[]; secret?: VaultSecret }
  | { remote: true; sprites: RemoteSprite[]; selected?: RemoteSprite; secret?: RemoteSecretReference };

const types: Record<SecretKind, string> = { text: "Text", file: "File", password: "Password", otp: "OTP" };
const safeRemoteErrors = new Set([
  "Enter a valid Base32 setup key or a 30-second otpauth://totp/ link.",
  "A vault entry already uses that name.",
  "This secret changed or is no longer available. Refresh Secrets and try again.",
  "Solar's secrets vault can hold up to 128 entries.",
  "Choose a file with an ordinary filename.",
  "Enter a text value of up to 64 KiB without null characters.",
  "This Sprite is unavailable on this Relay.",
]);

function destinationName(sprite: RemoteSprite) {
  return [...new Set([sprite.name, sprite.hostName, remoteResourceSource(sprite)])].filter(Boolean).join(" · ");
}

export function SecretDialog({ destination, deleting, onClose, onSaved }: {
  destination: Destination; deleting?: boolean; onClose: () => void; onSaved: () => void;
}) {
  const { secret } = destination;
  const [name, setName] = useState(secret?.name ?? "");
  const [kind, setKind] = useState<SecretKind>(secret?.kind ?? "text");
  const [grants, setGrants] = useState<string[]>(!destination.remote ? destination.secret?.spriteIds ?? [] : []);
  const [targetKey, setTargetKey] = useState(() => {
    if (!destination.remote) return "";
    const selected = destination.selected ?? (destination.sprites.length === 1 ? destination.sprites[0] : undefined);
    return selected ? remoteSpriteKey(selected) : "";
  });
  const target = destination.remote ? destination.sprites.find(item => remoteSpriteKey(item) === targetKey) : undefined;
  const unavailable = destination.remote && !target && !!targetKey;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [showPassword, setShowPassword] = useState(false);
  const [selectedFile, setSelectedFile] = useState("");
  const savedFile = destination.remote && !destination.secret?.canReveal ? undefined : secret?.fileName;
  const inputId = useId();
  const textInput = useRef<HTMLTextAreaElement>(null);
  const singleLine = useRef<HTMLInputElement>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  const saving = useRef(false);

  useEffect(() => {
    if (!showPassword) return;
    const mask = () => setShowPassword(false);
    window.addEventListener("blur", mask);
    document.addEventListener("visibilitychange", mask);
    return () => {
      window.removeEventListener("blur", mask);
      document.removeEventListener("visibilitychange", mask);
    };
  }, [showPassword]);

  function clearInputs() {
    setShowPassword(false);
    setSelectedFile("");
    for (const input of [textInput.current, singleLine.current, fileInput.current]) {
      if (input) input.value = "";
    }
  }
  function cancel() {
    if (saving.current) return;
    clearInputs();
    onClose();
  }

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (saving.current || (destination.remote && !target)) return;
    saving.current = true;
    setShowPassword(false);
    setBusy(true);
    setError("");
    try {
      const draft: { id?: string; name: string; kind: SecretKind; value?: string; dataBase64?: string; fileName?: string } =
        { id: secret?.id, name, kind };
      if (!deleting && kind !== "file") {
        const value = textInput.current?.value || singleLine.current?.value;
        if (value && new TextEncoder().encode(value).byteLength > 65536) {
          setError("Values can contain up to 64 KiB. For larger credentials, choose File.");
          return;
        }
        if (value) draft.value = value;
      } else if (!deleting) {
        const file = fileInput.current?.files?.[0];
        if (file) {
          if (!file.size || file.size > 2 * 1024 * 1024) {
            setError("Choose a nonempty file up to 2 MiB.");
            return;
          }
          const prepared = await readAttachmentFile(file).catch(() => null);
          if (!prepared) { setError("Couldn’t read the selected file. Choose it again."); return; }
          if (!fileInput.current) return;
          draft.dataBase64 = prepared.dataBase64;
          draft.fileName = prepared.name;
        }
      }
      if (destination.remote) {
        const revision = destination.secret?.revision;
        if (!target || (secret && !revision) || (deleting && !secret)) return;
        const change = deleting ? { action: "delete", id: secret?.id, revision } : { action: "save", ...draft, revision };
        await api("relay_remote_change_secret", { hostId: target.hostId, spriteId: target.spriteId, change });
      } else if (deleting) {
        await api("delete_vault_secret", { secretId: secret?.id });
      } else {
        await api("save_vault_secret", { draft: { ...draft, spriteIds: grants } });
      }
      clearInputs();
      onSaved();
    } catch (reason) {
      const message = errorText(reason);
      setError(!destination.remote || safeRemoteErrors.has(message) ? message
        : "Solar couldn’t confirm the change. Refresh Secrets before trying again.");
    } finally {
      saving.current = false;
      setBusy(false);
    }
  }

  const subtitle = destination.remote
    ? target ? destinationName(target) : "Choose the remote Sprite that will use this secret."
    : deleting ? "The saved value and all Sprite grants will be removed. Commands using this reference will no longer receive it."
    : "Save a value on this computer and choose which Sprites may use its reference.";
  const title = deleting ? `Delete ${name}?` : secret ? "Edit secret" : "Add a secret";
  return <Modal title={title} subtitle={subtitle} onClose={cancel} dismissible={!busy}>
    <form className="vault-form" autoComplete="off" onSubmit={event => void submit(event)}>
      {deleting && destination.remote && <p className="vault-notice">This permanently deletes the secret from the remote host. {target?.name} will lose access.</p>}
      {!deleting && <div className="form-body">
        {destination.remote && !destination.selected && <label className="field"><span>Remote Sprite</span>
          <select aria-label="Remote Sprite" data-dialog-initial-focus={!target || undefined} value={target ? targetKey : ""} required disabled={busy}
            onChange={event => { clearInputs(); setTargetKey(event.target.value); setError(""); }}>
            <option value="" disabled>Choose a Sprite</option>
            {destination.sprites.map(sprite => <option key={remoteSpriteKey(sprite)} value={remoteSpriteKey(sprite)}>{destinationName(sprite)}</option>)}
          </select>
        </label>}
        <label className="field"><span>Reference name</span>
          <input data-dialog-initial-focus required pattern="[A-Z][A-Z0-9_]{0,47}" maxLength={48} value={name} disabled={busy}
            autoComplete="off" autoCorrect="off" autoCapitalize="characters" spellCheck={false} placeholder="DEPLOY_TOKEN"
            onChange={event => setName(event.target.value.toUpperCase())} />
          <small>Start with a letter. Use only letters, numbers and underscores. Keep credentials out of the name.</small>
        </label>
        {!secret && <fieldset className="project-source" disabled={busy}><legend>Secret type</legend>
          {(Object.keys(types) as SecretKind[]).map(type => <label key={type}>
            <input type="radio" name="secret-kind" value={type} checked={kind === type}
              onChange={() => { clearInputs(); setKind(type); setError(""); }} />{types[type]}
          </label>)}
        </fieldset>}
        {kind === "file" ? <label className="field"><span>{secret ? "Replace file (optional)" : "Secret file"}</span>
          <span className="vault-file-picker">
            <File size={16} aria-hidden="true" />
            <span className="secret-file-name">{selectedFile || savedFile || "No file selected"}</span>
            <span className="button button-secondary button-small">Choose file</span>
            <input type="file" ref={fileInput} required={!secret} disabled={busy}
              onChange={event => setSelectedFile(event.target.files?.[0]?.name ?? "")} />
          </span>
          <small>{secret && "Leave empty to keep the saved file. "}Up to 2 MiB.</small>
        </label> : <div className="field">
          <label htmlFor={inputId}>{secret ? "Replace value (optional)" : kind === "otp" ? "OTP setup key or link" : kind === "password" ? "Password" : "Secret value"}</label>
          {kind === "text"
            ? <textarea id={inputId} ref={textInput} rows={3} className="vault-value" required={!secret} disabled={busy} spellCheck={false}
                autoComplete="off" autoCorrect="off" autoCapitalize="off" placeholder={secret ? "Leave empty to keep the saved value" : "Paste your secret here"} />
            : <div className={kind === "password" ? "vault-password" : undefined}>
              <input key={kind} id={inputId} type={kind === "password" && !showPassword ? "password" : "text"}
                className={kind === "otp" ? "vault-otp-key" : undefined} ref={singleLine} autoComplete="off"
                autoCorrect="off" autoCapitalize="off" spellCheck={false} required={!secret} disabled={busy}
                placeholder={secret ? "Leave empty to keep the saved value" : ""} />
              {kind === "password" && <button type="button" className="icon-button" disabled={busy}
                aria-label={showPassword ? "Hide password" : "Show password"} aria-controls={inputId}
                title={showPassword ? "Hide password" : "Show password"} onClick={() => setShowPassword(value => !value)}>
                {showPassword ? <EyeOff size={17} /> : <Eye size={17} />}
              </button>}
            </div>}
          <small>{kind === "otp" ? "Use a Base32 key of at least 16 characters or a 30-second otpauth://totp/ link. The Sprite receives only the current code."
            : "Up to 64 KiB. Use Show on the secret card to view the saved value."}</small>
        </div>}
        {destination.remote ? <p className="vault-notice">
          Solar encrypts this secret and stores it on {target ? `${target.name}’s host` : "the selected host"} for this Sprite alone.
          Paired users with access to this Sprite can view its passwords and text, download files and generate one-time codes.
        </p> : <fieldset className="vault-grants" disabled={busy}><legend>Sprites that may use this secret</legend>
          <small>Access is off until you choose a Sprite. Every participating Sprite needs access to use the secret in a team chat.</small>
          {grants.length === 1 && <small>If you share this Sprite, paired users can view this secret or get its current one-time code.</small>}
          {destination.sprites.length ? destination.sprites.map(sprite => <label key={sprite.id}><input type="checkbox" checked={grants.includes(sprite.id)}
            onChange={event => setGrants(previous => event.target.checked ? [...previous, sprite.id] : previous.filter(id => id !== sprite.id))} />{sprite.name}</label>)
            : <small>You can grant access after creating your first Sprite.</small>}
        </fieldset>}
      </div>}
      <p className="vault-notice">Changing secrets can interrupt affected tools.{!secret && " Adding the first secret may stop active tasks on the host."}</p>
      {(unavailable || error) && <p className="form-error" role="alert">{unavailable ? "Reconnect to this Sprite to continue." : error}</p>}
      <footer className="form-footer">
        <button type="button" className="button button-secondary" disabled={busy} onClick={cancel}>Cancel</button>
        <button type="submit" className={`button ${deleting ? "button-secondary danger-text" : "button-primary"}`}
          disabled={busy || (destination.remote && !target)}>{busy && <LoaderCircle size={14} className="spin" />}
          {deleting ? "Delete secret" : "Save secret"}</button>
      </footer>
    </form>
  </Modal>;
}
