import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("local Sprite terminals open on demand in the selected folder and stay on the desktop host", t =>
  runBrowserFixture(t, new URL("./fixtures/local-terminal.tsx", import.meta.url), "frames"));
