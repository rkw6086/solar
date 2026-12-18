import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("remote browser controls keep input private, enforce tab and document boundaries and release before approval", t =>
  runBrowserFixture(t, new URL("./fixtures/remote-browser.tsx", import.meta.url), "gestures"));
