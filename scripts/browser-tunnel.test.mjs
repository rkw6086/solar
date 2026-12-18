import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("remote browser remembers local profiles by host, Sprite and browser and confirms personal access each time", t =>
  runBrowserFixture(t, new URL("./fixtures/browser-tunnel.tsx", import.meta.url), "frames"));
