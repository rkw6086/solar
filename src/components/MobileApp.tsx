import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { ArrowLeft, Bell, ChevronRight, Link2, LoaderCircle, MessageCircle, Plus, Radio, RefreshCw, Search, Settings2, Sun, Users, WifiOff } from "lucide-react";
import { api, native } from "../api";
import { errorText } from "../types";
import { Planet } from "./Planet";
import { MobileNotificationSettings } from "./MobileNotificationSettings";
import { AndroidVpnProvider } from "./AndroidVpn";
import { MobileOrbitResources } from "./MobileOrbitResources";
import { RelayPairingPanel, type PairingStatus } from "./RelayPairingPanel";
import { RelayMcpAgents } from "./RelayMcpAgents";
import { RemoteChat } from "./RemoteChat";
import { useThreadActivity } from "./threadUnread";
import { useRemoteNotifications } from "./remoteNotifications";
import { remoteOrbitKey, useRemoteOrbitDirectory, type RemoteOrbit } from "./remoteOrbits";
import { useRelayProfiles } from "./relayProfiles";
import { backToMobile, openMobile, readMobileChatSettings, readMobileRoute, useMobileDialogHistory, writeMobileChatSettings, type MobileChatSettings, type MobileRoute } from "./mobileNavigation";
import { ThemePicker } from "../theme/ThemePicker";
import "../theme/redesign.css";
import "./mobileApp.css";

const inbox = { page: "inbox" } as const;
const settings = { page: "settings" } as const;

function useConnection(inSettings: boolean) {
  const [status, setStatus] = useState<PairingStatus>();
  const [error, setError] = useState("");
  const [working, setWorking] = useState(false);
  const [offline, setOffline] = useState(() => !navigator.onLine);
  useEffect(() => {
    const update = () => setOffline(!navigator.onLine);
    window.addEventListener("online", update); window.addEventListener("offline", update);
    return () => { window.removeEventListener("online", update); window.removeEventListener("offline", update); };
  }, []);
  const refresh = useRef<() => void>(() => {});
  const accept = useCallback((next: PairingStatus) => { setStatus(next); setError(""); }, []);
  useEffect(() => {
    if (!native || inSettings) return;
    let current = true, reading = false;
    async function run() {
      if (!current || reading) return;
      reading = true; setWorking(true);
      try {
        const next = await api<PairingStatus>("relay_pairing_status");
        if (current) accept(next);
      } catch (failure) { if (current) setError(errorText(failure)); }
      finally { reading = false; if (current) setWorking(false); }
    }
    refresh.current = run;
    const visible = () => { if (document.visibilityState === "visible") void run(); };
    const timer = setInterval(visible, 20000);
    document.addEventListener("visibilitychange", visible);
    window.addEventListener("online", visible);
    void run();
    return () => {
      current = false; clearInterval(timer); refresh.current = () => {};
      document.removeEventListener("visibilitychange", visible); window.removeEventListener("online", visible);
    };
  }, [inSettings, accept]);
  return { status, error, accept, working, offline, refresh: () => refresh.current() };
}

function Empty({ icon, title, children, action }: { icon: ReactNode; title: string; children: ReactNode; action?: ReactNode }) {
  return <section className="mobile-empty"><div className="mobile-empty-icon" aria-hidden="true">{icon}</div>
    <h2>{title}</h2><p>{children}</p>{action}</section>;
}
function TopBar({ onBack, backLabel = "Back to Orbit inbox" }: { onBack?: () => void; backLabel?: string }) {
  return <header className="mobile-toolbar">
    <div className="mobile-brand">{onBack ? <button type="button" className="mobile-icon" onClick={onBack} aria-label={backLabel}><ArrowLeft size={21} /></button>
      : <Sun className="mobile-sun" size={25} aria-hidden="true" />}<span>Solar</span></div>
    {!onBack && <button type="button" className="mobile-icon" onClick={() => openMobile(settings)} aria-label="Open mobile settings"><Settings2 size={21} /></button>}
  </header>;
}

