import { browserFailureMessage } from "./browserFailures.ts";
import type { McpServer, Message, ToolActivity, ToolFileDiff } from "../types.ts";

export type ToolCategory = "shell" | "web" | "mcp" | "files" | "memory" | "team" | "routine" | "checklist" | "computer" | "generic";
export interface ToolPresentation {
  secretRefs?: string[];
  category: ToolCategory;
  title: string;
  summary: string;
  steps?: { title: string; status: string }[];
  command?: string;
  directory?: string;
  commandReview?: { reason: string; shell?: string; timeoutSeconds?: number };
  output?: string;
  outcome?: string;
  failure?: string;
  status: ToolActivity["status"] | "blocked" | "linked";
  truncated: boolean;
  diffs: ToolFileDiff[];
  diffsPartial: boolean;
}

const record = (value: unknown): Record<string, unknown> => value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {};
const string = (value: unknown): string => typeof value === "string" ? value : "";
const compact = (value: unknown, limit = 180): string => cleanOutput(string(value)).replace(/\s+/g, " ").trim().slice(0, limit);
export function cleanOutput(value: string): string {
  // Console styling and cursor controls are not meaningful in a plain-text transcript.
  // Stop at the first OSC terminator. A greedy match swallows ordinary output
  // between separate ST-terminated title, hyperlink, or shell-integration codes.
  return value.replace(/\x1b\][^\x07]*?(?:\x07|\x1b\\)/g, "").replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, "").replace(/\r\n?/g, "\n").replace(/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]/g, "");
}
function parse(value: string): unknown {
  try { return JSON.parse(value); } catch { return undefined; }
}
function sourceUrl(value: unknown): string {
  try {
    const url = new URL(string(value));
    if (url.protocol !== "http:" && url.protocol !== "https:") return "";
    return `${url.hostname}${url.port ? `:${url.port}` : ""}${url.pathname === "/" ? "" : url.pathname}`.slice(0, 220);
  } catch { return ""; }
}
function mcpName(name: string, servers: McpServer[]): { service: string; command: string } {
  const rest = name.slice("mcp__".length);
  const configured = servers.flatMap((server) => [server.id.replaceAll("-", "_"), server.id].map((alias) => ({ server, alias })))
    .sort((a, b) => b.alias.length - a.alias.length)
    .find(({ alias }) => rest.startsWith(`${alias}__`));
  const separator = rest.indexOf("__");
  return {
    service: configured?.server.name || (separator >= 0 ? rest.slice(0, separator).replaceAll("_", " ") : "Connected service"),
    command: configured ? rest.slice(configured.alias.length + 2) : separator >= 0 ? rest.slice(separator + 2) : rest,
  };
}
function routineSummary(args: Record<string, unknown>, result: Record<string, unknown>, fallback: string): string {
  const saved = Object.keys(record(result.routine)).length ? record(result.routine) : result;
  const value = (key: string) => Object.hasOwn(args, key) ? args[key] : saved[key];
  const prompt = compact(value("title"), 160) || compact(value("prompt"), 300);
  const trigger = value("trigger");
  const minutes = value("intervalMinutes");
  const interval = typeof minutes === "number" && Number.isFinite(minutes) && minutes > 0
    ? `${minutes} ${minutes === 1 ? "minute" : "minutes"}` : "";
  const timing = trigger === "cron" ? `Scheduled: ${compact(value("cron"), 100)} (local time)`
    : trigger === "folder" ? "When project files change"
    : trigger === "completion" ? "After a task completes"
    : trigger === "interval" ? interval ? `Every ${interval}` : "On a repeating interval"
    : interval ? `Repeat interval: ${interval}` : "";
  const enabled = value("enabled");
  const state = typeof enabled === "boolean" ? enabled ? "Enabled" : "Paused" : "";
  return [prompt, timing, state].filter(Boolean).join(" · ") || fallback;
}
function legacyActivity(message: Message): ToolActivity {
  const newline = message.content.indexOf("\n");
  const name = newline >= 0 ? message.content.slice(0, newline) : message.content;
  const output = newline >= 0 ? message.content.slice(newline + 1) : "";
  const data = record(parse(output));
  return {
    name: /^[\w.-]+$/.test(name) ? name : "tool",
    callId: message.id,
    arguments: {},
    output,
    status: data.success === false ? "failed" : "completed",
    truncated: data.truncated === true,
    diffs: [],
    exitCode: typeof data.exitCode === "number" ? data.exitCode : undefined,
  };
}
function outcome(status: ToolActivity["status"], exitCode?: number): string {
  if (status === "running") return "Running";
  if (status === "denied") return "Not allowed";
  if (status === "cancelled") return "Stopped";
  if (status === "interrupted") return "Interrupted";
  if (status === "failed") return exitCode !== undefined ? `Exit code ${exitCode}` : "Couldn’t finish";
  return exitCode !== undefined ? `Exit code ${exitCode}` : "Complete";
}

