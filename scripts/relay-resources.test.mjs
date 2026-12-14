import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("Relay resources show their source, page safely and hide inaccessible audiences", t =>
  runBrowserFixture(t, new URL("./fixtures/relay-resources.tsx", import.meta.url), 4_000));
