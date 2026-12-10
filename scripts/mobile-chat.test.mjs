import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("mobile inbox, scoped chat, files, settings, and back navigation", t =>
  runBrowserFixture(t, new URL("./fixtures/mobile-chat.tsx", import.meta.url), "frames"));
