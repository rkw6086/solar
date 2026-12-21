import { useEffect, useRef, useState } from "react";
import { Download, Eye, EyeOff, File, FileKey2, KeyRound, LoaderCircle, LockKeyhole, Pencil, Timer, Trash2 } from "lucide-react";
import { api } from "../api";
import type { RemoteSecretReference, SecretKind } from "../types";
import { RemoteResourceSource } from "./remoteResources";
import type { RemoteSprite } from "./remoteSprites";
import type { VaultSecret } from "./SecretsVault";
import "./secretsVault.css";

const kinds = {
  text: { label: "Secret text", icon: KeyRound },
  file: { label: "Secret file", icon: FileKey2 },
  password: { label: "Password", icon: LockKeyhole },
  otp: { label: "One-time code", icon: Timer },
} satisfies Record<SecretKind, unknown>;

type Secret = VaultSecret | RemoteSecretReference;
type Access = { secret: Secret; sprite?: RemoteSprite };

function FileDownload({ secret, sprite }: Access) {
  const [status, setStatus] = useState<"ready" | "busy" | "saved" | "exists" | "failed">("ready");
  async function download() {
    setStatus("busy");
    try {
      // File contents and the path chosen in the save dialog stay in native code.
      const saved = sprite
        ? await api<boolean>("relay_remote_download_secret", { hostId: sprite.hostId, spriteId: sprite.spriteId,
            secretId: secret.id, revision: "revision" in secret ? secret.revision : undefined })
        : await api<boolean>("download_vault_secret", { secretId: secret.id });
      setStatus(saved ? "saved" : "ready");
    } catch (error) {
      setStatus(error === "That file already exists. Choose a new name or another location." ? "exists" : "failed");
    }
  }
  return <div className="secret-actions">
    <div className="secret-filename"><File size={16} aria-hidden="true" />
      <bdi className="secret-file-name">{secret.fileName}</bdi>
    </div>
    <button type="button" className="button button-secondary button-small" disabled={status === "busy"}
      aria-label={`Download file for ${secret.name}`} onClick={() => void download()}>
      {status === "busy" ? <LoaderCircle className="spin" size={14} /> : <Download size={14} />}
      Download file
    </button>
    {status === "saved" && <small role="status">File saved</small>}
    {status === "exists" && <p className="form-error" role="alert">That file already exists. Choose a new name or another location.</p>}
    {status === "failed" && <p className="form-error" role="alert">Couldn’t save this file. Refresh Secrets and try again.</p>}
  </div>;
}

