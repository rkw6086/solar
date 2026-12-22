import test from "node:test";
import assert from "node:assert/strict";
import { cleanOutput, diffCounts, diffLineKind, presentApproval, presentTool } from "./toolPresentation.ts";

function message(name, args, output, status = "completed", extra = {}) {
  return { id: "m", conversationId: "c", createdAt: "", role: "tool", content: "", toolActivity: { callId: "call", name, arguments: args, output, status, truncated: false, diffs: [], ...extra } };
}

test("timeout recovery distinguishes stopped commands from unconfirmed remote actions", () => {
  for (const [name, error, expected] of [
    ["shell_run", "Shell timed out after 12s. The command was stopped.", /command.*stopped/],
    ["mcp__service__action", "MCP tool call timed out after 600s. Its outcome is unconfirmed.", /whether the action completed/],
    ["mcp__service__action", "MCP connection or discovery timed out after 60s.", /finish connecting/],
    ["mcp__service__action", "Loading the account shell environment timed out", /finish connecting/],
    ["computer_click", "Native helper timed out after 120s.", /current state/],
    ["browser_open", "Browser operation timed out", /Check the page/],
  ]) {
    const view = presentTool(message(name, {}, error, "failed"));
    assert.match(view.failure, expected);
    assert.doesNotMatch(view.failure, /Sprite can retry/);
  }
});

test("browser handoff cards present the reason without other page or input details", () => {
  const args = { reason: "Complete sign-in", text: "private input", url: "https://private.site/secret" };
  const view = presentTool(message("browser_handoff", args, '{"title":"private title"}'));
  assert.equal(view.category, "web");
  assert.equal(view.summary, args.reason);
  assert.equal(presentApproval("browser_handoff", args).summary, args.reason);
  assert.doesNotMatch(JSON.stringify(view), /private|secret/);
});

test("browser startup failures give safe next steps without echoing profile paths", () => {
  for (const [messageText, hint] of [
    ["Set SOLAR_BROWSER_EXECUTABLE to the absolute path...", /Chrome or Chromium/],
    ["The Solar browser exited during startup. Check Chrome’s sandbox inside Bubblewrap.", /web_fetch/],
    ["The Solar browser exited during startup", /local browser automation/],
    ["The Solar browser did not open its local automation endpoint", /local browser automation/],
    ["Close any other browser using this Sprite’s profile", /Close the other browser/],
  ]) {
    const card = presentTool(message("browser_open", {}, messageText + " /private/profile", "failed"));
    assert.match(card.failure, hint);
    assert.doesNotMatch(JSON.stringify(card), /private/);
  }
});

test("a checklist card reports completed steps and keeps the saved order", () => {
  const steps = [{ title: "Gather records", status: "completed" }, { title: "Verify totals", status: "in_progress" }];
  const view = presentTool(message("task_checklist", {}, JSON.stringify({ steps })));
  assert.equal(view.summary, "1 of 2 steps done");
  assert.deepEqual(view.steps.map(step => step.status), ["Done", "In progress"]);
  assert.equal(view.steps[1].title, "Verify totals");
  assert.equal(presentTool(message("task_checklist", {}, '{"steps":[]}')).summary, "No steps");
});

test("goal cards show saved titles and counts without exposing objectives or the directory", () => {
  const card = result => presentTool(message("task_checklist", { action: "read" }, JSON.stringify(result)));
  const goal = { title: "Reconcile totals", objective: "Sensitive context" };
  const current = card({ goal, steps: [{ title: "Compare totals", status: "completed" }] });
  assert.equal(current.summary, "Reconcile totals · 1 of 1 steps done");
  const directory = card({ goals: [goal], total: 1 });
  assert.equal(directory.title, "Find goals");
  assert.equal(directory.summary, "1 goal");
  assert.doesNotMatch(JSON.stringify([current, directory]), /Sensitive context/);
});

