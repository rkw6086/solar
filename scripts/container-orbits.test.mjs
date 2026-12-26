import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("Solar system keeps hosts distinct and only Docker Orbits expose per-Orbit AI settings", t =>
  runBrowserFixture(t, new URL("./fixtures/container-orbits.tsx", import.meta.url), "frames"));