function memoryFailure(output: string): string | undefined {
  const detail = compact(output.split("\n", 1)[0], 360);
  if (/^memory (?:not found|no longer exists)/i.test(detail)) {
    return "This Sprite couldn’t find the memory it tried to update. Search for an accessible memory first, or leave the memory ID blank to create one.";
  }
  if (/^(?:sprite|orbit) (?:not found|no longer exists)/i.test(detail)) {
    return "Solar couldn’t find a selected Sprite. Check Your Sprites and choose an existing Sprite for this memory.";
  }
  if (/^project (?:not found|no longer exists)/i.test(detail)) {
    return "Solar couldn’t find a selected project. Choose a project this Sprite can access.";
  }
  if (/^Invalid memory:/i.test(detail)) {
    // Serde may quote an entire rejected value, including private memory text.
    if (detail.includes("Use an array of IDs") || /did not match any variant.*Audience/.test(detail)) return "The memory audience must be a list of Sprite or project IDs.";
    if (detail.includes("missing field `content`")) return "The memory text is missing. Include the text to save.";
    if (detail.includes("unknown field")) return "The memory request included an unrecognized field. Use the fields in the memory tool’s instructions.";
    return "Solar rejected the memory request’s format. Check the memory text, scope, and audience fields.";
  }
  if (!detail.startsWith("{") && !detail.startsWith("[") && /\bno such file\b/i.test(detail)) {
    return "Solar reported a missing local file while opening local memory. Reopen Solar and retry.";
  }
  if (/^Memory scope must be/i.test(detail)) return "Choose a memory audience of Solar system, Sprites, or projects.";
  // These are user-facing local errors with no user input interpolated.
  if (/^(?:Memory scope (?:must be|and audience IDs)|Every project attached|Shared Sprite memories must|Delegated tasks may only save|Choose an accessible project ID|Choose Sprite sharing|Use project_list and pass|Memory must contain between|Missing query$)/.test(detail)) return detail;
  return undefined;
}

