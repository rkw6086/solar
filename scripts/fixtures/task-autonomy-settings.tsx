import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { TaskAutonomySettings } from "../../src/components/TaskAutonomySettings";
import { previewKey, previewSchemaVersion } from "../../src/previewStorage";
import type { Bootstrap, Settings, ThreadTask } from "../../src/types";

async function check() {
  localStorage.setItem(previewKey, JSON.stringify({
    schemaVersion: previewSchemaVersion,
    settings: { unlimitedModelTurns: true, autoResumeCancelled: false },
    conversations: [{ id: "first" }, { id: "second" }],
    threadTasks: {
      first: [{ jobId: "active", status: "pending" }, { status: "pending" }, { jobId: "done", status: "completed" }],
      second: [{ jobId: "other", status: "pending" }],
    },
  }));
  const { api } = await import("../../src/api");
  const settings = async () => (await api<Bootstrap>("get_bootstrap")).settings;
  const root = createRoot(document.getElementById("root")!);
  let saved: Promise<unknown>;
  const save = (value: Settings) => (saved = api("save_settings", { settings: value }));
  async function open() {
    const value = await settings();
    flushSync(() => root.render(<TaskAutonomySettings settings={value} onSave={save} />));
  }
  const toggle = (key: string) => document.querySelector<HTMLButtonElement>(`[aria-labelledby="${key}-label"]`)!;
  const limit = (key: string) => document.querySelector<HTMLSelectElement>(`#${key}`)!;
  async function change(key: string, value?: string) {
    const control = value ? limit(key) : toggle(key);
    if (control.disabled) throw new Error(`${key} is unexpectedly disabled`);
    flushSync(() => {
      if (!value) return control.click();
      control.value = value;
      control.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await saved;
    flushSync(() => root.render(null));
    await open();
  }
  await open();
  for (const key of ["autonomousTasks", "autoDelegateTasks", "resumeUnfinishedJobs", "notifyJobCompletion"]) {
    if (toggle(key).getAttribute("aria-checked") !== "true" || !document.getElementById(`${key}-help`))
      throw new Error(`${key} is missing its default or guidance`);
  }
  for (const key of ["maxConcurrentSubagents", "maxStalledAttempts"]) {
    const select = limit(key);
    if (select.value !== "3" || !select.labels?.length || Array.from(select.options, option => option.value).join() !== "1,2,3,4,5,6,7,8")
      throw new Error(`${key} has the wrong default, range, or label`);
  }
  await change("maxConcurrentSubagents", "2");
  await change("maxStalledAttempts", "5");
  await change("autoDelegateTasks");
  if (!limit("maxConcurrentSubagents").disabled) throw new Error("Sub-agent limit remained enabled");
  await change("resumeUnfinishedJobs");
  await change("notifyJobCompletion");
  await change("autonomousTasks");
  if (!toggle("autoDelegateTasks").disabled || !limit("maxStalledAttempts").disabled) throw new Error("Master switch did not disable dependent settings");
  await change("autonomousTasks");
  const current = JSON.parse(localStorage.getItem(previewKey)!).settings;
  if (!current.autonomousTasks || current.autoDelegateTasks || current.resumeUnfinishedJobs || current.notifyJobCompletion ||
      current.maxConcurrentSubagents !== 2 || current.maxStalledAttempts !== 5 || !current.unlimitedModelTurns || current.autoResumeCancelled)
    throw new Error("Task preferences did not persist independently of other run settings");
  for (const paused of [true, false]) {
    await api("set_task_autonomy_paused", { conversationId: "first", paused });
    const tasks = await api<ThreadTask[]>("get_thread_tasks", { conversationId: "first" });
    const [other] = await api<ThreadTask[]>("get_thread_tasks", { conversationId: "second" });
    if (tasks[0].jobPaused !== paused || tasks[1].jobPaused !== undefined ||
        tasks[2].jobPaused !== undefined || other.jobPaused !== undefined)
      throw new Error("Pause must affect only unfinished jobs in the selected thread");
  }
}

void check().then(
  () => { document.body.dataset.testResult = "passed"; },
  error => { document.body.dataset.testResult = String(error); },
);