function MobileSettings({ preferences, change, onStatus, preferenceError }: {
  preferences: MobileChatSettings; change: (settings: MobileChatSettings) => void;
  onStatus: (status: PairingStatus) => void; preferenceError: string;
}) {
  const previous = readMobileRoute(window.history.state?.solarMobilePrevious ?? "");
  const back = previous.page === "chat" ? previous : inbox;
  return <div className="mobile-settings-screen">
    <TopBar onBack={() => backToMobile(back)} backLabel={back.page === "chat" ? "Back to chat" : undefined} />
    <div className="mobile-body mobile-settings">
      <div className="mobile-title"><h1>Settings</h1><p>Your Relay connection and how chat feels on this device.</p></div>
      <RelayPairingPanel mobile onStatusChange={onStatus} />
      <RelayMcpAgents orbits={[]} />
      <section className="mobile-settings-card" aria-labelledby="mobile-appearance"><h2 id="mobile-appearance">Appearance</h2>
        <ThemePicker />
      </section>
      <section className="mobile-settings-card" aria-labelledby="mobile-chat-settings"><h2 id="mobile-chat-settings">Chat preferences</h2>
        <label className="mobile-setting"><span><strong>Larger message text</strong><small>Make conversations easier to read.</small></span>
          <input type="checkbox" role="switch" checked={preferences.largerText} onChange={e => change({ ...preferences, largerText: e.target.checked })} /></label>
        <label className="mobile-setting"><span><strong>Enter to send</strong><small>When off, Enter starts a new line. Tap the arrow to send.</small></span>
          <input type="checkbox" role="switch" checked={preferences.enterToSend} onChange={e => change({ ...preferences, enterToSend: e.target.checked })} /></label>
        {preferenceError && <p className="inline-error" role="alert">{preferenceError}</p>}
      </section>
    <MobileNotificationSettings />
    </div>
  </div>;
}

type Notices = ReturnType<typeof useRemoteNotifications>;

function MobileAttention({ orbits, notices }: { orbits: RemoteOrbit[]; notices: Notices }) {
  const allowed = new Map(orbits.map(orbit => [remoteOrbitKey(orbit), orbit]));
  const seen = new Set<string>();
  const actionable = notices.flatMap(item => {
    if (!item.remote || !item.conversationId) return [];
    const orbit = allowed.get(remoteOrbitKey(item.remote));
    if (!orbit || !orbit.online) return [];
    const key = remoteOrbitKey(orbit);
    if (seen.has(key)) return [];
    seen.add(key);
    return [{ key, item, orbit }];
  });
  if (!actionable.length) return null;
  return <section className="mobile-chat-list mobile-attention"><h2><Bell size={14} aria-hidden="true" /> Needs attention</h2>
    <ul>{actionable.map(({ key, item, orbit }) => <li key={key}><button type="button" className="mobile-orbit"
      onClick={() => {
        openMobile({ page: "chat", hostId: orbit.hostId, orbitId: orbit.orbitId });
        void api("dismiss_remote_attention", { id: item.id }).catch(() => {});
      }}>
      <span className="mobile-orbit-info"><strong>{orbit.name}</strong><small>{item.title || (item.kind === "approval" ? "Review an approval" : "Open chat")}</small></span>
      <ChevronRight size={16} aria-hidden="true" /></button></li>)}</ul>
  </section>;
}

