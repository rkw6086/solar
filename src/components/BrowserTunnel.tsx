import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { ChevronDown, ExternalLink, LoaderCircle, Network, PanelTopOpen, Square, X } from "lucide-react";
import { api, native } from "../api";
import { errorText } from "../types";
import { Modal } from "./Modal";
import type { RemoteSprite } from "./remoteSprites";
import "./browserTunnel.css";

type Browser = { id: string; name: string; isDefault: boolean };
type Target = Pick<RemoteSprite, "hostId" | "spriteId">;
type Profile = { id: string; name: string; kind: "work" | "existing" };
type Profiles = { profiles: Profile[]; selectedId: string };
type BrowserTarget = Target & { browserId: string };
type Launch = BrowserTarget & { profileId: string; newName?: string; personalConfirmed?: boolean };
type Status = Partial<Target> & { active: boolean; browser?: string; personal?: boolean; error?: string };
type Picker = {
  browsers: Browser[];
  initial?: Profiles;
  error?: string;
};
type Session = {
  status: Status;
  pending?: "opening" | "stopping";
  error?: string;
  open: (request: Launch) => void;
  stop: () => void;
  dismiss: () => void;
};
const Tunnel = createContext<Session | null>(null);

// One desktop session lives outside a chat. Switching threads must neither
// retarget the connection nor hide the local stop button.
export function BrowserTunnelProvider({ children }: { children: ReactNode }) {
  const [status, setStatus] = useState<Status>({ active: false });
  const [pending, setPending] = useState<Session["pending"]>();
  const [error, setError] = useState("");
  const busy = useRef(false);
  const operation = useRef(0);
  const revision = useRef(0);
  const lastError = useRef<string | undefined>(undefined);
  const personal = useRef<string | undefined>(undefined);

  function receive(next: Status) {
    setStatus(next);
    if (personal.current && !next.active) {
      const message = next.error || "Browser tunnel disconnected.";
      setError(`${message} Quit and reopen ${personal.current} to browse normally.`);
    } else if (next.error && next.error !== lastError.current) setError(next.error);
    personal.current = next.active && next.personal ? next.browser || "your browser" : undefined;
    lastError.current = next.error;
  }

  useEffect(() => {
    if (!native) return;
    let reading = false;
    async function refresh() {
      if (busy.current || reading || document.hidden) return;
      reading = true;
      const token = revision.current;
      try {
        const next = await api<Status>("tunnel_status");
        if (token === revision.current && next) receive(next);
      } catch {
        if (token === revision.current && status.active) setError("Couldn’t check the browser connection. You can still stop it.");
      } finally { reading = false; }
    }
    void refresh();
    const interval = status.active ? setInterval(refresh, 4000) : undefined;
    document.addEventListener("visibilitychange", refresh);
    window.addEventListener("focus", refresh);
    return () => {
      revision.current++;
      clearInterval(interval);
      document.removeEventListener("visibilitychange", refresh);
      window.removeEventListener("focus", refresh);
    };
  }, [status.active]);

  // Wait until Rust has reserved the session before exposing Cancel. A Stop
  // sent while the native picker is still resolving would miss that session.
  useEffect(() => {
    if (pending !== "opening" || status.active) return;
    let disposed = false;
    let timer: ReturnType<typeof setTimeout>;
    const id = operation.current;
    async function check() {
      const next = await api<Status>("tunnel_status").catch(() => undefined);
      if (disposed || id !== operation.current || !busy.current) return;
      if (next?.active) receive(next);
      else timer = setTimeout(check, 500);
    }
    timer = setTimeout(check, 350);
    return () => { disposed = true; clearTimeout(timer); };
  }, [pending, status.active]);

  async function change(target?: Launch) {
    const cancelling = !target && pending === "opening" && status.active;
    if ((busy.current && !cancelling) || (target && status.active)) return;
    const id = ++operation.current;
    busy.current = true;
    revision.current++;
    setPending(target ? "opening" : "stopping");
    setError("");
    lastError.current = undefined;
    try {
      const next = target
        ? await api<Status>("tunnel_open", target)
        : await api<Status>("tunnel_stop");
      if (id !== operation.current) return;
      receive(next);
      if (target && !next.active && !next.error) setError("The browser did not connect. Check the host’s tunnel settings.");
    } catch (failure) {
      if (id !== operation.current) return;
      setError(errorText(failure));
      // The browser may have launched before an interrupted reply. Query its
      // state once, without ever replaying an open or stop command.
      const next = await api<Status>("tunnel_status").catch(() => undefined);
      if (next && id === operation.current) receive(next);
    } finally {
      if (id === operation.current) {
        busy.current = false;
        setPending(undefined);
      }
    }
  }

  return <Tunnel.Provider value={{ status, pending, error, dismiss: () => setError(""),
    open: request => void change(request), stop: () => void change() }}>
    {children}
  </Tunnel.Provider>;
}

