import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("the remote planet uses the shared widget size and opens its Relay chat", t =>
  runBrowserFixture(t, new URL("./fixtures/remote-widget.tsx", import.meta.url), "frames"));
