import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { Chat, type ChatDiffStats } from "../../src/components/Chat";
import type { Bootstrap, Conversation } from "../../src/types";

function expect(condition: unknown, message: string) { if (!condition) throw new Error(message); }

function check() {
  const conversation = { id: "chat", title: "Halo", spriteIds: ["halo"], leadSpriteId: "halo" } as Conversation;
  const data = { conversations: [conversation], orbits: [], providers: [], tasks: [], approvals: [], settings: {} } as unknown as Bootstrap;
  const root = createRoot(document.getElementById("root")!);
  let opened = 0;
  const open = () => { opened += 1; };
  const button = () => document.querySelector<HTMLButtonElement>(".chat-diff-button");
  const render = (diffStats?: ChatDiffStats, onOpenDiffs?: () => void) => flushSync(() => root.render(
    <Chat conversation={conversation} data={data} onOpenThread={() => {}} diffStats={diffStats} onOpenDiffs={onOpenDiffs} />,
  ));

  render();
  expect(!button(), "No changes should reserve header space");
  render({ additions: 5, deletions: 1, files: 1 });
  expect(!button(), "The chat offered to open an unavailable review");
  render({ additions: 5, deletions: 1, files: 1 }, open);
  const initial = button()!;
  expect(initial.textContent === "+5−1" && initial.getAttribute("aria-label") === "Review changes. 1 changed file, 5 additions, 1 deletion.",
    "The review button did not expose both line counts");
  initial.focus();
  render({ additions: 9, deletions: 3, files: 2, partial: true }, open);
  expect(button() === initial && document.activeElement === initial && initial.textContent === "+9−3…" && initial.title.includes("Counts are incomplete"),
    "Live changes replaced the focused button or hid that the count is incomplete");
  initial.click();
  expect(opened === 1, "The review callback did not run once");
  render({ additions: 0, deletions: 0, files: 1 }, open);
  expect(button()?.textContent === "+0−0", "A binary-only change must still be reviewable");
  render({ additions: 0, deletions: 0, files: 0 }, open);
  expect(!button(), "An empty diff left a review button behind");
}

try {
  check();
  document.body.dataset.testResult = "passed";
} catch (error) {
  document.body.dataset.testResult = String(error);
}
