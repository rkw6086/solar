import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { CSSProperties, PointerEvent } from "react";
import { listen } from "@tauri-apps/api/event";
import { LoaderCircle, Sun } from "lucide-react";
import { api, native } from "./api";
import { useSolar } from "./useSolar";
import { activeTask, errorText } from "./types";
import type { Conversation } from "./types";
import { Planet } from "./components/Planet";
import { Chat } from "./components/Chat";
import { isDirectThread } from "./components/conversationSidebar";
import { ThreadBrowser } from "./components/ThreadBrowser";
import { SunVisitors, useSunAntics } from "./components/SunVisitors";
import type { RemoteSprite } from "./components/remoteSprites";

interface DesktopWidgetView {
  planetCount: number;
  remote: RemoteSprite | null;
  needsAttention: boolean;
}

function useCharacterDrag() {
  const start = useRef<{ x: number; y: number } | null>(null);
  const dragged = useRef(false);
  function onPointerDown(event: PointerEvent) {
    if (event.button !== 0) return;
    start.current = { x: event.screenX, y: event.screenY };
    dragged.current = false;
  }
  function onPointerMove(event: PointerEvent) {
    if ((event.buttons & 1) === 0) {
      start.current = null;
      return;
    }
    if (!start.current || dragged.current || !native) return;
    if (
      Math.hypot(
        event.screenX - start.current.x,
        event.screenY - start.current.y,
      ) > 5
    ) {
      dragged.current = true;
      start.current = null;
      void api("begin_desktop_sun_drag")
        .catch(() => {})
        .finally(() => { void api("snap_desktop_sun").catch(() => {}); });
    }
  }
  function wasClick() {
    start.current = null;
    return !dragged.current;
  }
  return { onPointerDown, onPointerMove, wasClick };
}

