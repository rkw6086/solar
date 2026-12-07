import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import type { Bootstrap } from "../../src/types";
import type { ProjectDiffOverview } from "../../src/useProjectDiffOverview";

function expect(value: unknown, message: string) { if (!value) throw new Error(message); }
const tick = () => new Promise<void>(resolve => setTimeout(resolve, 10));
async function until(check: () => unknown, message: string) {
  for (let i = 0; i < 100; i++) { if (check()) return; await tick(); }
  throw new Error(message);
}
const click = (node: HTMLElement | null | undefined) => { if (!node) throw new Error("Expected control"); flushSync(() => node.click()); };
const finds = (selector: string) => [...document.querySelectorAll<HTMLElement>(selector)];
const text = () => document.body.textContent ?? "";
const hasFile = (path: string) => finds(".tool-file-diff > summary").some(item => item.textContent?.includes(path));

async function check() {
  type Request = { args: Record<string, unknown>; resolve: (value: unknown) => void; reject: (reason: unknown) => void };
  const requests: Request[] = [];
  Object.assign(window, { isTauri: true, __TAURI_INTERNALS__: {
    invoke(command: string, args: Record<string, unknown>) {
      if (command === "report_frontend_event") return Promise.resolve();
      if (command !== "get_project_diff") throw new Error("Unexpected fixture command");
      return new Promise((resolve, reject) => { requests.push({ args, resolve, reject }); });
    },
  } });
  const { ProjectDiffs } = await import("../../src/components/ProjectDiffs");
  const root = createRoot(document.querySelector("#root")!);
  const data = {
    orbits: [{ id: "h", name: "Halo" }, { id: "m", name: "Mira" }],
    projects: [{ id: "lib", name: "Library", gitUrl: "https://example.test/library.git" }, { id: "app", name: "App" }]
  } as unknown as Bootstrap;
  const row = (projectId: string, spriteId: string | null, additions: number, deletions: number, fileCount: number) =>
    ({ projectId, spriteId, additions, deletions, fileCount, revision: "1", truncated: false });
  let overview: ProjectDiffOverview = { partial: false, rows: [row("lib", "h", 6, 2, 1), row("app", "h", 4, 1, 1),
    row("lib", "m", 0, 0, 1), row("app", null, 3, 0, 1)] };
  let refreshed = 0, cleared = 0;
  function draw(spriteId?: string) {
    flushSync(() => root.render(<ProjectDiffs data={data} overview={overview} spriteId={spriteId}
      error="" loading={false} refresh={() => refreshed++} onClearSprite={() => cleared++} />));
  }
  function respond(request: Request, path: string) {
    request.resolve({ isGit: true, checkouts: [{ spriteId: request.args.spriteId ?? null,
      files: [{ path, patch: "@@ -1 +1 @@\n-before\n+after", truncated: false }], truncated: false }] });
  }
  draw();
  expect(requests.length === 0 && finds(".project-diff-group").length === 3, "Opening all Diffs loaded patches or hid an unattributed/binary change");
  expect(finds(".project-diff-group h3").map(el => el.textContent).join(",") === "Halo,Mira,Unattributed changes", "Sprite order or unattributed label is wrong");
  expect(document.querySelector('.project-diff-group header .review-line-counts')?.getAttribute("aria-label") === "10 lines added, 3 lines removed", "Group counts were not combined per Sprite");
  click(finds(".project-diff-opener").at(-1));
  expect(requests[0]?.args.unattributed === true && requests[0].args.projectId === "app" && !("spriteId" in requests[0].args), "Unattributed review requested all project patches");
  draw("h");
  expect(finds(".project-diff-group h3").length === 1 && !text().includes("Unattributed changes"), "Sprite filter leaked unrelated rows");
  expect(requests[1]?.args.spriteId === "h" && requests[1].args.projectId === "app", "Focused review failed to open the first project with the exact Sprite scope");
  respond(requests[0], "other-person.txt"); respond(requests[1], "first.txt");
  await until(() => hasFile("first.txt"), "Expanded project did not display files");
  expect(!hasFile("other-person.txt") && !document.querySelector("pre"), "Late response crossed scopes or mounted a collapsed patch");
  click(document.querySelector(".tool-file-diff summary"));
  await until(() => document.querySelector("pre")?.textContent?.includes("+after"), "Clicking a file did not show the patch");
  overview = { ...overview, rows: overview.rows.map(item => item.spriteId === "h" && item.projectId === "app" ? { ...item, revision: "2" } : item) };
  draw("h");
  expect(requests.length === 3 && requests[2].args.spriteId === "h", "A new revision with identical counts did not refresh the expanded project");
  respond(requests[2], "revised.txt"); await until(() => hasFile("revised.txt"), "Revised detail did not replace stale files");
  click(finds(".project-diff-opener").find(el => el.textContent?.includes("Library")));
  expect(requests[3]?.args.spriteId === "h" && requests[3]?.args.projectId === "lib", "Second project used the wrong scope");
  requests[3].reject(new Error("Working tree unavailable")); await until(() => text().includes("Working tree unavailable"), "Detail error was not recoverable");
  click(finds("button").find(el => el.textContent === "Try again"));
  respond(requests[4], "retried.txt"); await until(() => hasFile("retried.txt"), "Retry did not recover the working tree");
  click(finds("button").find(el => el.textContent === "Refresh diffs"));
  expect(refreshed === 1 && requests.length === 6, "Manual refresh did not refresh totals and open detail");
  for (const revision of ["2", "3", "4"]) {
    overview = { ...overview, rows: overview.rows.map(item => item.spriteId === "h" && item.projectId === "lib" ? { ...item, revision } : item) };
    draw("h");
  }
  expect(requests.length === 6, "Rapid updates started overlapping Git reads for the same pair");
  respond(requests[5], "previous.txt"); await until(() => requests.length === 7, "Pending revisions were lost while reading Git");
  respond(requests[6], "latest.txt"); await until(() => hasFile("latest.txt"), "Coalesced revision did not update the project");
  click(finds("button").find(el => el.textContent === "Show all Sprites"));
  expect(cleared === 1, "Cannot return to all Sprites");
  overview = { rows: [], partial: true }; draw("h");
  expect(text().includes("could not be counted") && !text().includes("currently attributed"), "Partial results were presented as definitely clean");
  root.unmount();
}
void check().then(() => { document.body.dataset.testResult = "passed"; }, reason => { document.body.dataset.testResult = String(reason); });
