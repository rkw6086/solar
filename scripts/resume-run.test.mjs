import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("chat resumes exact eligible runs once and settings preserve deliberate Stop", t =>
  runBrowserFixture(t, new URL("./fixtures/resume-run.tsx", import.meta.url), 5000));
