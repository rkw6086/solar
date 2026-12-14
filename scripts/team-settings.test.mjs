import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("Team settings and Sprite cards manage chat deletion and per-Relay sharing", t =>
  runBrowserFixture(t, new URL("./fixtures/team-settings.tsx", import.meta.url), "frames"));