function taskFailure(name: string, output: string): string {
  // Serde errors, child replies and database errors can contain private inputs.
  // Match Solar's known errors without rendering any part of the original value.
  const detail = compact(output.split("\n", 1)[0], 360);
  const edit = /^Checklist step ([1-9]\d{0,2}) failed\. (.*)$/.exec(detail);
  const missing = edit?.[2] ?? detail;
  if (missing.startsWith("Task not found in this checklist.") || missing.startsWith("Task not found in this Sprite’s checklist for this thread.")) {
    const task = edit ? `The task in step ${edit[1]}` : "This task";
    return `${task} is missing from the Sprite’s current checklist. Read the list again and use the ID it returns for an edit. To add a task, give it a title and leave the ID blank.`;
  }
  if (detail === "This thread no longer exists.") return "This thread is no longer available. Open the Sprite’s main thread to continue.";
  const step = /^(?:Title for step|Step) ([1-9]\d{0,2}) (must contain between|needs a title|needs a status|needs a priority)\b/.exec(detail);
  if (step) {
    switch (step[2]) {
      case "must contain between": return `Give step ${step[1]} a short, nonempty title.`;
      case "needs a title": return `For step ${step[1]}, use a title to add a task or the current checklist ID to edit one.`;
      case "needs a status": return `Choose Pending, In progress, Completed or Blocked for step ${step[1]}.`;
      case "needs a priority": return `Choose Normal or High priority for step ${step[1]}.`;
    }
  }
  if (detail.startsWith("Invalid task checklist: this goal is paused.") || detail.startsWith("Resume this goal before delegating"))
    return "This goal is paused. Resume it from Tasks on the host desktop.";
  if (detail.startsWith("Invalid task checklist: this goal is being worked on"))
    return "This goal is already in progress in another thread. Open Tasks to see its progress.";
  if (detail.startsWith("Invalid task checklist: goal unavailable"))
    return "This goal is unavailable here. Open Tasks to check which goals this Sprite can use.";
  if (detail.startsWith("Invalid task checklist: finish or block the active steps"))
    return "Finish the current steps or work on the other goal in a separate thread.";
  if (detail.startsWith("Invalid task checklist:") || detail.startsWith("Supply a title for a new task"))
    return "Check the checklist request. A new task needs a title. An edit needs the ID from the current checklist.";
  if (detail.startsWith("Invalid checklist delegation:")) return "Read the checklist and use a task ID from this thread to start the linked work.";
  if (detail.startsWith("Choose a supported task status")) return "Choose Pending, In progress, Completed or Blocked and a priority of Normal or High.";
  if (/^Update at most \d+ tasks per call\.$/.test(detail)) return "Split the checklist changes into smaller batches and try again.";
  if (detail.startsWith("Task title must contain")) return "Give the task a short, nonempty title and try again.";
  if (detail.startsWith("Task brief must contain")) return "Shorten the task brief or leave it out and try again.";
  if (detail === "This task is already assigned to another Sprite.") return "Another Sprite owns this task. Open its linked thread from Tasks to review the work.";
  if (detail === "This task is already complete.") return "The checklist already marks this task complete. Choose an unfinished task.";
  if (detail.startsWith("This delegation would create a cycle")) return "Keep working in the current thread. Delegating again would loop back or nest the task too deeply.";
  if (detail.startsWith("Choose an enabled Sprite with access")) return "Choose an enabled Sprite that can access this thread’s project.";
  if (detail.startsWith("Choose yourself or a Sprite") || detail === "Choose a Sprite in this conversation." || detail === "This Sprite is not in this thread.")
    return "Choose a Sprite that belongs to this thread.";
  return name === "task_delegate" ? "Solar couldn’t open the task thread. Read the current checklist and check the task’s assignment." : "Solar couldn’t access this checklist. Reopen Tasks in this thread and try again.";
}

function delegatedTaskState(result: Record<string, unknown>): Pick<ToolPresentation, "status" | "outcome" | "failure"> {
  const review = "Open Tasks and select the task title to review its thread.";
  const error = string(result.error) || (result.status === "blocked" ? string(result.result) : "");
  const cause = error.startsWith("That Sprite is busy.") ? "The assigned Sprite was busy."
    : error.startsWith("Several tool attempts failed.") ? "Several tools failed in the task thread."
    : error.startsWith("Model stream stopped responding") ? "The model stopped responding in the task thread." : "";
  const failure = cause ? `${cause} ${review}` : review;
  switch (result.status) {
    case "completed": return { status: "completed", outcome: "Complete" };
    case "blocked": return { status: "blocked", outcome: "Blocked", failure };
    case "failed": return { status: "failed", outcome: "Task failed", failure };
    case "cancelled": return { status: "cancelled", outcome: "Stopped", failure: review };
    case "interrupted": return { status: "interrupted", outcome: "Interrupted", failure: review };
    // Reopening returns a snapshot. A past status shouldn't start a permanent spinner.
    case "queued": return { status: "linked", outcome: "Was queued" };
    case "running": return { status: "linked", outcome: "Was running" };
    case "waiting": return { status: "linked", outcome: "Was waiting" };
    default: return { status: "linked", outcome: "Status unavailable" };
  }
}

