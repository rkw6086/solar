import { useEffect, useState } from "react";
import { errorText } from "../types";

export function RoutineRetentionControl({ hours, onSave }: { hours: number; onSave: (hours: number) => Promise<void> }) {
  const [never, setNever] = useState(hours === 0);
  const [value, setValue] = useState(String(hours || 72));
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    setNever(hours === 0);
    setValue(String(hours || 72));
  }, [hours]);
  const next = never ? 0 : Number(value);
  const valid = never || /^\d+$/.test(value) && next > 0 && next <= 4_294_967_295;
  return <form className="routine-retention-control" onSubmit={async event => {
    event.preventDefault();
    if (!valid || next === hours) return;
    setSaving(true);
    setError("");
    try { await onSave(next); }
    catch (reason) { setError(errorText(reason)); }
    finally { setSaving(false); }
  }}>
    <select aria-label="Automatic routine thread deletion" disabled={saving} value={never ? "never" : "after"}
      onChange={event => { setNever(event.target.value === "never"); setError(""); }}>
      <option value="after">Delete after</option><option value="never">Never delete</option>
    </select>
    {!never && <label><input type="number" aria-label="Hours of inactivity" required min={1} step={1} max={4_294_967_295}
      value={value} disabled={saving} onChange={event => { setValue(event.target.value); setError(""); }} /> hours</label>}
    <button className="button button-secondary" type="submit" disabled={saving || !valid || next === hours}>{saving ? "Saving…" : "Save"}</button>
    {error && <span className="form-error" role="alert">{error}</span>}
  </form>;
}
