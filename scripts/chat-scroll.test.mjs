import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("virtual chats open at the latest message and respect a reader scrolling back", t =>
  runBrowserFixture(t, new URL("./fixtures/chat-scroll.tsx", import.meta.url), "frames"));
