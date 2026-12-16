import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import { emptyBootstrap, type ThreadTask } from "../../src/types";
import "../../src/styles.css";
import "../../src/components/threadBrowser.css";

function expect(condition: unknown, message: string) { if (!condition) throw new Error(message); }
async function until(check: () => unknown, message: string) {
  for (let i = 0; i < 120; i++) {
    if (check()) return;
    await new Promise(resolve => setTimeout(resolve, 10));
  }
  throw new Error(message);
}
const button = (label: string) => [...document.querySelectorAll("button")]
  .find(node => (node.getAttribute("aria-label") ?? node.textContent?.trim()) === label);
function click(label: string) {
  const node = button(label);
  if (!node) throw new Error(`Missing button ${label}`);
  flushSync(() => node.click());
}

async function run() {
  const task: ThreadTask = {
    id: "publish", title: "Publish report", status: "in_progress", spriteId: "halo", priority: "high",
    jobId: "job", threadId: "child", prompt: "Review the export\nCheck " + "x".repeat(300),
    progress: "Draft ready", successCriteria: "Cite sources", verification: "Checked links",
    dependsOn: ["research", "missing-id"],
  };
  const legacy: ThreadTask = { id: "old", title: "Old task", spriteId: "halo", priority: "normal", status: "completed" };
  let tasks = [task, ...Array.from({ length: 9 }, (_, i) => ({ ...legacy, id: String(i) })),
    { ...legacy, id: "research", title: "Research" }];
  let fail = true;
  let opened = "";
  const updates: boolean[] = [];
  Object.assign(window, { isTauri: true, __TAURI_INTERNALS__: {
    async invoke(command: string, args: Record<string, unknown>) {
      if (command === "report_frontend_event") return;
      expect(args.conversationId === "parent", "Wrong thread");
      if (command === "get_thread_tasks") return structuredClone(tasks);
      if (command === "set_task_autonomy_paused") {
        if (fail) { fail = false; throw new Error("Could not pause"); }
        task.jobPaused = args.paused as boolean;
        updates.push(task.jobPaused);
      }
    },
  } });
  const { ThreadTasks, ThreadTasksPopover } = await import("../../src/components/ThreadTasks");
  const root = createRoot(document.getElementById("root")!);
  const child = { id: "child", title: "Report", spriteIds: ["halo"], leadSpriteId: "halo", createdAt: "" };
  function showLocal(enabled = true) {
    const data = { ...emptyBootstrap, conversations: [child], settings: { ...emptyBootstrap.settings, autonomousTasks: enabled } };
    flushSync(() => root.render(<header className="chat-header" style={{ width: 284 }}>
      <ThreadTasks conversationId="parent" data={data} onOpenThread={thread => { opened = thread.id; }} />
    </header>));
  }
  showLocal();
  click("Tasks");
  await until(() => button("Pause autonomy"), "Missing pause control");
  expect(document.body.textContent?.includes("10 of 11 complete"), "Completion count ignored another page");
  expect(!document.querySelector(".thread-task-details"), "Task instructions should be collapsed");
  click("Show details for Publish report");
  const details = document.querySelector(".thread-task-details")!;
  for (const field of [task.prompt!, task.progress!, task.successCriteria!, task.verification!, "Research · Completed", "Task unavailable"]) {
    expect(details.textContent?.includes(field), `Missing details for ${field}`);
  }
  expect(!opened && !details.textContent?.includes("missing-id"), "Opening task details navigated or exposed a missing ID");
  const panel = document.querySelector(".thread-tasks-popover")!;
  expect(panel.scrollWidth <= panel.clientWidth && details.scrollWidth <= details.clientWidth, "Long instructions overflowed the popup");
  click("Pause autonomy");
  await until(() => document.querySelector('[role="alert"]') && button("Pause autonomy"), "Pause failure was not recoverable");
  click("Pause autonomy");
  await until(() => button("Resume autonomy") && !document.querySelector('[role="alert"]'), "Pause did not update the control");
  expect(document.body.textContent?.includes("Autonomy paused"), "Pause did not update status");
  expect(button("Hide details for Publish report"), "Refresh collapsed open details");
  click("Resume autonomy");
  await until(() => button("Pause autonomy"), "Resume did not update the control");
  expect(updates.join() === "true,false", "Unexpected pause events");
  click("Publish report");
  expect(opened === child.id && !document.querySelector('[role="dialog"]'), "Linked title did not open the task thread");

  showLocal(false);
  click("Tasks");
  await until(() => button("Publish report"), "Missing task when autonomy disabled");
  expect(!button("Pause autonomy"), "Disabled automation still offered Pause");
  tasks = [];
  showLocal();
  await until(() => document.body.textContent?.includes("No tasks"), "Missing empty state");
  expect(!button("Pause autonomy"), "Empty thread had a pause control");

  flushSync(() => root.render(<ThreadTasksPopover remote items={[legacy, { ...task, jobPaused: true }]}
    ownerName={() => "Halo"} taskLink={() => undefined} />));
  click("Tasks");
  expect(!button("Resume autonomy") && !button("Pause autonomy"), "Remote thread offered local controls");
  expect(document.body.textContent?.includes("Old task") && !button("Show details for Old task"), "Legacy tasks require a prompt");
  click("Show details for Publish report");
  expect(document.querySelector(".thread-task-details")?.textContent?.includes("Draft ready"), "Missing read-only remote details");
  root.unmount();
}

void run().then(
  () => { document.body.dataset.testResult = "passed"; },
  error => { document.body.dataset.testResult = error.stack ?? String(error); },
);
