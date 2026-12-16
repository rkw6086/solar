import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("task autonomy defaults, limits and paused jobs survive changes in preview", t =>
  runBrowserFixture(t, new URL("./fixtures/task-autonomy-settings.tsx", import.meta.url), "frames"));
