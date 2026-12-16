import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("Kubernetes discovery, watched upgrades, and owner-only enrollment require deliberate actions", t =>
  runBrowserFixture(t, new URL("./fixtures/kubernetes-sprites.tsx", import.meta.url), "frames"));
