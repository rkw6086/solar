import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("desktop widgets route Relay chat, stagger blinks and show accessible alerts on Sprites or the collapsed Sun", t =>
  runBrowserFixture(t, new URL("./fixtures/remote-widget.tsx", import.meta.url), "frames"));
