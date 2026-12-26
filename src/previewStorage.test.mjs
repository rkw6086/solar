import test from "node:test";
import assert from "node:assert/strict";
import { previewKey, readPreviewStorage } from "./previewStorage.ts";

function fixture() {
  return {
    sharingSpriteIds: ["a"], orbits: [{ id: "a", name: "Halo" }],
    conversations: [{ id: "c", spriteIds: ["a", "b"], leadSpriteId: "a" }],
    sharedFolders: [{ spriteIds: ["b"], allSprites: false }], tasks: [{ spriteId: "a" }],
    routines: [{ spriteId: "b" }], attentionItems: [{ spriteId: "a" }],
    skills: [{ id: "s", scope: "sprite", spriteIds: ["a"] }],
    approvals: [{ tool: "memory_save", spriteId: "a", arguments: { scope: "sprite", spriteIds: ["a"] } }],
    memories: [{ id: "n", spriteIds: ["a"], spriteId: "a", content: 'Keep {"spriteId":"a"} verbatim.' }],
    messages: [
      { role: "user", content: 'memory_save\n{"spriteId":"do not rewrite user text"}' },
      { role: "tool", spriteId: "a", toolActivity: { name: "memory_save", output: '{"id":"n","spriteId":"a","spriteIds":["a"],"projectIds":[]}' } },
      { role: "tool", content: 'memory_search\n[{"spriteId":"a","content":"spriteId"}]' },
      { role: "tool", toolActivity: { name: "mcp__server__query", arguments: { spriteId: "custom" }, output: '{"spriteId":"custom"}' } },
    ],
    settings: { arbitraryProperty: { spriteId: "external" } },
  };
}

test("existing browser workspaces migrate once and retain user content and opaque tool data", () => {
  let raw = JSON.stringify(fixture());
  let writes = 0;
  const storage = {
    getItem(key) { assert.equal(key, previewKey); return raw; },
    setItem(key, value) { assert.equal(key, previewKey); writes++; raw = value; },
  };
  const migrated = readPreviewStorage(storage);
  assert.deepEqual(migrated.sharingOrbitIds, ["a"]);
  assert.deepEqual(migrated.conversations, [{ id: "c", orbitIds: ["a", "b"], leadOrbitId: "a" }]);
  assert.deepEqual(migrated.sharedFolders, [{ orbitIds: ["b"], allOrbits: false }]);
  for (const key of ["tasks", "routines", "attentionItems"]) assert.ok(migrated[key][0].orbitId);
  assert.deepEqual(migrated.skills, [{ id: "s", scope: "orbit", orbitIds: ["a"] }]);
  assert.deepEqual(migrated.approvals[0], { tool: "memory_save", orbitId: "a", arguments: { scope: "orbit", orbitIds: ["a"] } });
  assert.equal(migrated.memories[0].content, fixture().memories[0].content);
  assert.equal(migrated.memories[0].orbitId, "a");
  assert.deepEqual(migrated.messages[0], fixture().messages[0]);
  assert.deepEqual(JSON.parse(migrated.messages[1].toolActivity.output), { id: "n", orbitId: "a", orbitIds: ["a"], projectIds: [] });
  assert.equal(migrated.messages[2].content, 'memory_search\n[{"content":"spriteId","orbitId":"a"}]');
  assert.deepEqual(migrated.messages[3], fixture().messages[3]);
  assert.deepEqual(migrated.settings, fixture().settings);
  assert.deepEqual(readPreviewStorage(storage), migrated);
  assert.equal(writes, 1);
});

test("a blocked storage write leaves old data available and retries on a later read", () => {
  let raw = JSON.stringify(fixture());
  let blocked = true;
  const storage = {
    getItem() { return raw; },
    setItem(_key, value) { if (blocked) throw new Error("quota"); raw = value; },
  };
  assert.equal(readPreviewStorage(storage).conversations[0].leadOrbitId, "a");
  assert.equal(JSON.parse(raw).conversations[0].leadSpriteId, "a");
  blocked = false;
  assert.deepEqual(readPreviewStorage(storage), JSON.parse(raw));
  assert.equal(JSON.parse(raw).conversations[0].leadOrbitId, "a");
});

test("canonical audience fields win when both names exist in an older browser workspace", () => {
  const migrated = readPreviewStorage({
    getItem: () => JSON.stringify({ sharedFolders: [{ orbitIds: ["selected"], spriteIds: ["old-access"] }] }),
    setItem() {},
  });
  assert.deepEqual(migrated.sharedFolders, [{ orbitIds: ["selected"] }]);
});
