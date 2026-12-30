import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { Box, Check, LoaderCircle, Settings2, Shuffle } from "lucide-react";
import { api } from "../api";
import { errorText } from "../types";
import { Modal } from "./Modal";
import { Planet } from "./Planet";
import { generateOrbitAvatarSeed } from "./orbitIdentity";
import { useMobileDialogHistory } from "./mobileNavigation";
import type { RemoteOrbit } from "./remoteOrbits";
import { OrbitStandInSettings } from "./OrbitStandInSettings";
import "./containerSettings.css";

type OrbitConfig = {
  revision: string;
  name: string;
  role: string;
  personality: string;
  tasks: string;
  instructions: string;
  autonomy: "ask" | "workspace" | "trusted";
  busyMessageMode: "queue" | "steer";
  avatarSeed: string | null;
  color: string;
  providerKind: "openai" | "litellm";
  baseUrl: string;
  model: string;
  connected: boolean;
};

export function ContainerSettingsButton({ orbit, mobile = false }: { orbit: RemoteOrbit; mobile?: boolean }) {
  const [open, setOpen] = useState(false);
  const close = useMobileDialogHistory(open && mobile, () => setOpen(false));
  if (!orbit.container || orbit.kind === "team") return null;
  const hint = !orbit.online ? "Reconnect the Orbit to edit its settings"
    : !orbit.configurable ? "Update this Orbit’s container to enable settings" : "Orbit settings";
  return <>
    <button type="button" className="icon-button container-settings-button" aria-haspopup="dialog"
      title={hint} aria-label={`Settings for ${orbit.name}`} onClick={() => setOpen(true)}>
      <Settings2 size={17} aria-hidden="true" />
    </button>
    {open && createPortal(<ContainerOrbitSettings orbit={orbit} close={() => close()} />,
      (mobile && document.querySelector(".mobile-companion")) || document.body)}
  </>;
}

