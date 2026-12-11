import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("Android delivery asks for permission only on request and uses native settings actions", t =>
  runBrowserFixture(t, new URL("./fixtures/mobile-notifications.tsx", import.meta.url), "frames"));
