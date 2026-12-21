import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { ExternalLink, LoaderCircle, Network, Power, X } from "lucide-react";
import { api, native } from "../api";
import { errorText } from "../types";
import type { RemoteSprite } from "./remoteSprites";

type Target = Pick<RemoteSprite, "hostId" | "spriteId">;
type Browser = { id: string; name: string; isDefault: boolean };
type Choices = { supported: boolean; browsers: Browser[] };
type Status = Partial<Target> & {
  active: boolean; connecting: boolean; browserName?: string; spriteName?: string; error?: string;
};
type Session = {
  status?: Status;
  pending?: "starting" | "stopping";
  error: string;
  start: (target: Target, browser: string) => void;
  stop: () => void;
};

const Vpn = createContext<Session | null>(null);
const running = (state?: Status) => !!(state?.active || state?.connecting);

export function AndroidVpnProvider({ children }: { children: ReactNode }) {
  if (!native || !/Android/i.test(navigator.userAgent)) return children;
  return <PhoneSession>{children}</PhoneSession>;
}

// One VPN belongs to the phone. Navigating to another Sprite must never
// redirect it or remove the local disconnect action, even if the Relay drops.
function PhoneSession({ children }: { children: ReactNode }) {
  const [status, setStatus] = useState<Status>();
  const [pending, setPending] = useState<Session["pending"]>();
  const [error, setError] = useState("");
  const busy = useRef<Session["pending"]>(undefined);
  const revision = useRef(0);
  const lastError = useRef<string | undefined>(undefined);
  const watch = running(status) || !!pending;

  function receive(next: Status) {
    setStatus(next);
    if (next.error && next.error !== lastError.current) {
      setError([next.spriteName, next.error].filter(Boolean).join(" · "));
    }
    lastError.current = next.error;
  }

  useEffect(() => {
    let disposed = false;
    let reading = false;
    async function refresh() {
      if (document.hidden || reading || busy.current === "stopping") return;
      reading = true;
      const current = revision.current;
      try {
        const next = await api<Status>("android_vpn_status");
        if (!disposed && next && revision.current === current && (!busy.current || running(next))) receive(next);
      } catch {
        if (!disposed && revision.current === current && watch) setError("Can’t check VPN status. You can still turn it off.");
      } finally { reading = false; }
    }
    void refresh();
    const interval = watch ? setInterval(refresh, 2000) : undefined;
    document.addEventListener("visibilitychange", refresh);
    window.addEventListener("focus", refresh);
    return () => {
      disposed = true;
      clearInterval(interval);
      document.removeEventListener("visibilitychange", refresh);
      window.removeEventListener("focus", refresh);
    };
  }, [watch]);

  async function change(start?: Target & { browser: string }) {
    if (start ? busy.current || running(status) : busy.current === "stopping" || !running(status)) return;
    const id = ++revision.current;
    busy.current = start ? "starting" : "stopping";
    setPending(busy.current);
    setError("");
    lastError.current = undefined;
    try {
      const next = start
        ? await api<Status>("android_vpn_start", start)
        : await api<Status>("android_vpn_stop", { hostId: status?.hostId, spriteId: status?.spriteId });
      if (id !== revision.current) return;
      receive(next);
      if (start && !running(next) && !next.error) setError("Browser VPN didn’t connect. Check the host’s tunnel settings.");
    } catch (failure) {
      if (id !== revision.current) return;
      setError(errorText(failure));
      // A command may have completed before the reply failed. Never replay it.
      const next = await api<Status>("android_vpn_status").catch(() => undefined);
      if (next && id === revision.current) receive(next);
    } finally {
      if (id === revision.current) {
        ++revision.current;
        busy.current = undefined;
        setPending(undefined);
      }
    }
  }

  const stop = () => void change();
  const stopping = pending === "stopping";
  return <Vpn.Provider value={{ status, pending, error, start: (target, browser) => void change({ ...target, browser }), stop }}>
    {running(status) && <div className="mobile-vpn-strip">
      {status?.connecting || stopping ? <LoaderCircle className="spin" size={17} /> : <Network size={17} />}
      <span role="status">{stopping ? "Disconnecting…" : status?.connecting ? "Connecting…" : "VPN on"} · {status?.browserName} via {status?.spriteName}</span>
      <button type="button" className="button button-quiet" disabled={stopping} onClick={stop}
        aria-label={status?.connecting ? "Cancel browser VPN connection" : "Stop browser VPN"}>{status?.connecting ? "Cancel" : "Stop"}</button>
    </div>}
    {error && <div className="mobile-vpn-strip mobile-vpn-error">
      <span role="alert">{error}</span>
      <button type="button" className="mobile-icon" aria-label="Dismiss VPN notice" onClick={() => setError("")}><X size={17} /></button>
    </div>}
    {children}
  </Vpn.Provider>;
}

