import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("browser takeover keeps the page local, serializes input and releases before resuming", t =>
  runBrowserFixture(t, new URL("./fixtures/browser-takeover.tsx", import.meta.url), "gestures"));