test("checklist card labels only claim a known operation and show saved steps only", () => {
  for (const [args, label] of [
    [{ action: "read" }, "Read task checklist"], [{ action: "update" }, "Update task checklist"],
    [{}, "Task checklist"], [{ action: "unknown" }, "Task checklist"],
  ]) {
    for (const status of ["running", "failed", "completed"]) {
      assert.equal(presentTool(message("task_checklist", args, '{"steps":[]}', status)).title, label);
    }
  }
  const rejected = presentTool(message("task_checklist", { steps: [{ title: "Private new task", status: "completed" }] }, "Update at most 32 tasks per call.", "failed"));
  assert.equal(rejected.title, "Update task checklist");
  assert.equal(rejected.steps, undefined);
  assert.doesNotMatch(JSON.stringify(rejected), /Private new task|steps done|No steps/);
  assert.match(rejected.failure, /smaller batches/);
});

test("task errors suggest a specific recovery without printing input or opaque errors", () => {
  for (const [name, error, advice] of [
    ["task_checklist", "Task not found in this checklist. Read the current list to get its id.", /current checklist.*ID/],
    ["task_delegate", "Task not found in this checklist. Read the list to find its id.", /current checklist.*ID/],
    ["task_checklist", "Task not found in this Sprite’s checklist for this thread. Call task_checklist with {} and use a returned id.", /give it a title and leave the ID blank/],
    ["task_checklist", "Checklist step 2 failed. Task not found in this Sprite’s checklist for this thread. Call task_checklist with {} and use a returned id. To create a task, send a title and omit id.", /task in step 2.*current checklist.*ID blank/],
    ["task_checklist", "Step 2 needs a title to create a task, or an id from this Sprite’s checklist to update one.", /step 2.*title.*ID/],
    ["task_checklist", "Step 5 needs a status of pending, in_progress, completed, or blocked.", /Pending.*Blocked for step 5/],
    ["task_checklist", "Step 3 needs a priority of high or normal.", /Normal or High priority for step 3/],
    ["task_checklist", "Title for step 4 must contain between 1 and 300 bytes", /step 4 a short, nonempty title/],
    ["task_checklist", 'Invalid task checklist: invalid type: string "private input"', /title.*ID/],
    ["task_delegate", 'Invalid checklist delegation: unknown field "private input"', /task ID/],
    ["task_checklist", "Choose a supported task status and priority.", /Pending.*Normal/],
    ["task_delegate", "This task is already assigned to another Sprite.", /Another Sprite owns this task/],
    ["task_delegate", "This delegation would create a cycle or exceed the depth limit.", /work.*current thread/],
    ["task_delegate", "This task is already complete.", /unfinished task/],
    ["task_checklist", "SQL: not found in /private input", /reopen Tasks/i],
  ]) {
    const card = presentTool(message(name, {}, error, "failed"));
    assert.equal(card.status, "failed");
    assert.match(card.failure, advice);
    assert.doesNotMatch(JSON.stringify(card), /private input|requested file/i);
  }
});

test("delegation cards reflect the linked task status even when the tool returned successfully", () => {
  for (const [child, status, outcome] of [
    ["failed", "failed", "Task failed"], ["blocked", "blocked", "Blocked"],
    ["cancelled", "cancelled", "Stopped"], ["interrupted", "interrupted", "Interrupted"],
    ["queued", "linked", "Was queued"], ["running", "linked", "Was running"],
    ["waiting", "linked", "Was waiting"], ["completed", "completed", "Complete"],
    ["unrecognized", "linked", "Status unavailable"],
  ]) {
    for (const existing of [false, true]) {
      const card = presentTool(message("task_delegate", {}, JSON.stringify({ existing, status: child,
        error: "private failure", result: "private result", next: "private instructions" })));
      assert.equal(card.status, status);
      assert.equal(card.outcome, outcome);
      if (["failed", "blocked", "cancelled", "interrupted"].includes(child)) assert.match(card.failure, /Open Tasks.*task title/);
      assert.equal(card.summary.includes("existing"), existing);
      assert.doesNotMatch(JSON.stringify(card), /private/);
    }
  }
  for (const payload of [
    { status: "blocked", result: "That Sprite is busy. private input" },
    { status: "failed", error: "That Sprite is busy. private input" },
  ]) {
    const card = presentTool(message("task_delegate", {}, JSON.stringify(payload)));
    assert.match(card.failure, /Sprite was busy/);
    assert.doesNotMatch(JSON.stringify(card), /private input/);
  }
  const denied = presentTool(message("task_delegate", {}, '{"status":"completed"}', "denied"));
  assert.equal(denied.outcome, "Not allowed");
  assert.equal(denied.status, "denied");
});

