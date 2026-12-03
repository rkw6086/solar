import type { Settings } from "../types";

export function ModelTurnSetting({ settings, onSave }: { settings: Settings; onSave: (settings: Settings) => void }) {
  return <div className="settings-row">
    <div>
      <h3><label htmlFor="model-turn-mode">Model turns per run</label></h3>
      <p id="model-turns-description">By default, a direct run gets up to 32 model turns and each delegated run gets up to 16. Unlimited removes these turn limits. You can still press Stop, and each request remains subject to timeouts and provider limits. Longer runs can increase provider usage.</p>
    </div>
    <select id="model-turn-mode" aria-describedby="model-turns-description"
      value={settings.unlimitedModelTurns === true ? "unlimited" : "default"}
      onChange={event => onSave({ ...settings, unlimitedModelTurns: event.target.value === "unlimited" })}>
      <option value="default">Default limits</option>
      <option value="unlimited">Unlimited</option>
    </select>
  </div>;
}
