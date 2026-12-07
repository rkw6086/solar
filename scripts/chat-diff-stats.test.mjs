import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("the chat header updates reviewable diff counts and opens their changes", t =>
  runBrowserFixture(t, new URL("./fixtures/chat-diff-stats.tsx", import.meta.url), 2000));
