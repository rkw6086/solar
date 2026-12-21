import { useEffect, useId, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api } from "../api";
import { errorText } from "../types";
import { useRelayProfiles, type RelayProfile } from "./relayProfiles";

function DeviceAccess({ kind, spriteId, relayId, name, disabled }: {
  kind: "terminal" | "browser";
  spriteId: string; relayId: string; name: string; disabled: boolean;
}) {
  const browser = kind === "browser";
  const label = browser ? "Browser" : "Terminal";
  const [access, setAccess] = useState<{ supported: boolean; enabled: boolean }>();
  const [confirm, setConfirm] = useState(false);
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState(false);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let current = true;
    setFailed(false);
    void api<{ supported: boolean; enabled: boolean }>(browser ? "relay_browser_access" : "relay_terminal_access", { relayId, spriteId })
      .then(result => { if (current) setAccess(result); })
      .catch(() => { if (current) setFailed(true); });
    return () => { current = false; };
  }, [spriteId, relayId, attempt, browser]);

  async function change(enabled: boolean) {
    setSaving(true);
    setFailed(false);
    try {
      const saved = await api<boolean>(browser ? "relay_set_browser_access" : "relay_set_terminal_access", { relayId, spriteId, enabled });
      setAccess({ supported: true, enabled: saved });
      setConfirm(false);
    } catch { setFailed(true); }
    finally { setSaving(false); }
  }

  if (access && !access.supported) return <small>{browser ? "Browser sharing is unavailable on this host." : "Terminal sharing requires a macOS or Linux host."}</small>;
  if (!access && !failed) return null;
  return <div className="sprite-device-access" role="group" aria-label={`${label} access for ${name}`}>
    <div>
      <strong>Remote {kind}</strong>
      {access && <small>{access.enabled ? "Enabled" : "Off"}</small>}
      {failed && <p className="inline-error" role="alert">Couldn’t verify {kind} access. Check again.</p>}
    </div>
    {failed ? <button className="button button-quiet" type="button" onClick={() => setAttempt(value => value + 1)}>Check again</button>
      : access?.enabled ? <button type="button" className="button button-secondary" disabled={saving || disabled}
        aria-label={`Disable ${kind} on ${name}`} onClick={() => void change(false)}>Disable {kind}</button>
      : !confirm && <button type="button" className="button button-secondary" disabled={saving || disabled}
        aria-label={`Enable ${kind} on ${name}`} onClick={() => setConfirm(true)}>Enable {kind}…</button>}
    {access && (confirm || access.enabled) && !failed && <div className="sprite-device-consent">
      {browser ? <p>Every user device paired to {name} can view and control this Sprite’s browser on this computer,
        including signed-in pages. Your personal browser windows stay separate.</p> :
        <p>Devices paired to {name} now or in the future can run shell commands as your user on this computer.
          The Interactive terminals setting under Shell access applies. Account access can expose blocked projects
          and credential files.</p>}
      {confirm && !access.enabled && <div className="button-row">
        <button type="button" className="button button-quiet" disabled={saving} onClick={() => setConfirm(false)}>Cancel</button>
        <button type="button" className="button button-secondary" disabled={saving || disabled}
          onClick={() => void change(true)}>Allow {kind} access</button>
      </div>}
    </div>}
  </div>;
}

interface TunnelGrant {
  supported: boolean;
  enabled: boolean;
  allHosts: boolean;
  allowedHosts: string[];
}

