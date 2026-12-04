import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("chat dismisses stopped actions after Resume or fresh input and preserves deliberate Stop", t =>
  runBrowserFixture(t, new URL("./fixtures/resume-run.tsx", import.meta.url), 5000));
