import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("thread dots track visible messages, approvals, remote hosts, and widget reads", t =>
  runBrowserFixture(t, new URL("./fixtures/thread-unread.tsx", import.meta.url), "frames"));