// Browser control and borrowing the host network are independent grants.
function TunnelAccess({ spriteId, relayId, name, disabled }: {
  spriteId: string; relayId: string; name: string; disabled: boolean;
}) {
  const scope = useId();
  const [grant, setGrant] = useState<TunnelGrant>();
  const [attempt, setAttempt] = useState(0);
  const [editing, setEditing] = useState(false);
  const [allHosts, setAllHosts] = useState(false);
  const [entries, setEntries] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    let current = true;
    setError("");
    void api<TunnelGrant>("relay_tunnel_access", { relayId, spriteId })
      .then(result => { if (current) setGrant(result); })
      .catch(() => { if (current) setError("Couldn’t verify browser tunnel access."); });
    return () => { current = false; };
  }, [spriteId, relayId, attempt]);

  if (grant && !grant.supported) return <small>Browser tunnels are unavailable on this host.</small>;
  if (!grant && !error) return null;
  const allowedHosts = allHosts ? grant?.allowedHosts ?? [] : [...new Set(entries.split(/[\s,]+/).filter(Boolean))];
  // The host enforces address and network policy, including DNS resolution.
  const issue = allowedHosts.length > 128 ? "Enter up to 128 hosts."
    : allowedHosts.some(entry => /[\\/?#@]/.test(entry) || /^[^:]*:[^:]*$/.test(entry) || entry.replace(/^\*\./, "").includes("*"))
      ? "Enter hostnames or IP addresses without URLs, paths or ports. Use *. only at the start of a hostname."
      : !allHosts && !allowedHosts.length ? "Add at least one host." : "";
  const busy = saving || disabled;
  async function save(next: TunnelGrant) {
    setSaving(true);
    setError("");
    try {
      const enabled = await api<boolean>("relay_set_tunnel_access", {
        spriteId, relayId, enabled: next.enabled, allHosts: next.allHosts, allowedHosts: next.allowedHosts,
      });
      setGrant({ ...next, enabled });
      setEditing(false);
    } catch (failure) {
      setError(errorText(failure));
    } finally { setSaving(false); }
  }
  return <div className="sprite-device-access" role="group" aria-label={`Browser tunnel for ${name}`}>
    <div>
      <strong>Browser tunnel</strong>
      {grant && <small role="status">{grant.enabled ? grant.allHosts ? "Enabled · All hosts"
        : `Enabled · ${grant.allowedHosts.length} allowed ${grant.allowedHosts.length === 1 ? "host" : "hosts"}` : "Off"}</small>}
    </div>
    {!grant ? <button className="button button-quiet" type="button" onClick={() => setAttempt(value => value + 1)}>Check again</button>
      : !editing && <div className="button-row">
        <button type="button" className="button button-secondary" disabled={busy}
          aria-label={`${grant.enabled ? "Edit" : "Enable"} browser tunnel on ${name}`} onClick={() => {
            setAllHosts(grant.allHosts);
            setEntries(grant.allowedHosts.join("\n"));
            setError("");
            setEditing(true);
          }}>{grant.enabled ? "Edit" : "Enable tunnel…"}</button>
        {grant.enabled && <button type="button" className="button button-secondary" disabled={busy}
          aria-label={`Disable browser tunnel on ${name}`} onClick={() => void save({ ...grant, enabled: false })}>Disable</button>}
      </div>}
    {grant && !editing && <div className="sprite-device-consent"><p>Let paired desktops browse through this computer’s network using a profile on their own device.</p></div>}
    {grant && editing && <fieldset className="sprite-device-consent tunnel-hosts" disabled={busy}>
      <legend>Which hosts can paired devices connect to?</legend>
      <label><input type="radio" name={scope} checked={!allHosts} onChange={() => setAllHosts(false)} />Allowed hosts</label>
      <label><input type="radio" name={scope} checked={allHosts} onChange={() => setAllHosts(true)} />All hosts</label>
      {!allHosts && <>
        <textarea aria-label="Allowed hostnames and IP addresses" aria-describedby={scope} spellCheck={false}
          autoComplete="off" rows={4} placeholder={"example.com\n*.example.com"} value={entries}
          onChange={event => { setEntries(event.target.value); setError(""); }} />
        <small id={scope}>Enter up to 128 hostnames or IP addresses, one per line. Include sign-in and resource hosts.
          {" "}*.example.com covers subdomains only. Add example.com separately.</small>
      </>}
      {issue && !!entries.trim() && <p className="inline-error" role="alert">{issue}</p>}
      <p>Rules apply to connection targets on web ports (HTTP 80 and 8080, HTTPS 443 and 8443). Loopback, link-local and cloud metadata addresses stay blocked.</p>
      <p className="tunnel-consent">Every user device paired with <bdi>{name}</bdi>, now or later, can connect to
        {" "}{allHosts ? "all reachable hosts, including the intranet" : "the listed hosts, including any internal sites"} through
        this computer. Only allow trusted desktops. Other apps on a connected desktop may be able to use its local proxy.</p>
      <p>Keep Solar running and this computer awake. Solar doesn’t copy your browser cookies or passwords.</p>
      <div className="button-row">
        <button type="button" className="button button-quiet" onClick={() => { setEditing(false); setError(""); }}>Cancel</button>
        <button type="button" className="button button-secondary" disabled={!!issue}
          onClick={() => void save({ ...grant, enabled: true, allHosts, allowedHosts })}>
          {grant.enabled ? "Save tunnel access" : "Allow browser tunnel"}
        </button>
      </div>
    </fieldset>}
    {error && <p className="inline-error" role="alert">{error}</p>}
  </div>;
}

function SharingToggle({ spriteId, relay }: { spriteId: string; relay: RelayProfile }) {
  const [shared, setShared] = useState<boolean>();
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let current = true;
    setError("");
    void api<boolean>("relay_sprite_sharing", { spriteId, relayId: relay.id }).then(value => {
      if (current) setShared(value);
    }).catch(failure => { if (current) setError(errorText(failure)); });
    return () => { current = false; };
  }, [spriteId, relay.id, attempt]);

  async function change(next: boolean) {
    setSaving(true);
    setError("");
    try {
      const saved = await api<boolean>("relay_set_sprite_sharing", { spriteId, relayId: relay.id, shared: next });
      setShared(saved ?? next);
    } catch (failure) { setError(errorText(failure)); }
    finally { setSaving(false); }
  }

  const name = relay.name ?? relay.url;
  return <li className="sprite-relay-row">
    <div><strong>{name}</strong>
      <small role="status">{savedStatus(shared, saving, !!error)}</small>
      {error && <p className="inline-error" role="alert">{error}</p>}
    </div>
    {shared === undefined && error ? <button type="button" className="button button-quiet" onClick={() => setAttempt(value => value + 1)}>Retry</button>
      : <button type="button" className="button button-secondary" disabled={shared === undefined || saving}
          aria-label={shared ? `Stop sharing with ${name}` : `Share with ${name}`}
          onClick={() => void change(!shared)}>{shared ? "Stop sharing" : "Share"}</button>}
    {shared && getCurrentWindow().label === "main" && <>
      <DeviceAccess kind="browser" spriteId={spriteId} relayId={relay.id} name={name} disabled={saving} />
      <TunnelAccess spriteId={spriteId} relayId={relay.id} name={name} disabled={saving} />
      <DeviceAccess kind="terminal" spriteId={spriteId} relayId={relay.id} name={name} disabled={saving} />
    </>}
  </li>;
}