async function withToolPanels(run) {
  const [{ createElement }, { renderToStaticMarkup }, { createServer }] = await Promise.all([
    import("react"), import("react-dom/server"), import("vite"),
  ]);
  const server = await createServer({ configFile: false, esbuild: { jsx: "automatic" },
    server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true } });
  try {
    const panels = await server.ssrLoadModule("/src/components/ToolActivityPanel.tsx");
    await run(panels, (component, props) => renderToStaticMarkup(createElement(component, props)));
  } finally {
    await server.close();
  }
}

test("the rendered task card uses a warning or failure icon for unsuccessful linked work", async () => {
  await withToolPanels(({ ToolActivityPanel }, render) => {
    for (const [status, icon] of [["failed", "lucide-x"], ["blocked", "lucide-circle-alert"], ["interrupted", "lucide-circle-stop"]]) {
      const html = render(ToolActivityPanel, {
        message: message("task_delegate", {}, JSON.stringify({ existing: true, status, error: "private child output" })),
        expansion: new Map([["m", true]]),
      });
      assert.ok(html.includes(`tool-status-${status}`) && html.includes(icon));
      assert.match(html, /Open Tasks and select the task title/);
      assert.doesNotMatch(html, /lucide-check\b|private child output/);
    }
  });
});

test("shell shows command and incremental output without JSON wrappers", () => {
  const running = presentTool(message("shell_run", { command: "cargo test", workingDirectory: "/code/solar" }, "Compiling solar…\n", "running"));
  assert.equal(running.command, "cargo test");
  assert.equal(running.directory, "/code/solar");
  assert.equal(running.output, "Compiling solar…\n");
  assert.equal(running.outcome, "Running");
  const failed = presentTool(message("shell_run", { command: "cargo test" }, "test failed\n", "failed", { exitCode: 1 }));
  assert.equal(failed.outcome, "Exit code 1");
  const rawJson = '{"stdout":"a program may print JSON"}';
  assert.equal(presentTool(message("shell_run", {}, rawJson)).output, rawJson);
});

test("legacy shell results remain readable without exposing their JSON", () => {
  const view = presentTool({ id: "m", role: "tool", content: 'shell_run\n{"stdout":"hello\\n","stderr":"warning\\n","exitCode":0,"success":true,"truncated":true}' });
  assert.equal(view.title, "Shell command");
  assert.equal(view.output, "hello\n\nStandard error:\nwarning\n");
  assert.equal(view.outcome, "Exit code 0");
  assert.equal(view.truncated, true);
  assert(!view.output.includes('"stdout"'));
});

test("web cards summarize searches and sources and never display fetched data", () => {
  const result = JSON.stringify({ title: "Planet guide", url: "https://example.org/planets?token=private", text: "DO_NOT_DISPLAY_HTML" });
  const search = presentTool(message("browser_search", { query: "Europa ocean evidence" }, result));
  assert.equal(search.summary, "“Europa ocean evidence”");
  assert.equal(search.output, undefined);
  const fetch = presentTool(message("web_fetch", { url: "https://example.org/planets?token=private" }, result));
  assert.equal(fetch.summary, "Planet guide · example.org/planets");
  assert(!JSON.stringify(fetch).includes("DO_NOT_DISPLAY_HTML"));
  assert(!fetch.summary.includes("private"));
});

