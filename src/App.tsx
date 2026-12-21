import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { CSSProperties, ReactNode } from "react";
import {
  Activity,
  ArrowDownToLine,
  ArrowRight,
  Bell,
  BookOpen,
  Check,
  ChevronRight,
  CircleHelp,
  Clock3,
  Download,
  Ellipsis,
  FileJson,
  Folder,
  Globe2,
  History,
  Layers3,
  LoaderCircle,
  LockKeyhole,
  MessageCircle,
  Orbit as OrbitIcon,
  Plus,
  Power,
  Radio,
  Search,
  Settings2,
  ShieldCheck,
  Sparkles,
  Sun,
  Trash2,
  Unplug,
  Users,
  X,
} from "lucide-react";
import { api, native } from "./api";
import { listen } from "@tauri-apps/api/event";
import { useSolar } from "./useSolar";
import { useAppVersion } from "./useAppVersion";
import { McpConnectionCard } from "./components/McpConnectionCard";
import { RelayPairingPanel } from "./components/RelayPairingPanel";
import { RelaySyncControls } from "./components/RelaySyncControls";
import { useUpdates } from "./components/useUpdates";
import { UpdateDialog, UpdatesPanel } from "./components/UpdatesPanel";
import { activeTask, errorText, isProviderConfigured } from "./types";
import type {
  Conversation,
  McpServer,
  Memory,
  Orbit,
  Project,
  Provider,
  Routine,
} from "./types";
import { Planet } from "./components/Planet";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { MemoriesPanel } from "./components/MemoriesPanel";
import { OrbitSettingsPanel } from "./components/OrbitSettingsPanel";
import { SpriteRelaySharing } from "./components/SpriteRelaySharing";
import { SharedFoldersPanel } from "./components/SharedFoldersPanel";
import { ProjectControls } from "./components/ProjectControls";
import { ProjectDiffs } from "./components/ProjectDiffs";
import { RemoteProjectDiffs, RemoteProjects, type RemoteProjectFocus } from "./components/RemoteProjects";
import { useProjectDiffOverview } from "./useProjectDiffOverview";
import { SecretsVault } from "./components/SecretsVault";
import { SkillsPanel } from "./components/SkillsPanel";
import { SolarSystem } from "./components/SolarSystem";
import { Modal } from "./components/Modal";
import { Chat } from "./components/Chat";
import { RemoteChat } from "./components/RemoteChat";
import { BrowserTunnelProvider, BrowserTunnelStatus } from "./components/BrowserTunnel";
import { ContainerSettingsButton } from "./components/ContainerSpriteSettings";
import { KubernetesSprites, useSpriteUpgrades } from "./components/KubernetesSprites";
import { remoteSpriteKey, useRemoteSprites, type RemoteSprite } from "./components/remoteSprites";
import { useThreadActivity } from "./components/threadUnread";
import { useRemoteNotifications } from "./components/remoteNotifications";
import { conversationSidebar } from "./components/conversationSidebar";
import { ThreadBrowser } from "./components/ThreadBrowser";
import { RemoteResourceControls, useRemoteResources } from "./components/remoteResources";
import { RemoteRoutineCard, RemoteRoutineHistory, remoteRoutineTitle } from "./components/RemoteRoutines";
import { RoutineRetentionControl } from "./components/RoutineRetentionControl";
import { ModelTurnSetting } from "./components/ModelTurnSetting";
import { BusyMessageSetting } from "./components/BusyMessageSetting";
import { AutoResumeSetting } from "./components/AutoResumeSetting";
import { TaskAutonomySettings } from "./components/TaskAutonomySettings";
import type { ThreadScope } from "./components/conversationSidebar";
import { ResetSolar } from "./components/ResetSolar";
import { TeamForm, TeamRelaySharing } from "./components/TeamForm";
import {
  McpForm,
  MemoryForm,
  OrbitForm,
  ProjectForm,
  ProviderForm,
  RoutineForm,
} from "./components/Forms";

type Page =
  | "home"
  | "orbits"
  | "chat"
  | "remoteChat"
  | "projects"
  | "secrets"
  | "connections"
  | "memory"
  | "skills"
  | "routines"
  | "settings";

const Onboarding = lazy(() => import("./onboarding/Onboarding").then(({ Onboarding }) => ({ default: Onboarding })));
type Dialog =
  | { kind: "orbit"; value?: Orbit }
  | { kind: "orbit-settings"; spriteId: string }
  | { kind: "sprite-sharing"; spriteId: string }
  | { kind: "provider"; value?: Provider }
  | { kind: "project"; value?: Project }
  | { kind: "routine"; value?: Routine }
  | { kind: "remote-routine-history"; spriteKey: string; routineId: string; title: string }
  | { kind: "threads"; scope: ThreadScope; title: string }
  | { kind: "mcp"; value?: McpServer }
  | { kind: "team"; value?: Conversation }
  | { kind: "team-sharing"; conversationId: string }
  | { kind: "help" }
  | { kind: "memory"; value?: Memory }
  | { kind: "export"; json: string };

const navigation: { id: Page; label: string; icon: typeof Sun }[] = [
  { id: "home", label: "Solar system", icon: Sun },
  { id: "orbits", label: "Your Sprites", icon: OrbitIcon },
  { id: "projects", label: "Projects", icon: Folder },
  { id: "secrets", label: "Secrets", icon: LockKeyhole },
  { id: "memory", label: "Memory", icon: Layers3 },
  { id: "skills", label: "Skills", icon: BookOpen },
  { id: "routines", label: "Routines", icon: Clock3 },
];

function Empty({
  icon,
  title,
  children,
  action,
}: {
  icon: ReactNode;
  title: string;
  children: ReactNode;
  action?: ReactNode;
}) {
  return (
    <div className="empty-state">
      <div className="empty-state-icon">{icon}</div>
      <h3>{title}</h3>
      <p>{children}</p>
      {action}
    </div>
  );
}

function PageHeading({
  eyebrow,
  title,
  description,
  children,
}: {
  eyebrow?: string;
  title: string;
  description: string;
  children?: ReactNode;
}) {
  return (
    <header className="page-heading">
      <div>
        {eyebrow && <span className="eyebrow">{eyebrow}</span>}
        <h1>{title}</h1>
        <p>{description}</p>
      </div>
      <div className="page-heading-actions">{children}</div>
    </header>
  );
}

