import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("desktop terminal windows preserve the target and folder, resize, and close local and paired shells", t =>
  runBrowserFixture(t, new URL("./fixtures/local-terminal.tsx", import.meta.url), "frames"));
