import { useEffect, useRef, useState } from "react";
import { ArrowUpCircle, Box, LoaderCircle, Plus, RefreshCw, Server, X } from "lucide-react";
import { api, native } from "../api";
import { errorText, type Settings } from "../types";
import { Modal } from "./Modal";
import { useRelayProfiles } from "./relayProfiles";
import "./kubernetesOrbits.css";

type Scope = NonNullable<Settings["orbitClusters"]>[number];
type Discovery = { contexts: string[]; current: string | null; image: string | null };
type Workload = Scope & {
  name: string; image: string; uid: string; ready: boolean;
  helmManaged: boolean; upgradeAvailable: boolean; versionDiffers: boolean; needsPairing: boolean;
};
type Review = { operation: "upgrade" | "pair"; item: Workload } | { operation: "deploy" };

const same = (a: Scope, b: Scope) => a.context === b.context && a.namespace === b.namespace;
const scopeLabel = (s: Scope) => `${s.context} · ${s.namespace || "All namespaces"}`;
const imageLabel = (image: string) => {
  const tag = image.split("/").pop()?.replace(/^solar-orbit[:@]/, "") ?? image;
  return tag.startsWith("sha-") ? `Beta · ${tag.slice(4, 16)}` : tag;
};
const list = (scope: Scope) => api<Workload[]>("kubernetes_orbits", { context: scope.context, namespace: scope.namespace });

// Only previously selected scopes are eligible for a background check. No timer
// and no automatic writes. A review always reloads the selected deployment.
export function useOrbitUpgrades(settings: Settings) {
  const key = JSON.stringify(settings.onboardingComplete ? settings.orbitClusters ?? [] : []);
  const [offers, setOffers] = useState<Workload[]>([]);
  const [review, setReview] = useState<Scope>();
  useEffect(() => {
    let current = true;
    const scopes = JSON.parse(key) as Scope[];
    setOffers([]);
    if (!native || !scopes.length) return;
    async function inspect() {
      const cluster = await api<Discovery>("kubernetes_contexts");
      if (!cluster?.image) return;
      const found = new Map<string, Workload>();
      for (const scope of scopes) {
        if (!current) return;
        if (!cluster.contexts.includes(scope.context)) continue;
        try {
          for (const row of await list(scope)) {
            if (row.upgradeAvailable) found.set(row.uid, row);
          }
        } catch { /* An offline cluster must not block startup or hide other offers. */ }
      }
      if (current) setOffers([...found.values()]);
    }
    void inspect().catch(() => {});
    return () => { current = false; };
  }, [key]);
  return {
    offers, review, setReview,
    dismiss: () => setOffers([]),
    reviewed: (scope: Scope) => setOffers(rows => rows.filter(row =>
      row.context !== scope.context || (scope.namespace && row.namespace !== scope.namespace))),
  };
}

type Props = {
  upgrades: ReturnType<typeof useOrbitUpgrades>;
  watched: Scope[];
  onSave: (watched: Scope[]) => Promise<void>;
};

export function KubernetesOrbits(props: Props) {
  const [discovery, setDiscovery] = useState<Discovery>();
  const [error, setError] = useState("");
  const [reload, setReload] = useState(0);
  useEffect(() => {
    if (!native) return;
    let current = true;
    setError("");
    void api<Discovery>("kubernetes_contexts")
      .then(data => { if (current) setDiscovery(data); })
      .catch(reason => { if (current) setError(errorText(reason)); });
    return () => { current = false; };
  }, [reload]);
  if (!error && !discovery?.contexts.length && !props.watched.length) return null;
  return <>
    <hr className="connections-divider" aria-hidden="true" />
    <section className="surface-card kube-panel" aria-labelledby="kube-title">
      <div className="relay-pairing-header">
        <span className="provider-symbol"><Server size={21} /></span>
        <div><h2 id="kube-title">Kubernetes Orbits</h2>
          <p>Run an Orbit in your own cluster and manage it from any paired device.</p></div>
        <button type="button" className="icon-button" title="Reload contexts" aria-label="Reload Kubernetes contexts"
          onClick={() => setReload(n => n + 1)}><RefreshCw size={16} /></button>
      </div>
      {error && <div className="form-error" role="alert">{error}</div>}
      {discovery?.contexts.length ? <ClusterPanel key={JSON.stringify(discovery)} {...props} discovery={discovery} />
        : !error && <p>No contexts found. Check kubectl and your kubeconfig, then reload.</p>}
      {props.watched.length > 0 && <div className="kube-watches">
        <small>Checked at startup</small>
        {props.watched.map(scope => <button key={JSON.stringify(scope)} type="button" className="button button-quiet"
          title="Stop checking this scope at startup" aria-label={`Stop checking ${scopeLabel(scope)} at startup`}
          onClick={() => void props.onSave(props.watched.filter(s => !same(scope, s)))}>
          {scopeLabel(scope)} <X size={13} /></button>)}
      </div>}
    </section>
  </>;
}

