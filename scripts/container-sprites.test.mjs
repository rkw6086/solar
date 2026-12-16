import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("Solar system keeps hosts distinct and only Docker Sprites expose per-Sprite AI settings", t =>
  runBrowserFixture(t, new URL("./fixtures/container-sprites.tsx", import.meta.url), "frames"));
