import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import type { FormEvent } from "react";
import { ArrowLeft, Braces, Check, ExternalLink, FileJson, FolderOpen, Import, List, LoaderCircle, RefreshCw, ShieldCheck, Sparkles } from "lucide-react";
import { api, native } from "../api";
import type { McpServer } from "../types";
import { errorText } from "../types";
import { Modal } from "./Modal";
import { MCP_PRESETS, presetJson } from "./mcpPresets";
import { isFigmaRemoteMcp, supportsMcpBrowserSignIn } from "./mcpPreview";
import { completedMcpKeys, formatMcpJson, importableMcpKeys, initialMcpForm, mcpEditorJson, mcpFormJson, mcpJsonEnabled, mcpJsonForm, missingMcpInputs, selectedMcpInputValues, setMcpJsonEnabled } from "./mcpSetupHelpers";
import type { McpImportPreview, McpImportResult, McpImportSource } from "./mcpSetupHelpers";
import "./mcpSetup.css";

const McpJsonEditor = lazy(() => import("./McpJsonEditor"));
type SetupMode = "popular" | "import" | "form" | "json";

export function McpForm({ existing, onClose, onSaved }: {
  existing?: McpServer;
  onClose: () => void;
  onSaved: () => void;
}) {
  const [mode, setMode] = useState<SetupMode>(existing ? "form" : "popular");
  const [presetId, setPresetId] = useState("");
  const [values, setValues] = useState<Record<string, string>>({});
  const [json, setJson] = useState(() => mcpEditorJson(existing));
  const [manual, setManual] = useState(() => initialMcpForm(existing));
  const [lastEdited, setLastEdited] = useState<"form" | "json">(existing ? "form" : "json");
  const [name, setName] = useState(existing?.name ?? "");
  const [enabled, setEnabled] = useState(existing?.enabled ?? true);
  const [clearCredentials, setClearCredentials] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [sources, setSources] = useState<McpImportSource[]>([]);
  const [sourcesLoaded, setSourcesLoaded] = useState(false);
  const [preview, setPreview] = useState<McpImportPreview | null>(null);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [importValues, setImportValues] = useState<Record<string, Record<string, string>>>({});
  const pending = useRef(false);
  const mounted = useRef(true);
  const preset = MCP_PRESETS.find(item => item.id === presetId);
  const hasSavedCredentials = existing?.hasCredentials || existing?.oauthConnected;
  const close = useCallback(() => { if (!pending.current) onClose(); }, [onClose]);

  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  const perform = useCallback(async (label: string, action: () => Promise<void>) => {
    if (pending.current) return;
    pending.current = true;
    setBusy(label);
    setError("");
    setNotice("");
    try {
      await action();
    } catch (failure) {
      if (mounted.current) setError(errorText(failure));
    } finally {
      pending.current = false;
      if (mounted.current) setBusy(null);
    }
  }, []);

  const loadSources = useCallback(() => perform("Looking for settings…", async () => {
    const found = await api<McpImportSource[]>("list_mcp_import_sources");
    if (mounted.current) { setSources(found); setSourcesLoaded(true); }
  }), [perform]);

  useEffect(() => {
    if (mode === "import" && native && !sourcesLoaded) void loadSources();
  }, [mode, sourcesLoaded, loadSources]);

  const readSource = (source: McpImportSource) => perform("Reading server settings…", async () => {
    setPreview(null);
    setSelected(new Set());
    setImportValues({});
    const next = await api<McpImportPreview>("preview_mcp_import", { sourceId: source.id });
    if (mounted.current) {
      setPreview(next);
      setSelected(new Set(importableMcpKeys(next)));
    }
  });

  const chooseSource = () => perform("Choose a settings file…", async () => {
    const source = await api<McpImportSource | null>("choose_mcp_import_file");
    if (!source || !mounted.current) return;
    setSources(current => [...current.filter(item => item.id !== source.id), source]);
    setPreview(null);
    setSelected(new Set());
    setImportValues({});
    const next = await api<McpImportPreview>("preview_mcp_import", { sourceId: source.id });
    if (mounted.current) { setPreview(next); setSelected(new Set(importableMcpKeys(next))); }
  });

  const saveJson = (text: string, defaultName: string) => perform("Saving server…", async () => {
    await api<McpServer>("save_mcp_json", {
      json: text, existingId: existing?.id, defaultName: defaultName || undefined,
      enabled: mode === "json" && mcpJsonEnabled(text) !== undefined ? undefined : enabled, clearCredentials,
    });
    if (mounted.current) onSaved();
  });

  const importSelected = () => {
    if (!preview || !selected.size || missingMcpInputs(preview, selected, importValues)) return;
    const currentPreview = preview;
    const keys = [...selected];
    void perform("Importing selected servers…", async () => {
      const result = await api<McpImportResult>("import_mcp_servers", {
        sourceId: currentPreview.sourceId, fingerprint: currentPreview.fingerprint, keys,
        values: selectedMcpInputValues(currentPreview, selected, importValues),
      });
      if (!mounted.current) return;
      if (!result.errors.length) { onSaved(); return; }
      const complete = completedMcpKeys(currentPreview, result);
      setPreview({ ...currentPreview, servers: currentPreview.servers.map(server => complete.has(server.key)
        ? { ...server, alreadyAdded: true } : server) });
      setSelected(new Set(keys.filter(key => !complete.has(key))));
      setImportValues(current => Object.fromEntries(Object.entries(current).filter(([key]) => !complete.has(key))));
      setNotice(result.saved.length ? `${result.saved.length} ${result.saved.length === 1 ? "server was" : "servers were"} imported. Only the remaining servers will be retried.` : "No new servers were imported.");
      setError(result.errors.map(item => item.message).join(" "));
    });
  };

  const changeMode = (next: SetupMode) => {
    if (pending.current) return;
    try {
      if (next === "json" && lastEdited === "form") {
        setJson(mcpFormJson(manual, enabled));
        setName(manual.name);
        setLastEdited("json");
      } else if (next === "form" && lastEdited === "json") {
        const parsed = mcpJsonForm(json, name, enabled);
        setManual(parsed.form);
        setName(parsed.form.name);
        setEnabled(parsed.enabled);
        setLastEdited("form");
      }
    } catch (failure) {
      setError(errorText(failure));
      return;
    }
    setMode(next); setError(""); setNotice("");
  };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (mode === "import") { importSelected(); return; }
    if (mode === "popular") {
      if (!preset) return;
      try { void saveJson(presetJson(preset.id, values), preset.name); }
      catch (failure) { setError(errorText(failure)); }
      return;
    }
    if (mode === "form") {
      try { void saveJson(mcpFormJson(clearCredentials ? { ...manual, envText: "", headersText: "" } : manual, enabled), manual.name); }
      catch (failure) { setError(errorText(failure)); }
      return;
    }
    void saveJson(json, name);
  };

  const selectedSource = sources.find(source => source.id === preview?.sourceId);
  const saveDisabled = !!busy || (mode === "popular" && !preset)
    || (mode === "import" && (!selected.size || missingMcpInputs(preview, selected, importValues)));
  const saveLabel = existing ? "Save changes" : mode === "import"
    ? `Import ${selected.size || "selected"} ${selected.size === 1 ? "server" : "servers"}` : "Add server";

  const updateJson = (value: string) => {
    setJson(value); setLastEdited("json");
    const configured = mcpJsonEnabled(value);
    if (configured !== undefined) setEnabled(configured);
  };

  return <Modal wide title={existing ? `Edit ${existing.name}` : "Add tools for your Sprites"}
    subtitle={existing ? "Use the form or JSON to edit this server. Saved secrets stay private." : "Choose a popular service, import settings, fill in the form, or paste JSON."}
    onClose={close} dismissible={!busy}>
    <div className="mcp-setup-tabs" role="tablist" aria-label={existing ? "How to edit the MCP server" : "How to add an MCP server"}>
      {([['popular', 'Popular', Sparkles], ['import', 'Import', Import], ['form', 'Form', List], ['json', 'JSON', Braces]] as const).filter(([id]) => !existing || id === "form" || id === "json").map(([id, label, Icon]) =>
        <button key={id} type="button" role="tab" aria-selected={mode === id} aria-controls={`mcp-panel-${id}`} id={`mcp-tab-${id}`}
          className={mode === id ? "active" : ""} disabled={!!busy} onClick={() => changeMode(id)}><Icon size={15} />{label}</button>)}
    </div>
    <form onSubmit={submit}>
      <fieldset disabled={!!busy} className="mcp-setup-fields">
        <div className="form-body mcp-setup-body" role="tabpanel"
          id={`mcp-panel-${mode}`} aria-labelledby={`mcp-tab-${mode}`}>
          {mode === "popular" && <>
            {!preset ? <>
              <p className="mcp-setup-intro">Choose what you want to add. We’ll fill in the technical details.</p>
              <div className="mcp-preset-grid">{MCP_PRESETS.map(item => <button type="button" className="mcp-preset-card" key={item.id}
                onClick={() => { setPresetId(item.id); setValues({}); setError(""); }}>
                <span className="mcp-preset-icon"><Sparkles size={21} /></span><strong>{item.name}</strong><span>{item.description}</span>
                <small>{item.requirement}</small>
              </button>)}</div>
            </> : <>
              <button type="button" className="mcp-back-link" onClick={() => { setPresetId(""); setValues({}); }}><ArrowLeft size={14} />All popular services</button>
              <div className="mcp-preset-heading"><span className="mcp-preset-icon"><Sparkles size={22} /></span><div><h3>{preset.name}</h3><p>{preset.description}</p></div></div>
              <p className="mcp-setup-hint">{preset.requirement}</p>
              {preset.fields.map(field => <label className="field" key={field.key}><span>{field.label}{!field.required && <span className="optional">optional</span>}</span>
                <input type={field.secret ? "password" : "text"} value={values[field.key] ?? ""} required={field.required}
                  placeholder={field.placeholder} autoComplete="off" autoCorrect="off" autoCapitalize="off" spellCheck={false}
                  onChange={event => setValues(current => ({ ...current, [field.key]: event.target.value }))} />
                {field.help && <small>{field.help}</small>}
              </label>)}
              <div className="mcp-preset-links"><button type="button" className="button button-quiet button-small" onClick={() => {
                try { setJson(presetJson(preset.id, values)); setName(preset.name); setLastEdited("json"); setMode("json"); setError(""); }
                catch (failure) { setError(errorText(failure)); }
              }}><Braces size={14} />Edit as JSON</button>
              <button type="button" className="button button-quiet button-small" onClick={() => void api("open_external_url", { url: preset.url }).catch(() => {})}><ExternalLink size={14} />Setup instructions</button></div>
            </>}
          </>}
          {mode === "import" && <>
            <p className="mcp-setup-intro">Bring MCP server settings from Claude, Codex, Cursor, or a settings file. Choose what to copy before saving.</p>
            {!native ? <div className="mcp-setup-info"><FolderOpen size={18} /><p>Open the installed Solar app to find settings on your computer.</p></div> : <>
              <div className="mcp-import-actions"><button type="button" className="button button-secondary button-small" onClick={() => void chooseSource()}><FolderOpen size={15} />Choose settings file</button>
                <button type="button" className="button button-quiet button-small" onClick={() => void loadSources()}><RefreshCw size={14} />Refresh</button></div>
              {sources.length > 0 ? <div className="mcp-source-list">{sources.map(source => <button type="button" key={source.id}
                className={`mcp-source ${preview?.sourceId === source.id ? "selected" : ""}`} onClick={() => void readSource(source)}>
                <FileJson size={18} /><span><strong>{source.label}</strong><small title={source.path}>{source.path}</small></span>
                {preview?.sourceId === source.id && <Check size={15} />}
              </button>)}</div> : sourcesLoaded && <p className="mcp-setup-hint">No supported settings files were found. You can choose a JSON or TOML file yourself.</p>}
              {preview && <section className="mcp-import-preview" aria-label="Servers to import">
                <div className="mcp-import-heading"><div><h3>{selectedSource?.label || "Settings file"}</h3><p>Only selected servers are copied. The original settings are not changed.</p></div>
                  {importableMcpKeys(preview).length > 1 && <button type="button" className="button button-quiet button-small" onClick={() => setSelected(new Set(selected.size ? [] : importableMcpKeys(preview)))}>{selected.size ? "Clear selection" : "Select all"}</button>}
                </div>
                {preview.servers.length ? preview.servers.map(server => <div className={`mcp-import-server ${server.error || server.alreadyAdded ? "unavailable" : ""}`} key={server.key}>
                  <input type="checkbox" id={`mcp-import-${encodeURIComponent(server.key)}`} checked={selected.has(server.key)} disabled={!!server.error || server.alreadyAdded || !!busy}
                    onChange={event => setSelected(current => { const next = new Set(current); if (event.target.checked) next.add(server.key); else next.delete(server.key); return next; })} />
                  <div className="mcp-import-server-copy"><label className="mcp-import-name" htmlFor={`mcp-import-${encodeURIComponent(server.key)}`}><strong>{server.name}</strong></label>
                    <small>{server.transport === "http" ? "Remote service" : "Local server"}{server.enabled ? "" : " · Disabled in its source app"}{server.hasCredentials ? " · Includes private credentials" : ""}</small>
                    {server.alreadyAdded && <span className="mcp-import-status"><Check size={12} />Already in Solar</span>}
                    {server.error && <span className="mcp-import-error">{server.error}</span>}
                    {server.warnings.map((warning, index) => <span className="mcp-import-warning" key={index}>{warning}</span>)}
                    {selected.has(server.key) && !!server.inputs?.length && <div className="mcp-import-inputs">
                      <p>Enter the values this server needs. They’re saved privately in Solar.</p>
                      {server.inputs.map(input => <label className="field" key={input.key}><span>{input.label}</span>
                        <input type="password" required autoComplete="off" autoCorrect="off" autoCapitalize="off" spellCheck={false}
                          aria-description={`Value for ${input.variable}`} placeholder={`Value for ${input.variable}`}
                          value={importValues[server.key]?.[input.key] ?? ""}
                          onChange={event => setImportValues(current => ({ ...current, [server.key]: { ...current[server.key], [input.key]: event.target.value } }))} />
                      </label>)}
                    </div>}
                  </div>
                </div>) : <p className="mcp-setup-hint">There are no MCP servers in this settings file.</p>}
              </section>}
            </>}
          </>}
          {mode === "form" && <>
            <p className="mcp-setup-intro">Enter the connection details, or switch to JSON to paste a complete configuration.</p>
            <label className="field"><span>Server name</span><input required maxLength={100} value={manual.name} placeholder="e.g. Documentation"
              onChange={event => { setManual(current => ({ ...current, name: event.target.value })); setName(event.target.value); setLastEdited("form"); }} /></label>
            <label className="field"><span>Connection type</span><select value={manual.transport} onChange={event => { setManual(current => ({ ...current, transport: event.target.value as "stdio" | "http" })); setLastEdited("form"); }}>
              <option value="http">Remote service (Streamable HTTP)</option><option value="stdio">Local process (stdio)</option>
            </select></label>
            {manual.transport === "http" ? <label className="field"><span>Server URL</span><input type="url" required value={manual.url} placeholder="https://example.com/mcp"
              onChange={event => { setManual(current => ({ ...current, url: event.target.value })); setLastEdited("form"); }} />
              {supportsMcpBrowserSignIn(manual) && <small>{isFigmaRemoteMcp(manual)
                ? "Figma uses browser sign-in for clients in its hosted MCP catalog."
                : "For services that use OAuth, save the server and choose Sign in with browser in Connections."}</small>}
            </label> : <>
              <label className="field"><span>Executable</span><input required value={manual.command} placeholder="npx"
                onChange={event => { setManual(current => ({ ...current, command: event.target.value })); setLastEdited("form"); }} /></label>
              <label className="field"><span>Arguments <span className="optional">JSON array</span></span><textarea rows={3} value={manual.argsText} placeholder={'["--option", "value"]'} spellCheck={false}
                onChange={event => { setManual(current => ({ ...current, argsText: event.target.value })); setLastEdited("form"); }} /></label>
              <div className="mcp-setup-info"><ShieldCheck size={17} /><p>A local server runs software on your computer. Choose software you trust. Connected tools follow each Sprite’s approval settings.</p></div>
            </>}
            <label className="field"><span>{manual.transport === "stdio" ? "Environment variables" : "HTTP headers"}<span className="optional">optional JSON object</span></span>
              <textarea rows={3} value={manual.transport === "stdio" ? manual.envText : manual.headersText} disabled={clearCredentials} autoComplete="off" autoCorrect="off" autoCapitalize="off" spellCheck={false}
                placeholder={manual.transport === "stdio" ? '{"API_KEY": "your-key"}' : '{"Authorization": "Bearer your-token"}'}
                onChange={event => { const value = event.target.value; setManual(current => ({ ...current, [current.transport === "stdio" ? "envText" : "headersText"]: value })); setLastEdited("form"); }} />
              <small>{native ? "Saved in private files under ~/.solar/credentials. Leave blank to retain saved values; use {} to clear this group." : "The browser preview discards credentials."}</small>
            </label>
            {existing?.hasCredentials && <div className="mcp-secret-note"><ShieldCheck size={16} /><p>This server has saved credentials. Their values stay hidden unless you replace them.</p></div>}
            {existing?.oauthConnected && <div className="mcp-secret-note"><ShieldCheck size={16} /><p>Browser sign-in is saved for this server. You can sign in again in Connections.</p></div>}
          </>}
          {mode === "json" && <>
            <div className="mcp-json-heading"><div><h3>Server configuration</h3><p>Paste the JSON from the service’s setup instructions.</p></div><button type="button" className="button button-secondary button-small" onClick={() => {
              const result = formatMcpJson(json); if (result.json !== undefined) { setJson(result.json); setLastEdited("json"); setError(""); } else setError(result.error);
            }}><Braces size={14} />Format JSON</button></div>
            <div className="mcp-json-region"><Suspense fallback={<textarea aria-label="MCP JSON configuration" spellCheck={false} value={json} onChange={event => updateJson(event.target.value)} disabled={!!busy} rows={13} />}>
              <McpJsonEditor value={json} onChange={updateJson} disabled={!!busy} />
            </Suspense></div>
            <p className="mcp-setup-hint">Use one server definition or a named server inside <code>mcpServers</code>. To add several, use Import with a settings file.</p>
            {!existing && <label className="field"><span>Server name<span className="optional">if not included in the JSON</span></span><input value={name} onChange={event => setName(event.target.value)} maxLength={100} placeholder="My tools" autoComplete="off" /></label>}
            <div className="mcp-secret-note"><ShieldCheck size={16} /><p>{existing?.hasCredentials
              ? "Saved credentials are hidden. Leave env and headers out to keep them; an empty object clears that group."
              : native ? "Credentials in env or headers are saved in Solar’s private credential storage." : "The browser preview does not store credentials."}</p></div>
          </>}
          {hasSavedCredentials && <label className="check-row"><input type="checkbox" checked={clearCredentials} onChange={event => setClearCredentials(event.target.checked)} /><span>Remove this server’s saved credentials</span></label>}
          {mode !== "import" && (mode === "form" || mode === "json" || !!preset) && <label className="check-row"><input type="checkbox" checked={enabled} onChange={event => {
            const checked = event.target.checked;
            if (mode === "json") {
              try { updateJson(setMcpJsonEnabled(json, checked)); setError(""); }
              catch (failure) { setError(errorText(failure)); return; }
            }
            setEnabled(checked); if (mode === "form") setLastEdited("form");
          }} /><span>Enable this server</span></label>}
          <p className="mcp-save-note">Saving does not start a server. Use <strong>Connect</strong> when you’re ready to make its tools available to your Sprites.</p>
          {busy && <p className="mcp-setup-busy" role="status"><LoaderCircle size={15} className="spin" />{busy}</p>}
          {notice && <p className="mcp-setup-notice" role="status">{notice}</p>}
        </div>
      </fieldset>
      {error && <p className="form-error" role="alert">{error}</p>}
      <footer className="form-footer"><button type="button" className="button button-quiet" onClick={close} disabled={!!busy}>Cancel</button>
        <button type="submit" className="button button-primary" disabled={saveDisabled}>
          {busy && <LoaderCircle size={15} className="spin" />}{saveLabel}
        </button></footer>
    </form>
  </Modal>;
}