function failureSummary(activity: ToolActivity): string | undefined {
  if (activity.status === "denied") return "This action wasn’t allowed. Nothing was run.";
  if (activity.status === "cancelled") return "Stopped before this action finished.";
  if (activity.status === "interrupted") return "This action was interrupted. Its result has not been confirmed.";
  if (activity.status !== "failed") return undefined;
  if (activity.name === "task_checklist" || activity.name === "task_delegate") return taskFailure(activity.name, activity.output);
  if (activity.name === "memory_save" || activity.name === "memory_search") {
    const detail = memoryFailure(activity.output);
    if (detail) return detail;
  }
  const text = activity.output.toLowerCase();
  if (activity.name.startsWith("browser_")) {
    const hint = browserFailureMessage(activity.output);
    if (hint) return hint;
    if (text.includes("solar_browser_executable")) return "Install Chrome or Chromium, or set SOLAR_BROWSER_EXECUTABLE to its absolute path.";
    if (text.includes("sandbox inside bubblewrap")) return "Chrome’s sandbox could not start inside this workspace. The Sprite can still read public pages with web_fetch.";
    if (text.includes("other browser using this sprite")) return "Close the other browser using this Sprite’s profile and try again.";
    if (text.includes("browser exited during startup") || text.includes("did not open its local automation endpoint"))
      return "Check that Chrome is installed, up to date and allowed to run local browser automation.";
    if (text.includes("user has control")) return "Finish the step in Chrome, then choose Continue in the chat.";
    if (text.includes("no open web page")) return "Ask the Sprite to open the page before taking over.";
  }
  if (/timed? out|timeout/.test(text)) {
    if (text.includes("shell timed out")) return "The command reached its time limit and was stopped. Check its output before trying again.";
    if (text.includes("mcp connection or discovery") || text.includes("account shell environment")) return "The MCP server did not finish connecting. Check its settings and that the server is available.";
    if (activity.name.startsWith("mcp__") || text.includes("mcp")) return "The MCP service did not finish in time. Check whether the action completed before trying again.";
    if (text.includes("native helper") || activity.name.startsWith("computer_")) return "The app did not finish responding. Check its current state and restart screen sharing before trying again.";
    if (activity.name.startsWith("browser_")) return "The browser did not finish responding. Check the page before trying again.";
    return "The service did not finish responding. Check its current state before trying again.";
  }
  if (/not found|no such file/.test(text)) return "The requested file or resource couldn’t be found.";
  if (/permission|not allowed|denied/.test(text)) return "Access was denied. Check the Sprite’s access or permissions.";
  if (/unauthori[sz]ed|authentication|api key|401/.test(text)) return "The service needs a valid connection. Check its sign-in settings.";
  if (/connection|network|dns|unreachable/.test(text)) return "The service couldn’t be reached. Check the connection and try again.";
  return "This tool couldn’t finish. The Sprite can try another approach.";
}

function memoryAudience(value: Record<string, unknown>, saved: boolean): string {
  const count = (...fields: unknown[]) => new Set(fields.flatMap(field =>
    (Array.isArray(field) ? field : [field]).filter(id => typeof id === "string" && id.trim())
  )).size;
  const sprites = count(value.spriteIds, value.spriteId);
  const projects = count(value.projectIds, value.projectId);
  if (sprites && projects) return "";
  if (sprites) return sprites === 1 ? "Private Sprite memory" : `Shared with ${sprites} Sprites`;
  if (projects) return projects === 1 ? "Shared with one project" : `Shared with ${projects} projects`;
  if (saved) {
    // Empty audiences on a persisted record mean system-wide. Old cards may
    // contain just an acknowledgement and provide no audience information.
    const spriteIds = value.spriteIds;
    const emptyLists = Array.isArray(spriteIds) && spriteIds.length === 0 &&
      Array.isArray(value.projectIds) && value.projectIds.length === 0;
    const emptyLegacyScope = value.spriteId === null && value.projectId === null;
    if (string(value.id) && (emptyLists || emptyLegacyScope)) {
      return "Solar system · All Sprites";
    }
    return "";
  }
  if (value.scope === "system") return "Solar system · All Sprites";
  if (value.scope === "sprite") return "Sprite memory";
  if (value.scope === "project") return "Project memory";
  return "";
}

