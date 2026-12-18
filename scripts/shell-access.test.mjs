import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("Sprite shell access is host-only, confirms account permissions and preserves independent settings", t =>
  runBrowserFixture(t, new URL("./fixtures/shell-access.tsx", import.meta.url), "frames"));
