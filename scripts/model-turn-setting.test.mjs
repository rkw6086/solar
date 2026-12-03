import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("workspace model turn limits default on and only change through an explicit selection", t =>
  runBrowserFixture(t, new URL("./fixtures/model-turn-setting.tsx", import.meta.url)));
