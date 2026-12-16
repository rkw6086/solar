import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("task details, linked work and thread autonomy stay separate in local and remote chats", t =>
  runBrowserFixture(t, new URL("./fixtures/thread-tasks.tsx", import.meta.url), "frames"));