function ChatList({ title, entries, selected, connected }: {
  title: string; entries: RemoteOrbit[]; selected?: RemoteOrbit; connected: boolean;
}) {
  if (!entries.length) return null;
  return <section className="mobile-chat-list" aria-label={title}>
    <h2>{title}<span className="mobile-chat-count">{entries.length}</span></h2>
    <ul>{entries.map(orbit => {
      const team = orbit.kind === "team";
      const source = [orbit.relayName, orbit.hostName].filter(Boolean).join(" · ");
      const online = connected && orbit.online;
      return <li key={remoteOrbitKey(orbit)}>
        <button type="button" className="mobile-orbit" aria-current={orbit === selected ? true : undefined}
          onClick={() => openMobile({ page: "chat", hostId: orbit.hostId, orbitId: orbit.orbitId })}>
          {team ? <span className="mobile-team-avatar" aria-hidden="true"><Users size={21} /></span>
            : <Planet size={44} color={orbit.color} name={orbit.name} identity={orbit.avatarSeed || orbit.orbitId} />}
          <span className="mobile-orbit-info">
            <strong>{orbit.name}</strong>
            {!team && orbit.role && <small>{orbit.role}</small>}
            {source && <small className="mobile-chat-source">{source}</small>}
          </span>
          <span className="mobile-online" title={online ? "Online" : "Offline"}><span className={'mobile-light' + (online ? ' on' : '')} />
            <span className="mobile-online-text">{online ? "Online" : "Offline"}</span></span>
          <ChevronRight size={16} aria-hidden="true" />
        </button>
      </li>;
    })}</ul>
  </section>;
}

