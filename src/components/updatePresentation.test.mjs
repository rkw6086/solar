import test from "node:test";
import assert from "node:assert/strict";
import { hasAvailableUpdate, safeUpdateReleaseUrl, shouldAnnounceUpdate, updateChannelLabel, updateProgress, updateStatusText } from "./updatePresentation.ts";

const available = { status: "available", channel: "beta", currentVersion: "1.0.0", currentCommit: "a".repeat(40), version: "1.0.0", commit: "b".repeat(40), updateId: "beta:" + "b".repeat(40), restartRequired: false };

test("update popup waits for the active form and announces each identity once", () => {
  const shown = new Set();
  assert.equal(shouldAnnounceUpdate(available, shown, true), false);
  assert.equal(shouldAnnounceUpdate(available, shown, false), true);
  shown.add(available.updateId);
  assert.equal(shouldAnnounceUpdate(available, shown, false), false);
  assert.equal(shouldAnnounceUpdate({ ...available, updateId: "beta:" + "c".repeat(40) }, shown, false), true);
});

test("a beta can be announced with the same version, but missing identities never open a popup", () => {
  assert.equal(hasAvailableUpdate(available), true);
  assert.equal(hasAvailableUpdate({ ...available, updateId: null }), false);
  assert.equal(shouldAnnounceUpdate({ ...available, status: "upToDate" }, new Set(), false), false);
  assert.equal(shouldAnnounceUpdate({ ...available, status: "error" }, new Set(), false), false);
  assert.equal(hasAvailableUpdate({ ...available, status: "error" }), true);
  assert.equal(hasAvailableUpdate({ ...available, status: "error", updateId: null, restartRequired: true }), true);
});

test("progress stays within its display range and indeterminate values stay indeterminate", () => {
  assert.equal(updateProgress(0.423), 42);
  assert.equal(updateProgress(-1), 0);
  assert.equal(updateProgress(2), 100);
  for (const value of [undefined, null, NaN, Infinity]) assert.equal(updateProgress(value), null);
});

test("update copy distinguishes tagged releases, beta commits, and development builds", () => {
  assert.equal(updateChannelLabel("release"), "Tagged releases");
  assert.equal(updateChannelLabel("beta"), "Beta");
  assert.equal(updateChannelLabel("development"), "Development build");
  assert.equal(updateStatusText(available), "A new beta is ready.");
  assert.equal(updateStatusText({ ...available, channel: "release", version: "1.2.0" }), "Solar 1.2.0 is ready.");
  assert.equal(updateStatusText({ ...available, status: "error", message: "Finish your active tasks before installing." }), "Finish your active tasks before installing.");
  assert.equal(updateStatusText({ ...available, status: "installing", restartRequired: true }), "Restarting Solar…");
});

test("manual download fallback opens only Solar's public channel pages", () => {
  for (const path of ["latest", "tag/beta", "tag/1.2.3"]) {
    const url = `https://github.com/rkw6086/solar/releases/${path}`;
    assert.equal(safeUpdateReleaseUrl(url), url);
  }
  for (const url of [undefined, "", "http://github.com/rkw6086/solar/releases/latest", "https://github.com.evil.test/rkw6086/solar/releases/latest", "https://user@github.com/rkw6086/solar/releases/latest", "https://github.com/rkw6086/other/releases/latest", "https://github.com/rkw6086/solar/releases/latest?next=evil", "javascript:alert(1)"]) {
    assert.equal(safeUpdateReleaseUrl(url), null);
  }
});

test("failed rollback explains restoration instead of suggesting a restart", () => {
  const recovery = { ...available, status: "error", restartRequired: true, manualRecovery: true,
    message: "Reinstall Solar from Releases to restore the app. Your saved data is unchanged." };
  assert.equal(hasAvailableUpdate(recovery), true);
  assert.equal(updateStatusText(recovery), recovery.message);
  assert.doesNotMatch(updateStatusText({ ...recovery, message: undefined }), /restart/i);
});
