import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";
test("Connections separates Relay, models, and tools and supports capable and legacy paired devices", t =>
  runBrowserFixture(t, new URL("./fixtures/relay-pairing-connections.tsx", import.meta.url), "frames"));
