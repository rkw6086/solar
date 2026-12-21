import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { LockKeyhole, Plus } from "lucide-react";
import type { RemoteSecretReference } from "../types";
import { Modal } from "./Modal";
import { useMobileDialogHistory } from "./mobileNavigation";
import { remoteResourceSource, RemoteResourceControls, useRemoteResources } from "./remoteResources";
import type { RemoteSprite } from "./remoteSprites";
import { SecretCard } from "./SecretCard";
import { SecretDialog } from "./SecretDialog";

type Dialog = { selected?: RemoteSprite; secret?: RemoteSecretReference; deleting?: boolean };

export function RemoteSecrets({ sprites, target, mobile }: {
  sprites: RemoteSprite[]; target?: RemoteSprite; mobile?: boolean;
}) {
  const feed = useRemoteResources("secrets", sprites, target);
  const [dialog, setDialog] = useState<Dialog>();
  const close = useMobileDialogHistory(!!dialog && !!mobile, () => setDialog(undefined));
  useEffect(() => {
    if (!feed.active) setDialog(undefined);
  }, [feed.active]);
  if (!feed.active) return null;
  const choices = sprites.filter(sprite => feed.secretAccess(sprite) === true);
  const unsupported = sprites.some(sprite => feed.secretAccess(sprite) === false);
  const add = choices.length > 0 && <button type="button" className="button button-secondary" disabled={feed.loading}
    onClick={() => setDialog({ selected: target })}><Plus size={15} />{target ? "Add secret" : "Add remote secret"}</button>;
  return <section aria-label="Remote secret references" className={mobile ? "mobile-resource-feed" : "remote-vault"}>
    {target ? <div className="remote-vault-actions">{add}</div> : <>
      <div className="remote-vault-heading"><h2>Remote secrets</h2>{add}</div>
      <p className="muted">Each Sprite uses its references on the host where the credentials are stored.</p>
    </>}
    {unsupported && <p className="muted">Update {target ? "this Sprite’s host" : "older Sprite hosts"} to manage secrets remotely.</p>}
    {feed.items.length > 0 && <div className={target ? "remote-vault-stack" : "project-grid"}>
      {feed.items.map(({ key, item, sprites: [sprite] }) => {
        const enabled = !feed.loading && feed.secretAccess(sprite) && !!item.revision;
        return <SecretCard key={JSON.stringify([key, item.revision])} secret={item} sprite={sprite}
          hostOnly={feed.secretAccess(sprite) && !item.revision}
          onEdit={enabled ? () => setDialog({ selected: sprite, secret: item }) : undefined}
          onDelete={enabled ? () => setDialog({ selected: sprite, secret: item, deleting: true }) : undefined} />;
      })}
    </div>}
    {!feed.loading && !feed.error && !feed.items.length && <p className="muted">
      {target ? "No secrets for this Sprite yet." : "No references from online Sprites."}
    </p>}
    <RemoteResourceControls kind="secrets" feed={feed} />
    {dialog && createPortal(<SecretDialog destination={{ remote: true, sprites: choices, selected: dialog.selected, secret: dialog.secret }}
      deleting={dialog.deleting} onClose={() => close()} onSaved={() => close(feed.refresh)} />,
      (mobile && document.querySelector(".mobile-companion")) || document.body)}
  </section>;
}

export function RemoteSecretsButton({ sprite }: { sprite: RemoteSprite }) {
  const [open, setOpen] = useState(false);
  return <>
    <button type="button" className="icon-button" aria-haspopup="dialog" aria-label="Secrets" title="Manage Sprite secrets"
      disabled={!sprite.online} onClick={() => setOpen(true)}><LockKeyhole size={17} /></button>
    {open && createPortal(<Modal title={`${sprite.name}’s secrets`} subtitle={remoteResourceSource(sprite)} onClose={() => setOpen(false)}>
      {sprite.online ? <RemoteSecrets sprites={[sprite]} target={sprite} />
        : <p className="vault-notice">Reconnect this Sprite to manage its secrets.</p>}
    </Modal>, document.body)}
  </>;
}
