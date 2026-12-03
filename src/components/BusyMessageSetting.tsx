import type { Settings } from "../types";

export function BusyMessageSetting({ settings, onSave }: { settings: Settings; onSave: (settings: Settings) => void }) {
  return <div className="settings-row">
    <div>
      <h3><label htmlFor="busy-message-mode">Messages sent while working</label></h3>
      <p id="busy-message-description">Queue saves a follow-up for a separate run. Steer adds guidance to the active run in this thread at its next model turn. Tools already running finish. Steering never grants approval for a tool.</p>
    </div>
    <select id="busy-message-mode" aria-describedby="busy-message-description"
      value={settings.busyMessageMode === "steer" ? "steer" : "queue"}
      onChange={event => onSave({ ...settings, busyMessageMode: event.target.value === "steer" ? "steer" : "queue" })}>
      <option value="queue">Queue for later</option>
      <option value="steer">Steer the current run</option>
    </select>
  </div>;
}