function Directory({ route, preferences, connection, notices }: {
  notices: Notices;
  route: MobileRoute; preferences: MobileChatSettings; connection: ReturnType<typeof useConnection>;
}) {
  const { status, error: statusError } = connection;
  const { profiles } = useRelayProfiles();
  const pairedProfiles = profiles.filter(profile => profile.paired);
  const paired = pairedProfiles.length > 0 || status?.state === "connected" || (status?.state === "unreachable" && status.paired);
  const directory = useRemoteOrbitDirectory(!!paired);
  const connected = !connection.offline && ((status?.state === "connected" && !statusError) || directory.orbits.some(entry => entry.online));
  const [query, setQuery] = useState("");
  const [syncing, setSyncing] = useState(false);
  const [syncError, setSyncError] = useState("");
  const syncBusy = useRef(false);
  const { orbits } = directory;
  const selected = route.page === "chat" && paired ? orbits.find(orbit => orbit.hostId === route.hostId && orbit.orbitId === route.orbitId) : undefined;
  const selectedKey = selected && remoteOrbitKey(selected);
  const chatOrbit = selected && (connected ? selected : { ...selected, online: false });
  const [detailsKey, setDetailsKey] = useState<string>();
  const detailsOpen = !!selectedKey && detailsKey === selectedKey;
  const closeDetails = useMobileDialogHistory(detailsOpen, () => setDetailsKey(undefined));
  const hasOrbits = paired && orbits.length > 0;
    const { direct } = useMemo(() => {
    const search = query.trim().toLocaleLowerCase();
    const matches = orbits.filter(orbit => !search || [orbit.name, orbit.role, orbit.hostName, orbit.relayName]
      .some(value => value?.toLocaleLowerCase().includes(search)))
      .sort((a, b) => Number(b.online) - Number(a.online) || a.name.localeCompare(b.name));
    return { direct: matches.filter(orbit => orbit.kind !== "team") };
  }, [orbits, query]);
  const hostOrbits = useMemo(() => orbits.filter(item => item.hostId === selected?.hostId), [orbits, selected?.hostId]);
  const refresh = async () => {
    if (syncBusy.current) return;
    connection.refresh();
    if (!paired || connection.offline) return;
    syncBusy.current = true; setSyncing(true); setSyncError("");
    try {
      const targets = pairedProfiles.length ? pairedProfiles.map(profile => profile.id) : [undefined];
      const results = await Promise.allSettled(targets.map(relayId => api("relay_sync", { direction: "receive", relayId })));
      const failures = results.filter(result => result.status === "rejected");
      if (failures.length && failures.length === results.length) throw failures[0].reason;
      if (failures.length) setSyncError("Some Relays are still connecting. Solar will keep trying.");
    } catch (failure) { setSyncError(errorText(failure)); }
    finally { syncBusy.current = false; setSyncing(false); directory.refresh(); }
  };
  const pair = <button type="button" className="button button-primary" onClick={() => openMobile(settings)}>Open Relay settings</button>;
  const retry = <button type="button" className="button button-secondary" onClick={refresh} disabled={connection.working || directory.loading || syncing}>Try again</button>;
  const checking = native && !paired && !status && !statusError && !connection.offline;
  const unavailable = !connected && (connection.offline || statusError || status?.state === "unreachable");
  const waiting = status?.state === "awaitingApproval" || status?.state === "confirmRequired";
  const mainChat = selected && { page: "chat", hostId: selected.hostId, orbitId: selected.orbitId } as const;
  const backToInbox = window.history.state?.solarMobilePrevious === "#relay-mobile";
  const openThread = (threadId?: string) => {
    if (!mainChat || route.page !== "chat") return;
    if (!threadId) backToMobile(mainChat);
    else openMobile({ ...mainChat, threadId }, !!route.threadId);
  };
  return <div className={`mobile-directory${hasOrbits ? " has-orbits" : ""}${selected ? " has-chat" : ""}`}>
    <section className="mobile-inbox" aria-label="Orbit inbox">
      <TopBar onBack={route.page === "chat" && !selected ? () => backToMobile(inbox) : undefined} />
      <div className="mobile-body">
        <div className="mobile-title mobile-chat-title"><h1>Orbits</h1>
          {paired && <div className="mobile-connection">
            <span role="status"><span className={'mobile-light' + (connected ? ' on' : '')} />{connected ? "Connected" : "Offline"}</span>
            <button type="button" className="mobile-icon" onClick={refresh} disabled={connection.working || directory.loading || syncing} aria-label="Refresh chats">
              <RefreshCw size={17} className={connection.working || directory.loading || syncing ? "spin" : undefined} /></button>
          </div>}
        </div>
        {!native ? <Empty icon={<Sun />} title="Open Solar on your phone">Install the mobile app to pair with a Solar Relay.</Empty>
          : checking ? <div className="mobile-status" role="status"><LoaderCircle className="spin" size={16} /> Checking your Relay connection…</div>
          : !paired && unavailable ? <Empty icon={<WifiOff />} title="Can’t connect to the Relay" action={<div className="button-row">{retry}{pair}</div>}>{connection.offline ? "This device is offline. Reconnect and try again." : statusError || status?.error || "Check the connection and pairing for this device."}</Empty>
          : !paired ? <Empty icon={<Link2 />} title={waiting ? "Finish pairing this device" : "Connect to your Orbits"} action={pair}>
            {waiting ? "Return to Relay settings to finish approval." : "Pair this device with the Relay used by the computer running your Orbits. You can scan a QR code or paste a pairing link."}</Empty>
          : <>
            {unavailable && <p className="mobile-alert" role="status">Check your connection. You can send messages when the Relay reconnects.</p>}
            {(directory.error || syncError) && <p className="mobile-alert" role="alert">{directory.error || syncError}</p>}
            {route.page === "chat" && directory.loaded && !selected && <p className="mobile-alert" role="status">This chat is no longer available on this device.</p>}
            {orbits.length > 0 && <div className="mobile-search"><Search size={17} aria-hidden="true" /><input type="search" aria-label="Search Orbits" placeholder="Search Orbits" value={query} onChange={event => setQuery(event.target.value)} /></div>}
            {!direct.length && (!directory.loaded && connected ? <div className="mobile-status" role="status"><LoaderCircle size={16} className="spin" /> Looking for shared chats…</div>
              : <Empty icon={connected ? <Radio /> : <WifiOff />} title={query.trim() ? "No matching chats" : connected ? "No shared chats yet" : "No chats available offline"}>
                {query.trim() ? "Try another Orbit, Relay or computer name." : connected ? "Share an Orbit with this Relay from your paired computer." : "Reconnect to see which chats are available."}</Empty>)}
            {connected && !query.trim() && <MobileAttention orbits={orbits} notices={notices} />}
            <ChatList title="Orbits" entries={direct} selected={selected} connected={connected} />
            {paired && <button type="button" className="mobile-orbit mobile-orbit-add" aria-label="New Orbit" onClick={() => openMobile(settings)}>
              <span className="mobile-team-avatar" aria-hidden="true"><Plus size={21} /></span>
              <span className="mobile-orbit-info"><strong>New Orbit</strong><small>Create Orbits on the paired computer</small></span>
              <ChevronRight size={16} aria-hidden="true" />
            </button>}
          </>}
      </div>
    </section>
    {hasOrbits && <div className="mobile-conversation">
      {chatOrbit && mainChat && route.page === "chat" ?
        <RemoteChat key={selectedKey} orbit={chatOrbit} hostOrbits={hostOrbits}
          mobile={{ threadId: route.threadId, relayOnline: connected, backToInbox, enterToSend: preferences.enterToSend,
            onThread: openThread, onDetails: chatOrbit.kind !== "team" ? () => setDetailsKey(selectedKey) : undefined,
            renderDetails: tunnelEnabled => detailsOpen && <MobileOrbitResources orbit={chatOrbit} hostOrbits={hostOrbits}
              tunnelEnabled={tunnelEnabled} onClose={() => closeDetails()} onOpenThread={threadId => closeDetails(() => openThread(threadId))} />,
          }}
          onBack={() => backToMobile(route.threadId && !backToInbox ? mainChat : inbox)} />
        : <div className="mobile-conversation-empty">
          <Empty icon={<MessageCircle />} title="Choose an Orbit">Select an Orbit in your inbox.</Empty>
        </div>}
    </div>}
  </div>;
}

