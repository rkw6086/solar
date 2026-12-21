import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("browser help uses the Sprite’s Chrome window and resolves the correct approval locally and over Relay", t =>
  runBrowserFixture(t, new URL("./fixtures/browser-handoff.tsx", import.meta.url), "frames"));