test("MCP cards show service and command while omitting opaque arguments and results", () => {
  const view = presentTool(message("mcp__work_tools__search_contacts", { secret: "sensitive" }, '{"payload":"private"}'), [{ id: "work-tools", name: "Work directory" }]);
  assert.equal(view.title, "Work directory");
  assert.equal(view.summary, "search_contacts");
  assert(!JSON.stringify(view).includes("private"));
  assert(!JSON.stringify(view).includes("sensitive"));
  const uuid = "55d10944-82c8-4abe-8c28-8c50783a27ea";
  for (const alias of [uuid, uuid.replaceAll("-", "_")]) {
    assert.equal(presentTool(message(`mcp__${alias}__lookup`, {}, ""), [{ id: uuid, name: "My service" }]).title, "My service");
  }
});

test("file and generic tools use concise labels, not raw payloads", () => {
  const file = presentTool(message("files_write", { path: "/code/src/main.rs", content: "do not display entire file" }, '{"bytes":10,"written":true}'));
  assert.equal(file.summary, "/code/src/main.rs");
  assert.equal(file.title, "Write a file");
  assert.equal(file.output, undefined);
  const unknown = presentTool(message("custom_analysis", { secret: "private" }, '{"huge":"data"}'));
  assert.equal(unknown.summary, "custom analysis");
  assert.equal(unknown.output, undefined);
  assert.equal(presentTool(message("web_fetch", {}, "Network connection refused", "failed")).failure, "The service couldn’t be reached. Check the connection and try again.");
  assert.equal(presentTool(message("mcp__svc__call", {}, '{"private":"secret"}', "failed")).failure, "This tool couldn’t finish. The Sprite can try another approach.");
});

test("approvals retain exact shell command and useful context without JSON", () => {
  const view = presentApproval("shell_run", { command: "printf 'hello' && cargo test", workingDirectory: "/code" });
  assert.equal(view.command, "printf 'hello' && cargo test");
  assert.equal(view.directory, "/code");
});

test("risky command reviews show the full proposal and let the user deny an incomplete one", async () => {
  const args = {
    reason: "This rewrites <config>.",
    command: "printf  hello\n" + "echo example\n".repeat(70) + "echo done",
    workingDirectory: "/code/" + "a  b/".repeat(55) + "last", shell: "/bin/sh",
    timeoutSeconds: 75, secrets: ["TOKEN_1"],
  };
  const review = presentApproval("risky_command", args);
  assert.equal(review.command, args.command);
  assert.equal(review.directory, args.workingDirectory);
  assert.equal(review.commandReview.reason, args.reason);
  for (const workingDirectory of [undefined, "."]) {
    assert.equal(presentApproval("risky_command", { ...args, workingDirectory }).directory, "Sprite working folder");
  }
  for (const invalid of [{ command: "" }, { reason: "" }, { shell: 42 }, { timeoutSeconds: -1 },
    { command: "echo hi\u202egit" }, { command: "\x1b]hidden\x07" }, { secrets: ["invisible reference"] }, { extra: true }]) {
    assert.equal(presentApproval("risky_command", { ...args, ...invalid }).commandReview, undefined);
  }
  await withToolPanels(({ ToolApprovalCard }, render) => {
    const card = (tool, data) => render(ToolApprovalCard, {
      approval: { tool, arguments: data }, name: "Nova", host: "Work Mac", onResolve() {},
    });
    const html = card("risky_command", args);
    for (const field of ["Risky command", "Nova", "once on", "Work Mac", "This rewrites &lt;config&gt;.",
      args.command, args.workingDirectory, args.shell, "75 s", "TOKEN_1", "Approve and run", "Deny"]) {
      assert.ok(html.includes(field), field);
    }
    assert.doesNotMatch(html, /<details|disabled|<config>/);
    const invalid = card("risky_command", { command: "pwd" });
    assert.match(invalid, /<button(?![^>]*disabled)[^>]*>Deny<\/button>/);
    assert.match(invalid, /<button[^>]*disabled[^>]*>.*Approve and run<\/button>/);
    const normal = card("shell_run", { command: "pwd" });
    assert.match(normal, /Allow once/);
    assert.doesNotMatch(normal, /Risky command|Approve and run/);
  });
});