export function MobileApp({ routeHash }: { routeHash: string }) {
  const route = readMobileRoute(routeHash);
  const notices = useRemoteNotifications();
  useThreadActivity(undefined, notices);
  const surface = useRef<HTMLElement>(null);
  useEffect(() => {
    if (!native || !/Android/i.test(navigator.userAgent)) return;
    let active = true;
    const openWidget = async () => {
      if (!active) return;
      try {
        const target = await api<Partial<MobileRoute>>("take_android_widget_target");
        if (!active) return;
        if (target.page === "inbox") openMobile(inbox, true);
        if (target.page === "chat" && target.hostId && target.orbitId) {
          openMobile(inbox, true);
          openMobile({ page: "chat", hostId: target.hostId, orbitId: target.orbitId, threadId: target.threadId });
        }
      } catch { /* Leave the current screen intact if the launcher is unavailable. */ }
    };
    window.addEventListener("solar-widget-open", openWidget);
    // Wait for the router to mount before consuming the cold-start tap.
    queueMicrotask(openWidget);
    return () => {
      active = false;
      window.removeEventListener("solar-widget-open", openWidget);
    };
  }, []);
  useEffect(() => {
    const viewport = window.visualViewport;
    const element = surface.current;
    if (!viewport || !element) return;
    const fit = () => {
      // WebKit can leave the layout viewport unchanged while a soft keyboard is open.
      // Preserve the user's pinch zoom instead of sizing the app to a magnified view.
      if (viewport.scale === 1) element.style.setProperty("--mobile-height", viewport.height + "px");
    };
    fit(); viewport.addEventListener("resize", fit);
    return () => { viewport.removeEventListener("resize", fit); element.style.removeProperty("--mobile-height"); };
  }, []);
  const connection = useConnection(route.page === "settings");
  const [preferences, setPreferences] = useState(readMobileChatSettings);
  const [preferenceError, setPreferenceError] = useState("");
  function change(next: MobileChatSettings) {
    setPreferences(next);
    setPreferenceError(writeMobileChatSettings(next) ? "" : "This preference applies until Solar closes. Device storage is unavailable.");
  }
  return <main ref={surface} className={'mobile-companion' + (preferences.largerText ? ' large-chat-text' : '')}>
    <AndroidVpnProvider>
      {route.page === "settings" ? <MobileSettings preferences={preferences} change={change} preferenceError={preferenceError} onStatus={connection.accept} />
        : <Directory notices={notices} route={route} connection={connection} preferences={preferences} />}
    </AndroidVpnProvider>
  </main>;
}
