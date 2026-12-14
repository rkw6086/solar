import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("Sprite-first project diffs isolate scoped requests and refresh expanded files", t =>
  runBrowserFixture(t, new URL("./fixtures/project-diffs.tsx", import.meta.url), 7000));

test("clicking a live DM tracker opens the filtered Diffs tab in the launcher", t =>
  runBrowserFixture(t, new URL("./fixtures/project-diffs-route.tsx", import.meta.url), "frames"));

test("shared project reviews stay scoped to their Sprite and Relay", t =>
  runBrowserFixture(t, new URL("./fixtures/remote-projects.tsx", import.meta.url), "frames"));
