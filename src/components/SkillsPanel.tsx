import { useEffect, useId, useMemo, useRef, useState } from "react";
import { BookOpen, LoaderCircle, Plus, Search, Settings2, Trash2, WandSparkles } from "lucide-react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { api, native } from "../api";
import { errorText, isProviderConfigured } from "../types";
import type { Bootstrap, Skill, SkillDraft, SkillScope } from "../types";
import { Modal } from "./Modal";
import { ModelPicker } from "./ModelPicker";
import { modelOptions } from "./modelSearch";
import { RemoteResourceControls, RemoteResourceMarkdown, RemoteResourceSource, remoteResourceSource, useRemoteResources } from "./remoteResources";
import type { RemoteSprite } from "./remoteSprites";
import "./skills.css";

const scopes: Record<SkillScope, string> = {
  system: "Entire Solar System",
  sprite: "Selected Sprites",
  project: "Selected projects",
};

const noRemoteSprites: RemoteSprite[] = [];

export function SkillsPanel({ data, remoteSprites = noRemoteSprites }: { data: Bootstrap; remoteSprites?: RemoteSprite[] }) {
  const [skills, setSkills] = useState<Skill[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [revision, reload] = useState(0);
  const [query, search] = useState("");
  const [scope, filter] = useState<"" | SkillScope>("");
  const [editing, edit] = useState<Skill | "new" | null>(null);
  const [deleting, remove] = useState<Skill | null>(null);
  const [expanded, expand] = useState<string | null>(null);
  const feed = useRemoteResources("skills", remoteSprites);

  useEffect(() => {
    let active = true;
    setLoading(true);
    setError("");
    void api<Skill[]>("list_skills")
      .then(result => { if (active) setSkills(result); })
      .catch(failure => { if (active) setError(errorText(failure)); })
      .finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [revision]);

  function audience(skill: Skill) {
    if (skill.scope === "system") return "Solar System";
    const names = skill.scope === "sprite"
      ? data.orbits.filter(sprite => skill.spriteIds.includes(sprite.id)).map(sprite => sprite.name)
      : data.projects.filter(project => skill.projectIds.includes(project.id)).map(project => project.name);
    return names.join(", ") || `No available ${skill.scope === "sprite" ? "Sprites" : "projects"}`;
  }

  const term = query.trim().toLowerCase();
  const matches = (skill: Skill, source: string) => (!scope || skill.scope === scope) &&
    (!term || [skill.title, skill.description, skill.instructions, source].some(value => value.toLowerCase().includes(term)));
  const visible: { key: string; skill: Skill; sprites?: RemoteSprite[] }[] = [
    ...skills.filter(skill => matches(skill, audience(skill))).map(skill => ({ key: `local:${skill.id}`, skill })),
    ...feed.items.filter(({ item, sprites }) => matches(item, [...sprites.map(sprite => sprite.name), remoteResourceSource(sprites[0])].join(" ")))
      .map(({ key, item, sprites }) => ({ key, skill: item, sprites })),
  ];
  const hasSkills = skills.length > 0 || feed.items.length > 0;
  const showsRemote = !scope || scope === "sprite";

  return <section aria-label="Skills library" className="skills-library">
    <div className="filter-bar skill-filters">
      <div className="search-input"><Search size={15} /><input aria-label="Search skills" placeholder="Search skills…" value={query} onChange={event => search(event.target.value)} /></div>
      <select aria-label="Filter skills by scope" value={scope} onChange={event => filter(event.target.value as typeof scope)}>
        <option value="">All skills</option>
        {Object.entries(scopes).map(([value, label]) => <option value={value} key={value}>{label}</option>)}
      </select>
      <button type="button" className="button button-primary" onClick={() => edit("new")} disabled={loading}><Plus size={16} /> Add skill</button>
    </div>
    {loading && <p role="status" className="muted">Loading skills…</p>}
    {error && <div role="alert" className="form-error">{error} <button type="button" className="button button-quiet button-small" onClick={() => reload(value => value + 1)}>Try again</button></div>}
    {!loading && !error && !visible.length && !(showsRemote && (feed.loading || feed.error)) && <div className="surface-card skills-empty">
      <BookOpen size={22} /><div><h3>{hasSkills ? "No matching skills" : "Build your skills library"}</h3>
        <p>{hasSkills ? "Try a different search or scope." : "Save the steps for a recurring task, a preferred technique, or a project convention."}</p></div>
    </div>}
    <div className="skills-grid">{visible.map(({ key, skill, sprites }) => <article className="surface-card skill-card" key={key}>
      <div className="skill-card-header">
        <div><h3>{skill.title}</h3>{sprites ? <RemoteResourceSource sprites={sprites} /> : <span className="skill-audience">{audience(skill)}</span>}</div>
        {!sprites && <div className="resource-actions">
          <button className="icon-button" type="button" aria-label={`Edit ${skill.title}`} onClick={() => edit(skill)}><Settings2 size={16} /></button>
          <button className="icon-button" type="button" aria-label={`Delete ${skill.title}`} onClick={() => remove(skill)}><Trash2 size={16} /></button>
        </div>}
      </div>
      {skill.description && <p className="skill-description">{skill.description}</p>}
      <details className="skill-instructions" open={expanded === key} onToggle={event => {
        const open = event.currentTarget.open;
        expand(current => open ? key : current === key ? null : current);
      }}><summary>Instructions</summary>
        {expanded === key && <div className="routine-markdown">{sprites ? <RemoteResourceMarkdown text={skill.instructions} /> :
          <ReactMarkdown remarkPlugins={[remarkGfm]}>{skill.instructions}</ReactMarkdown>}</div>}
      </details>
    </article>)}</div>
    {showsRemote && <RemoteResourceControls kind="skills" feed={feed} />}
    {editing && <SkillEditor data={data} existing={editing === "new" ? undefined : editing} onClose={() => edit(null)}
      onSaved={skill => {
        setSkills(previous => [...previous.filter(entry => entry.id !== skill.id), skill].sort((a, b) => a.title.localeCompare(b.title)));
        edit(null);
      }} />}
    {deleting && <DeleteSkill skill={deleting} onClose={() => remove(null)} onDeleted={() => {
      setSkills(previous => previous.filter(skill => skill.id !== deleting.id));
      remove(null);
    }} />}
  </section>;
}

function SkillEditor({ data, existing, onClose, onSaved }: {
  data: Bootstrap;
  existing?: Skill;
  onClose: () => void;
  onSaved: (skill: Skill) => void;
}) {
  const [draft, setDraft] = useState<SkillDraft>(() => ({
    id: existing?.id,
    title: existing?.title ?? "",
    description: existing?.description ?? "",
    instructions: existing?.instructions ?? "",
    scope: existing?.scope ?? "system",
    spriteIds: data.orbits.filter(sprite => existing?.spriteIds.includes(sprite.id)).map(sprite => sprite.id),
    projectIds: data.projects.filter(project => existing?.projectIds.includes(project.id)).map(project => project.id),
  }));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const ai = useSkillEditor(data, draft);
  const instructionsId = useId();
  const key = draft.scope === "sprite" ? "spriteIds" : "projectIds";
  const choices = draft.scope === "sprite" ? data.orbits : data.projects;
  const selected = draft[key];

  async function save() {
    if (busy || ai.running) return;
    if (draft.scope !== "system" && !selected.length) {
      setError(`Choose at least one ${draft.scope === "sprite" ? "Sprite" : "project"}.`);
      return;
    }
    setBusy(true);
    setError("");
    try {
      onSaved(await api<Skill>("save_skill", { skill: {
        ...draft,
        spriteIds: draft.scope === "sprite" ? draft.spriteIds : [],
        projectIds: draft.scope === "project" ? draft.projectIds : [],
      } }));
    } catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  }

  return <Modal title={existing ? "Edit skill" : "Add a skill"} onClose={onClose} wide dismissible={!busy}>
    <form onSubmit={event => { event.preventDefault(); void save(); }}>
      <div className="form-body">
        <label className="field"><span>Title</span><input required maxLength={160} value={draft.title} onChange={event => setDraft({ ...draft, title: event.target.value })} /></label>
        <label className="field"><span>When to use it</span><input required maxLength={500} value={draft.description} onChange={event => setDraft({ ...draft, description: event.target.value })} placeholder="For example, before opening a pull request" /></label>
        <label className="field"><span>Share with</span><select value={draft.scope} onChange={event => setDraft({ ...draft, scope: event.target.value as SkillScope })}>
          {Object.entries(scopes).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
        </select></label>
        {draft.scope !== "system" && <fieldset className="memory-share-options">
          <legend>{draft.scope === "sprite" ? "Sprites" : "Projects"}</legend>
          {choices.map(choice => <label className="check-row" key={choice.id}><input type="checkbox" checked={selected.includes(choice.id)}
            onChange={event => setDraft({ ...draft, [key]: event.target.checked ? [...selected, choice.id] : selected.filter(id => id !== choice.id) })} />{choice.name}</label>)}
          {!choices.length && <p className="subtle-label">Add a {draft.scope === "sprite" ? "Sprite" : "project"} to use this scope.</p>}
        </fieldset>}
        <div className="field">
          <div className="skill-editor-toolbar">
            <label htmlFor={instructionsId}>Instructions</label>
            <button type="button" className="button button-secondary button-small" disabled={busy || ai.running || !ai.model.model || !draft.instructions.trim()}
              onClick={() => void ai.rewrite()}><WandSparkles size={15} aria-hidden="true" /> Edit with AI</button>
          </div>
          <textarea id={instructionsId} required rows={8} maxLength={16_000} value={draft.instructions}
            onChange={event => setDraft({ ...draft, instructions: event.target.value })} placeholder="Write steps, examples, or conventions. Markdown is supported." />
        </div>
        {ai.providers.length ? <details className="skill-editor-model">
          <summary>{ai.model.model ? `${ai.model.model} (${ai.providers.find(provider => provider.id === ai.model.providerId)?.name ?? "AI editor"})` : "Choose the AI editor model"}</summary>
          <ModelPicker label="AI editor model" providers={ai.providers} providerId={ai.model.providerId} model={ai.model.model}
            onChange={ai.setModel} disabled={busy || ai.running} description="Only the skill draft is sent to this model." />
        </details> : <small className="subtle-label">{native ? "Connect a model in Connections to use AI editing." : "Open the desktop app to edit skills with AI."}</small>}
        {ai.running && <div className="skill-editor-toolbar" role="status"><span><LoaderCircle className="spin" size={14} /> Revising instructions…</span>
          <button className="button button-quiet button-small" type="button" onClick={ai.cancel}>Cancel AI edit</button></div>}
        {ai.error && <p className="form-error" role="alert">{ai.error}</p>}
        {ai.suggestion && <section className="skill-edit-suggestion" aria-label="AI revision">
          <h3>Suggested revision</h3>
          <div className="routine-markdown"><ReactMarkdown remarkPlugins={[remarkGfm]}>{ai.suggestion}</ReactMarkdown></div>
          <div className="resource-actions">
            <button type="button" className="button button-secondary" onClick={ai.discard}>Keep original</button>
            <button type="button" className="button button-primary" disabled={busy || ai.running}
              onClick={() => { setDraft(current => ({ ...current, instructions: ai.suggestion ?? current.instructions })); ai.discard(); }}>Use revised instructions</button>
          </div>
        </section>}
        {error && <p role="alert" className="form-error">{error}</p>}
      </div>
      <div className="form-footer"><button type="button" className="button button-secondary" disabled={busy} onClick={onClose}>Cancel</button>
        <button type="submit" className="button button-primary" disabled={busy || ai.running}>{busy ? "Saving…" : "Save skill"}</button></div>
    </form>
  </Modal>;
}

function useSkillEditor(data: Bootstrap, draft: SkillDraft) {
  const providers = useMemo(() => native ? (data.providers ?? []).filter(provider => isProviderConfigured(provider)
    && (provider.kind !== "claude" || data.settings?.experimentalClaude)) : [], [data.providers, data.settings?.experimentalClaude]);
  const defaultModel = useMemo(() => {
    const sprite = data.orbits.find(sprite => sprite.enabled && sprite.model && providers.some(provider => provider.id === sprite.providerId));
    return sprite ? { providerId: sprite.providerId, model: sprite.model } : modelOptions(providers)[0];
  }, [data.orbits, providers]);
  const [selection, setModel] = useState<{ providerId: string; model: string }>();
  const model = selection ?? defaultModel ?? { providerId: "", model: "" };
  const [running, setRunning] = useState(false);
  const [error, setError] = useState("");
  const [result, setResult] = useState<{ source: string; instructions: string }>();
  const active = useRef<string | null>(null);
  const source = { title: draft.title, description: draft.description, instructions: draft.instructions };
  const snapshot = JSON.stringify(source);

  function stop() {
    const requestId = active.current;
    active.current = null;
    if (requestId) void api("cancel_orbit_prompt_analysis", { requestId }).catch(() => undefined);
  }
  useEffect(() => stop, []);

  async function rewrite() {
    if (active.current || !model.model || !draft.instructions.trim()) return;
    const requestId = crypto.randomUUID();
    active.current = requestId;
    setResult(undefined);
    setError("");
    setRunning(true);
    try {
      const instructions = await api<string>("rewrite_skill", { requestId, providerId: model.providerId, model: model.model, source });
      if (active.current === requestId) setResult({ source: snapshot, instructions });
    } catch (failure) {
      if (active.current === requestId) setError(errorText(failure));
    } finally {
      if (active.current === requestId) {
        active.current = null;
        setRunning(false);
      }
    }
  }

  return { providers, model, setModel, rewrite, running, error: error || (result && result.source !== snapshot ? "The draft changed during the edit. Run AI editing again to revise the current text." : ""),
    suggestion: result?.source === snapshot ? result.instructions : undefined,
    discard: () => setResult(undefined), cancel: () => { stop(); setRunning(false); } };
}

function DeleteSkill({ skill, onClose, onDeleted }: { skill: Skill; onClose: () => void; onDeleted: () => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  async function confirm() {
    if (busy) return;
    setBusy(true);
    setError("");
    try { await api("delete_skill", { skillId: skill.id }); onDeleted(); }
    catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  }
  return <Modal title={`Delete ${skill.title}?`} onClose={onClose} dismissible={!busy}>
    <div className="form-body"><p>Remove this skill from the library for everyone it is shared with.</p>{error && <p role="alert" className="form-error">{error}</p>}</div>
    <div className="form-footer"><button type="button" className="button button-secondary" disabled={busy} onClick={onClose}>Cancel</button>
      <button type="button" className="button button-secondary danger-text" disabled={busy} onClick={() => void confirm()}>{busy ? "Deleting…" : "Delete skill"}</button></div>
  </Modal>;
}
