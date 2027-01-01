import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("every onboarding step renders visible content", t =>
  runBrowserFixture(t, new URL("./fixtures/onboarding-steps.tsx", import.meta.url), 2000));