// Older conversations stored preview notices as files. Match the whole notice
// so an actual file with the same name or a shortened patch still appears.
function legacyDiffNotice(diff: ToolFileDiff): boolean {
  return diff.truncated === true && (
    (diff.path === "File changes" && diff.patch === "The diff preview timed out. Review the project for any changes.") ||
    (diff.path === "Additional changes" && diff.patch === "Preview limits were reached. Some files or changes are omitted.")
  );
}

/** Deliberately projects useful labels from tool data instead of dumping payloads. */
export function presentTool(message: Message, servers: McpServer[] = []): ToolPresentation {
  const activity = message.toolActivity ?? legacyActivity(message);
  const args = record(activity.arguments);
  const parsed = parse(activity.output);
  const result = record(parsed);
  const name = activity.name;
  const savedDiffs = activity.diffs ?? [];
  const diffs = savedDiffs.filter(diff => !legacyDiffNotice(diff));
  const base: ToolPresentation = {
    category: "generic", title: "Tool activity", summary: name.replaceAll("_", " "), status: activity.status,
    outcome: outcome(activity.status, activity.exitCode), truncated: activity.truncated || result.truncated === true,
    failure: failureSummary(activity),
    diffs,
    diffsPartial: diffs.length > 0 && (activity.diffsPartial === true || diffs.length < savedDiffs.length),
  };
  if (name === "shell_run" || name === "risky_command") {
    const title = name === "risky_command" ? "Risky command" : "Shell command";
    const structured = !message.toolActivity && (typeof result.stdout === "string" || typeof result.stderr === "string");
    const stdout = string(result.stdout);
    const stderr = string(result.stderr);
    const output = structured ? `${stdout}${stdout && stderr && !stdout.endsWith("\n") ? "\n" : ""}${stderr ? `${stdout ? "\n" : ""}Standard error:\n${stderr}` : ""}` : activity.output;
    const code = activity.exitCode ?? (typeof result.exitCode === "number" ? result.exitCode : undefined);
    if (Array.isArray(args.secrets) && args.secrets.length) {
      const secretRefs = [...new Set(args.secrets.filter((item): item is string => typeof item === "string")
        .map(item => item.trim().toUpperCase()).filter(item => /^[A-Z][A-Z0-9_]{0,47}$/.test(item)))].slice(0, 8);
      return { ...base, category: "shell", title: `${title} with secrets`, summary: compact(args.command, 160) || "Protected command",
        command: cleanOutput(string(args.command)), directory: compact(args.workingDirectory, 240), secretRefs, truncated: false, diffs: [], diffsPartial: false,
        failure: activity.status !== "failed" ? undefined : /vault reference is unavailable/i.test(activity.output)
          ? "Check this reference and its Sprite grants in Secrets." : /requires Bubblewrap|cannot start a protected secret command|protected vault commands are available on macOS and Linux/i.test(activity.output)
          ? "Protected shell commands require macOS or Linux with Bubblewrap installed." : undefined,
        output: "Output is withheld for commands using vault references.", outcome: outcome(activity.status, code) };
    }
    return { ...base, category: "shell", title, summary: compact(args.command, 160) || "Command output", command: cleanOutput(string(args.command)), directory: compact(args.workingDirectory, 240), output: cleanOutput(output), outcome: outcome(activity.status, code) };
  }
  if (name.startsWith("mcp__")) {
    const { service, command } = mcpName(name, servers);
    return { ...base, category: "mcp", title: service, summary: command || "Connected command" };
  }
  if (name === "browser_mixed_content") {
    let host = "this page";
    try {
      const url = new URL(string(args.url));
      if (url.protocol === "https:") host = url.host;
    } catch { /* A redacted origin may be unavailable. */ }
    const notice = args.failed === true
      ? "An HTTP resource failed to load on this HTTPS page."
      : "This HTTPS page references HTTP resources. Some features may be unavailable.";
    return { ...base, category: "web", title: `Mixed content on ${host}`,
      summary: `${notice} Continue lets the Sprite use the page as loaded. Browser protections stay on.` };
  }
  if (name === "browser_handoff") {
    return { ...base, category: "web", title: "Browser handoff",
      summary: compact(args.reason, 300) || "This step needs your help in Chrome." };
  }
  if (name === "web_fetch" || name.startsWith("browser_")) {
    const source = sourceUrl(args.url) || sourceUrl(result.url);
    const title = compact(result.title);
    const query = compact(args.query, 260);
    const titles: Record<string, string> = { web_fetch: "Read a web page", browser_open: "Open a web page", browser_search: "Search the web", browser_inspect: "Read the current page", browser_click: "Use a page control", browser_type: "Fill a page field", browser_screenshot: "Capture the browser" };
    return { ...base, category: "web", title: titles[name] || "Browser activity", summary: query ? `“${query}”` : [title, source].filter(Boolean).join(" · ") || (name === "browser_type" ? "Entering text in the selected field" : "Solar browser") };
  }
  if (name.startsWith("files_")) {
    const path = compact(args.path || result.path, 300) || "Sprite workspace";
    const titles: Record<string, string> = { files_read: "Read a file", files_write: "Write a file", files_list: "Browse files", files_search: "Search files" };
    const count = Array.isArray(result.matches) ? result.matches.length : Array.isArray(result.entries) ? result.entries.length : undefined;
    return { ...base, category: "files", title: titles[name] || "File activity", summary: args.query ? `“${compact(args.query)}” · ${path}` : path, outcome: count !== undefined && activity.status === "completed" ? `${count} ${name === "files_search" ? "matches" : "items"}` : base.outcome };
  }
  if (name === "pull_from_user_home") {
    const links = Array.isArray(result.linked) ? result.linked : Array.isArray(result.links) ? result.links : Array.isArray(args.links) ? args.links : undefined;
    if (links) return { ...base, category: "files", title: "Link items into the workspace", summary: `${links.length} ${links.length === 1 ? "item" : "items"} · requires your approval` };
    // Keep older conversation entries readable after the move from copies to links.
    const count = Array.isArray(result.copied) ? result.copied.length : Array.isArray(args.files) ? args.files.length : undefined;
    return { ...base, category: "files", title: "Add workspace shortcuts", summary: count === undefined ? "Ask to link selected home files or folders · approval always required" : `${count} ${count === 1 ? "file" : "files"} · previously imported copies` };
  }
  if (name === "search_user_home") {
    const count = Array.isArray(result.matches) ? result.matches.length : undefined;
    return { ...base, category: "files", title: "Find files to request", summary: compact(args.query, 180) ? `Names matching “${compact(args.query, 180)}” · home directory` : "Look for file and folder names in your home directory", outcome: count !== undefined && activity.status === "completed" ? `${count} ${count === 1 ? "match" : "matches"}` : base.outcome };
  }
  if (name === "memory_save") {
    const update = args.action === "update" || Boolean(string(args.memoryId).trim() || string(args.id).trim());
    const create = args.action === "create" || (!update && typeof args.content === "string");
    const title = update ? "Update a memory" : create ? "Create a memory" : "Save a memory";
    const audience = activity.status === "completed" ? memoryAudience(result, true) : memoryAudience(args, false);
    const summary = audience && activity.status !== "completed" ? `Requested audience · ${audience}` : audience;
    return { ...base, category: "memory", title, summary: summary || "Saved memories" };
  }
  if (name === "memory_search") {
    const query = compact(args.query);
    const count = Array.isArray(parsed) ? parsed.length : result.count;
    const counted = activity.status === "completed" && typeof count === "number" && Number.isSafeInteger(count) && count >= 0;
    return { ...base, category: "memory", title: "Search memories", summary: query ? `“${query}”` : "Memories available to this Sprite",
      outcome: counted ? `${count} ${count === 1 ? "match" : "matches"}` : base.outcome };
  }
  if (name === "skill_list") {
    const count = result.count;
    return { ...base, category: "memory", title: "Find skills", summary: "Saved techniques available to this task",
      outcome: activity.status === "completed" && typeof count === "number" ? `${count} ${count === 1 ? "skill" : "skills"}` : base.outcome };
  }
  if (name === "skill_read") return { ...base, category: "memory", title: "Read a skill", summary: compact(result.title) || "Load saved instructions" };
  if (name === "task_delegate") {
    return { ...base, ...(activity.status === "completed" ? delegatedTaskState(result) : {}),
      category: "checklist", title: "Work in a task thread",
      summary: result.existing === true ? "Checked the existing task thread" : "Focused work in a linked thread" };
  }
  if (name === "task_checklist") {
    const labels: Record<string, string> = { pending: "Pending", in_progress: "In progress", completed: "Done", blocked: "Blocked" };
    const raw = activity.status === "completed" ? result.steps : undefined;
    const steps = Array.isArray(raw) ? raw.flatMap(item => {
      const step = record(item);
      const title = compact(step.title, 300);
      const status = string(step.status);
      return title && Object.hasOwn(labels, status) ? [{ title, status: labels[status] }] : [];
    }) : undefined;
    const action = args.action === "update" || Array.isArray(args.steps) ? "update" : args.action === "read" ? "read" : undefined;
    const goalTitle = activity.status === "completed" ? compact(record(result.goal).title, 160) : "";
    if (activity.status === "completed" && Array.isArray(result.goals)) {
      const total = Number.isSafeInteger(result.total) ? Number(result.total) : result.goals.length;
      return { ...base, category: "checklist", title: "Find goals", summary: total === 1 ? "1 goal" : `${total} goals` };
    }
    const progress = steps?.length
      ? `${steps.filter(step => step.status === "Done").length} of ${steps.length} steps done`
      : steps ? "No steps" : "This Sprite’s checklist for this thread";
    const summary = goalTitle ? `${goalTitle} · ${progress}` : progress;
    return { ...base, category: "checklist", title: action === "update" ? "Update task checklist" : action === "read" ? "Read task checklist" : "Task checklist", summary, steps };
  }
  if (name === "orbit_delegate") return { ...base, category: "team", title: "Ask a teammate", summary: compact(args.task, 240) || "Delegating a focused task" };
  if (name === "orbit_list") {
    const teammates = parse(activity.output);
    return { ...base, category: "team", title: "Find teammates", summary: Array.isArray(teammates) ? `${teammates.length} ${teammates.length === 1 ? "Sprite" : "Sprites"} available` : "Check the Solar team" };
  }
  if (name === "thread_list") {
    const count = Array.isArray(result.threads) ? result.threads.length : undefined;
    return { ...base, category: "team", title: "Find threads", summary: count === undefined ? "Look up this Sprite’s conversations" : `${count} ${count === 1 ? "thread" : "threads"} on this page` };
  }
  if (name === "thread_read") {
    return { ...base, category: "team", title: "Read a thread", summary: compact(result.title) || "Review earlier messages" };
  }
  if (name === "thread_rename") {
    return { ...base, category: "team", title: "Rename thread", summary: compact(result.title) || compact(args.title) || "Change the thread name" };
  }
  if (name === "team_objective") {
    return { ...base, category: "team", title: typeof args.objective === "string" ? "Update team objective" : "Read team objective",
      summary: compact(result.objective, 240) || "Review the team’s current objective" };
  }
  if (name === "routine_list") {
    const parsed = parse(activity.output);
    const routines = Array.isArray(parsed) ? parsed : Array.isArray(result.routines) ? result.routines : undefined;
    const count = routines?.length;
    const enabled = routines?.filter((routine) => record(routine).enabled === true).length;
    return { ...base, category: "routine", title: "View routines", summary: count !== undefined && activity.status === "completed" ? `${count} ${count === 1 ? "routine" : "routines"} · ${enabled} enabled` : "View this Sprite’s saved routines" };
  }
  const routineTitles: Record<string, [string, string]> = {
    routine_create: ["Create routine", "Set up a recurring task"],
    routine_update: ["Update routine", "Change this routine"],
    routine_delete: ["Delete routine", "Remove this saved routine"],
    routine_run: ["Run routine", "Start this routine now"],
  };
  if (routineTitles[name]) {
    const [title, fallback] = routineTitles[name];
    const queued = name === "routine_run" && activity.status === "completed" && result.status === "queued";
    return { ...base, category: "routine", title, summary: routineSummary(args, result, queued ? "Queued in a separate routine conversation" : fallback), outcome: queued ? "Queued" : base.outcome };
  }
  if (name === "project_list") return { ...base, category: "files", title: "Find project folders", summary: "Check available projects and workspaces" };
  if (name === "project_add") return { ...base, category: "files", title: "Open a project", summary: "Register the project or use an existing workspace" };
  if (name === "vault_list") return { ...base, title: "Find secret references", summary: "Check which vault references this Sprite can use" };
  if (name.startsWith("computer_") || name === "screen_capture" || name === "native_permissions") {
    const titles: Record<string, string> = { computer_click: "Click a screen control", computer_type: "Enter text", computer_key: "Press a key", computer_inspect: "Inspect the screen", screen_capture: "Capture the shared screen", native_permissions: "Check desktop access" };
    return { ...base, category: "computer", title: titles[name] || "Desktop activity", summary: name === "computer_key" ? compact(args.key) || "Keyboard input" : "Shared desktop" };
  }
  return base;
}