function SecretPreview({ secret, sprite }: Access) {
  const [open, setOpen] = useState(false);
  const [value, setValue] = useState("");
  const [seconds, setSeconds] = useState(0);
  const [error, setError] = useState("");
  const container = useRef<HTMLDivElement>(null);
  const { id: secretId, kind } = secret;
  const revision = "revision" in secret ? secret.revision : undefined;
  const code = kind === "otp";
  const remote = !!sprite;
  const hostId = sprite?.hostId;
  const spriteId = sprite?.spriteId;

  function hide() {
    setOpen(false);
    setValue("");
  }

  useEffect(() => {
    if (!open) return;
    let active = true;
    let timer: number;
    function dismiss() {
      active = false;
      window.clearTimeout(timer);
      hide();
    }
    function focus(event: FocusEvent) {
      const dialog = event.target instanceof Element && event.target.closest('[role="dialog"]');
      if (dialog && dialog !== container.current?.closest('[role="dialog"]')) dismiss();
    }
    async function read(retryRollover = true) {
      if (!active) return;
      if (document.hidden) return dismiss();
      const ends = (Math.floor(Date.now() / 30_000) + 1) * 30_000;
      try {
        const args = code ? { secretId } : { secretId, kind };
        const result = remote
          ? await api<string>(code ? "relay_remote_secret_code" : "relay_remote_reveal_secret", { hostId, spriteId, revision, ...args })
          : await api<string>(code ? "vault_secret_code" : "reveal_vault_secret", args);
        if (!active) return;
        if (document.hidden) return dismiss();
        if (typeof result !== "string" || !result) throw new Error();
        if (code) {
          const left = ends - Date.now();
          if (!/^(?:\d{6}|\d{8})$/.test(result) || left <= 0 || left > 30_000) throw new Error();
          const tick = (remaining = ends - Date.now()) => {
            if (remaining <= 0 || remaining > 30_000) {
              // Discard the expired code before requesting the next one.
              setValue("");
              void read();
              return;
            }
            setSeconds(Math.ceil(remaining / 1000));
            timer = window.setTimeout(tick, Math.min(remaining, 250));
          };
          tick(left);
        }
        setValue(result);
      } catch {
        if (!active) return;
        // The Relay can return or reject a code just after the period ends.
        // Retry once for the new period without displaying the stale reply.
        if (code && retryRollover && Date.now() >= ends) {
          void read(false);
          return;
        }
        dismiss();
        setError(code ? "Couldn’t get a current code. Refresh Secrets and try again."
          : "Couldn’t show this secret. Refresh Secrets and try again.");
      }
    }
    window.addEventListener("blur", dismiss);
    document.addEventListener("visibilitychange", dismiss);
    document.addEventListener("focusin", focus);
    void read();
    return () => {
      active = false;
      window.clearTimeout(timer);
      window.removeEventListener("blur", dismiss);
      document.removeEventListener("visibilitychange", dismiss);
      document.removeEventListener("focusin", focus);
    };
  }, [open, code, remote, hostId, spriteId, revision, secretId, kind]);

  const label = `${open ? "Hide" : "Show"} ${code ? "code" : kind}`;
  return <div ref={container} className={`secret-actions${code ? " secret-otp" : ""}`}>
    <button type="button" className="button button-secondary button-small" aria-label={`${label} for ${secret.name}`}
      aria-expanded={open} onClick={() => { setError(""); if (open) hide(); else setOpen(true); }}>
      {open && !value ? <LoaderCircle className="spin" size={14} /> : open ? <EyeOff size={14} /> : <Eye size={14} />}{label}
    </button>
    {open && value && (code ? <div className="secret-countdown">
      <strong>{value}</strong>
      <small role="timer">
        <svg aria-hidden="true" viewBox="0 0 20 20" width="18" height="18">
          <circle cx="10" cy="10" r="8" fill="none" stroke="currentColor" strokeWidth="2" opacity=".25" />
          <circle cx="10" cy="10" r="8" fill="none" stroke="currentColor" strokeWidth="2"
            pathLength="30" strokeDasharray="30" strokeDashoffset={30 - seconds} transform="rotate(-90 10 10)" />
        </svg>
        {seconds}s left
      </small>
    </div> : <pre className="secret-value" translate="no">{value}</pre>)}
    {error && <p className="form-error" role="alert">{error}</p>}
  </div>;
}

export function SecretCard({ secret, sprite, sharedWith, hostOnly, onEdit, onDelete }: Access & {
  sharedWith?: string[];
  hostOnly?: boolean;
  onEdit?: () => void;
  onDelete?: () => void;
}) {
  const { label, icon: Icon } = kinds[secret.kind] ?? kinds.text;
  const name = sprite ? `${secret.name} for ${sprite.name}` : secret.name;
  const reveal = !sprite || secret.kind === "otp" || ("canReveal" in secret && secret.canReveal === true);
  return <article className={`surface-card vault-card${sprite ? " remote-secret-card" : ""}`}>
    <div className="surface-card-title">
      <span><Icon size={18} aria-hidden="true" />{label}</span>
      {onEdit && onDelete && <div className="resource-actions">
        <button type="button" className="icon-button" aria-label={`Edit ${name}`} title="Edit secret" onClick={onEdit}><Pencil size={15} /></button>
        <button type="button" className="icon-button" aria-label={`Delete ${name}`} title="Delete secret" onClick={onDelete}><Trash2 size={15} /></button>
      </div>}
    </div>
    <h3>{secret.name}</h3>
    <code>SOLAR_SECRET_{secret.name}</code>
    {sprite ? <div className="remote-secret-source"><RemoteResourceSource sprites={[sprite]} /></div>
      : <p>{sharedWith?.length ? `Shared with ${sharedWith.join(", ")}` : "No Sprites have access."}</p>}
    {hostOnly && <p>Shared across Sprites. Manage this secret on its host.</p>}
    {onEdit && (!reveal ? <p>Update this Sprite’s host to {secret.kind === "file" ? "download files" : "show saved values"}.</p>
      : secret.kind === "file" ? <FileDownload secret={secret} sprite={sprite} />
      : <SecretPreview secret={secret} sprite={sprite} />)}
  </article>;
}