export function BrowserTunnelStatus({ sprites }: { sprites: RemoteSprite[] }) {
  const session = useContext(Tunnel);
  const [showHelp, setShowHelp] = useState(false);
  useEffect(() => {
    if (session?.pending !== "opening") {
      setShowHelp(false);
      return;
    }
    const timer = window.setTimeout(() => setShowHelp(true), 5000);
    return () => window.clearTimeout(timer);
  }, [session?.pending]);
  if (!session) return null;
  const { status, pending, error, dismiss, stop } = session;
  const host = sprites.find(sprite => sprite.hostId === status.hostId && sprite.spriteId === status.spriteId);
  const label = pending === "opening" ? "Connecting browser…" : pending === "stopping" ? "Disconnecting…"
    : `${status.browser || "Browser"} via ${host?.hostName || host?.name || "remote host"}`;
  return <>
    {(pending || status.active) && <div className="tunnel-status">
      {pending ? <LoaderCircle size={14} className="spin" /> : <Network size={14} />}
      <span role="status" title={label}>{label}</span>
      {status.active && <button type="button" aria-label={pending === "opening" ? "Cancel browser connection" : "Stop browser tunnel"} disabled={pending === "stopping"}
        title={status.personal ? "Disconnect the tunnel. Quit and reopen your browser to browse normally." : undefined}
        onClick={stop}><Square size={11} /> {pending === "opening" ? "Cancel" : "Stop"}</button>}
    </div>}
    {showHelp && pending === "opening" && <div className="tunnel-alert" role="status">
      Still connecting. Check the browser for first-launch prompts and your desktop for a keyring or keychain prompt. You can cancel and try again.
    </div>}
    {error && <div className="tunnel-alert" role="alert">
      <span>{error}</span><button type="button" className="icon-button" aria-label="Dismiss browser tunnel notice" onClick={dismiss}><X size={15} /></button>
    </div>}
  </>;
}

export function BrowserTunnelButton({ sprite, online }: { sprite: RemoteSprite; online: boolean }) {
  const session = useContext(Tunnel);
  const [picker, setPicker] = useState<Picker>();
  const [checking, setChecking] = useState(false);
  const generation = useRef(0);
  const unavailable = !online || !!session?.status.active || !!session?.pending;
  useEffect(() => {
    setPicker(undefined);
    setChecking(false);
    return () => { generation.current++; };
  }, [sprite.hostId, sprite.spriteId, unavailable]);

  if (!session) return null;
  const host = sprite.hostName || `${sprite.name}’s computer`;
  const label = `Open browser through ${host}`;
  const hint = !online ? "Reconnect to the Sprite’s computer first."
    : session.status.active ? "Stop the active browser tunnel before opening another."
    : `${label} using the last profile for this Sprite. Use a trusted desktop.`;

  async function launch(choose: boolean) {
    if (unavailable || checking) return;
    const token = ++generation.current;
    setChecking(true);
    try {
      const browsers = await api<Browser[]>("tunnel_browsers");
      if (token !== generation.current || document.hidden) return;
      const browser = browsers.find(item => item.isDefault);
      if (choose || !browser) {
        setPicker({ browsers });
        return;
      }
      // Resolve an explicit local browser ID once. The system default could
      // change while the picker is open, and each browser has its own profiles.
      const target = { hostId: sprite.hostId, spriteId: sprite.spriteId, browserId: browser.id };
      const initial = await api<Profiles>("tunnel_profiles", target);
      if (token !== generation.current || document.hidden) return;
      const selected = initial.profiles.find(profile => profile.id === initial.selectedId);
      if (selected?.kind === "work") session?.open({ ...target, profileId: selected.id });
      else setPicker({ browsers, initial });
    } catch (failure) {
      if (token === generation.current) setPicker({ browsers: [], error: errorText(failure) });
    } finally {
      if (token === generation.current) setChecking(false);
    }
  }

  return <div className="tunnel-action" role="group" aria-label="Browser tunnel">
    <button type="button" aria-label={label} title={hint} disabled={unavailable || checking} onClick={() => void launch(false)}>
      {checking ? <LoaderCircle size={16} className="spin" /> : <PanelTopOpen size={16} />}
      <span>Browser</span>
    </button>
    <button type="button" aria-label="Choose a browser and profile" aria-haspopup="dialog" title="Choose a browser and profile"
      disabled={unavailable || checking} onClick={() => void launch(true)}><ChevronDown size={14} /></button>
    {!unavailable && picker && createPortal(<BrowserPicker picker={picker} sprite={sprite} host={host}
      onClose={() => setPicker(undefined)} onOpen={request => {
        setPicker(undefined);
        session.open(request);
      }} />, document.body)}
  </div>;
}

