import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { ArrowLeft, Bell, ChevronRight, Link2, LoaderCircle, MessageCircle, Radio, RefreshCw, Search, Settings2, Sun, Users, WifiOff } from "lucide-react";
import { api, native } from "../api";
import { errorText } from "../types";
import { Planet } from "./Planet";
import { MobileNotificationSettings } from "./MobileNotificationSettings";
import { AndroidVpnProvider } from "./AndroidVpn";
import { MobileSpriteResources } from "./MobileSpriteResources";
import { RelayPairingPanel, type PairingStatus } from "./RelayPairingPanel";
import { RemoteChat } from "./RemoteChat";
import { useThreadActivity } from "./threadUnread";
import { useRemoteNotifications } from "./remoteNotifications";
import { remoteSpriteKey, useRemoteSpriteDirectory, type RemoteSprite } from "./remoteSprites";
import { useRelayProfiles } from "./relayProfiles";
import { backToMobile, openMobile, readMobileChatSettings, readMobileRoute, useMobileDialogHistory, writeMobileChatSettings, type MobileChatSettings, type MobileRoute } from "./mobileNavigation";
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
function TopBar({ onBack, backLabel = "Back to Sprite inbox" }: { onBack?: () => void; backLabel?: string }) {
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

function MobileAttention({ sprites, notices }: { sprites: RemoteSprite[]; notices: Notices }) {
  const allowed = new Map(sprites.map(sprite => [remoteSpriteKey(sprite), sprite]));
  const seen = new Set<string>();
  const actionable = notices.flatMap(item => {
    if (!item.remote || !item.conversationId) return [];
    const sprite = allowed.get(remoteSpriteKey(item.remote));
    if (!sprite || !sprite.online) return [];
    const key = remoteSpriteKey(sprite);
    if (seen.has(key)) return [];
    seen.add(key);
    return [{ key, item, sprite }];
  });
  if (!actionable.length) return null;
  return <section className="mobile-chat-list mobile-attention"><h2><Bell size={14} aria-hidden="true" /> Needs attention</h2>
    <ul>{actionable.map(({ key, item, sprite }) => <li key={key}><button type="button" className="mobile-sprite"
      onClick={() => {
        openMobile({ page: "chat", hostId: sprite.hostId, spriteId: sprite.spriteId });
        void api("dismiss_remote_attention", { id: item.id }).catch(() => {});
      }}>
      <span className="mobile-sprite-info"><strong>{sprite.name}</strong><small>{item.title || (item.kind === "approval" ? "Review an approval" : "Open chat")}</small></span>
      <ChevronRight size={16} aria-hidden="true" /></button></li>)}</ul>
  </section>;
}

function ChatList({ title, entries, selected, connected }: {
  title: string; entries: RemoteSprite[]; selected?: RemoteSprite; connected: boolean;
}) {
  if (!entries.length) return null;
  return <section className="mobile-chat-list" aria-label={title}>
    <h2>{title}<span className="mobile-chat-count">{entries.length}</span></h2>
    <ul>{entries.map(sprite => {
      const team = sprite.kind === "team";
      const source = [sprite.relayName, sprite.hostName].filter(Boolean).join(" · ");
      const online = connected && sprite.online;
      return <li key={remoteSpriteKey(sprite)}>
        <button type="button" className="mobile-sprite" aria-current={sprite === selected ? true : undefined}
          onClick={() => openMobile({ page: "chat", hostId: sprite.hostId, spriteId: sprite.spriteId })}>
          {team ? <span className="mobile-team-avatar" aria-hidden="true"><Users size={21} /></span>
            : <Planet size={44} color={sprite.color} name={sprite.name} identity={sprite.avatarSeed || sprite.spriteId} />}
          <span className="mobile-sprite-info">
            <strong>{sprite.name}</strong>
            {!team && sprite.role && <small>{sprite.role}</small>}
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
  const directory = useRemoteSpriteDirectory(!!paired);
  const connected = !connection.offline && ((status?.state === "connected" && !statusError) || directory.sprites.some(entry => entry.online));
  const [query, setQuery] = useState("");
  const [syncing, setSyncing] = useState(false);
  const [syncError, setSyncError] = useState("");
  const syncBusy = useRef(false);
  const { sprites } = directory;
  const selected = route.page === "chat" && paired ? sprites.find(sprite => sprite.hostId === route.hostId && sprite.spriteId === route.spriteId) : undefined;
  const selectedKey = selected && remoteSpriteKey(selected);
  const chatSprite = selected && (connected ? selected : { ...selected, online: false });
  const [detailsKey, setDetailsKey] = useState<string>();
  const detailsOpen = !!selectedKey && detailsKey === selectedKey;
  const closeDetails = useMobileDialogHistory(detailsOpen, () => setDetailsKey(undefined));
  const hasSprites = paired && sprites.length > 0;
  const { direct, teams } = useMemo(() => {
    const search = query.trim().toLocaleLowerCase();
    const matches = sprites.filter(sprite => !search || [sprite.name, sprite.role, sprite.hostName, sprite.relayName]
      .some(value => value?.toLocaleLowerCase().includes(search)))
      .sort((a, b) => Number(b.online) - Number(a.online) || a.name.localeCompare(b.name));
    return { direct: matches.filter(sprite => sprite.kind !== "team"), teams: matches.filter(sprite => sprite.kind === "team") };
  }, [sprites, query]);
  const hostSprites = useMemo(() => sprites.filter(item => item.hostId === selected?.hostId), [sprites, selected?.hostId]);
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
  const mainChat = selected && { page: "chat", hostId: selected.hostId, spriteId: selected.spriteId } as const;
  const backToInbox = window.history.state?.solarMobilePrevious === "#relay-mobile";
  const openThread = (threadId?: string) => {
    if (!mainChat || route.page !== "chat") return;
    if (!threadId) backToMobile(mainChat);
    else openMobile({ ...mainChat, threadId }, !!route.threadId);
  };
  return <div className={`mobile-directory${hasSprites ? " has-sprites" : ""}${selected ? " has-chat" : ""}`}>
    <section className="mobile-inbox" aria-label="Sprite inbox">
      <TopBar onBack={route.page === "chat" && !selected ? () => backToMobile(inbox) : undefined} />
      <div className="mobile-body">
        <div className="mobile-title mobile-chat-title"><h1>Chats</h1>
          {paired && <div className="mobile-connection">
            <span role="status"><span className={'mobile-light' + (connected ? ' on' : '')} />{connected ? "Connected" : "Offline"}</span>
            <button type="button" className="mobile-icon" onClick={refresh} disabled={connection.working || directory.loading || syncing} aria-label="Refresh chats">
              <RefreshCw size={17} className={connection.working || directory.loading || syncing ? "spin" : undefined} /></button>
          </div>}
        </div>
        {!native ? <Empty icon={<Sun />} title="Open Solar on your phone">Install the mobile app to pair with a Solar Relay.</Empty>
          : checking ? <div className="mobile-status" role="status"><LoaderCircle className="spin" size={16} /> Checking your Relay connection…</div>
          : !paired && unavailable ? <Empty icon={<WifiOff />} title="Can’t connect to the Relay" action={<div className="button-row">{retry}{pair}</div>}>{connection.offline ? "This device is offline. Reconnect and try again." : statusError || status?.error || "Check the connection and pairing for this device."}</Empty>
          : !paired ? <Empty icon={<Link2 />} title={waiting ? "Finish pairing this device" : "Connect to your Sprites"} action={pair}>
            {waiting ? "Return to Relay settings to finish approval." : "Pair this device with the Relay used by the computer running your Sprites. You can scan a QR code or paste a pairing link."}</Empty>
          : <>
            {unavailable && <p className="mobile-alert" role="status">Check your connection. You can send messages when the Relay reconnects.</p>}
            {(directory.error || syncError) && <p className="mobile-alert" role="alert">{directory.error || syncError}</p>}
            {route.page === "chat" && directory.loaded && !selected && <p className="mobile-alert" role="status">This chat is no longer available on this device.</p>}
            {sprites.length > 0 && <div className="mobile-search"><Search size={17} aria-hidden="true" /><input type="search" aria-label="Search Sprites and Teams" placeholder="Search chats" value={query} onChange={event => setQuery(event.target.value)} /></div>}
            {!direct.length && !teams.length && (!directory.loaded && connected ? <div className="mobile-status" role="status"><LoaderCircle size={16} className="spin" /> Looking for shared chats…</div>
              : <Empty icon={connected ? <Radio /> : <WifiOff />} title={query.trim() ? "No matching chats" : connected ? "No shared chats yet" : "No chats available offline"}>
                {query.trim() ? "Try another Sprite, Team, Relay or computer name." : connected ? "Share a Sprite or Team with this Relay from your paired computer." : "Reconnect to see which chats are available."}</Empty>)}
            {connected && !query.trim() && <MobileAttention sprites={sprites} notices={notices} />}
            <ChatList title="Direct messages" entries={direct} selected={selected} connected={connected} />
            <ChatList title="Teams" entries={teams} selected={selected} connected={connected} />
          </>}
      </div>
    </section>
    {hasSprites && <div className="mobile-conversation">
      {chatSprite && mainChat && route.page === "chat" ?
        <RemoteChat key={selectedKey} sprite={chatSprite} hostSprites={hostSprites}
          mobile={{ threadId: route.threadId, relayOnline: connected, backToInbox, enterToSend: preferences.enterToSend,
            onThread: openThread, onDetails: chatSprite.kind !== "team" ? () => setDetailsKey(selectedKey) : undefined,
            renderDetails: tunnelEnabled => detailsOpen && <MobileSpriteResources sprite={chatSprite} hostSprites={hostSprites}
              tunnelEnabled={tunnelEnabled} onClose={() => closeDetails()} onOpenThread={threadId => closeDetails(() => openThread(threadId))} />,
          }}
          onBack={() => backToMobile(route.threadId && !backToInbox ? mainChat : inbox)} />
        : <div className="mobile-conversation-empty">
          <Empty icon={<MessageCircle />} title="Choose a chat">Select a Sprite or Team in your inbox.</Empty>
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
        if (target.page === "chat" && target.hostId && target.spriteId) {
          openMobile(inbox, true);
          openMobile({ page: "chat", hostId: target.hostId, spriteId: target.spriteId, threadId: target.threadId });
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