export function App() {
  const { data, loading, error: loadError, refresh } = useSolar();
  const appVersion = useAppVersion();
  const [page, setPage] = useState<Page>("home");
  const [projectView, setProjectView] = useState<"projects" | "diffs">("projects");
  const [diffSpriteId, setDiffSpriteId] = useState<string>();
  const [remoteDiffFocus, setRemoteDiffFocus] = useState<RemoteProjectFocus>();
  const [conversationId, setConversationId] = useState<string | null>(null);
  const [selectedRemote, setSelectedRemote] = useState<RemoteSprite | null>(null);
  const [selectedRemoteThread, setSelectedRemoteThread] = useState<string>();
  const remoteEntries = useRemoteSprites();
  const remoteSprites = useMemo(() => remoteEntries.filter(entry => entry.kind !== "team"), [remoteEntries]);
  const remoteTeams = remoteEntries.filter(entry => entry.kind === "team");
  const remoteRoutines = useRemoteResources("routines", page === "routines" ? remoteSprites : []);
  const projectSprite = remoteDiffFocus && remoteSprites.find(sprite => remoteSpriteKey(sprite) === remoteDiffFocus.spriteKey);
  const projectDirectory = page === "projects" && (!remoteDiffFocus || projectSprite) ? remoteSprites : [];
  const remoteProjects = useRemoteResources("projects", projectDirectory, projectSprite);
  const remoteNotices = useRemoteNotifications();
  useThreadActivity(data, remoteNotices);
  const [remoteNavigation, setRemoteNavigation] = useState(0);
  const remote = selectedRemote && (remoteEntries.find(sprite => remoteSpriteKey(sprite) === remoteSpriteKey(selectedRemote))
    ?? { ...selectedRemote, online: false });
  const spriteCount = data.orbits.length + remoteSprites.length;
  // The inbox has one entry per sender. Pending approvals also live in
  // the original thread, independently of whether its alert was dismissed.
  const localNotices = (data.attentionItems ?? []).filter(item => !item.id.startsWith("preview:"));
  const notificationCount = localNotices.length + remoteNotices.length;
  const [threadBrowserSpriteId, setThreadBrowserSpriteId] = useState<string | null>(null);
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [requestedOrbitSettings, setRequestedOrbitSettings] = useState<string | null>(null);
  const [error, setError] = useState("");
  const [toast, setToast] = useState("");
  const [search, setSearch] = useState("");
  const [previewSpriteId, setPreviewSpriteId] = useState("");
  const [replayWelcome, setReplayWelcome] = useState(false);
  const [memories, setMemories] = useState<Memory[]>([]);
  const [memoryOwner, setMemoryOwner] = useState("");
  const [logins, setLogins] = useState<
    Record<string, { pending: boolean; message?: string }>
  >({});
  const [confirm, setConfirm] = useState<{
    title: string;
    description: string;
    action: () => Promise<unknown>;
  } | null>(null);
  const [busy, setBusy] = useState(false);
  const updatesBlocked = loading || Boolean(dialog) || Boolean(confirm) || busy || replayWelcome || !data.settings.onboardingComplete;
  const updates = useUpdates(updatesBlocked);
  const spriteUpgrades = useSpriteUpgrades(data.settings);
  const firstUpgrade = spriteUpgrades.offers[0];
  const importFile = useRef<HTMLInputElement>(null);
  const currentConversation = data.conversations.find(
    (conversation) => conversation.id === conversationId,
  );
  const running = data.tasks.filter(activeTask);
  const sidebarChats = useMemo(() => conversationSidebar(data.orbits, data.conversations), [data.orbits, data.conversations]);
  const canCreateTeam = data.orbits.filter(orbit => orbit.enabled).length >= 2;
  const currentParticipants = [...new Set(currentConversation?.spriteIds ?? [])];
  const selectedDirectOrbit = page === "chat" && currentParticipants.length === 1 ? currentParticipants[0] : undefined;
  const showingDiffs = page === "projects" && projectView === "diffs";
  const diffOverview = useProjectDiffOverview(
    (showingDiffs && !remoteDiffFocus) || (Boolean(selectedDirectOrbit) && data.projects.length > 0),
    showingDiffs ? diffSpriteId : selectedDirectOrbit,
  );
  const chatDiffStats = useMemo(() => {
    if (!selectedDirectOrbit || !diffOverview.overview) return undefined;
    const stats = { additions: 0, deletions: 0, files: 0, partial: diffOverview.overview.partial };
    for (const row of diffOverview.overview.rows) {
      if (row.spriteId !== selectedDirectOrbit) continue;
      stats.additions += row.additions;
      stats.deletions += row.deletions;
      stats.files += row.fileCount;
      stats.partial ||= row.truncated;
    }
    return stats;
  }, [diffOverview.overview, selectedDirectOrbit]);
  const currentThreadOrbit = data.orbits.find(orbit => orbit.id === (
    threadBrowserSpriteId && currentParticipants.includes(threadBrowserSpriteId) ? threadBrowserSpriteId : currentConversation?.leadSpriteId
  ));
  const lastOpenThread = useRef<{ id: string; spriteId: string } | null>(null);
  useEffect(() => {
    if (page !== "chat" || !conversationId) { lastOpenThread.current = null; return; }
    if (currentConversation) {
      lastOpenThread.current = { id: currentConversation.id, spriteId: currentThreadOrbit?.id ?? currentConversation.leadSpriteId };
      return;
    }
    const previous = lastOpenThread.current;
    if (!previous || previous.id !== conversationId) return;
    const main = sidebarChats.directMessages.find(item => item.orbit.id === previous.spriteId)?.conversation;
    lastOpenThread.current = null;
    setDialog(active => active?.kind === "threads" ? null : active);
    setConversationId(main?.id ?? null);
    if (main) setThreadBrowserSpriteId(previous.spriteId);
    else setPage("home");
  }, [page, conversationId, currentConversation, currentThreadOrbit?.id, sidebarChats.directMessages]);
  const pendingLoginKey = Object.entries(logins)
    .filter(([, value]) => value.pending)
    .map(([providerId]) => providerId)
    .sort()
    .join(",");

  useEffect(() => {
    if (!native) return;
    let disposed = false;
    let cleanup: (() => void) | undefined;
    void listen<{ conversationId: string }>(
      "solar://navigate",
      ({ payload }) => {
        setDialog(null);
        setSearch("");
        setPage("chat");
        setConversationId(payload.conversationId);
        void refresh();
      },
    ).then((unlisten) => {
      if (disposed) unlisten();
      else cleanup = unlisten;
    });
    return () => {
      disposed = true;
      cleanup?.();
    };
  }, [refresh]);

  useEffect(() => {
    if (!native) return;
    let disposed = false;
    let cleanup: (() => void) | undefined;
    void listen<{ sprite: RemoteSprite }>("solar://navigate-remote", ({ payload }) => {
      setDialog(null);
      setSelectedRemote(payload.sprite);
      setSelectedRemoteThread(undefined);
      setRemoteNavigation(id => id + 1);
      setConversationId(null);
      setSearch("");
      setPage("remoteChat");
    }).then(unlisten => {
      if (disposed) unlisten();
      else cleanup = unlisten;
    }).catch(() => {});
    return () => { disposed = true; cleanup?.(); };
  }, []);

  useEffect(() => {
    if (!native) {
      const pendingSpriteId = sessionStorage.getItem("solar.preview.edit-orbit");
      if (pendingSpriteId) {
        sessionStorage.removeItem("solar.preview.edit-orbit");
        setRequestedOrbitSettings(pendingSpriteId);
      }
      const previewEdit = (event: Event) => {
        sessionStorage.removeItem("solar.preview.edit-orbit");
        setRequestedOrbitSettings((event as CustomEvent<{ spriteId: string }>).detail.spriteId);
        void refresh();
      };
      window.addEventListener("solar-preview-edit-orbit", previewEdit);
      return () => window.removeEventListener("solar-preview-edit-orbit", previewEdit);
    }
    let disposed = false;
    let cleanup: (() => void) | undefined;
    void listen<{ spriteId: string }>("solar://edit-orbit", ({ payload }) => {
      setRequestedOrbitSettings(payload.spriteId);
      void refresh();
    }).then((unlisten) => {
      if (disposed) unlisten();
      else cleanup = unlisten;
    });
    return () => { disposed = true; cleanup?.(); };
  }, [refresh]);

  useEffect(() => {
    if (!requestedOrbitSettings) return;
    if (!data.orbits.some((orbit) => orbit.id === requestedOrbitSettings)) return;
    setPage("orbits");
    setConversationId(null);
    setDialog({ kind: "orbit-settings", spriteId: requestedOrbitSettings });
    setRequestedOrbitSettings(null);
  }, [requestedOrbitSettings, data.orbits]);

  useEffect(() => {
    const pending = pendingLoginKey ? pendingLoginKey.split(",") : [];
    if (!pending.length) return;
    let disposed = false;
    const timer = window.setInterval(() => {
      for (const providerId of pending) {
        void api<{ connected: boolean; pending: boolean; message?: string }>(
          "login_status",
          { providerId },
        )
          .then((status) => {
            if (disposed) return;
            setLogins((current) => ({
              ...current,
              [providerId]: {
                pending: status.pending,
                message: status.message,
              },
            }));
            if (status.connected) {
              setToast("Subscription connected.");
              void refresh();
            } else if (!status.pending)
              setError(
                status.message || "Sign-in did not complete. Try again.",
              );
          })
          .catch((failure) => {
            if (disposed) return;
            setLogins((current) => ({
              ...current,
              [providerId]: { pending: false, message: errorText(failure) },
            }));
            setError(errorText(failure));
          });
      }
    }, 1500);
    return () => {
      disposed = true;
      window.clearInterval(timer);
    };
  }, [pendingLoginKey, refresh]);

  useEffect(() => {
    document.documentElement.dataset.motion = data.settings.reducedMotion
      ? "reduced"
      : "full";
  }, [data.settings.reducedMotion]);
  useEffect(() => {
    if (!toast) return;
    const timer = window.setTimeout(() => setToast(""), 4000);
    return () => clearTimeout(timer);
  }, [toast]);
  useEffect(() => {
    if (page !== "memory") return;
    let current = true;
    void api<Memory[]>("get_memories", {}).then(results => { if (current) setMemories(results); })
      .catch((failure) => {
        if (current) setError(errorText(failure));
      });
    return () => {
      current = false;
    };
  }, [page, data]);

  function go(next: Page) {
    setPage(next);
    setConversationId(null);
    setSearch("");
  }
  function showSpriteDiffs(spriteId: string) {
    setDiffSpriteId(spriteId);
    setRemoteDiffFocus(undefined);
    setProjectView("diffs");
    go("projects");
  }
  function showRemoteDiffs(sprite: RemoteSprite, projectId?: string) {
    setDiffSpriteId(undefined);
    setRemoteDiffFocus({ spriteKey: remoteSpriteKey(sprite), projectId });
    setProjectView("diffs");
    go("projects");
  }
  function openRemote(sprite: RemoteSprite, threadId?: string) {
    setDialog(null);
    setSelectedRemote(sprite);
    setSelectedRemoteThread(threadId);
    setRemoteNavigation(id => id + 1);
    go("remoteChat");
  }
  const closeDialog = useCallback(() => setDialog(null), []);
  function openThread(conversation: Conversation) {
    setDialog(null);
    setPage("chat");
    setSearch("");
    setConversationId(conversation.id);
  }
  function browseSpriteThreads(orbit: Orbit) {
    setThreadBrowserSpriteId(orbit.id);
    setDialog({ kind: "threads", title: `${orbit.name}’s threads`, scope: { spriteId: orbit.id } });
  }
  async function action(
    command: string,
    args: Record<string, unknown> = {},
    success?: string,
  ) {
    try {
      setError("");
      const result = await api(command, args);
      await refresh();
      if (success) setToast(success);
      return result;
    } catch (failure) {
      setError(errorText(failure));
      return undefined;
    }
  }
  async function startChat(orbit: Orbit) {
    try {
      setThreadBrowserSpriteId(orbit.id);
      const previous = sidebarChats.directMessages.find(item => item.orbit.id === orbit.id)?.conversation;
      const conversation = previous ?? await api<Conversation>("open_main_thread", { spriteId: orbit.id });
      if (!previous) await refresh();
      openThread(conversation);
    } catch (failure) {
      setError(errorText(failure));
    }
  }

  async function startLogin(providerId: string) {
    setError("");
    setLogins((current) => ({
      ...current,
      [providerId]: {
        pending: true,
        message: "Complete sign-in in your browser.",
      },
    }));
    try {
      await api("start_login", { providerId });
    } catch (failure) {
      setLogins((current) => ({
        ...current,
        [providerId]: { pending: false },
      }));
      setError(errorText(failure));
    }
  }
  async function exportOrbit(orbit: Orbit) {
    try {
      const result = await api<unknown>("export_orbit", { id: orbit.id });
      setDialog({
        kind: "export",
        json:
          typeof result === "string" ? result : JSON.stringify(result, null, 2),
      });
    } catch (failure) {
      setError(errorText(failure));
    }
  }
  async function importOrbit(file?: File) {
    if (!file) return;
    try {
      if (file.size > 64_000)
        throw new Error("Sprite profiles must be smaller than 64 KB.");
      await api("import_orbit", { profileJson: await file.text() });
      await refresh();
      setToast(
        "Sprite imported. Review its connection and permissions before use.",
      );
    } catch (failure) {
      setError(errorText(failure));
    }
  }
  function saved() {
    setDialog(null);
    void refresh();
  }
  const orbitName = (id: string) =>
    data.orbits.find((orbit) => orbit.id === id)?.name ?? "Sprite";
  const filteredOrbits = data.orbits.filter((orbit) =>
    `${orbit.name} ${orbit.role}`.toLowerCase().includes(search.toLowerCase()),
  );
  const filteredRemote = remoteSprites.filter(sprite =>
    `${sprite.name} ${sprite.role} ${sprite.hostName ?? ""} ${sprite.relayName ?? ""}`.toLowerCase().includes(search.toLowerCase()),
  );

  if (loading && !data.orbits.length) {
    return <div className="startup-black" aria-label="Starting Solar" aria-busy="true" />;
  }
  if (!loadError && (replayWelcome || !data.settings.onboardingComplete)) {
    return <Suspense fallback={<div className="startup-black" aria-label="Starting Solar" aria-busy="true" />}><Onboarding
      data={data}
      refresh={refresh}
      initialStep={replayWelcome ? "birth" : undefined}
      onNavigate={(destination) => go(destination === "orbits" ? "home" : destination)}
      onComplete={() => { void refresh().then(() => setReplayWelcome(false)); }}
    /></Suspense>;
  }

  return (
    <BrowserTunnelProvider><div className="app-shell">
      <aside className="sidebar">
        <button
          className="brand"
          onClick={() => go("home")}
          aria-label="Solar home"
        >
          <Sun size={29} strokeWidth={1.6} />
          <span>
            solar<span className="brand-dot">.</span>
          </span>
        </button>
        <div className="sidebar-scroll" role="region" tabIndex={0} aria-label="Workspace and chats">
          <div className="workspace-chip">
            <span className="workspace-avatar">Y</span>
            <span>
              Your workspace<small>Local · Personal</small>
            </span>
            <LockKeyhole size={13} />
          </div>
          <span className="nav-label">WORKSPACE</span>
          <nav aria-label="Workspace navigation">
            {navigation.map(({ id, label, icon: Icon }) => (
              <button
                key={id}
                aria-label={label}
                className={`nav-item ${page === id ? "selected" : ""}`}
                onClick={() => go(id)}
              >
                <Icon size={18} />
                <span>{label}</span>
                {id === "orbits" && (
                  <span className="nav-count">{spriteCount}</span>
                )}

              </button>
            ))}
          </nav>
          <section className="sidebar-chats" aria-label="Chats">
            <h2 className="sidebar-chat-heading">Direct messages</h2>
            <nav className="sidebar-chat-list" aria-label="Direct messages">
              {sidebarChats.directMessages.map(({ orbit }) => (
                <button
                  className={`sidebar-chat ${selectedDirectOrbit === orbit.id ? "selected" : ""}`}
                  aria-label={`Chat with ${orbit.name}`}
                  aria-current={selectedDirectOrbit === orbit.id ? "page" : undefined}
                  title={orbit.name}
                  key={orbit.id}
                  onClick={() => void startChat(orbit)}
                >
                  <Planet identity={orbit.avatarSeed || orbit.id} color={orbit.color} name={orbit.name} size={32} />
                  <span className="sidebar-chat-name">{orbit.name}</span>
                  <span aria-hidden="true" className={`tiny-dot ${running.some(task => task.spriteId === orbit.id) ? "working" : ""}`} />
                </button>
              ))}
              {remoteSprites.map(sprite => {
                const key = remoteSpriteKey(sprite);
                const active = page === "remoteChat" && remote && remoteSpriteKey(remote) === key;
                return <button className={`sidebar-chat ${active ? "selected" : ""}`} key={key}
                  aria-label={`Chat with remote Sprite ${sprite.name} on ${sprite.relayName || sprite.hostName || "a paired computer"}`}
                  aria-current={active ? "page" : undefined}
                  title={`${sprite.name} · ${sprite.relayName || sprite.hostName || "Remote computer"}${sprite.online ? "" : " · Offline"}`}
                  onClick={() => openRemote(sprite)}>
                  <Planet identity={sprite.avatarSeed || sprite.spriteId} color={sprite.color} name={sprite.name} size={32} />
                  <span className="sidebar-chat-name">{sprite.name}</span>
                  <span className="remote-sprite-badge" title={sprite.relayName}>{sprite.relayName || "Remote"}</span>
                </button>;
              })}
            </nav>
            {!sidebarChats.directMessages.length && !remoteSprites.length && (
              <button className="sidebar-chat sidebar-chat-add" aria-label="Create your first Sprite" onClick={() => setDialog({ kind: "orbit" })}>
                <Plus size={18} />
                <span className="sidebar-chat-name">Create your first Sprite</span>
              </button>
            )}
            <div className="sidebar-chat-divider" role="separator" />
            <h2 className="sidebar-chat-heading">Teams</h2>
            <nav className="sidebar-chat-list" aria-label="Teams">
              {sidebarChats.groups.map(conversation => (
                <button
                  className={`sidebar-chat ${page === "chat" && conversation.id === conversationId ? "selected" : ""}`}
                  aria-current={page === "chat" && conversation.id === conversationId ? "page" : undefined}
                  aria-label={`Open team ${conversation.title || "Team chat"}`}
                  title={conversation.title || "Team chat"}
                  key={conversation.id}
                  onClick={() => { setPage("chat"); setConversationId(conversation.id); setSearch(""); }}
                >
                  <span className="sidebar-group-avatar" aria-hidden="true"><Users size={16} /></span>
                  <span className="sidebar-chat-name">{conversation.title || "Team chat"}</span>
                  {running.some(task => task.conversationId === conversation.id) && <span aria-hidden="true" className="tiny-dot working" />}
                </button>
              ))}
              {remoteTeams.map(team => {
                const key = remoteSpriteKey(team);
                const active = page === "remoteChat" && remote && remoteSpriteKey(remote) === key;
                return <button className={`sidebar-chat ${active ? "selected" : ""}`} type="button" key={key}
                  aria-current={active ? "page" : undefined} title={team.relayName} onClick={() => openRemote(team)}>
                  <span className="sidebar-group-avatar" aria-hidden="true"><Users size={16} /></span>
                  <span className="sidebar-chat-name">{team.name}</span>
                  <span className="remote-sprite-badge" title={team.relayName}>{team.relayName || "Remote"}</span>
                </button>;
              })}
            </nav>
            {!sidebarChats.groups.length && !remoteTeams.length && <p className="sidebar-chat-empty">No teams yet</p>}
            <button
              className="sidebar-chat sidebar-chat-add"
              onClick={() => setDialog({ kind: "team" })}
              disabled={!canCreateTeam}
              aria-label="New team"
              title={canCreateTeam ? "Create a team" : "Enable at least two Sprites to start a team"}
            >
              <Plus size={17} />
              <span className="sidebar-chat-name">New team</span>
            </button>
          </section>
        </div>
        <div className="sidebar-bottom">
          <button
            className={`nav-item ${page === "connections" ? "selected" : ""}`}
            aria-label="Connections"
            onClick={() => go("connections")}
          >
            <Unplug size={18} />
            <span>Connections</span>
          </button>
          <button
            className={`nav-item ${page === "settings" ? "selected" : ""}`}
            aria-label="Settings"
            onClick={() => go("settings")}
          >
            <Settings2 size={18} />
            <span>Settings</span>
          </button>
          <div className="sidebar-footnote">
            <span className="online-indicator" />
            <span>Running on your computer</span>
            <button
              className="icon-button"
              aria-label="About Solar"
              onClick={() => setDialog({ kind: "help" })}
            >
              <CircleHelp size={14} />
            </button>
          </div>
        </div>
      </aside>
      <main className="main-area">
        <div className="topbar">
          <div className="breadcrumb">
            Workspace
            <ChevronRight size={12} />
            <span>
              {page === "chat" ? currentConversation?.title || "Chat" : page === "remoteChat" ? remote?.name || "Remote chat" : navigation.find((item) => item.id === page)?.label ??
                (page === "connections" ? "Connections" : "Settings")}
            </span>
          </div>
          <div className="topbar-actions">
            {!native && <span className="preview-badge">Browser preview</span>}
            {native && <BrowserTunnelStatus sprites={remoteSprites} />}
            <span className="local-badge">
              <LockKeyhole size={12} />
              {page === "remoteChat" ? remote?.container ? "Docker Sprite" : "Paired computer" : "Local workspace"}
            </span>
            <button
              className="notification-button"
              aria-label="View notifications"
              onClick={() => {
                const notice = localNotices[0] ?? remoteNotices[0];
                if (notice) void api("open_attention", { id: notice.id })
                  .catch(failure => setError(errorText(failure)));
              }}
            >
              <Bell size={17} />
              {notificationCount > 0 && (
                <span>{notificationCount}</span>
              )}
            </button>
          </div>
        </div>
        {firstUpgrade && page !== "chat" && page !== "remoteChat" && <div className="kube-offer" role="status">
          <span>{firstUpgrade.name} in {firstUpgrade.context} has a Sprite upgrade available.
            {spriteUpgrades.offers.length > 1 && ` +${spriteUpgrades.offers.length - 1} more`}</span>
          <button className="button button-quiet" onClick={() => {
            spriteUpgrades.setReview({ context: firstUpgrade.context, namespace: firstUpgrade.namespace });
            go("connections");
          }}>Review upgrade</button>
          <button className="icon-button" aria-label="Dismiss Sprite upgrades" onClick={spriteUpgrades.dismiss}><X size={15} /></button>
        </div>}
        {(error || loadError) && (
          <div className="global-error" role="alert">
            <span>{error || loadError}</span>
            <button
              onClick={() => {
                setError("");
                void refresh();
              }}
            >
              Dismiss
            </button>
          </div>
        )}
        {loading ? (
          <div className="loading-state">
            <Planet color="#e8aa62" sun size={82} />
            <LoaderCircle size={20} className="spin" />
            <span>Opening your Solar system…</span>
          </div>
        ) : (
          <>
            {page === "home" && (
              <SolarSystem
                orbits={data.orbits}
                remoteSprites={remoteSprites}
                onSelectRemote={openRemote}
                onSelectOrbit={(orbit) => void startChat(orbit)}
                onCreateOrbit={() => setDialog({ kind: "orbit" })}
                reducedMotion={data.settings.reducedMotion}
              />
            )}
            {page === "orbits" && (
              <div className="page-content">
                <PageHeading
                  eyebrow="YOUR PERSONAL TEAM"
                  title="Your Sprites"
                  description={spriteCount ? "Choose a Sprite to chat, or bring a team together." : "Create your first Sprite and make it your own."}
                >
                  <button
                    className="button button-quiet"
                    onClick={() => setDialog({ kind: "team" })}
                    disabled={!canCreateTeam}
                  >
                    <Users size={16} />
                    New team
                  </button>
                  <button
                    className="button button-primary"
                    onClick={() => setDialog({ kind: "orbit" })}
                  >
                    <Plus size={16} />
                    Create Sprite
                  </button>
                </PageHeading>
                <section className="universe-banner">
                  <div className="universe-copy">
                    <span className="banner-kicker">
                      <span className="online-indicator" />A HOME FOR YOUR
                      SPRITES
                    </span>
                    <h2>
                      Your Sprites,
                      <br />
                      on your desktop.
                    </h2>
                    <p>
                      Give each Sprite a specialty, a personality, and a place on
                      your desktop.
                    </p>
                    <button
                      className="banner-link"
                      onClick={() =>
                        void action(
                          "set_desktop_expanded",
                          { expanded: true },
                          native
                            ? "Your Sprites are on the desktop."
                            : "Desktop characters are available in the native app.",
                        )
                      }
                    >
                      Bring Sprites to desktop <ArrowRight size={15} />
                    </button>
                  </div>
                  <div className="universe-art" aria-hidden="true">
                    <div className="orbital-path path-one" />
                    <div className="orbital-path path-two" />
                    <div className="orbital-path path-three" />
                    <div className="banner-sun">
                      <Planet sun color="#e8aa62" size={118} />
                    </div>
                    {data.orbits.slice(0, 3).map((orbit, index) => (
                      <div
                        className={`banner-planet banner-planet-${index}`}
                        key={orbit.id}
                      >
                        <Planet
                          identity={orbit.avatarSeed || orbit.id}
                          color={orbit.color}
                          size={index === 1 ? 69 : 55}
                        />
                      </div>
                    ))}
                    <span className="star star-one">✦</span>
                    <span className="star star-two">✧</span>
                    <span className="star star-three">·</span>
                  </div>
                </section>
                <div className="workspace-stats">
                  <div>
                    <span className="stat-icon">
                      <OrbitIcon size={17} />
                    </span>
                    <strong>{spriteCount}</strong>
                    <span>{spriteCount === 1 ? "Sprite" : "Sprites"} in your team</span>
                  </div>
                  <div>
                    <span className="stat-icon green">
                      <Activity size={17} />
                    </span>
                    <strong>{running.length}</strong>
                    <span>working right now</span>
                  </div>
                  <div>
                    <span className="stat-icon purple">
                      <Unplug size={17} />
                    </span>
                    <strong>
                      {data.providers.filter(isProviderConfigured).length}
                    </strong>
                    <span>model connections</span>
                  </div>
                </div>
                <div className="section-heading">
                  <h2>
                    Meet your team <span>{spriteCount}</span>
                  </h2>
                  <div className="section-actions">
                    <div className="search-input">
                      <Search size={15} />
                      <input
                        aria-label="Find a Sprite"
                        placeholder="Find a Sprite…"
                        value={search}
                        onChange={(event) => setSearch(event.target.value)}
                      />
                    </div>
                    <button
                      className="icon-button"
                      aria-label="Import a Sprite profile"
                      title="Import Sprite"
                      onClick={() => importFile.current?.click()}
                    >
                      <ArrowDownToLine size={17} />
                    </button>
                  </div>
                </div>
                <div className="orbit-grid">
                  {filteredOrbits.map((orbit) => {
                    const isWorking = running.some(
                      (task) => task.spriteId === orbit.id,
                    );
                    const isConnected = data.providers.some(
                      (provider) =>
                        provider.id === orbit.providerId &&
                        isProviderConfigured(provider),
                    );
                    return (
                      <article
                        className="orbit-card"
                        key={orbit.id}
                        style={
                          { "--orbit-color": orbit.color } as CSSProperties
                        }
                      >
                        <div className="orbit-card-top">
                          <span
                            className={`status-pill ${isWorking ? "working" : ""}`}
                          >
                            <span />
                            {!orbit.enabled
                              ? "Paused"
                              : isWorking
                                ? "Working"
                                : isConnected
                                  ? "Ready to help"
                                  : "Needs a model"}
                          </span>
                          <details className="card-menu">
                            <summary
                              className="icon-button"
                              aria-label={`Actions for ${orbit.name}`}
                            >
                              <Ellipsis size={18} />
                            </summary>
                            <div>
                              <button
                                onClick={() =>
                                  setDialog({ kind: "orbit", value: orbit })
                                }
                              >
                                <Settings2 size={14} />
                                Edit Sprite
                              </button>
                              {native && <button type="button" onClick={() => setDialog({ kind: "sprite-sharing", spriteId: orbit.id })}>
                                <Radio size={14} /> Relay sharing
                              </button>}
                              <button onClick={() => void exportOrbit(orbit)}>
                                <FileJson size={14} />
                                Export profile
                              </button>
                              <button
                                onClick={() =>
                                  void action("save_orbit", {
                                    orbit: {
                                      ...orbit,
                                      enabled: !orbit.enabled,
                                    },
                                  })
                                }
                              >
                                <Power size={14} />
                                {orbit.enabled ? "Pause" : "Enable"}
                              </button>
                              <button
                                className="danger-text"
                                onClick={() =>
                                  setConfirm({
                                    title: `Remove ${orbit.name}?`,
                                    description:
                                      "Remove this Sprite from your team. Export its profile first if you want a copy.",
                                    action: () =>
                                      api("delete_orbit", { id: orbit.id }),
                                  })
                                }
                              >
                                <Trash2 size={14} />
                                Remove
                              </button>
                            </div>
                          </details>
                        </div>
                        <div className="card-planet">
                          <Planet
                            identity={orbit.avatarSeed || orbit.id}
                            color={orbit.color}
                            name={orbit.name}
                            size={103}
                            busy={isWorking}
                          />
                        </div>
                        <h3>{orbit.name}</h3>
                        <span className="orbit-role">{orbit.role}</span>
                        <p className="orbit-personality">
                          {orbit.personality || orbit.tasks || orbit.role}
                        </p>
                        <div className="tool-tags">
                          <span>All tools</span>
                          <span>{orbit.autonomy === "ask" ? "Ask first" : orbit.autonomy === "trusted" ? "Trusted" : "Balanced"}</span>
                        </div>
                        <div className="orbit-card-footer thread-card-actions">
                          <button onClick={() => void startChat(orbit)}>
                            <MessageCircle size={15} />
                            Chat with {orbit.name}
                            <ArrowRight size={14} />
                          </button>
                          <button onClick={() => browseSpriteThreads(orbit)} aria-label={`Browse ${orbit.name}’s threads`}>
                            <History size={15} /> Threads
                          </button>
                        </div>
                      </article>
                    );
                  })}
                  {filteredRemote.map(sprite => <article className="orbit-card remote-sprite-card" key={remoteSpriteKey(sprite)}
                    style={{ "--orbit-color": sprite.color } as CSSProperties}>
                    <div className="orbit-card-top">
                      <span className="status-pill"><span />{sprite.online ? "Host online" : "Host offline"}</span>
                      <span className="remote-sprite-badge" title={sprite.relayName}>{sprite.relayName || "Remote"}</span>
                    </div>
                    <div className="card-planet">
                      <Planet identity={sprite.avatarSeed || sprite.spriteId} color={sprite.color} name={sprite.name} size={103} />
                    </div>
                    <h3>{sprite.name}</h3>
                    {sprite.role && <span className="orbit-role">{sprite.role}</span>}
                    {sprite.hostName && <p className="orbit-personality">{sprite.hostName}</p>}
                    <div className="orbit-card-footer">
                      <button onClick={() => openRemote(sprite)}>
                        <MessageCircle size={15} /> Chat with {sprite.name} <ArrowRight size={14} />
                      </button>
                      <ContainerSettingsButton sprite={sprite} />
                    </div>
                  </article>)}
                  <button
                    className="add-orbit-card"
                    onClick={() => setDialog({ kind: "orbit" })}
                  >
                    <span>
                      <Plus size={23} />
                    </span>
                    <strong>Meet your next Sprite</strong>
                    <p>
                      A new specialty.
                      <br />A new perspective.
                    </p>
                    <span className="add-orbit-link">
                      Create a Sprite <ArrowRight size={13} />
                    </span>
                  </button>
                </div>
                {search && filteredOrbits.length === 0 && filteredRemote.length === 0 && (
                  <p className="muted centered">No Sprites match “{search}”.</p>
                )}
                <div className="bottom-note">
                  <ShieldCheck size={15} />
                  <span>
                    Your Sprites have their own memories. Shared projects bring
                    them together.
                  </span>
                </div>
              </div>
            )}
            {page === "chat" && (currentConversation ? (
              <Chat
                key={currentConversation.id}
                conversation={currentConversation}
                data={data}
                onBack={() => go("home")}
                onConnections={() => go("connections")}
                onOrbitChanged={() => { go("home"); void refresh(); }}
                onEditTeam={() => setDialog({ kind: "team", value: currentConversation })}
                onShareTeam={() => setDialog({ kind: "team-sharing", conversationId: currentConversation.id })}
                onBrowseThreads={currentThreadOrbit ? () => browseSpriteThreads(currentThreadOrbit) : undefined}
                onOpenThread={openThread}
                diffStats={chatDiffStats}
                onOpenDiffs={selectedDirectOrbit ? () => showSpriteDiffs(selectedDirectOrbit) : undefined}
              />
            ) : (
              <div className="page-content">
                <Empty icon={<MessageCircle size={24} />} title="Choose a chat" action={<button className="button button-primary" onClick={() => go("home")}>Go to your Solar system</button>}>
                  Pick a direct message or team from the sidebar.
                </Empty>
              </div>
            ))}
            {page === "remoteChat" && remote && <RemoteChat key={`${remoteSpriteKey(remote)}:${selectedRemoteThread ?? ""}`}
              sprite={remote} initialThreadId={selectedRemoteThread} navigationId={remoteNavigation}
              hostSprites={remoteSprites.filter(sprite => sprite.hostId === remote.hostId)} onBack={() => go("home")}
              onOpenDiffs={remote.kind === "team" || !remote.online ? undefined : () => showRemoteDiffs(remote)} />}
            {page === "projects" && (
              <div className="page-content">
                <PageHeading
                  title="Projects"
                  description="Choose where your Sprites work, manage access, and review Git changes."
                >
                  <button
                    className="button button-primary"
                    onClick={() => setDialog({ kind: "project" })}
                  >
                    <Plus size={16} />
                    Add project
                  </button>
                </PageHeading>
                <div className="project-view-tabs" role="group" aria-label="Project views">
                  <button type="button" aria-pressed={projectView === "projects"} onClick={() => { setProjectView("projects"); setDiffSpriteId(undefined); setRemoteDiffFocus(undefined); }}>Projects</button>
                  <button type="button" aria-pressed={projectView === "diffs"} onClick={() => setProjectView("diffs")}>Diffs</button>
                </div>
                {showingDiffs ? <>
                  {!remoteDiffFocus && <ProjectDiffs data={data} {...diffOverview} spriteId={diffSpriteId} onClearSprite={() => setDiffSpriteId(undefined)} />}
                  {!diffSpriteId && <RemoteProjectDiffs key={JSON.stringify(remoteDiffFocus ?? null)} feed={remoteProjects}
                    focus={remoteDiffFocus} onClearFocus={() => setRemoteDiffFocus(undefined)} />}
                </> : <>
                {data.projects.length ? (
                  <div className="project-grid">
                    {data.projects.map((project) => (
                      <article
                        className="surface-card project-card"
                        key={project.id}
                      >
                        <div className="surface-card-title">
                          <span className="surface-icon">
                            <Folder size={21} />
                          </span>
                          <button
                            className="icon-button"
                            onClick={() =>
                              setDialog({ kind: "project", value: project })
                            }
                            aria-label={`Edit ${project.name}`}
                          >
                            <Settings2 size={16} />
                          </button>
                        </div>
                        <h3>{project.name}</h3>
                        <p>
                          {project.description || (project.gitUrl ? "Remote Git repository" : "Local project folder")}
                        </p>
                        <code>{project.gitUrl || project.directory}</code>
                        <ProjectControls project={project} data={data} refresh={refresh} />
                      </article>
                    ))}
                  </div>
                ) : !remoteProjects.items.length && !remoteProjects.loading ? (
                  <Empty
                    icon={<Folder size={29} />}
                    title="Add your first project"
                    action={
                      <button
                        className="button button-primary"
                        onClick={() => setDialog({ kind: "project" })}
                      >
                        <Plus size={15} />
                        Add project
                      </button>
                    }
                  >
                    Use an existing folder on this computer, or give your Sprites a Git repository to check out in their own workspaces.
                  </Empty>
                ) : null}
                <RemoteProjects feed={remoteProjects} onReview={showRemoteDiffs} />
                <SharedFoldersPanel data={data} refresh={refresh} />
                </>}
              </div>
            )}
            {page === "secrets" && <div className="page-content">
              <PageHeading title="Secrets" description="Store credentials on this computer or a remote Sprite’s host. Give trusted Sprites a reference they can use in code." />
              <SecretsVault sprites={data.orbits} remoteSprites={remoteSprites} />
            </div>}
            {page === "connections" && (
              <div className="page-content connections-page">
                <PageHeading
                  title="Connections"
                  description="Pair devices, connect models, and manage the tools your Sprites can use."
                >
                  <button
                    className="button button-primary"
                    onClick={() => setDialog({ kind: "provider" })}
                  >
                    <Plus size={16} />
                    Add model connection
                  </button>
                </PageHeading>
                <RelayPairingPanel />
                <KubernetesSprites upgrades={spriteUpgrades} watched={data.settings.spriteClusters ?? []}
                  onSave={async spriteClusters => { await action("save_settings", { settings: { ...data.settings, spriteClusters } }); }} />
                <hr className="connections-divider" aria-hidden="true" />
                <section aria-labelledby="connections-models-heading">
                  <div className="section-heading">
                    <h2 id="connections-models-heading">Model connections</h2>
                    <span className="subtle-label">
                      Credentials stay in secure local storage
                    </span>
                  </div>
                  {data.providers.length ? (
                    <div className="connection-grid">
                      {data.providers.map((provider) => (
                        <article
                          className="surface-card connection-card"
                          key={provider.id}
                        >
                          <div className="surface-card-title">
                            <span className="provider-symbol">
                              {provider.kind === "claude" ? (
                                "✳"
                              ) : provider.kind === "chatgpt" ? (
                                "◎"
                              ) : (
                                <Globe2 size={22} />
                              )}
                            </span>
                            <span
                              className={`status-pill ${provider.connected ? "connected" : ""}`}
                            >
                              <span />
                              {provider.connected
                                ? "Connected"
                                : isProviderConfigured(provider)
                                  ? "Configured"
                                  : "Not connected"}
                            </span>
                          </div>
                          <h3>{provider.name}</h3>
                          <p>
                            {provider.kind === "chatgpt"
                              ? "ChatGPT subscription · native Rig"
                              : provider.kind === "claude"
                                ? "Claude subscription · experimental"
                                : provider.baseUrl}
                          </p>
                          {provider.experimental && (
                            <span className="experimental-pill">
                              Experimental · unsupported provider mode
                            </span>
                          )}
                          <div className="model-chips">
                            {provider.models.slice(0, 3).map((model) => (
                              <span key={model}>{model}</span>
                            ))}
                            {provider.models.length > 3 && (
                              <span>+{provider.models.length - 3} models</span>
                            )}
                          </div>
                          <div className="button-row wrap">
                            {["chatgpt", "claude"].includes(provider.kind) &&
                              !provider.connected && (
                                <button
                                  className="button button-primary button-small"
                                  disabled={logins[provider.id]?.pending}
                                  onClick={() => void startLogin(provider.id)}
                                >
                                  {logins[provider.id]?.pending ? (
                                    <>
                                      <LoaderCircle className="spin" size={13} />
                                      Signing in…
                                    </>
                                  ) : (
                                    <>
                                      Sign in <ArrowRight size={13} />
                                    </>
                                  )}
                                </button>
                              )}
                            <button
                              className="button button-secondary button-small"
                              onClick={() =>
                                void action(
                                  "discover_models",
                                  { id: provider.id },
                                  "Model list refreshed.",
                                )
                              }
                            >
                              Discover models
                            </button>
                            <button
                              className="icon-button"
                              aria-label={`Edit ${provider.name}`}
                              onClick={() =>
                                setDialog({ kind: "provider", value: provider })
                              }
                            >
                              <Settings2 size={15} />
                            </button>
                            {provider.connected && (
                              <button
                                className="icon-button"
                                aria-label={`Disconnect ${provider.name}`}
                                onClick={() =>
                                  setConfirm({
                                    title: `Disconnect ${provider.name}?`,
                                    description:
                                      "Remove this connection’s stored credentials. Its configuration will remain.",
                                    action: () =>
                                      api("logout_provider", { id: provider.id }),
                                  })
                                }
                              >
                                <Unplug size={15} />
                              </button>
                            )}
                          </div>
                        </article>
                      ))}
                    </div>
                  ) : (
                    <Empty
                      icon={<Sparkles size={29} />}
                      title="Choose where your Sprites think"
                      action={
                        <button
                          className="button button-primary"
                          onClick={() => setDialog({ kind: "provider" })}
                        >
                          <Plus size={15} />
                          Connect your first model
                        </button>
                      }
                    >
                      Connect LiteLLM, an OpenAI-compatible endpoint, or a
                      supported subscription. Local model endpoints work too.
                    </Empty>
                  )}
                </section>
                <hr className="connections-divider" aria-hidden="true" />
                <section aria-labelledby="connections-tools-heading">
                  <div className="section-heading">
                    <h2 id="connections-tools-heading">Extra tools · MCP</h2>
                    <button
                      className="button button-secondary button-small"
                      onClick={() => setDialog({ kind: "mcp" })}
                    >
                      <Plus size={15} />
                      Add MCP server
                    </button>
                  </div>
                  {(data.mcpServers ?? []).length ? (
                    <div className="connection-grid">
                      {data.mcpServers?.map(server => <McpConnectionCard key={server.id} server={server}
                        onConnected={async () => { await refresh(); setToast(`Connected to ${server.name}.`); }}
                        onEdit={() => setDialog({ kind: "mcp", value: server })}
                        onRemove={() => setConfirm({
                          title: `Remove ${server.name}?`,
                          description: "Disconnect this MCP tool server and remove its configuration.",
                          action: () => api("delete_mcp_server", { id: server.id }),
                        })} />)}
                    </div>
                  ) : (
                    <div className="inline-empty">
                      <Radio size={19} />
                      <p>
                        Connect standard MCP servers to extend your Sprites’ tools.
                      </p>
                    </div>
                  )}
                </section>
              </div>
            )}
            {page === "memory" && (
              <div className="page-content">
                <PageHeading title="Memories" description="Knowledge shared across your Solar System, selected Sprites, or projects.">
                  <button className="button button-primary" onClick={() => setDialog({ kind: "memory" })}><Plus size={16} />Add memory</button>
                </PageHeading>
                <MemoriesPanel data={data} memories={memories} remoteSprites={remoteSprites}
                  query={search} owner={memoryOwner} onSearch={setSearch} onFilter={setMemoryOwner}
                  onEdit={memory => setDialog({ kind: "memory", value: memory })}
                  onDelete={memory => setConfirm({ title: "Forget this memory?", description: "This removes the shared memory for everyone attached to it. Conversation messages remain.", action: () => api("delete_memory", { id: memory.id }) })} />
              </div>
            )}
            {page === "skills" && (
              <div className="page-content">
                <PageHeading title="Skills" description="Share reusable techniques and instructions with your Sprites." />
                <SkillsPanel data={data} remoteSprites={remoteSprites} />
              </div>
            )}
            {page === "routines" && (
              <div className="page-content">
                <PageHeading title="Routines" description="Ask a Sprite in chat to set up a routine, then review its schedule and run history here." />
                <div className="notice page-notice"><Clock3 size={18} /><p>Local routines run while Solar is open and your computer is awake, within the Sprite’s existing permissions. Each routine uses the local time of the device it runs on.</p></div>
                {(data.routines.length > 0 || remoteRoutines.items.length > 0) && <div className="routine-list">{data.routines.map(routine => <article className="surface-card routine-card" key={routine.id}>
                  <Planet identity={data.orbits.find(orbit => orbit.id === routine.spriteId)?.avatarSeed || routine.spriteId} color={data.orbits.find(orbit => orbit.id === routine.spriteId)?.color} size={52} />
                  <details className="routine-details"><summary><strong>{routine.title || routine.prompt.split("\n")[0]}</strong><span className="subtle-label">{orbitName(routine.spriteId)} · {routine.trigger === "cron" ? "Scheduled" : routine.trigger === "folder" ? "When project files change" : routine.trigger === "completion" ? "After task completion" : `Every ${routine.intervalMinutes} minutes`}</span></summary>
                    <div className="routine-markdown"><ReactMarkdown remarkPlugins={[remarkGfm]}>{routine.prompt}</ReactMarkdown></div>
                    {routine.projectId && <p className="subtle-label">Project: {data.projects.find(project => project.id === routine.projectId)?.name ?? "Unavailable"}</p>}
                    {routine.lastRunAt && <p className="subtle-label">Last run: {new Date(routine.lastRunAt).toLocaleString()}</p>}
                    <div className="button-row"><button className="button button-secondary" onClick={async () => {
                      const thread = await action("run_routine", { id: routine.id }) as Conversation | undefined;
                      if (thread) openThread(thread);
                    }}>Run now</button><button className="button button-quiet" onClick={() => setConfirm({ title: `Delete ${routine.title || "this routine"}?`, description: "Stop future scheduled runs. Running work will continue.", action: () => api("delete_routine", { id: routine.id }) })}>Delete</button></div>
                  </details>
                  <button className="button button-quiet" aria-label={`Run history for ${routine.title || "routine"}`} onClick={() => setDialog({
                    kind: "threads", title: `${routine.title || "Routine"} run history`, scope: { routineId: routine.id },
                  })}><History size={15} /> Run history</button>
                  <button className={`switch ${routine.enabled ? "on" : ""}`} role="switch" aria-checked={routine.enabled} aria-label={`Enable ${routine.title || "routine"}`} onClick={() => void action("save_routine", { routine: { ...routine, enabled: !routine.enabled } })}><span /></button>
                  <button className="icon-button" aria-label="Edit routine schedule" onClick={() => setDialog({ kind: "routine", value: routine })}><Settings2 size={16} /></button>
                </article>)}
                  {remoteRoutines.items.map(({ key, item, sprites: [sprite] }) => <RemoteRoutineCard key={key} routine={item} sprite={sprite}
                    onBrowse={() => setDialog({ kind: "remote-routine-history", spriteKey: remoteSpriteKey(sprite), routineId: item.id, title: remoteRoutineTitle(item) })} />)}
                </div>}
                <RemoteResourceControls kind="routines" feed={remoteRoutines} />
                {!data.routines.length && !remoteRoutines.items.length && !remoteRoutines.loading && !remoteRoutines.error &&
                  <Empty icon={<Clock3 size={29} />} title="Helpful habits start with a conversation">Ask a Sprite something like “Check my project every weekday at 9 AM.” It will create the routine and choose a clear title and instructions.</Empty>}
              </div>
            )}
            {page === "settings" && (
              <div className="page-content settings-page">
                <PageHeading
                  title="Settings"
                  description="Make Solar comfortable on your desktop."
                />
                {native && <section className="settings-section">
                  <h2>Solar Relay</h2>
                  <RelaySyncControls onConnections={() => go("connections")} />
                </section>}
                <section className="settings-section">
                  <h2>Desktop companions</h2>
                  <SettingsRow
                    title="Show desktop companions"
                    description="Keep the sun within reach while Solar runs."
                  >
                    <button
                      className={`switch ${data.settings.desktopEnabled !== false ? "on" : ""}`}
                      role="switch"
                      aria-checked={data.settings.desktopEnabled !== false}
                      aria-label="Show desktop companions"
                      onClick={() =>
                        void action("save_settings", {
                          settings: {
                            ...data.settings,
                            desktopEnabled:
                              data.settings.desktopEnabled === false,
                          },
                        })
                      }
                    >
                      <span />
                    </button>
                  </SettingsRow>
                  <SettingsRow
                    title="Sprite chimes"
                    description="A short, distinct melody when a Sprite needs you while companions are collapsed."
                  >
                    <button
                      className={`switch ${data.settings.attentionSound !== false ? "on" : ""}`}
                      role="switch"
                      aria-checked={data.settings.attentionSound !== false}
                      aria-label="Sprite chimes"
                      onClick={() =>
                        void action("save_settings", {
                          settings: {
                            ...data.settings,
                            attentionSound: data.settings.attentionSound === false,
                          },
                        })
                      }
                    >
                      <span />
                    </button>
                  </SettingsRow>
                  <SettingsRow
                    title="Chime volume"
                    description="A gentle nudge. Your Mac’s system volume still applies."
                  >
                    <label className="attention-volume">
                      <input
                        type="range"
                        min="0"
                        max="1"
                        step="0.05"
                        aria-label="Chime volume"
                        value={Number(data.settings.attentionVolume ?? 0.35)}
                        onChange={(event) =>
                          void action("save_settings", {
                            settings: {
                              ...data.settings,
                              attentionVolume: Number(event.target.value),
                            },
                          })
                        }
                      />
                      <output>{Math.round(Number(data.settings.attentionVolume ?? 0.35) * 100)}%</output>
                    </label>
                  </SettingsRow>
                  <SettingsRow
                    title="Preview a Sprite’s nudge"
                    description={native ? "See the top-of-screen peek and hear its generated melody." : "Preview the top-of-screen peek. Chimes play in the desktop app."}
                  >
                    <div className="attention-preview-control">
                      <select
                        aria-label="Sprite to preview"
                        value={data.orbits.some((orbit) => orbit.id === previewSpriteId && orbit.enabled) ? previewSpriteId : data.orbits.find((orbit) => orbit.enabled)?.id ?? ""}
                        onChange={(event) => setPreviewSpriteId(event.target.value)}
                        disabled={!data.orbits.some((orbit) => orbit.enabled)}
                      >
                        {data.orbits.filter((orbit) => orbit.enabled).map((orbit) => (
                          <option key={orbit.id} value={orbit.id}>{orbit.name}</option>
                        ))}
                      </select>
                      <button
                        className="button button-secondary"
                        disabled={!data.orbits.some((orbit) => orbit.enabled)}
                        onClick={() => {
                          const orbit = data.orbits.find((item) => item.id === previewSpriteId && item.enabled) ?? data.orbits.find((item) => item.enabled);
                          if (orbit) void action("preview_attention", { spriteId: orbit.id });
                        }}
                      >
                        <Bell size={14} /> Preview
                      </button>
                    </div>
                  </SettingsRow>
                  <SettingsRow
                    title="Reduce motion"
                    description="Use gentler transitions and pause decorative animation."
                  >
                    <button
                      className={`switch ${data.settings.reducedMotion ? "on" : ""}`}
                      role="switch"
                      aria-checked={Boolean(data.settings.reducedMotion)}
                      aria-label="Reduce motion"
                      onClick={() =>
                        void action("save_settings", {
                          settings: {
                            ...data.settings,
                            reducedMotion: !data.settings.reducedMotion,
                          },
                        })
                      }
                    >
                      <span />
                    </button>
                  </SettingsRow>
                  <SettingsRow
                    title="Companion visibility"
                    description="Above ordinary applications, hidden during fullscreen use."
                  >
                    <span className="value-label">Across Spaces</span>
                  </SettingsRow>
                </section>
                <section className="settings-section">
                  <h2>Welcome experience</h2>
                  <SettingsRow title="Sound effects" description="Clicks, Solar’s introduction, and Sprite sound feedback.">
                    <button className={`switch ${data.settings.soundEffects !== false ? "on" : ""}`} role="switch" aria-checked={data.settings.soundEffects !== false} aria-label="Sound effects" onClick={() => void action("save_settings", { settings: { ...data.settings, soundEffects: data.settings.soundEffects === false } })}><span /></button>
                  </SettingsRow>
                  <SettingsRow title="Sound effects volume" description="Intro and click volume. Sprite chimes have their own volume.">
                    <label className="attention-volume">
                      <input type="range" min="0" max="0.5" step="0.01" aria-label="Sound effects volume" value={Number(data.settings.soundEffectsVolume ?? 0.25)} onChange={(event) => void action("save_settings", { settings: { ...data.settings, soundEffectsVolume: Number(event.target.value) } })} />
                      <output>{Math.round(Number(data.settings.soundEffectsVolume ?? 0.25) * 200)}%</output>
                    </label>
                  </SettingsRow>
                  <SettingsRow title="Welcome tour" description="Replay Solar’s origin and revisit setup. Your existing profiles and connections stay in place.">
                    <button className="button button-secondary" onClick={() => setReplayWelcome(true)}><Sparkles size={14} /> Replay welcome tour</button>
                  </SettingsRow>
                </section>
                <section className="settings-section">
                  <h2>Work and connections</h2>
                  <SettingsRow title="Secrets vault" description="Manage named credentials, sensitive files, and Sprite access.">
                    <button className="button button-secondary" onClick={() => go("secrets")}><LockKeyhole size={14} /> Manage secrets</button>
                  </SettingsRow>
                  <SettingsRow title="Routine thread history" description="New messages, task activity, and renaming a routine thread restart the timer. Threads with unfinished tasks stay available.">
                    <RoutineRetentionControl hours={data.settings.routineThreadRetentionHours ?? 72} onSave={async hours => {
                      await api("save_settings", { settings: { ...data.settings, routineThreadRetentionHours: hours } });
                      await refresh();
                    }} />
                  </SettingsRow>
                  <ModelTurnSetting settings={data.settings} onSave={settings =>
                    void action("save_settings", { settings }, "Model turn setting saved.")
                  } />
                  <BusyMessageSetting settings={data.settings} onSave={settings =>
                    void action("save_settings", { settings }, "Busy message setting saved.")
                  } />
                  <AutoResumeSetting settings={data.settings} onSave={settings =>
                    void action("save_settings", { settings }, "Automatic resume setting saved.")
                  } />
                  <SettingsRow
                    title="Concurrent model turns"
                    description="Limit how many Sprites can make model requests at once."
                  >
                    <select
                      aria-label="Concurrent model turns"
                      value={Number(data.settings.maxConcurrent ?? 2)}
                      onChange={(event) =>
                        void action("save_settings", {
                          settings: {
                            ...data.settings,
                            maxConcurrent: Number(event.target.value),
                          },
                        })
                      }
                    >
                      {[1, 2, 3, 4].map((count) => (
                        <option key={count}>{count}</option>
                      ))}
                    </select>
                  </SettingsRow>
                  <SettingsRow
                    title="Experimental Claude subscriptions"
                    description="Enable unsupported native subscription access with an explicit warning."
                  >
                    <button
                      className={`switch ${data.settings.experimentalClaude ? "on" : ""}`}
                      role="switch"
                      aria-checked={Boolean(data.settings.experimentalClaude)}
                      aria-label="Enable experimental Claude subscriptions"
                      onClick={() => {
                        if (data.settings.experimentalClaude)
                          void action("save_settings", {
                            settings: {
                              ...data.settings,
                              experimentalClaude: false,
                            },
                          });
                        else
                          setConfirm({
                            title: "Enable experimental Claude subscriptions?",
                            description:
                              "Anthropic does not support third-party subscription use. Access may stop working or accounts may be restricted. Enable only if you accept this limitation.",
                            action: () =>
                              api("save_settings", {
                                settings: {
                                  ...data.settings,
                                  experimentalClaude: true,
                                },
                              }),
                          });
                      }}
                    >
                      <span />
                    </button>
                  </SettingsRow>
                </section>
                <TaskAutonomySettings settings={data.settings} onSave={settings =>
                  action("save_settings", { settings }, "Task autonomy settings saved.")
                } />
                <section className="settings-section" aria-label="Software updates">
                  <UpdatesPanel updates={updates} />
                </section>
                <section className="settings-section">
                  <h2>About Solar</h2>
                  <SettingsRow
                    title={appVersion ? `Solar ${appVersion}` : "Solar"}
                    description="A local home for your personal team of Sprites."
                  >
                    <span className="value-label">AGPL-3.0-only</span>
                  </SettingsRow>
                  <SettingsRow
                    title="Your data"
                    description="Profiles, conversations, projects, and memory are stored locally. Model requests go to the connection you select."
                  >
                    <LockKeyhole size={18} />
                  </SettingsRow>
                </section>
                <ResetSolar onReset={async () => {
                  await api("reset_solar", { confirmed: true });
                  if (!native) {
                    setConversationId(null);
                    setDialog(null);
                    setPage("orbits");
                    await refresh();
                    setReplayWelcome(true);
                  }
                }} />
              </div>
            )}
          </>
        )}
      </main>
      <input
        ref={importFile}
        type="file"
        accept="application/json,.json"
        hidden
        onChange={(event) => {
          void importOrbit(event.target.files?.[0]);
          event.target.value = "";
        }}
      />
      {toast && (
        <div className="toast" role="status">
          <Check size={16} />
          {toast}
          <button
            aria-label="Dismiss notification"
            onClick={() => setToast("")}
          >
            <X size={14} />
          </button>
        </div>
      )}
      {dialog?.kind === "orbit" && (
        <OrbitForm
          data={data}
          existing={dialog.value}
          onClose={() => setDialog(null)}
          onSaved={saved}
        />
      )}
      {dialog?.kind === "orbit-settings" && (() => {
        const orbit = data.orbits.find((item) => item.id === dialog.spriteId);
        return orbit ? <OrbitSettingsPanel key={orbit.id} orbit={orbit} data={data}
          onConnections={() => { setDialog(null); go("connections"); }}
          onClose={() => setDialog(null)} onChanged={(change) => { if (change !== "edit") setDialog(null); void refresh(); }} /> : null;
      })()}
      {dialog?.kind === "sprite-sharing" && <Modal title={data.orbits.find(orbit => orbit.id === dialog.spriteId)?.name ?? "Sprite"} onClose={() => setDialog(null)}>
        <div className="form-body"><SpriteRelaySharing spriteId={dialog.spriteId}
          onConnections={() => { setDialog(null); go("connections"); }} /></div>
      </Modal>}
      {dialog?.kind === "provider" && (
        <ProviderForm
          existing={dialog.value}
          settings={data.settings}
          onClose={() => setDialog(null)}
          onSaved={saved}
        />
      )}
      {dialog?.kind === "project" && (
        <ProjectForm
          existing={dialog.value}
          onClose={() => setDialog(null)}
          onSaved={saved}
        />
      )}
      {dialog?.kind === "routine" && (
        <RoutineForm
          data={data}
          existing={dialog.value}
          onClose={() => setDialog(null)}
          onSaved={saved}
        />
      )}
      {dialog?.kind === "threads" && <ThreadBrowser
        data={data} scope={dialog.scope} title={dialog.title} selectedId={conversationId}
        onOpen={openThread} onClose={closeDialog} onChanged={refresh}
      />}
      {dialog?.kind === "remote-routine-history" && <RemoteRoutineHistory
        sprite={remoteSprites.find(sprite => remoteSpriteKey(sprite) === dialog.spriteKey)}
        routineId={dialog.routineId} title={dialog.title} onOpen={openRemote} onClose={closeDialog}
      />}
      {dialog?.kind === "mcp" && (
        <McpForm
          existing={dialog.value}
          onClose={() => setDialog(null)}
          onSaved={saved}
        />
      )}
      {dialog?.kind === "memory" && (
        <MemoryForm
          data={data}
          existing={dialog.value}
          onClose={() => setDialog(null)}
          onSaved={saved}
        />
      )}
      {dialog?.kind === "team" && (
        <TeamForm
          data={data}
          existing={dialog.value}
          onClose={() => setDialog(null)}
          onSaved={(conversation) => {
            openThread(conversation);
            void refresh();
          }}
          onDeleted={() => {
            closeDialog();
            go("home");
            void refresh();
          }}
        />
      )}
      {dialog?.kind === "team-sharing" && <TeamRelaySharing
        teamId={dialog.conversationId} orbits={data.orbits}
        onConnections={() => { closeDialog(); go("connections"); }} onClose={closeDialog}
      />}
      {dialog?.kind === "export" && (
        <Modal
          title="Portable Sprite profile"
          subtitle="This profile contains its personality and configuration. Review it before sharing."
          onClose={() => setDialog(null)}
        >
          <div className="form-body">
            <textarea
              className="export-json"
              rows={15}
              readOnly
              value={dialog.json}
            />
            <div className="button-row">
              <button
                className="button button-primary"
                onClick={() => {
                  void navigator.clipboard
                    .writeText(dialog.json)
                    .then(() => setToast("Profile copied."))
                    .catch((failure) => setError(errorText(failure)));
                }}
              >
                Copy profile
              </button>
              <button
                className="button button-secondary"
                onClick={() => {
                  const url = URL.createObjectURL(
                    new Blob([dialog.json], { type: "application/json" }),
                  );
                  const link = document.createElement("a");
                  link.href = url;
                  link.download = "sprite.solar.json";
                  link.click();
                  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
                }}
              >
                <Download size={15} />
                Download
              </button>
            </div>
          </div>
        </Modal>
      )}
      {dialog?.kind === "help" && (
        <Modal
          title="About Solar"
          subtitle={appVersion ? `Version ${appVersion}` : undefined}
          onClose={() => setDialog(null)}
        >
          <div className="form-body help-body">
            <Planet sun color="#e8aa62" size={104} />
            <p>
              Start by connecting a model. Create a Sprite, choose its specialty
              and tools, and open a conversation. Shared projects let your
              Sprites work together while keeping their private memories
              separate.
            </p>
            <p>
              Hover over the desktop sun to see orbital paths. Click to bring
              your Sprites out, drag them to a comfortable spot, and click a
              Sprite to chat.
            </p>
            {!native && (
              <div className="notice">
                This browser is a UI preview. Model calls, screen sharing, and
                native tools run in the desktop application.
              </div>
            )}
            <UpdatesPanel updates={updates} onReview={() => { setDialog(null); updates.review(); }} />
          </div>
        </Modal>
      )}
      {confirm && (
        <Modal title={confirm.title} onClose={() => setConfirm(null)}>
          <div className="form-body">
            <p className="confirm-description">{confirm.description}</p>
            <div className="button-row justify-end">
              <button
                className="button button-quiet"
                onClick={() => setConfirm(null)}
              >
                Cancel
              </button>
              <button
                className="button button-primary"
                disabled={busy}
                onClick={() => {
                  setBusy(true);
                  void confirm
                    .action()
                    .then(async () => {
                      setConfirm(null);
                      await refresh();
                    })
                    .catch((failure) => setError(errorText(failure)))
                    .finally(() => setBusy(false));
                }}
              >
                {busy && <LoaderCircle size={15} className="spin" />}Confirm
              </button>
            </div>
          </div>
        </Modal>
      )}
      {!updatesBlocked && <UpdateDialog updates={updates} activeWork={running.length > 0} />}
    </div></BrowserTunnelProvider>
  );
}

function SettingsRow({
  title,
  description,
  children,
}: {
  title: string;
  description: string;
  children: ReactNode;
}) {
  return (
    <div className="settings-row">
      <div>
        <h3>{title}</h3>
        <p>{description}</p>
      </div>
      {children}
    </div>
  );
}
