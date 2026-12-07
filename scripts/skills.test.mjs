import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("Skills save and edit explicit audiences, render Markdown, and confirm deletion", t =>
  runBrowserFixture(t, new URL("./fixtures/skills.tsx", import.meta.url), 4_000));
