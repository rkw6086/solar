import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("remote MCP sign-in waits for native browser authorization and can retry", t =>
  runBrowserFixture(t, new URL("./fixtures/mcp-browser-sign-in.tsx", import.meta.url), 5000));
