import { useState } from "react";
import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import type { RemoteSprite } from "../../src/components/remoteSprites";
import type { Bootstrap, Memory, Skill } from "../../src/types";
import "../../src/styles.css";

const day = "2026-12-10T11:00:00.000Z";
const local: Memory = { id: "same", content: "Local note", createdAt: day };
const localSkill: Skill = { id: "same", title: "Local steps", description: "Local", instructions: "Local instructions", scope: "system", updatedAt: day, spriteIds: [], projectIds: [] };
const atlas: RemoteSprite = { hostId: "office", spriteId: "atlas", name: "Atlas", role: "Assistant", color: "#6688bb", relayName: "Work Relay", online: true };
const beacon: RemoteSprite = { ...atlas, spriteId: "beacon", name: "Beacon" };
const other: RemoteSprite = { ...atlas, hostId: "home", relayName: "Home Relay" };
const data = { orbits: [], projects: [], providers: [] } as unknown as Bootstrap;

function expect(check: unknown, message: string) { if (!check) throw new Error(message); }
async function until(predicate: () => unknown, message: string) {
  for (let n = 0; n < 120; n++) {
    if (predicate()) return;
    await new Promise(resolve => setTimeout(resolve, 15));
  }
  throw new Error(message);
}

async function verify() {
  const calls: Record<string, unknown>[] = [];
  Object.assign(window, { isTauri: true, __TAURI_INTERNALS__: {
    async invoke(command: string, args: Record<string, unknown> = {}) {
      if (command === "list_skills") return [localSkill];
      if (command !== "relay_remote_resources") throw new Error(`Unexpected command ${command}`);
      calls.push(args);
      const spriteIds = args.hostId === "office" ? ["atlas", "beacon"] : ["atlas"];
      if (args.kind === "memories") {
        if (args.before === "older") return { items: [{ id: "old", content: "Earlier memory", createdAt: day, spriteIds }] };
        return { items: [{ ...local, content: args.hostId === "office" ? "Shared briefing" : "Personal briefing", spriteIds }],
          nextCursor: args.hostId === "office" && args.spriteId === "atlas" ? "older" : undefined };
      }
      return { items: [{ ...localSkill, title: args.hostId === "office" ? "Work steps" : "Home steps", instructions: "Keep **clear notes**.", scope: "sprite", spriteIds }] };
    },
  } });
  const [{ MemoriesPanel }, { SkillsPanel }] = await Promise.all([
    import("../../src/components/MemoriesPanel"), import("../../src/components/SkillsPanel"),
  ]);
  const root = createRoot(document.getElementById("root")!);
  function Surface({ sprites }: { sprites: RemoteSprite[] }) {
    const [query, search] = useState("");
    const [owner, filter] = useState("");
    return <>
      <MemoriesPanel data={data} memories={[local]} remoteSprites={sprites} query={query} owner={owner}
        onSearch={search} onFilter={filter} onEdit={() => {}} onDelete={() => {}} />
      <SkillsPanel data={data} remoteSprites={sprites} />
    </>;
  }
  const render = (sprites: RemoteSprite[]) => flushSync(() => root.render(<Surface sprites={sprites} />));
  const cards = (selector: string) => Array.from(document.querySelectorAll<HTMLElement>(selector));
  render([atlas, beacon, other]);
  await until(() => cards(".memory-card").length === 3 && cards(".skill-card").length === 3, "Shared resources did not appear once per host and Relay");
  const work = cards(".memory-card").find(card => card.textContent?.includes("Shared briefing"))!;
  expect(work.textContent?.includes("Atlas, Beacon · Work Relay") && work.querySelector(".remote-sprite-badge")?.textContent === "Remote"
    && !work.querySelector("button"), "Remote memory lacked its source or had local controls");
  expect(cards(".memory-card").some(card => card.textContent?.includes("Personal briefing") && card.textContent.includes("Home Relay")),
    "Memory IDs collided between Relays");
  const skill = cards(".skill-card").find(card => card.textContent?.includes("Work steps"))!;
  expect(skill.textContent?.includes("Work Relay") && !skill.querySelector("button") && skill.querySelector(".remote-sprite-badge"),
    "Remote skill lacked its source or had local controls");
  skill.querySelector("summary")!.click();
  await until(() => skill.querySelector("strong")?.textContent === "clear notes", "Remote skill instructions did not render");
  expect(document.querySelector('button[aria-label="Edit memory"]') && document.querySelector('button[aria-label="Edit Local steps"]'), "A local edit control disappeared");

  const more = [...document.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.includes("Load more remote memories"))!;
  more.click();
  await until(() => cards(".memory-card").some(card => card.textContent?.includes("Earlier memory")), "Remote memory paging did not append its result");
  expect(calls.some(call => call.hostId === "office" && call.spriteId === "atlas" && call.before === "older"), "Paging lost the host or Sprite identity");

  const filter = document.querySelector<HTMLSelectElement>('select[aria-label="Filter memories"]')!;
  filter.value = [...filter.options].find(option => option.text.includes("Home Relay"))!.value;
  flushSync(() => filter.dispatchEvent(new Event("change", { bubbles: true })));
  expect(cards(".memory-card").length === 1 && cards(".memory-card")[0].textContent?.includes("Personal briefing"), "The memory filter mixed Relays");
  filter.value = "";
  flushSync(() => filter.dispatchEvent(new Event("change", { bubbles: true })));

  render([atlas, other]);
  expect(!document.body.textContent?.includes("Shared briefing") && !document.body.textContent?.includes("Work steps"), "Revoked content remained visible during refresh");
  await until(() => cards(".memory-card").some(card => card.textContent?.includes("Personal briefing")) && cards(".skill-card").some(card => card.textContent?.includes("Home steps")), "The other Relay did not recover after a roster change");
  expect(!document.body.textContent?.includes("Shared briefing") && !document.body.textContent?.includes("Work steps"), "Resources for an unshared audience were displayed");
  root.unmount();
}

void verify().then(() => { document.body.dataset.testResult = "passed"; }, error => { document.body.dataset.testResult = String(error); });
