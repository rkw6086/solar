import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("Remote routines preserve Relay and Sprite scope through run history and chat", t =>
  runBrowserFixture(t, new URL("./fixtures/remote-routines.tsx", import.meta.url), "frames"));
