import { useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Check, LoaderCircle, ShieldAlert } from "lucide-react";
import { api, native } from "../api";
import { errorText, type Orbit } from "../types";
import { Modal } from "./Modal";

type Mode = "auto" | "sandbox" | "account";
type Access = { terminal: Mode; commands: Mode };
type Scope = keyof Access;
const labels = { terminal: "Interactive terminals", commands: "Sprite commands" };
const descriptions = {
  terminal: {
    auto: "Paired devices always use the sandbox. Local terminals use it when projects are blocked or the vault has secrets.",
    sandbox: "Protect Solar files and blocked projects in every local and paired terminal.",
    account: "Local and paired terminals can access files as you, including blocked projects and credentials.",
  },
  commands: {
    auto: "The Sprite’s own commands use the sandbox when projects are blocked or the vault has secrets.",
    sandbox: "Protect Solar files and blocked projects whenever this Sprite runs a command.",
    account: "This Sprite can run commands on its own with access to blocked projects and credential files.",
  },
};

export function ShellAccessSettings({ sprite }: { sprite: Orbit }) {
  if (!native || "hostId" in sprite || ("container" in sprite && sprite.container) ||
    !/Macintosh|Linux/i.test(navigator.userAgent) || /Android|Mobile/i.test(navigator.userAgent) ||
    getCurrentWindow().label !== "main") return null;
  return <HostShellAccess spriteId={sprite.id} name={sprite.name} />;
}

function HostShellAccess({ spriteId, name }: { spriteId: string; name: string }) {
  const id = useId();
  const [access, setAccess] = useState<Access>();
  const [retry, setRetry] = useState(0);
  const [error, setError] = useState("");
  const [confirm, setConfirm] = useState<Scope>();
  const [saving, setSaving] = useState<Access>();
  const [saved, setSaved] = useState(false);
  const busy = useRef(false);

  useEffect(() => {
    let current = true;
    setError("");
    void api<Access>("sprite_shell_access", { spriteId })
      .then(result => { if (current) setAccess(result); })
      .catch(reason => { if (current) setError(errorText(reason)); });
    return () => { current = false; };
  }, [spriteId, retry]);

  function choose(scope: Scope, mode: Mode) {
    if (!access || busy.current || confirm || access[scope] === mode) return;
    setError("");
    setSaved(false);
    if (mode === "account") setConfirm(scope);
    else void save(scope, mode);
  }

  async function save(scope: Scope, mode: Mode) {
    if (!access || busy.current) return;
    setError("");
    const next = { ...access, [scope]: mode };
    busy.current = true;
    setSaving(next);
    try {
      const result = await api<Access>("set_sprite_shell_access", {
        spriteId, access: next, confirmed: mode === "account",
      });
      setAccess(result);
      setConfirm(undefined);
      setSaved(true);
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      busy.current = false;
      setSaving(undefined);
    }
  }

  function cancel() {
    if (busy.current) return;
    setConfirm(undefined);
    setError("");
  }

  return <section className="orbit-settings-data shell-access" aria-labelledby={id}>
    <div className="shell-access-row">
      <h3 id={id}>Shell access</h3>
      <span role="status">{saving || (!access && !error)
        ? <><LoaderCircle size={13} className="spin" />{saving ? "Saving…" : "Loading…"}</>
        : saved && <><Check size={14} />Saved</>}</span>
    </div>
    {access && (["terminal", "commands"] as const).map(scope => {
      const mode = (saving ?? access)[scope];
      const field = id + scope;
      return <div key={scope} className="shell-access-field">
        <div className="shell-access-row">
          <label htmlFor={field}>{labels[scope]}</label>
          <select id={field} value={mode} aria-describedby={field + "-hint"}
            disabled={!!saving} onChange={event => choose(scope, event.target.value as Mode)}>
            <option value="auto">Auto (default)</option>
            <option value="sandbox">Sandbox</option>
            <option value="account">Account access</option>
          </select>
        </div>
        <p id={field + "-hint"}>
          <span className={mode === "account" ? "shell-access-risk" : undefined}>{descriptions[scope][mode]}</span>{" "}
          {scope === "terminal" ? "Changing this closes all open terminals for this Sprite."
            : "Changes apply to new commands. Commands using vault secrets stay protected."}
        </p>
      </div>;
    })}
    {error && !confirm && <p role="alert">{error}</p>}
    {!access && error && <button className="button button-secondary" type="button"
      onClick={() => setRetry(value => value + 1)}>Try again</button>}
    {confirm && createPortal(<Modal title="Allow account access?" subtitle={name + " · " + labels[confirm]}
      onClose={cancel} dismissible={!saving}>
      <div className="form-body shell-access-confirm">
        <ShieldAlert size={22} aria-hidden="true" />
        <div>
          <p>{confirm === "terminal"
            ? "Local users and anyone with terminal access on current or future paired devices could run commands with your account permissions."
            : name + " could run commands independently with your account permissions."}</p>
          <p>This can expose credential files and allow changes to projects you blocked in Solar.</p>
          <p>{confirm === "terminal" ? "All open Solar terminals for this Sprite will close immediately."
            : "Commands using vault secrets will still run in the sandbox."}</p>
        </div>
      </div>
      {error && <p className="form-error" role="alert">{error}</p>}
      <footer className="form-footer">
        <button type="button" className="button button-quiet" disabled={!!saving}
          data-dialog-initial-focus onClick={cancel}>Cancel</button>
        <button type="button" className="button button-primary" disabled={!!saving}
          onClick={() => void save(confirm, "account")}>
          {saving && <LoaderCircle size={15} className="spin" />}Use account access
        </button>
      </footer>
    </Modal>, document.body)}
  </section>;
}