export function useBrowserVpn(sprite: RemoteSprite) {
  const session = useContext(Vpn);
  if (!session || sprite.container || sprite.kind === "team") return null;
  const status = session.status;
  const here = running(status) && status?.hostId === sprite.hostId && status.spriteId === sprite.spriteId;
  return { ...session, here };
}

export function BrowserVpnPanel({ sprite, enabled }: { sprite: RemoteSprite; enabled?: boolean }) {
  const session = useBrowserVpn(sprite);
  const [selected, setSelected] = useState("");
  if (!session) return null;
  const { status, pending, here, error, stop, start } = session;
  const host = sprite.hostName || `${sprite.name}’s computer`;
  return <section className="mobile-vpn" aria-label="Browser VPN">
    {error && <p role="alert" className="inline-error">{error}</p>}
    {running(status) ? <>
      <strong>{status?.connecting ? "Connecting" : "Connected"} · {status?.browserName} via {status?.spriteName}</strong>
      {!here && <p>Turn off the current VPN before connecting through {sprite.name}.</p>}
      {status?.connecting && <p>Wait for “Your browser is connected” before browsing.</p>}
      <p>Close sensitive tabs before turning the VPN off. The browser will return to your phone’s normal network.</p>
      <button type="button" className="button button-secondary" onClick={stop} disabled={pending === "stopping"}>
        <Power size={16} />{pending === "stopping" ? "Disconnecting…" : status?.connecting ? "Cancel connection"
          : here ? "Turn off VPN" : `Stop ${status?.spriteName}’s VPN`}</button>
    </> : pending ? <p role="status">Waiting for Android and the Sprite’s computer…</p>
      : !sprite.online ? <p>Reconnect {host} before starting the VPN.</p>
      : enabled === undefined ? <p role="status">Checking the Sprite’s tunnel access…</p>
      : !enabled ? <p>On {host}, open {sprite.name}’s settings and enable <strong>Browser tunnel</strong> under <strong>Relay sharing</strong> for this Relay.</p>
      : <BrowserPicker host={host} selected={selected} onSelect={setSelected}
        onStart={browser => start({ hostId: sprite.hostId, spriteId: sprite.spriteId }, browser)} />}
  </section>;
}

function BrowserPicker({ host, selected, onSelect, onStart }: {
  host: string; selected: string; onSelect: (browser: string) => void; onStart: (browser: string) => void;
}) {
  const [choices, setChoices] = useState<Choices>();
  const [error, setError] = useState("");
  useEffect(() => {
    let current = true;
    api<Choices>("android_vpn_browsers").then(next => {
      if (current) setChoices(next);
    }).catch(failure => { if (current) setError(errorText(failure)); });
    return () => { current = false; };
  }, []);
  if (error) return <p role="alert" className="inline-error">{error}</p>;
  if (!choices) return <p role="status">Finding browsers…</p>;
  if (!choices.supported) return <p>Browser VPN requires Android 10 or later.</p>;
  if (!choices.browsers.length) return <p>Install a supported browser such as Chrome, then reopen Browser VPN.</p>;
  const current = choices.browsers.find(browser => browser.id === selected)
    ?? choices.browsers.find(browser => browser.isDefault) ?? choices.browsers[0];
  return <>
    <p>Use the network on <strong>{host}</strong> for all tabs in one browser. The host decides which sites are allowed.</p>
    <label>Browser
      <select value={current.id} onChange={event => onSelect(event.target.value)}>
        {choices.browsers.map(browser => <option value={browser.id} key={browser.id}>{browser.name}{browser.isDefault && " (default)"}</option>)}
      </select>
    </label>
    <p>The browser must use Android’s proxy. Other traffic from this browser is blocked while connected.</p>
    <p>Android may ask for permission. Only one VPN can run at a time, so connecting replaces your current VPN.</p>
    <button type="button" className="button button-primary" onClick={() => onStart(current.id)}>
      <ExternalLink size={16} />Turn on VPN and open browser
    </button>
  </>;
}
