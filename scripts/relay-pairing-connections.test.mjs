import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";
test("Relay pairing supports desktop approvals and requests mobile camera access on demand", t =>
  runBrowserFixture(t, new URL("./fixtures/relay-pairing-connections.tsx", import.meta.url), "frames"));
