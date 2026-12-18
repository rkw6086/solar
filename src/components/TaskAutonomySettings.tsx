import { useState } from "react";
import type { Settings } from "../types";

type Toggle = "autonomousTasks" | "autoDelegateTasks" | "resumeUnfinishedJobs" | "notifyJobCompletion";
type Limit = "maxConcurrentSubagents" | "maxStalledAttempts";

export function TaskAutonomySettings({ settings, onSave }: {
  settings: Settings;
  onSave: (settings: Settings) => Promise<unknown>;
}) {
  const [saving, setSaving] = useState(false);
  const enabled = settings.autonomousTasks !== false;

  async function update(changes: Partial<Settings>) {
    setSaving(true);
    try { await onSave({ ...settings, ...changes }); }
    finally { setSaving(false); }
  }

  function toggle(key: Toggle, title: string, description: string) {
    const checked = settings[key] !== false;
    return <div className="settings-row">
      <div>
        <h3 id={`${key}-label`}>{title}</h3>
        <p id={`${key}-help`}>{description}</p>
      </div>
      <button type="button" role="switch" className={`switch ${checked ? "on" : ""}`}
        aria-checked={checked} aria-labelledby={`${key}-label`} aria-describedby={`${key}-help`}
        disabled={saving || (key !== "autonomousTasks" && !enabled)}
        onClick={() => void update({ [key]: !checked })}><span /></button>
    </div>;
  }

  function limit(key: Limit, title: string, description: string) {
    return <div className="settings-row">
      <div>
        <h3><label htmlFor={key}>{title}</label></h3>
        <p id={`${key}-help`}>{description}</p>
      </div>
      <select id={key} aria-describedby={`${key}-help`} value={settings[key] ?? 3}
        disabled={saving || !enabled || (key === "maxConcurrentSubagents" && settings.autoDelegateTasks === false)}
        onChange={event => void update({ [key]: Number(event.target.value) })}>
        {[1, 2, 3, 4, 5, 6, 7, 8].map(value => <option key={value}>{value}</option>)}
      </select>
    </div>;
  }

  return <section className="settings-section" aria-labelledby="task-autonomy-title" aria-busy={saving}>
    <h2 id="task-autonomy-title">Task autonomy</h2>
    {toggle("autonomousTasks", "Continue through tasks",
      "Sprites continue through ready tasks across the goals in your request. Pause individual goals in Tasks. Approval settings and model turn limits still apply.")}
    {toggle("autoDelegateTasks", "Delegate tasks automatically",
      "Let Sprites assign independent checklist items to linked threads as they work through a job.")}
    {limit("maxConcurrentSubagents", "Concurrent sub-agents",
      "Limit how many delegated tasks can run at once. Your limit on concurrent model turns still applies.")}
    {limit("maxStalledAttempts", "Attempts without progress",
      "Choose how many times a Sprite can try the same step without making progress before it moves on or asks for help.")}
    {toggle("resumeUnfinishedJobs", "Resume unfinished jobs on startup",
      "Continue eligible jobs after Solar restarts. You decide when to resume jobs you paused or stopped.")}
    {toggle("notifyJobCompletion", "Notify me when a job finishes",
      "Send one notification when the job is complete. Requests for approval still appear as needed.")}
  </section>;
}
