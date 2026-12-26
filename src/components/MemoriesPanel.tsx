import { Layers3, Search, Settings2, Trash2, Users } from "lucide-react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import type { Bootstrap, Memory } from "../types";
import { memoryProjectIds, memoryScope, memoryOrbitIds } from "./memoryScope";
import { RemoteResourceControls, RemoteResourceMarkdown, RemoteResourceSource, remoteResourceSource, useRemoteResources } from "./remoteResources";
import { remoteOrbitKey, type RemoteOrbit } from "./remoteOrbits";

export function MemoriesPanel({ data, memories, remoteOrbits, query, owner, onSearch, onFilter, onEdit, onDelete }: {
  data: Bootstrap;
  memories: Memory[];
  remoteOrbits: RemoteOrbit[];
  query: string;
  owner: string;
  onSearch: (query: string) => void;
  onFilter: (owner: string) => void;
  onEdit: (memory: Memory) => void;
  onDelete: (memory: Memory) => void;
}) {
  const feed = useRemoteResources("memories", remoteOrbits);
  const remoteChoices = remoteOrbits.filter(orbit => orbit.kind !== "team" && orbit.online);
  const activeOwner = owner.startsWith("remote:") && !remoteChoices.some(orbit => owner === `remote:${remoteOrbitKey(orbit)}`) ? "" : owner;
  const term = query.trim().toLowerCase();
  const local = memories.filter(memory => {
    if (!memory.content.toLowerCase().includes(term)) return false;
    if (!activeOwner) return true;
    if (activeOwner === "system") return memoryScope(memory) === "system";
    if (activeOwner.startsWith("orbit:")) return memoryOrbitIds(memory).includes(activeOwner.slice("orbit:".length));
    return activeOwner.startsWith("project:") && memoryProjectIds(memory).includes(activeOwner.slice("project:".length));
  });
  const remote = feed.items.filter(({ item, orbits }) => (!activeOwner || orbits.some(orbit => activeOwner === `remote:${remoteOrbitKey(orbit)}`))
    && [item.content, ...orbits.map(orbit => orbit.name), remoteResourceSource(orbits[0])].some(text => text.toLowerCase().includes(term)));
  const showsRemote = !activeOwner || activeOwner.startsWith("remote:");

  function audience(memory: Memory) {
    switch (memoryScope(memory)) {
      case "orbit": return memoryOrbitIds(memory).map(id => data.orbits.find(orbit => orbit.id === id)?.name ?? "Orbit").join(", ");
      case "project": return memoryProjectIds(memory).map(id => data.projects.find(project => project.id === id)?.name ?? "Project").join(", ");
      default: return "Solar System";
    }
  }

  return <>
    <div className="filter-bar"><div className="search-input"><Search size={15} /><input placeholder="Search memories…" aria-label="Search memories" value={query} onChange={event => onSearch(event.target.value)} /></div>
      <select value={activeOwner} onChange={event => onFilter(event.target.value)} aria-label="Filter memories">
        <option value="">All memories</option><option value="system">Solar System</option>
        <optgroup label="Orbits">{data.orbits.map(orbit => <option key={orbit.id} value={`orbit:${orbit.id}`}>{orbit.name}</option>)}</optgroup>
        {remoteChoices.length > 0 && <optgroup label="Remote Orbits">{remoteChoices.map(orbit => <option key={remoteOrbitKey(orbit)} value={`remote:${remoteOrbitKey(orbit)}`}>
          {orbit.name} · {remoteResourceSource(orbit)}
        </option>)}</optgroup>}
        <optgroup label="Projects">{data.projects.map(project => <option key={project.id} value={`project:${project.id}`}>{project.name}</option>)}</optgroup>
      </select>
    </div>
    {local.length > 0 || remote.length > 0 ? <div className="memory-grid">
      {local.map(memory => <article className="surface-card memory-card" key={`local:${memory.id}`}>
        <div className="surface-card-title"><span className="memory-owner"><Users size={13} />{audience(memory)}</span>
          <button type="button" className="icon-button" aria-label="Edit memory" onClick={() => onEdit(memory)}><Settings2 size={14} /></button>
          <button type="button" className="icon-button" aria-label="Delete memory" onClick={() => onDelete(memory)}><Trash2 size={14} /></button>
        </div>
        <div className="memory-content"><ReactMarkdown remarkPlugins={[remarkGfm]}>{memory.content}</ReactMarkdown></div>
        <time>{new Date(memory.createdAt).toLocaleDateString()}</time>
      </article>)}
      {remote.map(({ key, item, orbits }) => <article className="surface-card memory-card" key={key}>
        <div className="surface-card-title"><RemoteResourceSource orbits={orbits} /></div>
        <div className="memory-content"><RemoteResourceMarkdown text={item.content} /></div>
        <time>{new Date(item.createdAt).toLocaleDateString()}</time>
      </article>)}
    </div> : !(showsRemote && (feed.loading || feed.error)) && <div className="empty-state">
      <div className="empty-state-icon"><Layers3 size={29} /></div>
      <h3>{term || activeOwner ? "No matching memories" : "A little context goes a long way"}</h3>
      <p>{term || activeOwner ? "Try a different search or audience." : "Save preferences, decisions, and useful facts. Share with everyone, selected Orbits, or selected projects."}</p>
    </div>}
    {showsRemote && <RemoteResourceControls kind="memories" feed={feed} />}
  </>;
}