test("risky command history uses ordinary shell output and vault protections", () => {
  const command = { command: "pwd", reason: "Review the working folder" };
  const card = presentTool(message("risky_command", command, "/project", "running"));
  assert.equal(card.category, "shell");
  assert.equal(card.title, "Risky command");
  assert.equal(card.output, "/project");
  const secret = presentTool(message("risky_command", { ...command, secrets: ["KEY"] }, "hidden output"));
  assert.match(secret.output, /withheld/);
  assert.ok(!JSON.stringify(secret).includes("hidden output"));
});

test("memory saves show the stored audience, including updates that preserve it", () => {
  const audiences = [
    [{ spriteIds: [], projectIds: [] }, "Solar system · All Sprites"],
    [{ spriteIds: ["private-sprite"], projectIds: [] }, "Private Sprite memory"],
    [{ spriteIds: ["private-a", "private-b"], projectIds: [] }, "Shared with 2 Sprites"],
    [{ spriteId: "private-sprite", spriteIds: ["private-sprite"] }, "Private Sprite memory"],
    [{ spriteId: "private-a", spriteIds: ["private-a", "private-b"] }, "Shared with 2 Sprites"],
    [{ projectId: "private-project" }, "Shared with one project"],
    [{ projectIds: ["private-a", "private-b"] }, "Shared with 2 projects"],
  ];
  for (const [audience, summary] of audiences) {
    const output = JSON.stringify({ id: "private-id", content: "private contents", ...audience });
    const card = presentTool(message("memory_save", { action: "update", shared: true }, output));
    assert.equal(card.title, "Update a memory");
    assert.equal(card.summary, summary);
    assert(!JSON.stringify(card).includes("private-"));
    assert(!JSON.stringify(card).includes("private contents"));
  }
  assert.equal(presentTool(message("memory_save", { action: "create" }, '{"id":"a","spriteIds":["b"]}')).title, "Create a memory");
  const legacy = presentTool(message("memory_save", {}, '{"saved":true}'));
  assert.equal(legacy.title, "Save a memory");
  assert.equal(legacy.summary, "Saved memories");
  const pending = presentApproval("memory_save", { id: "old", scope: "sprite", content: "hidden" });
  assert.equal(pending.title, "Update a memory");
  assert.equal(pending.summary, "Requested audience · Sprite memory");
});

test("memory searches summarize the query and match count without revealing results", () => {
  for (const count of [0, 1, 4]) {
    for (const result of [{ count }, Array(count).fill({ content: "secret note" })]) {
      const card = presentTool(message("memory_search", { query: "release process" }, JSON.stringify(result)));
      assert.equal(card.summary, "“release process”");
      assert.equal(card.outcome, count === 1 ? "1 match" : `${count} matches`);
      assert(!JSON.stringify(card).includes("secret note"));
    }
  }
  assert.equal(presentTool(message("memory_search", {}, '{"count":null}')).outcome, "Complete");
});

