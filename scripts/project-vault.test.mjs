import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("Projects and Secrets scope requests and show saved values or download files only on demand", t =>
  runBrowserFixture(t, new URL("./fixtures/project-vault.tsx", import.meta.url), 6000));

test("desktop and mobile scope reveals, downloads, OTP countdowns and edits to the chosen Sprite", t =>
  runBrowserFixture(t, new URL("./fixtures/remote-secrets.tsx", import.meta.url), "frames"));
