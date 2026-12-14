import { FileKey2, KeyRound } from "lucide-react";
import type { RemoteSecretReference } from "../types";
import { RemoteResourceSource } from "./remoteResources";
import type { RemoteSprite } from "./remoteSprites";
import "./secretsVault.css";

export function secretReference(name: string) {
  return `SOLAR_SECRET_${name}`;
}

export function RemoteSecretCard({ secret, sprite }: { secret: RemoteSecretReference; sprite: RemoteSprite }) {
  const isFile = secret.kind === "file";
  const Icon = isFile ? FileKey2 : KeyRound;
  return <article className="surface-card vault-card remote-secret-card">
    <div className="surface-card-title"><span><Icon size={18} aria-hidden="true" />{isFile ? "Secret file" : "Secret text"}</span></div>
    <h3>{secret.name}</h3>
    <code>{secretReference(secret.name)}</code>
    <div className="remote-secret-source"><RemoteResourceSource sprites={[sprite]} /></div>
  </article>;
}