test("memory failures distinguish missing memories, Sprites, projects and filesystem errors", () => {
  for (const [error, expected] of [
    ["Memory not found or unavailable to this task", /leave the memory ID blank to create one/],
    ["Memory not found or unavailable to this task. Use memory_search and pass a returned id as memoryId to update it.", /search for an accessible memory/i],
    ["Sprite no longer exists", /choose an existing Sprite/],
    ["Orbit not found", /choose an existing Sprite/],
    ["Memory scope must be system, orbit, or project", /Solar system, Sprites, or projects/],
    ["Project no longer exists", /choose a project/i],
    ["No such file or directory: /private-path", /opening local memory/],
    ["Delegated tasks may only save private notes for the current Sprite", /^Delegated tasks may only save/],
  ]) {
    const card = presentTool(message("memory_save", { content: "secret" }, error, "failed"));
    assert.match(card.failure, expected);
    assert(!JSON.stringify(card).includes("/private-path"));
    assert(!JSON.stringify(card).includes("secret"));
  }
  const rejected = presentTool(message("memory_save", {}, 'Invalid memory: invalid type: string "secret note", expected a sequence', "failed"));
  assert(!JSON.stringify(rejected).includes("secret note"));
  const opaque = presentTool(message("memory_search", {}, '{"content":"secret note"}', "failed"));
  assert(!JSON.stringify(opaque).includes("secret note"));
});

test("routine creation shows the task, timing, and enabled state without raw data", () => {
  const view = presentTool(message("routine_create", { prompt: "Review open issues", trigger: "interval", intervalMinutes: 30, enabled: true, projectId: "private-project-id" }, '{"internal":"do not display"}', "running"));
  assert.equal(view.category, "routine");
  assert.equal(view.title, "Create routine");
  assert.equal(view.summary, "Review open issues · Every 30 minutes · Enabled");
  assert.equal(view.outcome, "Running");
  assert.equal(view.output, undefined);
  assert(!JSON.stringify(view).includes("private-project-id"));
  assert(!JSON.stringify(view).includes("do not display"));
});

test("routine updates preserve false and summarize event triggers", () => {
  const paused = presentTool(message("routine_update", { routineId: "private-id", enabled: false }, JSON.stringify({ prompt: "Check the build", trigger: "interval", intervalMinutes: 1, enabled: true })));
  assert.equal(paused.title, "Update routine");
  assert.equal(paused.summary, "Check the build · Every 1 minute · Paused");
  assert(!JSON.stringify(paused).includes("private-id"));
  for (const [trigger, timing] of [["folder", "When project files change"], ["completion", "After a task completes"]]) {
    const view = presentTool(message("routine_update", { trigger, intervalMinutes: 60 }, ""));
    assert.equal(view.summary, timing);
  }
  assert.equal(presentTool(message("routine_update", { intervalMinutes: 15 }, "")).summary, "Repeat interval: 15 minutes");
});

test("routine summaries read saved values and do not invent missing schedules", () => {
  const saved = { routine: { prompt: "Prepare my daily brief", trigger: "interval", intervalMinutes: 60, enabled: true }, secret: "hidden" };
  assert.equal(presentTool(message("routine_create", { prompt: "Prepare my daily brief" }, JSON.stringify(saved))).summary, "Prepare my daily brief · Every 60 minutes · Enabled");
  assert.equal(presentTool(message("routine_create", { prompt: "Prepare my daily brief" }, "", "running")).summary, "Prepare my daily brief");
  assert.equal(presentTool(message("routine_create", { trigger: "interval", intervalMinutes: 0 }, "", "failed")).summary, "On a repeating interval");
});

test("routine lists report counts without exposing stored prompts or identifiers", () => {
  const routines = [{ id: "private-id", prompt: "private task", enabled: true }, { enabled: false }];
  for (const payload of [routines, { routines }]) {
    const view = presentTool(message("routine_list", {}, JSON.stringify(payload)));
    assert.equal(view.category, "routine");
    assert.equal(view.title, "View routines");
    assert.equal(view.summary, "2 routines · 1 enabled");
    assert(!JSON.stringify(view).includes("private"));
  }
  assert.equal(presentTool(message("routine_list", {}, "[]")).summary, "0 routines · 0 enabled");
  assert.equal(presentTool(message("routine_list", {}, '[{"enabled":true}]')).summary, "1 routine · 1 enabled");
  assert.equal(presentTool(message("routine_list", {}, "", "running")).summary, "View this Sprite’s saved routines");
});

