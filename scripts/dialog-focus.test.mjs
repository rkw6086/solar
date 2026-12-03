import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("dialog focus survives React refreshes, stacked progress, and real open/close transitions", t =>
  runBrowserFixture(t, new URL("./fixtures/dialog-focus.tsx", import.meta.url)));
