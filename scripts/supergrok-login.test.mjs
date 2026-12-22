import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("SuperGrok connection clears API fields, shows a fallback code, and supports cancel and retry", t =>
  runBrowserFixture(t, new URL("./fixtures/supergrok-login.tsx", import.meta.url), 6000));
