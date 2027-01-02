import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("sidebar lists Orbits, opens the row menu, and keeps create plus import", t =>
  runBrowserFixture(t, new URL("./fixtures/orbit-sidebar.tsx", import.meta.url), 3000));
