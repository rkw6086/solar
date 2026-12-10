import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import type { Bootstrap, Skill, SkillDraft } from "../../src/types";

function expect(condition: unknown, message: string) { if (!condition) throw new Error(message); }
function button(name: string) {
  return Array.from(document.querySelectorAll("button")).find(element => (element.getAttribute("aria-label") ?? element.textContent.trim()) === name);
}
function click(element: HTMLElement | undefined | null) {
  if (!element) throw new Error("Control not found");
  flushSync(() => element.click());
}
async function until(check: () => unknown, message: string) {
  for (let attempt = 0; attempt < 60; attempt++) {
    if (check()) return;
    await new Promise(resolve => setTimeout(resolve, 10));
  }
  throw new Error(message);
}
function type(element: HTMLInputElement | HTMLTextAreaElement, value: string) {
  const prototype = element instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
  Object.getOwnPropertyDescriptor(prototype, "value")!.set!.call(element, value);
  flushSync(() => element.dispatchEvent(new Event("input", { bubbles: true })));
}
function choose(scope: string) {
  const select = document.querySelector<HTMLSelectElement>("[role=dialog] select")!;
  select.value = scope;
  flushSync(() => select.dispatchEvent(new Event("change", { bubbles: true })));
}

async function verify() {
  const data = { orbits: [{ id: "one", name: "Halo" }, { id: "two", name: "Aurora" }],
    projects: [{ id: "a", name: "Atlas" }, { id: "b", name: "Beacon" }],
    providers: [{ id: "provider", kind: "openai", name: "Example provider", connected: true, models: ["example-model"] }] } as Bootstrap;
  let entries: Skill[] = [];
  const revised = "## Smoke test\n1. Check the version.\n2. Verify the result before publishing.";
  Object.assign(window, { isTauri: true, __TAURI_INTERNALS__: {
    async invoke(command: string, args: Record<string, unknown>) {
      if (command === "list_skills") return entries;
      if (command === "rewrite_skill") {
        expect(args.model === "example-model" && args.providerId === "provider", "The rewrite used a different model");
        const source = args.source as SkillDraft;
        expect(source.title === "Release checklist" && source.instructions.includes("Check the version")
          && !source.spriteIds && !source.projectIds, "The rewrite did not limit itself to the draft text");
        return revised;
      }
      if (command === "save_skill") {
        const draft = args.skill as SkillDraft;
        expect(!("updatedAt" in draft), "The draft included read-only metadata");
        const result = { ...draft, id: draft.id ?? "skill", updatedAt: "2026-01-01T00:00:00Z" };
        entries = [result];
        return result;
      }
      if (command === "delete_skill") {
        expect(args.skillId === "skill", "Wrong deletion target");
        entries = [];
        return;
      }
      throw new Error(`Unexpected command ${command}`);
    },
  } });
  const { SkillsPanel } = await import("../../src/components/SkillsPanel");
  const root = createRoot(document.getElementById("root")!);
  flushSync(() => root.render(<SkillsPanel data={data} />));
  await until(() => button("Add skill") && !button("Add skill")!.disabled, "Skills failed to load");
  click(button("Add skill"));
  const [title, description] = document.querySelectorAll<HTMLInputElement>("[role=dialog] input");
  type(title, "Release checklist");
  type(description, "Use it before publishing a tagged build.");
  type(document.querySelector("[role=dialog] textarea")!, "## Smoke test\n- Check the version");
  choose("sprite");
  click(button("Save skill"));
  expect(document.querySelector("[role=alert]")?.textContent?.includes("Choose at least one"), "Empty audience did not get validation");
  document.querySelectorAll<HTMLInputElement>("[role=dialog] input[type=checkbox]").forEach(click);
  click(button("Edit with AI"));
  await until(() => button("Use revised instructions"), "The AI edit did not offer a revision");
  const textarea = document.querySelector<HTMLTextAreaElement>("[role=dialog] textarea")!;
  expect(entries.length === 0 && textarea.value !== revised, "The AI edit changed the skill before review");
  click(button("Keep original"));
  expect(!button("Use revised instructions") && textarea.value !== revised, "Keeping the original changed the draft");
  click(button("Edit with AI"));
  await until(() => button("Use revised instructions"), "Could not regenerate the revision");
  click(button("Use revised instructions"));
  expect(entries.length === 0 && textarea.value === revised, "Applying the revision skipped the draft or saved automatically");
  click(button("Save skill"));
  await until(() => !document.querySelector("[role=dialog]") && entries.length === 1, "Skill could not be saved");
  expect(entries[0].scope === "sprite" && entries[0].spriteIds.join() === "one,two" && entries[0].projectIds.length === 0, "The created Sprite scope was incorrect");
  expect(entries[0].instructions === revised, "Saving lost the accepted revision");
  expect(!document.querySelector(".skill-instructions h2"), "Collapsed instructions mounted Markdown");
  click(document.querySelector("summary"));
  await until(() => Array.from(document.querySelectorAll("h2")).some(element => element.textContent === "Smoke test"), "Markdown instructions never opened");
  click(button("Edit Release checklist"));
  choose("project");
  document.querySelectorAll<HTMLInputElement>("[role=dialog] input[type=checkbox]").forEach(click);
  click(button("Save skill"));
  await until(() => !document.querySelector("[role=dialog]") && entries[0].scope === "project", "Skill scope could not be changed");
  expect(entries[0].projectIds.join() === "a,b" && entries[0].spriteIds.length === 0, "Previous recipients stayed on the project skill");
  click(button("Delete Release checklist"));
  expect(entries.length === 1, "Delete ran before confirmation");
  click(button("Delete skill"));
  await until(() => entries.length === 0 && document.body.textContent?.includes("Build your skills library"), "The confirmed deletion failed");
  root.unmount();
}

void verify().then(() => { document.body.dataset.testResult = "passed"; }, error => { document.body.dataset.testResult = String(error); });
