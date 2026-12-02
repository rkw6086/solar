import test from "node:test";
import assert from "node:assert/strict";
import { previewKey, readPreviewStorage } from "./previewStorage.ts";

function fixture() {
  return {
    sharingOrbitIds: ["a"], orbits: [{ id: "a", name: "Halo" }],
    conversations: [{ id: "c", orbitIds: ["a", "b"], leadOrbitId: "a" }],
    sharedFolders: [{ orbitIds: ["b"] }], tasks: [{ orbitId: "a" }],
    routines: [{ orbitId: "b" }], attentionItems: [{ orbitId: "a" }],
    approvals: [{ tool: "memory_save", orbitId: "a", arguments: { scope: "orbit", orbitIds: ["a"] } }],
    memories: [{ id: "n", orbitIds: ["a"], orbitId: "a", content: 'Keep {"orbitId":"a"} verbatim.' }],
    messages: [
      { role: "user", content: 'memory_save\n{"orbitId":"do not rewrite user text"}' },
      { role: "tool", orbitId: "a", toolActivity: { name: "memory_save", output: '{"id":"n","orbitId":"a","orbitIds":["a"],"projectIds":[]}' } },
      { role: "tool", content: 'memory_search\n[{"orbitId":"a","content":"orbitId"}]' },
      { role: "tool", toolActivity: { name: "mcp__server__query", arguments: { orbitId: "custom" }, output: '{"orbitId":"custom"}' } },
    ],
    settings: { arbitraryProperty: { orbitId: "external" } },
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
  assert.deepEqual(migrated.sharingSpriteIds, ["a"]);
  assert.deepEqual(migrated.conversations, [{ id: "c", spriteIds: ["a", "b"], leadSpriteId: "a" }]);
  assert.deepEqual(migrated.sharedFolders, [{ spriteIds: ["b"] }]);
  for (const key of ["tasks", "routines", "attentionItems"]) assert.ok(migrated[key][0].spriteId);
  assert.deepEqual(migrated.approvals[0], { tool: "memory_save", spriteId: "a", arguments: { scope: "sprite", spriteIds: ["a"] } });
  assert.equal(migrated.memories[0].content, fixture().memories[0].content);
  assert.equal(migrated.memories[0].spriteId, "a");
  assert.deepEqual(migrated.messages[0], fixture().messages[0]);
  assert.deepEqual(JSON.parse(migrated.messages[1].toolActivity.output), { id: "n", spriteId: "a", spriteIds: ["a"], projectIds: [] });
  assert.equal(migrated.messages[2].content, 'memory_search\n[{"content":"orbitId","spriteId":"a"}]');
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
  assert.equal(readPreviewStorage(storage).conversations[0].leadSpriteId, "a");
  assert.equal(JSON.parse(raw).conversations[0].leadOrbitId, "a");
  blocked = false;
  assert.deepEqual(readPreviewStorage(storage), JSON.parse(raw));
  assert.equal(JSON.parse(raw).conversations[0].leadSpriteId, "a");
});

test("canonical audience fields win when both names exist in an older browser workspace", () => {
  const migrated = readPreviewStorage({
    getItem: () => JSON.stringify({ sharedFolders: [{ spriteIds: ["selected"], orbitIds: ["old-access"] }] }),
    setItem() {},
  });
  assert.deepEqual(migrated.sharedFolders, [{ spriteIds: ["selected"] }]);
});