export function DesktopWidget({
  type,
  spriteId,
}: {
  type: "sun" | "orbit" | "chat";
  spriteId?: string;
}) {
  const { data, loading, error, refresh } = useSolar();
  const [expanded, setExpanded] = useState(false);
  const expandedIntent = useRef(false);
  const confirmedExpanded = useRef(false);
  const pendingToggles = useRef(0);
  const toggleQueue = useRef(Promise.resolve());
  const [failure, setFailure] = useState("");
  const [popupPhase, setPopupPhase] = useState("opening");
  const [popupOrigin, setPopupOrigin] = useState({ x: 206, y: 216 });
  const [widgetView, setWidgetView] = useState<DesktopWidgetView>();
  const lastInteraction = useRef(0);
  const [conversation, setConversation] = useState<Conversation | null>(null);
  const [selectedThreadId, setSelectedThreadId] = useState<string | null>(null);
  const [browsingThreads, setBrowsingThreads] = useState(false);
  const closeThreads = useCallback(() => setBrowsingThreads(false), []);
  function openThread(thread: Conversation) {
    setConversation(thread);
    setSelectedThreadId(thread.id);
    closeThreads();
  }
  const threadScope = useMemo(() => ({ spriteId: spriteId ?? "" }), [spriteId]);
  const openingConversation = useRef<{
    spriteId: string;
    promise: Promise<Conversation>;
  } | null>(null);
  const drag = useCharacterDrag();
  const orbit = data.orbits.find((item) => item.id === spriteId);
  const remote = widgetView?.remote;
  const namedSprite = remote ?? orbit;
  const visibleCount = widgetView?.planetCount || data.orbits.filter(item => item.enabled).length;
  const planetSize = visibleCount > 36 ? 56 : visibleCount > 18 ? 72 : 88;
  const sunAlert = type === "sun" && !expanded && Boolean(widgetView?.needsAttention);
  const sunAntic = useSunAntics(type === "sun" && !expanded && !sunAlert, Boolean(data.settings.reducedMotion));

  function interaction(hovered?: boolean) {
    if (!native) return;
    const now = Date.now();
    if (hovered === undefined && now - lastInteraction.current < 1000) return;
    lastInteraction.current = now;
    void api("desktop_interaction", { hovered }).catch(() => {});
  }

  useEffect(() => {
    if (type !== "chat" || loading) return;
    if (!native) { setPopupPhase("open"); return; }
    let disposed = false;
    let cleanup: (() => void) | undefined;
    let frame = 0;
    void Promise.all([
      listen<{ x: number; y: number }>("solar://popup-close", ({ payload }) => {
        setPopupOrigin(payload);
        setPopupPhase("closing");
      }),
      listen("solar://popup-open", () => setPopupPhase("open")),
      listen("solar://open-main-thread", () => {
        openingConversation.current = null;
        setSelectedThreadId(null);
        setBrowsingThreads(false);
      }),
    ]).then(async (unlisteners) => {
      const unlisten = () => unlisteners.forEach(stop => stop());
      if (disposed) { unlisten(); return; }
      cleanup = unlisten;
      const origin = await api<{ x: number; y: number }>("popup_ready");
      if (disposed) return;
      setPopupOrigin(origin);
      frame = requestAnimationFrame(() => { frame = requestAnimationFrame(() => setPopupPhase("open")); });
    }).catch(reason => { if (!disposed) setFailure(errorText(reason)); });
    return () => { disposed = true; cleanup?.(); cancelAnimationFrame(frame); };
  }, [type, loading]);

  useEffect(() => {
    document.documentElement.dataset.motion = data.settings.reducedMotion ? "reduced" : "full";
  }, [data.settings.reducedMotion]);

  useEffect(() => {
    if (!native) return;
    let active = true;
    let revision = 0;
    let unlisten: (() => void) | undefined;
    function load() {
      const started = ++revision;
      void api<DesktopWidgetView>("get_desktop_widget_view").then(view => {
        if (active && revision === started) setWidgetView(view);
      }).catch(reason => {
        if (active && revision === started) setFailure(errorText(reason));
      });
    }
    void listen("solar://desktop-widget-view", load).then(stop => {
      if (active) unlisten = stop;
      else stop();
    }).catch(() => {}).finally(() => { if (active) load(); });
    return () => { active = false; unlisten?.(); };
  }, [type]);

  useEffect(() => {
    if (!native || loading || error || type === "chat" || (type === "orbit" && !namedSprite)) return;
    void api("widget_ready").catch((reason) => setFailure(errorText(reason)));
  }, [loading, error, type, orbit?.id, remote?.hostId, remote?.spriteId]);

  useEffect(() => {
    // A refresh from the previous click must not undo the next click's intent.
    if (typeof data.desktopExpanded === "boolean" && pendingToggles.current === 0) {
      expandedIntent.current = data.desktopExpanded;
      confirmedExpanded.current = data.desktopExpanded;
      setExpanded(data.desktopExpanded);
    }
  }, [data.desktopExpanded]);

  useEffect(() => {
    if (type !== "chat" || !spriteId || loading) return;
    let current = true;
    const selected = selectedThreadId && data.conversations.find(
      item => item.id === selectedThreadId && item.spriteIds.includes(spriteId),
    );
    if (selectedThreadId && !selected) {
      openingConversation.current = null;
      setSelectedThreadId(null);
      setBrowsingThreads(false);
    }
    const existing = selected || data.conversations.find(item => item.mainThread && isDirectThread(item, spriteId));
    if (existing) {
      setConversation(existing);
      return;
    }
    if (openingConversation.current?.spriteId !== spriteId) {
      openingConversation.current = {
        spriteId,
        promise: api<Conversation>("open_main_thread", { spriteId }),
      };
    }
    void openingConversation.current.promise
      .then((result) => {
        if (current) setConversation(result);
      })
      .catch((reason) => {
        if (current) setFailure(errorText(reason));
      });
    return () => {
      current = false;
    };
  }, [type, spriteId, loading, orbit?.name, data.conversations, selectedThreadId]);

  function toggle(keyboard = false) {
    if (!keyboard && !drag.wasClick()) return;
    const next = !expandedIntent.current;
    expandedIntent.current = next;
    setExpanded(next);
    setFailure("");
    pendingToggles.current += 1;
    // Keep fast clicks in order without delaying visual feedback or disabling
    // the sun while the native expansion is still animating.
    toggleQueue.current = toggleQueue.current.then(async () => {
      try {
        confirmedExpanded.current = await api<boolean>("toggle_desktop_expanded");
        setFailure("");
      } catch (reason) {
        setFailure(errorText(reason));
        // Native setup failures safely collapse the formation. Read that state
        // back before settling the label, including when contraction failed.
        try {
          const current = await api<{ desktopExpanded?: boolean }>("get_bootstrap");
          if (typeof current.desktopExpanded === "boolean") {
            confirmedExpanded.current = current.desktopExpanded;
          }
        } catch {
          // Keep the last confirmed state if the app is shutting down.
        }
      } finally {
        pendingToggles.current -= 1;
        if (pendingToggles.current === 0) {
          // An outside click can collapse the native group while this command
          // is in flight. Settle against its current state once the queue is
          // empty, rather than restoring an obsolete expansion label.
          try {
            const current = await api<{ desktopExpanded?: boolean }>("get_bootstrap");
            if (pendingToggles.current === 0 && typeof current.desktopExpanded === "boolean") {
              confirmedExpanded.current = current.desktopExpanded;
            }
          } catch { /* Keep the last confirmed state during shutdown. */ }
        }
        if (pendingToggles.current === 0) {
          expandedIntent.current = confirmedExpanded.current;
          setExpanded(confirmedExpanded.current);
        }
      }
    });
  }

  if (type === "chat")
    return (
      <div className={`floating-chat-shell popup-${popupPhase}`} style={{ "--popup-x": `${popupOrigin.x}px`, "--popup-y": `${popupOrigin.y}px` } as CSSProperties}
        onPointerDown={() => interaction()} onKeyDown={() => interaction()}>
      <div className="popup-planet" aria-hidden="true"><Planet color={orbit?.color} name={orbit?.name} identity={orbit?.avatarSeed || orbit?.id} size={planetSize} /></div>
      <div className="floating-chat">
        {conversation ? (
          <Chat
            key={conversation.id}
            conversation={conversation}
            data={data}
            compact
            onBrowseThreads={() => setBrowsingThreads(true)}
            onOpenThread={openThread}
            onOrbitChanged={() => { openingConversation.current = null; setSelectedThreadId(null); setConversation(null); }}
            onExpand={() =>
              void api("open_full_chat", {
                conversationId: conversation.id,
              }).catch((reason) => setFailure(errorText(reason)))
            }
          />
        ) : (
          <div className="widget-loading">
            <LoaderCircle className="spin" size={20} />
            <span>{failure || error || "Opening conversation…"}</span>
          </div>
        )}
        {failure && conversation && <p className="widget-error">{failure}</p>}
        {browsingThreads && orbit && <ThreadBrowser data={data} scope={threadScope}
          title={`${orbit.name}’s threads`} selectedId={conversation?.id} onClose={closeThreads} onChanged={refresh}
          onOpen={openThread} />}
      </div>
      </div>
    );

  if (type === "sun")
    return (
      <div className={`sun-widget ${sunAntic.className}`} onPointerEnter={() => interaction(true)} onPointerLeave={() => interaction(false)} onPointerMove={() => interaction()}>
        <SunVisitors kind={sunAntic.visitor} />
        <button
          className="character-button sun-character"
          aria-label={expanded ? "Gather Sprites" : sunAlert ? "Expand Sprites, a Sprite needs your attention" : "Expand Sprites"}
          aria-expanded={expanded}
          onPointerDown={drag.onPointerDown}
          onPointerMove={drag.onPointerMove}
          onClick={(event) => void toggle(event.detail === 0)}
          onContextMenu={(event) => {
            event.preventDefault();
            void api("open_launcher");
          }}
        >
          <Planet sun widgetId="sun" color="#e8aa62" size={100} name="Solar sun" mood={sunAntic.mood} attention={sunAlert} />
        </button>
        {failure && <span className="widget-error">{failure}</span>}
      </div>
    );

  if (!namedSprite)
    return (
      <button
        className="character-button"
        onClick={() => void api("open_launcher")}
        aria-label="Open Solar"
      >
        <Sun size={40} />
      </button>
    );
  const busy = data.tasks.some(
    (task) => task.spriteId === orbit?.id && activeTask(task),
  );
  // Native badges use the unseen alerts scoped to this window's host and Sprite.
  const needsAttention = native ? Boolean(widgetView?.needsAttention) :
    Boolean(data.attentionItems?.some(item => !item.remote && item.spriteId === spriteId)) ||
    data.approvals.some(approval => approval.spriteId === spriteId);
  return (
    <div className="orbit-widget" onPointerEnter={() => interaction(true)} onPointerLeave={() => interaction(false)} onPointerMove={() => interaction()}>
      <button
        className="character-button"
        aria-label={`Chat with ${namedSprite.name}${remote ? ", remote Sprite" : ""}${needsAttention ? ", needs your attention" : ""}`}
        onClick={() => {
          const open = remote ? api("open_remote_widget_chat") : api("open_orbit_chat", { spriteId: orbit?.id });
          void open.catch((reason) =>
            setFailure(errorText(reason)),
          );
        }}
        onContextMenu={(event) => {
          event.preventDefault();
          if (orbit) void api("open_orbit_settings", { spriteId: orbit.id }).catch((reason) => setFailure(errorText(reason)));
        }}
      >
        <Planet color={namedSprite.color} size={planetSize} name={namedSprite.name}
          identity={namedSprite.avatarSeed || remote?.spriteId || orbit?.id}
          widgetId={`orbit-${spriteId}`} busy={busy} attention={needsAttention} />
      </button>
      {failure && <span className="widget-error">{failure}</span>}
    </div>
  );
}
