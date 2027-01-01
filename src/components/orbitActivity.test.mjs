import assert from "node:assert/strict";
import test from "node:test";
import { groupOrbitActivity, isOrbitActivity, orbitActivityLabel } from "./orbitActivity.ts";

const orbits = [{ id: "polaris", name: "Polaris" }, { id: "halo", name: "Halo" }];
const message = (id, role, content, extra = {}) => ({ id, conversationId: "chat", role, content, createdAt: "2026-12-11T12:00:00Z", ...extra });

test("a delegate tool becomes a collapsed sent status group", () => {
  const items = groupOrbitActivity([
    message("1", "user", "Ask Halo"),
    message("2", "tool", "", { orbitId: "polaris", toolActivity: { callId: "2", name: "orbit_delegate", arguments: { orbitId: "halo", task: "Review notes" }, output: "", status: "running", truncated: false, diffs: [] } }),
    message("3", "system", "Asked Halo to help: Review notes", { orbitId: "polaris" }),
    message("4", "assistant", "Notes look fine.", { orbitId: "halo" }),
  ], orbits, "polaris");
  assert.equal(items.length, 2);
  assert.equal(isOrbitActivity(items[1]), true);
  if (!isOrbitActivity(items[1])) return;
  assert.equal(orbitActivityLabel(items[1]), "Sent messages to Halo");
  assert.equal(items[1].messages.length, 3);
});

test("a child thread notice is a received status group", () => {
  const items = groupOrbitActivity([
    message("1", "system", "Delegated to Polaris", { orbitId: "polaris" }),
    message("2", "user", "Work on this delegated checklist item"),
  ], orbits, "halo");
  assert.equal(isOrbitActivity(items[0]), true);
  if (!isOrbitActivity(items[0])) return;
  assert.equal(orbitActivityLabel(items[0]), "Received messages from Polaris");
});
