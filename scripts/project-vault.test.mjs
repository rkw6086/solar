import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("Projects and Secrets send scoped requests and show only vault references", t =>
  runBrowserFixture(t, new URL("./fixtures/project-vault.tsx", import.meta.url), 6000));

test("desktop and mobile manage only the selected remote Sprite’s secrets and request codes on demand", t =>
  runBrowserFixture(t, new URL("./fixtures/remote-secrets.tsx", import.meta.url), "frames"));
