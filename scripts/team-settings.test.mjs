import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("named teams retain objectives and Relay sharing requires per-Sprite consent", t =>
  runBrowserFixture(t, new URL("./fixtures/team-settings.tsx", import.meta.url), "frames"));
