import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { LockKeyhole, Plus } from "lucide-react";
import type { RemoteSecretReference } from "../types";
import { Modal } from "./Modal";
import { useMobileDialogHistory } from "./mobileNavigation";
import { remoteResourceSource, RemoteResourceControls, useRemoteResources } from "./remoteResources";
import type { RemoteOrbit } from "./remoteOrbits";
import { SecretCard } from "./SecretCard";
import { SecretDialog } from "./SecretDialog";

type Dialog = { selected?: RemoteOrbit; secret?: RemoteSecretReference; deleting?: boolean };

export function RemoteSecrets({ orbits, target, mobile }: {
  orbits: RemoteOrbit[]; target?: RemoteOrbit; mobile?: boolean;
}) {
  const feed = useRemoteResources("secrets", orbits, target);
  const [dialog, setDialog] = useState<Dialog>();
  const close = useMobileDialogHistory(!!dialog && !!mobile, () => setDialog(undefined));
  useEffect(() => {
    if (!feed.active) setDialog(undefined);
  }, [feed.active]);
  if (!feed.active) return null;
  const choices = orbits.filter(orbit => feed.secretAccess(orbit) === true);
  const unsupported = orbits.some(orbit => feed.secretAccess(orbit) === false);
  const add = choices.length > 0 && <button type="button" className="button button-secondary" disabled={feed.loading}
    onClick={() => setDialog({ selected: target })}><Plus size={15} />{target ? "Add secret" : "Add remote secret"}</button>;
  return <section aria-label="Remote secret references" className={mobile ? "mobile-resource-feed" : "remote-vault"}>
    {target ? <div className="remote-vault-actions">{add}</div> : <>
      <div className="remote-vault-heading"><h2>Remote secrets</h2>{add}</div>
      <p className="muted">Each Orbit uses its references on the host where the credentials are stored.</p>
    </>}
    {unsupported && <p className="muted">Update {target ? "this Orbit’s host" : "older Orbit hosts"} to manage secrets remotely.</p>}
    {feed.items.length > 0 && <div className={target ? "remote-vault-stack" : "project-grid"}>
      {feed.items.map(({ key, item, orbits: [orbit] }) => {
        const enabled = !feed.loading && feed.secretAccess(orbit) && !!item.revision;
        return <SecretCard key={JSON.stringify([key, item.revision])} secret={item} orbit={orbit}
          hostOnly={feed.secretAccess(orbit) && !item.revision}
          onEdit={enabled ? () => setDialog({ selected: orbit, secret: item }) : undefined}
          onDelete={enabled ? () => setDialog({ selected: orbit, secret: item, deleting: true }) : undefined} />;
      })}
    </div>}
    {!feed.loading && !feed.error && !feed.items.length && <p className="muted">
      {target ? "No secrets for this Orbit yet." : "No references from online Orbits."}
    </p>}
    <RemoteResourceControls kind="secrets" feed={feed} />
    {dialog && createPortal(<SecretDialog destination={{ remote: true, orbits: choices, selected: dialog.selected, secret: dialog.secret }}
      deleting={dialog.deleting} onClose={() => close()} onSaved={() => close(feed.refresh)} />,
      (mobile && document.querySelector(".mobile-companion")) || document.body)}
  </section>;
}

export function RemoteSecretsButton({ orbit }: { orbit: RemoteOrbit }) {
  const [open, setOpen] = useState(false);
  return <>
    <button type="button" className="icon-button" aria-haspopup="dialog" aria-label="Secrets" title="Manage Orbit secrets"
      disabled={!orbit.online} onClick={() => setOpen(true)}><LockKeyhole size={17} /></button>
    {open && createPortal(<Modal title={`${orbit.name}’s secrets`} subtitle={remoteResourceSource(orbit)} onClose={() => setOpen(false)}>
      {orbit.online ? <RemoteSecrets orbits={[orbit]} target={orbit} />
        : <p className="vault-notice">Reconnect this Orbit to manage its secrets.</p>}
    </Modal>, document.body)}
  </>;
}
