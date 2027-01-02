import { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Ellipsis, FileJson, History, Plus, Power, Radio, Search, Settings2, Trash2 } from "lucide-react";
import { native } from "../api";
import type { ModelLadderView, Orbit, Provider, Task } from "../types";
import { Planet } from "./Planet";
import { ContainerSettingsButton } from "./ContainerOrbitSettings";
import { orbitStatus } from "./orbitStatus";
import { remoteOrbitKey, type RemoteOrbit } from "./remoteOrbits";
import "./orbitSidebar.css";

type MenuState = { id: string; x: number; y: number };

export function OrbitSidebar({
  orbits,
  remoteOrbits,
  providers,
  modelLadder,
  tasks,
  selectedOrbitId,
  selectedRemoteKey,
  onOpen,
  onOpenRemote,
  onCreate,
  onEdit,
  onThreads,
  onExport,
  onToggle,
  onShare,
  onRemove,
}: {
  orbits: Orbit[];
  remoteOrbits: RemoteOrbit[];
  providers: Provider[];
  modelLadder?: ModelLadderView;
  tasks: Task[];
  selectedOrbitId?: string;
  selectedRemoteKey?: string;
  onOpen: (orbit: Orbit) => void;
  onOpenRemote: (orbit: RemoteOrbit) => void;
  onCreate: () => void;
  onEdit: (orbit: Orbit) => void;
  onThreads: (orbit: Orbit) => void;
  onExport: (orbit: Orbit) => void;
  onToggle: (orbit: Orbit) => void;
  onShare: (orbit: Orbit) => void;
  onRemove: (orbit: Orbit) => void;
}) {
  const [query, setQuery] = useState("");
  const [menu, setMenu] = useState<MenuState | null>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const needle = query.trim().toLocaleLowerCase();
  const visibleOrbits = useMemo(() => orbits.filter(orbit =>
    !needle || `${orbit.name} ${orbit.role}`.toLocaleLowerCase().includes(needle)), [orbits, needle]);
  const visibleRemote = useMemo(() => remoteOrbits.filter(orbit =>
    !needle || [orbit.name, orbit.role, orbit.hostName, orbit.relayName].some(value => value?.toLocaleLowerCase().includes(needle))),
  [remoteOrbits, needle]);
  const menuOrbit = orbits.find(orbit => orbit.id === menu?.id);
  const menuRemote = remoteOrbits.find(orbit => remoteOrbitKey(orbit) === menu?.id);

  useEffect(() => {
    if (!menu) return;
    const close = (event: Event) => {
      if (event instanceof KeyboardEvent && event.key !== "Escape") return;
      if (event instanceof MouseEvent && menuRef.current?.contains(event.target as Node)) return;
      setMenu(null);
    };
    window.addEventListener("mousedown", close);
    window.addEventListener("keydown", close);
    window.addEventListener("scroll", close, true);
    return () => {
      window.removeEventListener("mousedown", close);
      window.removeEventListener("keydown", close);
      window.removeEventListener("scroll", close, true);
    };
  }, [menu]);

  function openMenu(id: string, x: number, y: number) {
    setMenu({ id, x, y });
  }

  return <section className="sidebar-orbits" aria-label="Orbits">
    <h2 className="sidebar-chat-heading">Orbits</h2>
    {(orbits.length + remoteOrbits.length > 0 || needle) && <label className="sidebar-orbit-search">
      <Search size={13} aria-hidden="true" />
      <input aria-label="Find an Orbit" placeholder="Find an Orbit…" value={query} onChange={event => setQuery(event.target.value)} />
    </label>}
    <nav className="sidebar-chat-list" aria-label="Orbit chats">
      {visibleOrbits.map(orbit => {
        const status = orbitStatus(orbit, tasks, providers, modelLadder);
        const working = status === "Working";
        return <div className={`sidebar-orbit-row ${selectedOrbitId === orbit.id ? "selected" : ""}`} key={orbit.id}
          onContextMenu={event => { event.preventDefault(); openMenu(orbit.id, event.clientX, event.clientY); }}>
          <button type="button" className={`sidebar-chat ${selectedOrbitId === orbit.id ? "selected" : ""}`}
            aria-label={`Chat with ${orbit.name}`}
            aria-current={selectedOrbitId === orbit.id ? "page" : undefined}
            title={`${orbit.name} · ${status}`}
            onClick={() => onOpen(orbit)}>
            <Planet identity={orbit.avatarSeed || orbit.id} color={orbit.color} name={orbit.name} size={28} busy={working} />
            <span className="sidebar-chat-name">{orbit.name}</span>
            <span className={`tiny-dot ${working ? "working" : ""} ${status === "Ready" ? "ready" : ""} ${status === "Paused" ? "paused" : ""}`}
              title={status} aria-label={status} />
          </button>
          <button type="button" className="sidebar-orbit-more" aria-label={`Actions for ${orbit.name}`} aria-haspopup="menu"
            aria-expanded={menu?.id === orbit.id} onClick={event => {
              const box = event.currentTarget.getBoundingClientRect();
              openMenu(orbit.id, box.right, box.bottom);
            }}><Ellipsis size={15} /></button>
        </div>;
      })}
      {visibleRemote.map(orbit => {
        const key = remoteOrbitKey(orbit);
        const active = selectedRemoteKey === key;
        const status = orbit.online ? "Ready" : "Offline";
        return <div className={`sidebar-orbit-row ${active ? "selected" : ""}`} key={key}
          onContextMenu={event => { event.preventDefault(); openMenu(key, event.clientX, event.clientY); }}>
          <button type="button" className={`sidebar-chat ${active ? "selected" : ""}`}
            aria-label={`Chat with remote Orbit ${orbit.name} on ${orbit.relayName || orbit.hostName || "a paired computer"}`}
            aria-current={active ? "page" : undefined}
            title={`${orbit.name} · ${orbit.relayName || orbit.hostName || "Remote"} · ${status}`}
            onClick={() => onOpenRemote(orbit)}>
            <Planet identity={orbit.avatarSeed || orbit.orbitId} color={orbit.color} name={orbit.name} size={28} />
            <span className="sidebar-chat-name">{orbit.name}</span>
            <span className="remote-orbit-badge" title={orbit.relayName}>{orbit.relayName || "Remote"}</span>
            <span className={`tiny-dot ${orbit.online ? "ready" : ""}`} title={status} aria-label={status} />
          </button>
          <button type="button" className="sidebar-orbit-more" aria-label={`Actions for ${orbit.name}`} aria-haspopup="menu"
            aria-expanded={menu?.id === key} onClick={event => {
              const box = event.currentTarget.getBoundingClientRect();
              openMenu(key, box.right, box.bottom);
            }}><Ellipsis size={15} /></button>
        </div>;
      })}
    </nav>
    {needle && !visibleOrbits.length && !visibleRemote.length && <p className="sidebar-chat-empty">No Orbits match “{query.trim()}”.</p>}
    <button type="button" className="sidebar-chat sidebar-chat-add" aria-label="New Orbit" onClick={onCreate}>
      <Plus size={16} />
      <span className="sidebar-chat-name">New Orbit</span>
    </button>
    {menu && (menuOrbit || menuRemote) && createPortal(<div ref={menuRef} className="sidebar-orbit-menu" role="menu"
      style={{ left: Math.min(menu.x, window.innerWidth - 188), top: Math.min(menu.y, window.innerHeight - 220) }}>
      {menuOrbit && <>
        <button type="button" role="menuitem" onClick={() => { setMenu(null); onEdit(menuOrbit); }}><Settings2 size={14} />Edit Orbit</button>
        <button type="button" role="menuitem" onClick={() => { setMenu(null); onThreads(menuOrbit); }}><History size={14} />Threads</button>
        {native && <button type="button" role="menuitem" onClick={() => { setMenu(null); onShare(menuOrbit); }}><Radio size={14} />Relay sharing</button>}
        <button type="button" role="menuitem" onClick={() => { setMenu(null); onExport(menuOrbit); }}><FileJson size={14} />Export profile</button>
        <button type="button" role="menuitem" onClick={() => { setMenu(null); onToggle(menuOrbit); }}><Power size={14} />{menuOrbit.enabled ? "Pause" : "Enable"}</button>
        <button type="button" role="menuitem" className="danger-text" onClick={() => { setMenu(null); onRemove(menuOrbit); }}><Trash2 size={14} />Remove</button>
      </>}
      {menuRemote && <>
        <button type="button" role="menuitem" onClick={() => { setMenu(null); onOpenRemote(menuRemote); }}>Open chat</button>
        {menuRemote.container && menuRemote.kind !== "team" && <div className="sidebar-orbit-menu-settings"><ContainerSettingsButton orbit={menuRemote} /></div>}
      </>}
    </div>, document.body)}
  </section>;
}