function savedStatus(shared: boolean | undefined, saving: boolean, failed: boolean) {
  if (saving) return "Saving…";
  if (shared === undefined) return failed ? "Status unavailable" : "Checking…";
  return shared ? "Shared" : "Private";
}

export function SpriteRelaySharing({ spriteId, onConnections }: { spriteId: string; onConnections?: () => void }) {
  const { profiles, error, loaded, refresh } = useRelayProfiles();
  const paired = profiles.filter(relay => relay.paired);
  return <section className="orbit-settings-data sprite-relay-sharing">
    <h3>Relay sharing</h3>
    {paired.length ? <>
      <p>Paired devices can open this Sprite’s chats, memories and skills. For secrets granted only to this Sprite, paired users can reveal passwords and text, download files and generate one-time codes. Stopping access also unshares Teams that use this Sprite on that Relay.</p>
      <ul>{paired.map(relay => <SharingToggle key={JSON.stringify([spriteId, relay.id])} spriteId={spriteId} relay={relay} />)}</ul>
    </> : error ? <><p role="alert">{error}</p><button type="button" className="button button-secondary" onClick={refresh}>Retry</button></>
      : !loaded ? <p role="status">Checking Relay connections…</p> : <>
        <p>Pair a Relay in Connections to share this Sprite.</p>
        {onConnections && <button type="button" className="button button-secondary" onClick={onConnections}>Open Connections</button>}
      </>}
  </section>;
}
