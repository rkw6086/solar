import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("Skills review an AI edit before saving, keep explicit audiences, and confirm deletion", t =>
  runBrowserFixture(t, new URL("./fixtures/skills.tsx", import.meta.url), 4_000));
