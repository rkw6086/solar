import type { Settings } from "../types";

export function AutoResumeSetting({ settings, onSave }: { settings: Settings; onSave: (settings: Settings) => void }) {
  const enabled = settings.autoResumeCancelled === true;
  return <div className="settings-row">
    <div>
      <h3 id="auto-resume-label">Automatically resume interrupted Sprite runs</h3>
      <p id="auto-resume-description">Solar tries once after an unexpected interruption or restart. Runs you stop stay stopped until you choose Resume.</p>
    </div>
    <button type="button" className={`switch ${enabled ? "on" : ""}`} role="switch"
      aria-checked={enabled} aria-labelledby="auto-resume-label" aria-describedby="auto-resume-description"
      onClick={() => onSave({ ...settings, autoResumeCancelled: !enabled })}><span /></button>
  </div>;
}