function BrowserPicker({ picker, sprite, host, onClose, onOpen }: {
  picker: Picker; sprite: RemoteSprite; host: string; onClose: () => void; onOpen: Session["open"];
}) {
  const { browsers, initial, error } = picker;
  const preferred = browsers.find(item => item.isDefault);
  const [browserId, setBrowserId] = useState(preferred?.id ?? browsers[0]?.id);
  const browser = browsers.find(item => item.id === browserId);
  return <Modal title="Browser and profile" subtitle={`${sprite.name} · Browse through ${host}`} onClose={onClose}>
    <div className="tunnel-picker">
      {error ? <p role="alert">{error}</p> : <>
        {!preferred && <p>Your default browser is unavailable for this connection. Solar can’t route Safari through this tunnel.</p>}
        {!browser ? <p>Install Firefox, Zen, Chrome, Edge or Brave on this computer and try again.</p> : <>
          <label className="field"><span>Browser</span>
            <select data-dialog-initial-focus value={browser.id} onChange={event => setBrowserId(event.target.value)}>
              {browsers.map(item => <option key={item.id} value={item.id}>{item.name}{item.isDefault && " (default)"}</option>)}
            </select>
          </label>
          <ProfilePicker key={browser.id} browser={browser} host={host} sprite={sprite}
            initial={browser === preferred ? initial : undefined} onClose={onClose} onOpen={onOpen} />
        </>}
      </>}
    </div>
  </Modal>;
}

function ProfilePicker({ browser, host, sprite, initial, onClose, onOpen }: {
  browser: Browser; host: string; sprite: RemoteSprite; initial?: Profiles; onClose: () => void; onOpen: Session["open"];
}) {
  const { hostId, spriteId } = sprite;
  const browserId = browser.id;
  const [data, setData] = useState(initial);
  const [error, setError] = useState("");
  const [choice, setChoice] = useState<string>();
  const [newName, setNewName] = useState("");
  const [confirmed, setConfirmed] = useState(false);
  useEffect(() => {
    if (initial) return;
    let current = true;
    void api<Profiles>("tunnel_profiles", { hostId, spriteId, browserId })
      .then(result => { if (current) setData(result); })
      .catch(failure => { if (current) setError(errorText(failure)); });
    return () => { current = false; };
  }, [hostId, spriteId, browserId, initial]);

  if (error) return <p role="alert">{error}</p>;
  if (!data) return <p role="status">Loading local profiles…</p>;
  const saved = data.profiles.find(profile => profile.id === data.selectedId);
  const profileId = choice ?? saved?.id ?? "";
  const selected = data.profiles.find(profile => profile.id === profileId);
  const work = data.profiles.filter(profile => profile.kind === "work");
  const existing = data.profiles.filter(profile => profile.kind === "existing");
  const create = profileId === "new";
  const name = newName.trim();
  const issue = !create ? "" : Array.from(name).length > 48 || /\p{Cc}/u.test(name)
    ? "Use up to 48 printable characters."
    : work.some(item => item.name.toLowerCase() === name.toLowerCase()) ? "Choose a different name or use the existing Solar profile." : "";
  const personal = selected?.kind === "existing";
  const ready = create ? !!name && !issue : selected?.kind === "work" || (personal && confirmed);
  return <form className="tunnel-profile" autoComplete="off" onSubmit={event => {
    event.preventDefault();
    if (!ready || document.hidden) return;
    onOpen({ hostId, spriteId, browserId, profileId,
      ...(create && { newName: name }), ...(personal && { personalConfirmed: true }) });
  }}>
    <label className="field"><span>Profile on this computer</span>
      <select value={profileId} onChange={event => { setChoice(event.target.value); setConfirmed(false); }}>
        {!saved && <option value="" disabled>Choose a profile…</option>}
        <optgroup label="Solar profiles">
          {work.map(profile => <option key={profile.id} value={profile.id}>{profile.name}</option>)}
          <option value="new">+ New Solar profile…</option>
        </optgroup>
        {!!existing.length && <optgroup label={`Existing ${browser.name} profiles`}>
          {existing.map(profile => <option key={profile.id} value={profile.id}>{profile.name}</option>)}
        </optgroup>}
      </select>
      {!existing.length && <small>Only Solar profiles are available for {browser.name} on this computer.</small>}
    </label>
    {!profileId && <p role="alert">The last profile is unavailable. Choose another to continue.</p>}
    {create && <label className="field"><span>New Solar profile name</span>
      <input autoFocus type="text" placeholder="Work" value={newName} spellCheck={false}
        onChange={event => setNewName(event.target.value)} />
      {issue && <small role="alert">{issue}</small>}
    </label>}
    {personal ? <div className="tunnel-personal">
      <p>Quit {browser.name} completely first. Your saved sign-ins and extensions may be active.
        Web traffic from all {browser.name} windows may go through <bdi>{host}</bdi>.</p>
      <p>Stop disconnects the tunnel and leaves {browser.name} running. Quit and reopen it to browse normally.</p>
      <label><input type="checkbox" checked={confirmed} onChange={event => setConfirmed(event.target.checked)} />
        <span>Use my existing <bdi>{selected.name}</bdi> profile this time</span></label>
    </div> : <p>Solar profiles keep their own sign-ins and history for this Sprite on this computer. Your usual windows and system network settings stay unchanged.</p>}
    <p className="tunnel-footnote">Solar remembers your profile choice here for each browser. Use a trusted desktop. Other local apps may be able to use the proxy while connected.</p>
    <div className="button-row">
      <button type="button" className="button button-quiet" onClick={onClose}>Cancel</button>
      <button type="submit" className="button button-primary" disabled={!ready}>
        <ExternalLink size={14} />{create ? "Create and open" : "Open browser"}
      </button>
    </div>
  </form>;
}
