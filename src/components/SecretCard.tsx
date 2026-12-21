import { useEffect, useRef, useState } from "react";
import { Eye, EyeOff, FileKey2, KeyRound, LoaderCircle, LockKeyhole, Pencil, Timer, Trash2 } from "lucide-react";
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

function CurrentCode({ secret, sprite }: { secret: Secret; sprite?: RemoteSprite }) {
  const [code, setCode] = useState("");
  const [seconds, setSeconds] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const request = useRef(0);
  const interval = useRef<number>(undefined);

  function hide() {
    request.current++;
    window.clearInterval(interval.current);
    setCode("");
    setBusy(false);
  }

  useEffect(() => {
    function visibility() { if (document.hidden) hide(); }
    window.addEventListener("blur", hide);
    document.addEventListener("visibilitychange", visibility);
    return () => {
      request.current++;
      window.clearInterval(interval.current);
      window.removeEventListener("blur", hide);
      document.removeEventListener("visibilitychange", visibility);
    };
  }, []);

  async function reveal() {
    const id = ++request.current;
    setError("");
    setBusy(true);
    // Reject a late reply across an OTP boundary rather than display an old code.
    const ends = (Math.floor(Date.now() / 30_000) + 1) * 30_000;
    try {
      const revision = "revision" in secret ? secret.revision : undefined;
      if (sprite && !revision) throw new Error();
      const value = sprite
        ? await api<string>("relay_remote_secret_code", { hostId: sprite.hostId, spriteId: sprite.spriteId,
            secretId: secret.id, revision })
        : await api<string>("vault_secret_code", { secretId: secret.id });
      if (id !== request.current || document.hidden) return;
      if (typeof value !== "string" || !/^(?:\d{6}|\d{8})$/.test(value)) throw new Error();
      if (Date.now() >= ends) {
        setError("The code expired. Select Show code to get a new one.");
        return;
      }
      const tick = () => {
        const left = Math.ceil((ends - Date.now()) / 1000);
        if (left <= 0) hide();
        else setSeconds(left);
      };
      setCode(value);
      interval.current = window.setInterval(tick, 250);
      tick();
    } catch {
      if (id === request.current) setError("Couldn’t get a current code. Refresh Secrets and try again.");
    } finally {
      if (id === request.current) setBusy(false);
    }
  }

  const label = code ? "Hide code" : "Show code";
  return <div className="secret-otp">
    <button type="button" className="button button-secondary button-small" aria-label={`${label} for ${secret.name}`}
      disabled={busy} onClick={() => code ? hide() : void reveal()}>
      {busy ? <LoaderCircle className="spin" size={14} /> : code ? <EyeOff size={14} /> : <Eye size={14} />}{label}
    </button>
    {code && <><strong>{code}</strong><small>{seconds}s left</small></>}
    {error && <p className="form-error" role="alert">{error}</p>}
  </div>;
}

export function SecretCard({ secret, sprite, sharedWith, hostOnly, onEdit, onDelete }: {
  secret: Secret;
  sprite?: RemoteSprite;
  sharedWith?: string[];
  hostOnly?: boolean;
  onEdit?: () => void;
  onDelete?: () => void;
}) {
  const { label, icon: Icon } = kinds[secret.kind] ?? kinds.text;
  const name = sprite ? `${secret.name} for ${sprite.name}` : secret.name;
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
    {sprite ? <div className="remote-secret-source"><RemoteResourceSource sprites={[sprite]} /></div> : <>
      {secret.kind === "file" && "fileName" in secret && secret.fileName && <p>{secret.fileName}</p>}
      <p>{sharedWith?.length ? `Shared with ${sharedWith.join(", ")}` : "No Sprites have access."}</p>
    </>}
    {hostOnly && <p>Shared across Sprites. Manage this secret on its host.</p>}
    {secret.kind === "otp" && onEdit && <CurrentCode secret={secret} sprite={sprite} />}
  </article>;
}