test("routine run and delete cards use friendly action labels", () => {
  for (const [name, title, summary] of [["routine_run", "Run routine", "Start this routine now"], ["routine_delete", "Delete routine", "Remove this saved routine"]]) {
    const view = presentTool(message(name, { routineId: "private-id" }, '{"taskId":"hidden-id"}'));
    assert.equal(view.category, "routine");
    assert.equal(view.title, title);
    assert.equal(view.summary, summary);
    assert.equal(view.output, undefined);
    assert(!JSON.stringify(view).includes("private-id"));
    assert(!JSON.stringify(view).includes("hidden-id"));
  }
});

test("starting a routine reports queued work rather than a finished routine", () => {
  const payload = JSON.stringify({ routineId: "private-id", conversationId: "hidden-id", status: "queued" });
  const queued = presentTool(message("routine_run", { routineId: "private-id" }, payload));
  assert.equal(queued.outcome, "Queued");
  assert.equal(queued.summary, "Queued in a separate routine conversation");
  assert.equal(queued.output, undefined);
  assert(!JSON.stringify(queued).includes("private-id"));
  assert(!JSON.stringify(queued).includes("hidden-id"));
  assert.equal(presentTool(message("routine_run", {}, payload, "running")).outcome, "Running");
  assert.equal(presentTool(message("routine_run", {}, payload, "failed")).outcome, "Couldn’t finish");
  assert.equal(presentTool(message("routine_run", {}, "{}")).outcome, "Complete");
});

test("preview warnings alone do not count as changed files in current or older chats", () => {
  const timeout = { path: "File changes", patch: "The diff preview timed out. Review the project for any changes.", truncated: true };
  const limit = { path: "Additional changes", patch: "Preview limits were reached. Some files or changes are omitted.", truncated: true };
  for (const extra of [{ diffs: [timeout] }, { diffs: [limit] }, { diffsPartial: true }]) {
    const card = presentTool(message("shell_run", { command: "pwd" }, "/project", "completed", extra));
    assert.deepEqual(card.diffs, []);
    assert.equal(card.diffsPartial, false);
    assert.equal(card.output, "/project");
  }
  const file = { path: limit.path, patch: "@@ -1 +1 @@\n-before\n+after", truncated: true };
  for (const extra of [{ diffs: [file, limit] }, { diffs: [file], diffsPartial: true }]) {
    const card = presentTool(message("mcp__editor__write", {}, "", "completed", extra));
    assert.deepEqual(card.diffs, [file]);
    assert.equal(card.diffsPartial, true);
  }
  const sameText = [{ ...timeout, path: "repo/notes" }, { ...limit, truncated: false }];
  const card = presentTool(message("files_write", {}, "", "completed", { diffs: sameText }));
  assert.deepEqual(card.diffs, sameText);
  assert.equal(card.diffsPartial, false);
});

test("diff headings are not counted as added and removed content", () => {
  assert.equal(diffLineKind("+++ b/a.rs"), "header");
  assert.equal(diffLineKind("@@ -1 +1 @@"), "hunk");
  assert.deepEqual(diffCounts("--- a/a.rs\n+++ b/a.rs\n@@ -1 +2 @@\n-old\n+new\n+extra\n context"), { added: 2, removed: 1 });
});

test("terminal escape codes cannot disrupt a text output pane", () => {
  assert.equal(cleanOutput("\u001b[31mred\u001b[0m\u0000\nnext"), "red\nnext");
  assert.equal(cleanOutput("\u001b]0;window title\u0007text"), "text");
  assert.equal(cleanOutput("step 1\rstep 2\r\n"), "step 1\nstep 2\n");
});