function ClusterPanel({ discovery, upgrades, watched, onSave }: Props & { discovery: Discovery }) {
  const profiles = useRelayProfiles();
  const owners = profiles.profiles.filter(profile => profile.paired && profile.role === "owner");
  const [relay, setRelay] = useState("");
  const owner = owners.find(p => p.id === relay);
  const [context, setContext] = useState(discovery.current || discovery.contexts[0]);
  const [namespace, setNamespace] = useState("");
  const [name, setName] = useState("");
  const [rows, setRows] = useState<Workload[]>();
  const [busy, setBusy] = useState("");
  const [review, setReview] = useState<Review>();
  const [error, setError] = useState("");
  const [message, setMessage] = useState("");
  const [watch, setWatch] = useState(true);
  const generation = useRef(0);
  const section = useRef<HTMLDivElement>(null);
  const scope = { context, namespace: namespace.trim() };
  const image = discovery.image;
  const target = review && review.operation !== "deploy" ? review.item : undefined;
  const deploying = review?.operation !== "upgrade";
  const action = review?.operation === "pair" ? "Finish pairing" : deploying ? "Deploy Orbit" :
    target?.upgradeAvailable ? "Upgrade Orbit" : "Change image";
  const alreadyWatched = (s: Scope) => watched.some(item => item.context === s.context && (!item.namespace || same(item, s)));
  function clear() {
    generation.current++;
    setBusy(""); setRows(undefined); setError(""); setMessage("");
  }
  async function scan(selected: Scope) {
    clear();
    const id = generation.current;
    setBusy("Looking for Orbit deployments…");
    try {
      const result = await list(selected);
      if (generation.current !== id) return;
      setRows(result);
      upgrades.reviewed(selected);
    } catch (failure) {
      if (generation.current === id) setError(errorText(failure));
    } finally {
      if (generation.current === id) setBusy("");
    }
  }
  const requested = upgrades.review;
  useEffect(() => {
    if (!requested) return;
    upgrades.setReview(undefined);
    section.current?.scrollIntoView({ block: "nearest" });
    if (!discovery.contexts.includes(requested.context)) {
      setError("The requested Kubernetes context is no longer configured."); return;
    }
    setContext(requested.context); setNamespace(requested.namespace);
    void scan(requested);
  }, [requested]);

  function open(value: Review) {
    setReview(value); setWatch(true); setRelay(owners.length === 1 ? owners[0].id : ""); setError(""); setMessage("");
  }
  async function apply() {
    if (!image || !review || busy) return;
    const selected = target ?? scope;
    const deployment = target?.name ?? name.trim();
    if (!selected.namespace || !deployment || (deploying && !owner)) return;
    setError("");
    setBusy(deploying ? "Waiting for the rollout and Relay pairing…" : "Waiting for the new Orbit to be ready…");
    try {
      const args = { context: selected.context, namespace: selected.namespace, name: deployment };
      const updated = review.operation === "upgrade"
        ? await api<Workload>("kubernetes_upgrade_orbit", { ...args, uid: review.item.uid, image: review.item.image })
        : await api<Workload>("kubernetes_deploy_orbit", { ...args, relayId: owner!.id, uid: target?.uid ?? null });
      setRows(previous => [updated, ...(previous ?? []).filter(row => row.uid !== updated.uid)]);
      setMessage(deploying
        ? `${updated.name} is paired. Open its Orbit settings to connect a model.`
        : `${updated.name} is running ${imageLabel(updated.image)}.`);
      setReview(undefined);
      setName("");
      if (deploying && watch && !alreadyWatched(selected)) {
        await onSave([...watched, { context: selected.context, namespace: selected.namespace }]);
      }
    } catch (failure) {
      const message = errorText(failure);
      if (deploying && message.includes("could not confirm that every device")
        && window.confirm(`${message}\n\nContinue anyway?`)) {
        try {
          const updated = await api<Workload>("kubernetes_deploy_orbit", {
            context: selected.context, namespace: selected.namespace, name: deployment,
            relayId: owner!.id, uid: target?.uid ?? null, continueUnknown: true,
          });
          setRows(previous => [updated, ...(previous ?? []).filter(row => row.uid !== updated.uid)]);
          setMessage(`${updated.name} is paired. Open its Orbit settings to connect a model.`);
          setReview(undefined);
          setName("");
          return;
        } catch (retryFailure) { setError(errorText(retryFailure)); return; }
      }
      setError(message);
    } finally { setBusy(""); }
  }

  return <div ref={section} className="kube-body">
    {image ? <div className="kube-image" title={image}><Box size={15} /> This build · {imageLabel(image)}</div>
      : <p>Install an official Solar release or beta to deploy its matching image.</p>}
    <small>Checks use your kubectl login and may look up pinned image digests on GitHub’s container registry.</small>
    <div className="kube-controls">
      <label className="field"><span>Context</span>
        <select value={context} onChange={e => { clear(); setContext(e.target.value); }}>
          {discovery.contexts.map(value => <option value={value} key={value}>{value}</option>)}
        </select>
      </label>
      <label className="field"><span>Namespace</span>
        <input value={namespace} placeholder="All namespaces" spellCheck={false}
          onChange={e => { clear(); setNamespace(e.target.value); }} />
      </label>
      <button type="button" className="button button-secondary" disabled={!!busy} onClick={() => void scan(scope)}>
        <RefreshCw size={14} /> Find Orbits
      </button>
      {image && <button type="button" className="button button-primary" disabled={!!busy}
        onClick={() => open({ operation: "deploy" })}><Plus size={15} /> New Orbit</button>}
    </div>
    {busy && !review && <p role="status"><LoaderCircle className="spin" size={14} /> {busy}</p>}
    {message && <p role="status" className="kube-success">{message}</p>}
    {!review && error && <div className="form-error" role="alert">{error}</div>}
    {rows && <div className="kube-workloads">
      {rows.length === 0 && <p>No Solar Orbit deployments found in {scopeLabel(scope)}.</p>}
      {rows.map(row => <div className="kube-workload" key={row.uid}>
        <div>
          <strong>{row.name}</strong>
          <small title={row.image}>{row.namespace} · {imageLabel(row.image)} · {row.needsPairing ? "Pairing pending" : row.ready ? "Ready" : "Starting"}{row.helmManaged && " · Helm"}</small>
        </div>
        {row.versionDiffers && image && <button className="button button-secondary" type="button"
          onClick={() => open({ operation: "upgrade", item: row })}>
          <ArrowUpCircle size={14} /> {row.upgradeAvailable ? "Upgrade" : "Review image"}</button>}
        {row.needsPairing && row.image === image && <button className="button button-secondary" type="button"
          onClick={() => open({ operation: "pair", item: row })}>Finish pairing</button>}
      </div>)}
      {image && !alreadyWatched(scope) && <button type="button" className="button button-quiet" onClick={() =>
        void onSave([...watched.filter(s => s.context !== context || !!scope.namespace), scope])}>
        Check {scopeLabel(scope)} for upgrades at startup</button>}
    </div>}
    {review && <Modal title={action} subtitle={scopeLabel(target ?? scope)} dismissible={!busy}
      onClose={() => { setReview(undefined); setError(""); }}>
      <form onSubmit={event => { event.preventDefault(); void apply(); }}>
        <div className="form-body kube-review">
          {review.operation === "deploy" && <>
            <label className="field"><span>Deployment name</span>
              <input required maxLength={52} value={name} placeholder="research-orbit" data-dialog-initial-focus
                spellCheck={false} pattern="[a-z0-9]([a-z0-9\-]*[a-z0-9])?" disabled={!!busy}
                onChange={e => setName(e.target.value)} />
              <small>Use lowercase letters, digits and hyphens.</small>
            </label>
            <label className="field"><span>Existing namespace</span>
              <input required value={namespace} placeholder="default" spellCheck={false} disabled={!!busy}
                onChange={e => { setNamespace(e.target.value); setRows(undefined); }} />
            </label>
          </>}
          {target && <strong>{target.name}</strong>}
          {deploying ? <>
            <label className="field"><span>Relay</span>
              <select value={owner?.id ?? ""} required disabled={!!busy || !owners.length} onChange={e => setRelay(e.target.value)}>
                {!owner && <option value="">Select a Relay</option>}
                {owners.map(p => <option value={p.id} key={p.id}>{p.name || p.url}</option>)}
              </select>
              {!owners.length && <small>Use the desktop that owns a connected Relay for initial enrollment.</small>}
            </label>
            <p>{target ? "Complete enrollment using the original Relay." : "This creates one Deployment and a 10 GiB persistent volume claim."} The cluster must be able to reach your Relay. All paired devices can control this Orbit.</p>
            {!alreadyWatched(target ?? scope) && <label className="container-check"><input type="checkbox" checked={watch}
              disabled={!!busy} onChange={e => setWatch(e.target.checked)} /> Check this namespace for upgrades at startup</label>}
          </> : target && <>
            <p>Replacing the image restarts this Orbit. Let active work finish first. Its volume and deployment settings stay in place.</p>
            {!target.upgradeAvailable && <p className="kube-warning">The images differ. Solar cannot tell which one is newer. This may downgrade the Orbit or switch release channels.</p>}
            {target.helmManaged && <p className="kube-warning">Helm manages this Deployment. Update your chart values too, or the next Helm rollout may undo this change.</p>}
            <small>Current image</small><code>{target.image}</code>
          </>}
          <small>Target image</small><code>{image}</code>
          <p>Solar uses kubectl and the selected context’s credentials. Your login plugin may prompt you to sign in.</p>
          {busy && <p role="status"><LoaderCircle className="spin" size={14} /> {busy}</p>}
          {error && <div className="form-error" role="alert">{error}</div>}
        </div>
        <div className="form-footer">
          <button type="button" disabled={!!busy} className="button button-quiet" onClick={() => { setReview(undefined); setError(""); }}>Cancel</button>
          <button type="submit" disabled={!!busy || (deploying && !owner)} className="button button-primary">{action}</button>
        </div>
      </form>
    </Modal>}
  </div>;
}
