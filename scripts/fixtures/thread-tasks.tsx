import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import { emptyBootstrap, type Conversation, type ThreadGoal, type ThreadTask } from "../../src/types";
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
  const goalUpdates: string[] = [];
  let boardReads = 0;
  let created = 0;
  Object.assign(window, { isTauri: true, __TAURI_INTERNALS__: {
    async invoke(command: string, args: Record<string, unknown>) {
      if (command === "report_frontend_event") return;
      expect(args.conversationId === "parent", "Wrong thread");
      if (command === "get_current_goal") return structuredClone(tasks.find(item => item.goal?.current)?.goal ?? null);
      if (command === "get_thread_tasks") { boardReads++; return structuredClone(tasks); }
      if (command === "open_goal_thread") {
        expect(args.goalId === "other", "New thread used the wrong goal");
        created++;
        return { ...child, id: "fresh" };
      }
      if (command === "set_current_goal") {
        goalUpdates.push("select " + args.goalId);
        tasks.forEach(item => { if (item.goal) item.goal.current = item.goal.id === args.goalId; });
      }
      if (command === "set_task_autonomy_paused") {
        if (args.goalId) {
          goalUpdates.push((args.paused ? "pause " : "resume ") + args.goalId);
          tasks.forEach(item => {
            if (item.goal && item.goal.id === args.goalId) item.goal.status = args.paused ? "paused" : "active";
          });
          return;
        }
        if (fail) { fail = false; throw new Error("Could not pause"); }
        task.jobPaused = args.paused as boolean;
        updates.push(task.jobPaused);
      }
    },
  } });
  const { ThreadTasks, ThreadTasksPopover } = await import("../../src/components/ThreadTasks");
  const root = createRoot(document.getElementById("root")!);
  const slot = document.createElement("div");
  slot.className = "thread-goal-slot";
  slot.style.width = "284px";
  document.body.append(slot);
  const child = { id: "child", title: "Report", spriteIds: ["halo"], leadSpriteId: "halo", createdAt: "" };
  function showLocal(enabled = true, scope: Partial<Conversation> = {}) {
    const parent = { ...child, id: "parent", ...scope };
    const data = { ...emptyBootstrap, conversations: [parent, child], settings: { ...emptyBootstrap.settings, autonomousTasks: enabled } };
    flushSync(() => root.render(<header className="chat-header" style={{ width: 284 }}>
      <ThreadTasks conversationId="parent" data={data} bannerSlot={slot} onOpenThread={thread => { opened = thread.id; }} />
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

  click("Close tasks");
  expect(!slot.hasChildNodes(), "A goal banner was shown without a current goal");
  const at = "2026-10-01T10:10:00Z";
  const today = new Date().toLocaleDateString("sv-SE");
  const goal: ThreadGoal = { id: "launch", conversationId: "parent", title: "Publish findings", objective: "Release the results",
    priority: "normal", status: "active", successCriteria: "Reviewed and published", summary: "Review complete", createdAt: at,
    updatedAt: at, current: true, completed: 2, total: 3 };
  const other: ThreadGoal = { ...goal, id: "other", title: "Prepare event", conversationId: "child", current: false,
    priority: "high", completed: 0, total: 1 };
  const done: ThreadGoal = { ...goal, id: "done", title: "Review accounts", status: "completed", current: false,
    summary: "Audit verified", priority: "high", updatedAt: "2026-10-02T11:10:00Z", completed: 1, total: 1 };
  tasks = [
    { ...legacy, goal: other, id: "book", status: "pending", title: "Reserve a room" },
    { ...task, goal },
    { ...legacy, goal, id: "write", title: "Write up results", completedDay: today },
    { ...legacy, goal, id: "research", title: "Read sources", completedDay: "2015-12-31" },
    { ...legacy, goal: done, id: "audit", title: "Close books", completedDay: "2015-12-31", threadId: child.id },
    legacy,
  ];
  const priorReads = boardReads;
  showLocal();
  const banner = () => slot.querySelector("button");
  await until(() => banner()?.textContent?.includes("Publish findings"), "No current goal before opening Tasks");
  expect(boardReads === priorReads, "Closed task board requested every task just to display the goal banner");
  expect(banner()?.textContent?.includes("2/3") && !document.querySelector('[role="dialog"]'), "Banner mixed progress across goals");
  const groupButton = (name: string) => [...document.querySelectorAll<HTMLButtonElement>(".thread-goal-toggle")].find(el => el.textContent?.includes(name));
  flushSync(() => banner()!.click());
  await until(() => document.querySelector(".thread-goal-toggle"), "Banner did not open the task board");
  expect(document.querySelector(".thread-goal-toggle") === groupButton(goal.title) && groupButton(goal.title)?.ariaExpanded === "true",
    "Current goal did not open first");
  expect(groupButton(other.title)?.ariaExpanded === "false" && groupButton(done.title)?.ariaExpanded === "false" && groupButton("Earlier tasks"),
    "All goals did not include ongoing work, completed goals and earlier tasks");
  expect(document.querySelectorAll(".thread-goal-toggle")[1] === groupButton(other.title),
    "A recently completed goal displaced unfinished work");
  for (const field of [goal.objective, goal.summary, goal.successCriteria, "2 of 3 complete", "0 of 1 complete"]) {
    expect(document.body.textContent?.includes(field), "Missing goal information " + field);
  }
  click("Pause goal");
  await until(() => banner()?.textContent?.includes("Paused"), "Pausing the goal did not update the banner");
  click("Resume goal");
  await until(() => button("Pause goal"), "Did not resume goal");
  click("Today");
  expect(document.body.textContent?.includes("Write up results") && button("Publish report") && !document.body.textContent?.includes("Read sources"),
    "Today did not isolate unfinished work and today's completions");
  click("Archive");
  expect(!groupButton(goal.title) && !!groupButton(done.title), "Archive mixed open and completed work");
  flushSync(() => groupButton(done.title)!.click());
  expect(document.body.textContent?.includes("Audit verified") && !button("Pause goal") && !button("Make current") && !button("Open in new thread"),
    "Completed goals were editable or lost their summary");
  click("All goals");
  flushSync(() => groupButton(other.title)!.click());
  expect(button("Open original thread"), "Missing original conversation");
  click("Make current");
  await until(() => banner()?.textContent?.includes(other.title), "Selecting another goal did not refresh banner");
  expect(goalUpdates.join() === "pause launch,resume launch,select other", "Scope lost during goal updates");
  expect(groupButton(other.title)?.ariaExpanded === "true" && groupButton(goal.title)?.ariaExpanded === "false",
    "Selection did not refocus the new goal");
  for (const scope of [{ spriteIds: ["halo", "mira"] }, { routineRun: true }, { parentConversationId: "origin" }]) {
    showLocal(true, scope);
    expect(!button("Open in new thread"), "A Team, routine or child could create a direct goal thread");
  }
  showLocal(true, { projectId: "report-project" });
  click("Open in new thread");
  await until(() => opened === "fresh", "The new goal thread was not opened");
  expect(created === 1 && goalUpdates.length === 3, "New thread changed the source goal");
  other.status = "completed";
  showLocal();
  await until(() => banner()?.textContent?.includes("Completed goal"), "Missing final goal state");
  click("Close tasks");
  flushSync(() => banner()!.click());
  await until(() => groupButton(other.title), "Banner did not open the archive");
  expect(button("Archive")?.getAttribute("aria-pressed") === "true" && groupButton(other.title)?.ariaExpanded === "true",
    "Completed banner did not open its archived goal");
  click("Close tasks");
  tasks = tasks.filter(item => item.goal?.id === done.id);
  showLocal();
  click("Tasks");
  await until(() => groupButton(done.title), "Tasks appeared empty after all goals were finished");
  expect(button("All goals")?.getAttribute("aria-pressed") === "true", "Tasks did not reopen on All goals");
  flushSync(() => groupButton(done.title)!.click());
  expect(document.querySelector('time[datetime="2015-12-31"]')?.textContent === "2015-12-31" && !button("Pause goal"),
    "Completed task lost its completion date or became editable");
  click("Close books");
  expect(opened === child.id && !document.querySelector('[role="dialog"]'), "Past task lost its work thread");

  flushSync(() => root.render(<ThreadTasksPopover remote items={[legacy, { ...task, jobPaused: true }]}
    ownerName={() => "Halo"} threadLink={() => undefined} />));
  click("Tasks");
  expect(!button("Resume autonomy") && !button("Pause autonomy"), "Remote thread offered local controls");
  expect(document.body.textContent?.includes("Old task") && !button("Show details for Old task"), "Legacy tasks require a prompt");
  click("Show details for Publish report");
  expect(document.querySelector(".thread-task-details")?.textContent?.includes("Draft ready"), "Missing read-only remote details");
  flushSync(() => root.render(<ThreadTasksPopover remote bannerSlot={slot} truncated
    items={[{ ...task, goal: { ...goal, current: true, inherited: true } }]} ownerName={() => "Halo"} threadLink={() => undefined} />));
  expect(banner()?.textContent?.includes("Parent goal") && banner()?.textContent?.includes("2/3"),
    "Delegated task did not show the parent goal’s full progress");
  expect(document.body.textContent?.includes("Open the host") && !button("Pause goal") && !button("Make current") && !button("Open in new thread"),
    "Remote truncation was not explained or a host-only action was enabled");
  root.unmount();
}

void run().then(
  () => { document.body.dataset.testResult = "passed"; },
  error => { document.body.dataset.testResult = error.stack ?? String(error); },
);
