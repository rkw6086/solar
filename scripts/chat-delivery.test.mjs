import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("busy desktop and popup chats confirm routing and only withdraw superseded approvals", t =>
  runBrowserFixture(t, new URL("./fixtures/chat-delivery.tsx", import.meta.url), 2000));

test("Team mentions autocomplete in place and address one local or remote Sprite", t =>
  runBrowserFixture(t, new URL("./fixtures/team-mentions.tsx", import.meta.url), "frames"));
