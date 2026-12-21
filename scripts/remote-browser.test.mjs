import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("remote browser controls keep input private, enforce tab and document boundaries and release before approval", t =>
  runBrowserFixture(t, new URL("./fixtures/remote-browser.tsx", import.meta.url), "gestures"));

test("viewer deadlines distinguish stalled calls from an idle sign-in and never replay user input", t =>
  runBrowserFixture(t, new URL("./fixtures/browser-timeouts.tsx", import.meta.url), "frames"));

test("mobile browser distinguishes swiping, panning and selection and scopes Android autofill to a live HTTPS field", t =>
  runBrowserFixture(t, new URL("./fixtures/mobile-browser.tsx", import.meta.url), "touch"));