test("ST-terminated shell integration codes preserve the output between them", () => {
  const output = "\u001b]133;A\u001b\\hello from the command\n\u001b]133;B\u001b\\";
  assert.equal(cleanOutput(output), "hello from the command\n");
  assert.equal(presentTool(message("shell_run", { command: "printf hello" }, output)).output, "hello from the command\n");
  const linked = "\u001b]0;Terminal title\u001b\\Before \u001b]8;;https://example.test\u001b\\clickable text\u001b]8;;\u001b\\ after\n\u001b]133;D;0\u0007";
  assert.equal(cleanOutput(linked), "Before clickable text after\n");
});

test("workspace link requests explain consent and do not display file payloads", () => {
  const request = presentApproval("pull_from_user_home", { links: [{ source: "~/.kube", destination: "~/.kube", directory: true }], notice: "Approve this link" });
  assert.equal(request.title, "Link items into the workspace");
  assert.equal(request.summary, "1 item · requires your approval");
  const result = presentTool(message("pull_from_user_home", {}, JSON.stringify({ linked: [{ source: "~/.config", destination: "~/.config" }], private: "do not render" })));
  assert.equal(result.summary, "1 item · requires your approval");
  assert(!JSON.stringify(result).includes("do not render"));
  const legacy = presentTool(message("pull_from_user_home", {}, JSON.stringify({ copied: ["old-file"] })));
  assert.equal(legacy.summary, "1 file · previously imported copies");
});

test("home discovery shows the search and count without private paths or contents", () => {
  const view = presentTool(message("search_user_home", { query: "kube" }, JSON.stringify({ matches: [{ path: "/private/home/.kube" }], private: "hidden" })));
  assert.equal(view.title, "Find files to request");
  assert.equal(view.summary, "Names matching “kube” · home directory");
  assert.equal(view.outcome, "1 match");
  assert(!JSON.stringify(view).includes("/private/home"));
});

test("protected shell cards show references and status without showing output, diffs, or raw errors", () => {
  const args = { command: "run-client", secrets: [" token_1 ", "TOKEN_1"] };
  const approval = presentApproval("shell_run", args);
  assert.deepEqual(approval.secretRefs, ["TOKEN_1"]);
  const card = presentTool(message("shell_run", args, "synthetic-private-output", "failed",
    { exitCode: 2, truncated: true, diffsPartial: true, diffs: [{ path: "config", patch: "+synthetic-private-output", truncated: false }] }));
  assert.match(card.output, /withheld/);
  assert.equal(card.outcome, "Exit code 2");
  assert.deepEqual(card.diffs, []);
  assert.equal(card.diffsPartial, false);
  assert.ok(!JSON.stringify(card).includes("synthetic-private-output"));
  assert.match(presentTool(message("shell_run", args, "That vault reference is unavailable for this Sprite.", "failed")).failure, /Sprite grants/);
});

test("browser failures use a fixed reason and never repeat raw renderer details", () => {
  for (const [error, reason] of [
    ["Browser [navigation_dns] secret", /resolve/],
    ["Browser [navigation_certificate] secret", /certificate/],
    ["Browser [blocked_download] secret", /blocked a file download/],
    ["Protected browser operation failed or was blocked.", /unknown reason/],
  ]) {
    const { failure } = presentTool(message("browser_open", {}, error, "failed"));
    assert.match(failure, reason);
    assert.doesNotMatch(failure, /secret/);
  }
});

test("mixed content review distinguishes references from failed loads and only shows the host", () => {
  for (const failed of [true, false]) {
    const card = presentApproval("browser_mixed_content", {
      url: "https://secret:secret@example.test:8443/private?secret#secret", failed,
    });
    assert.equal(card.title, "Mixed content on example.test:8443");
    assert.match(card.summary, failed ? /failed to load/ : /references/);
    assert.match(card.summary, /protections stay on/);
    assert.doesNotMatch(JSON.stringify(card), /secret|private|blocked/);
  }
});