// An approval must display the entire proposed invocation. A transcript's
// compact labels or console escape stripping can hide what would actually run.
const commandFields = new Set(["command", "reason", "workingDirectory", "shell", "timeoutSeconds", "secrets"]);
function reviewableText(value: unknown): value is string {
  return typeof value === "string" && Boolean(value.trim()) &&
    !/[\x00-\x08\x0b-\x1f\x7f-\x9f\u061c\u200b-\u200f\u202a-\u202e\u2060-\u206f\ufeff]/u.test(value);
}

export function presentApproval(name: string, args: unknown, servers: McpServer[] = []): ToolPresentation {
  const view = presentTool({ id: "approval", conversationId: "", role: "tool", content: "", createdAt: "", toolActivity: { callId: "approval", name, arguments: args, output: "", status: "running", truncated: false, diffs: [] } }, servers);
  if (name !== "risky_command") return view;
  const proposal = record(args);
  const { command, reason, workingDirectory, shell, timeoutSeconds, secrets } = proposal;
  if (Object.keys(proposal).some(key => !commandFields.has(key)) ||
      !reviewableText(command) || !reviewableText(reason) ||
      (workingDirectory !== undefined && !reviewableText(workingDirectory)) ||
      (shell !== undefined && !reviewableText(shell)) ||
      (timeoutSeconds !== undefined && (typeof timeoutSeconds !== "number" || !Number.isInteger(timeoutSeconds) || timeoutSeconds < 1 || timeoutSeconds > 3600)) ||
      (secrets != null && (!Array.isArray(secrets) || secrets.length > 8 ||
        !secrets.every(item => typeof item === "string" && /^[A-Z][A-Z0-9_]{0,47}$/.test(item))))) {
    return { ...view, command: undefined, directory: undefined };
  }
  return { ...view, command, directory: !workingDirectory || workingDirectory === "." ? "Sprite working folder" : workingDirectory,
    commandReview: { reason, shell, timeoutSeconds } };
}

export function diffLineKind(line: string): "add" | "remove" | "hunk" | "header" | "context" {
  if (line.startsWith("+++") || line.startsWith("---") || line.startsWith("diff ") || line.startsWith("index ")) return "header";
  if (line.startsWith("@@")) return "hunk";
  if (line.startsWith("+")) return "add";
  if (line.startsWith("-")) return "remove";
  return "context";
}
export function diffCounts(patch: string): { added: number; removed: number } {
  return patch.split("\n").reduce((count, line) => {
    const kind = diffLineKind(line);
    if (kind === "add") count.added++;
    if (kind === "remove") count.removed++;
    return count;
  }, { added: 0, removed: 0 });
}