function ContainerOrbitSettings({ orbit, close }: { orbit: RemoteOrbit; close: () => void }) {
  const { hostId, orbitId, online, configurable } = orbit;
  const [initial, setInitial] = useState<OrbitConfig>();
  const [draft, setDraft] = useState<OrbitConfig>();
  const [apiKey, setKey] = useState("");
  const [clear, setClear] = useState(false);
  const [section, setSection] = useState<"profile" | "model">("profile");
  const [retry, setRetry] = useState(0);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const [saved, setSaved] = useState(false);
  useEffect(() => {
    if (!online || !configurable || initial) return;
    let current = true;
    setError("");
    void api<OrbitConfig>("relay_remote_orbit_settings", { hostId, orbitId }).then(data => {
      if (!current) return;
      setInitial(data);
      setDraft(data);
      setSection(data.connected && data.model.trim() ? "profile" : "model");
    }).catch(reason => { if (current) setError(errorText(reason)); });
    return () => { current = false; };
  }, [hostId, orbitId, online, configurable, retry, initial]);

  function change(patch: Partial<OrbitConfig>) {
    setDraft(current => current && { ...current, ...patch });
    setError("");
    setSaved(false);
  }
  function connection(patch: Partial<OrbitConfig>) {
    change(patch);
    setKey("");
    setClear(false);
  }
  const changedEndpoint = initial && draft && (initial.providerKind !== draft.providerKind ||
    initial.baseUrl !== draft.baseUrl.trim());
  const needsKey = changedEndpoint && initial.connected && !apiKey.trim() && !clear;
  async function save() {
    if (!draft || !initial || !online || !configurable || saving || saved) return;
    if (!draft.name.trim() || !draft.role.trim()) {
      setSection("profile"); setError("Give this Orbit a name and a role."); return;
    }
    if (!draft.baseUrl.trim() || needsKey || (apiKey.trim() && !draft.model.trim())) {
      setSection("model");
      setError(needsKey ? "Enter a new key or remove the saved key before changing providers."
        : "Enter the provider URL and model ID."); return;
    }
    setSaving(true);
    setError("");
    try {
      const result = await api<OrbitConfig>("relay_remote_save_orbit_settings", {
        hostId, orbitId, settings: { ...draft, ...(apiKey.trim() && { apiKey: apiKey.trim() }), clearApiKey: clear },
      });
      setInitial(result);
      setDraft(result);
      setClear(false);
      setSaved(true);
    } catch (reason) {
      const message = errorText(reason);
      setError(apiKey.trim() && message.includes(apiKey.trim()) ? "The Orbit could not save this connection." : message);
    } finally {
      setKey("");
      setSaving(false);
    }
  }

  return <Modal title="Orbit settings" subtitle={["Docker", orbit.relayName, orbit.version].filter(Boolean).join(" · ")}
    onClose={close} dismissible={!saving}>
    {!online || !configurable ? <div className="form-body muted" role="status">
      {!online ? "This Orbit is offline. Reconnect it to manage settings."
        : "This container needs an update before its settings can be edited here. For Kubernetes, review Orbit deployments in Connections."}
    </div> : <form className="container-config" autoComplete="off" noValidate onSubmit={event => {
      event.preventDefault(); void save();
    }}>
      {draft && initial ? <fieldset disabled={saving}>
        <div className="container-summary">
          <Planet color={draft.color} name={draft.name} identity={draft.avatarSeed || orbitId} size={53} />
          <div><strong>{draft.name}</strong><small>{draft.model || "No model selected"}</small></div>
          <Box size={16} aria-hidden="true" />
        </div>
        <div className="container-tabs" role="group" aria-label="Orbit settings">
          <button type="button" aria-pressed={section === "profile"} onClick={() => setSection("profile")}>Profile</button>
          <button type="button" aria-pressed={section === "model"} onClick={() => setSection("model")}>AI connection</button>
        </div>
        {section === "profile" ? <>
          <label className="field"><span>Name</span><input value={draft.name} maxLength={100}
            onChange={e => change({ name: e.target.value })} /></label>
          <label className="field"><span>Role</span><input value={draft.role} maxLength={300}
            onChange={e => change({ role: e.target.value })} /></label>
          <div className="container-appearance">
            <input type="color" aria-label="Orbit color" value={draft.color} onChange={e => change({ color: e.target.value })} />
            <button type="button" className="button button-quiet" onClick={() => change({
              avatarSeed: generateOrbitAvatarSeed(draft.avatarSeed || orbitId, draft.color),
            })}><Shuffle size={14} /> Change face</button>
          </div>
          <label className="field"><span>Personality</span><textarea rows={2} maxLength={8000} value={draft.personality}
            onChange={e => change({ personality: e.target.value })} /></label>
          <label className="field"><span>Tasks</span><textarea rows={3} value={draft.tasks} maxLength={32000}
            onChange={e => change({ tasks: e.target.value })} /></label>
          <label className="field"><span>Instructions</span><textarea rows={4} value={draft.instructions} maxLength={32000}
            onChange={e => change({ instructions: e.target.value })} /></label>
          <label className="field"><span>Messages sent while working</span><select value={draft.busyMessageMode ?? "queue"}
            onChange={e => change({ busyMessageMode: e.target.value === "steer" ? "steer" : "queue" })}>
            <option value="queue">Queue for later</option>
            <option value="steer">Steer and interrupt the current tool</option>
          </select></label>
          <label className="field"><span>Tool approvals</span><select value={draft.autonomy}
            onChange={e => change({ autonomy: e.target.value as OrbitConfig["autonomy"] })}>
            <option value="ask">Ask before actions</option>
            <option value="workspace">Allow workspace actions</option>
            <option value="trusted">Trust this Orbit with routine actions</option>
          </select>
          {draft.autonomy === "trusted" && <small>Tools run automatically, including permitted shell commands. Shell-access and sandbox settings still apply.</small>}
          </label>
        </> : <>
          <p>Only this Orbit uses this connection. All paired clients on this Relay can change it.</p>
          <label className="field"><span>Provider</span><select value={draft.providerKind}
            onChange={e => connection({ providerKind: e.target.value as OrbitConfig["providerKind"], baseUrl: e.target.value === initial.providerKind ? initial.baseUrl : e.target.value === "openai" ? "https://api.openai.com/v1" : "" })}>
            <option value="openai">OpenAI compatible</option>
            <option value="litellm">LiteLLM</option>
          </select></label>
          <label className="field"><span>Provider URL</span>
            <input type="url" value={draft.baseUrl} spellCheck={false} autoCapitalize="none" maxLength={2048}
              placeholder="https://example.com/v1" onChange={e => connection({ baseUrl: e.target.value })} />
            <small>Use an address reachable from the container. Use HTTPS to protect the key in transit.</small>
          </label>
          <label className="field"><span>Model ID</span><input value={draft.model} spellCheck={false}
            autoCapitalize="none" maxLength={512} onChange={e => change({ model: e.target.value })} /></label>
          <label className="field"><span>API key</span>
            <input type="password" value={apiKey} autoComplete="new-password" spellCheck={false} maxLength={32768}
              placeholder={initial.connected && !changedEndpoint ? "Leave blank to keep the saved key" : "Enter a new key"}
              onChange={e => { setKey(e.target.value); setClear(false); change({}); }} />
            <small>The key is sent encrypted to this Orbit. You can replace it here without revealing its current value.</small>
          </label>
          {initial.connected && <label className="container-check"><input type="checkbox" checked={clear}
            onChange={e => { setClear(e.target.checked); setKey(""); change({}); }} /> Remove the saved key</label>}
        </>}
      </fieldset> : !error && <div className="form-body muted" role="status">Reading the Orbit’s settings…</div>}
      {error && <div className="form-error" role="alert">{error}
        <button className="button button-quiet" type="button" onClick={() => {
          setKey(""); setClear(false); setInitial(undefined); setDraft(undefined); setRetry(n => n + 1);
        }}>{draft ? "Discard edits and reload" : "Retry"}</button>
      </div>}
      <OrbitStandInSettings orbitId={orbit.orbitId} hostId={orbit.hostId} name={orbit.name} />
      <div className="form-footer">
        {saved ? <span role="status"><Check size={15} /> Saved on Orbit</span> : <span />}
        <div className="form-footer-right">
          <button type="button" disabled={saving} className="button button-quiet" onClick={close}>{saved ? "Done" : "Cancel"}</button>
          <button type="submit" disabled={!draft || saving || saved} className="button button-primary">
            {saving && <LoaderCircle size={14} className="spin" />}{saving ? "Saving…" : "Save changes"}
          </button>
        </div>
      </div>
    </form>}
  </Modal>;
}
