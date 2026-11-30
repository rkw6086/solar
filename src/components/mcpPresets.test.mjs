import assert from "node:assert/strict";
import test from "node:test";
import { MCP_PRESETS, presetJson } from "./mcpPresets.ts";

test("common connection recipes use official endpoints and explicit local launches", () => {
  const github = Object.values(JSON.parse(presetJson("github", { token: "fixture-token" })).mcpServers)[0];
  assert.equal(github.url, "https://api.githubcopilot.com/mcp/");
  assert.deepEqual(github.headers, { Authorization: "Bearer fixture-token" });
  const browser = Object.values(JSON.parse(presetJson("playwright")).mcpServers)[0];
  assert.equal(browser.command, "npx");
  assert.deepEqual(browser.args, ["-y", "@playwright/mcp@latest", "--isolated"]);
  const docs = Object.values(JSON.parse(presetJson("context7")).mcpServers)[0];
  assert.equal(docs.url, "https://mcp.context7.com/mcp");
  assert.equal(docs.headers, undefined);
  assert.equal(new Set(MCP_PRESETS.map(preset => preset.id)).size, MCP_PRESETS.length);
});

test("secrets are optional only where supported and cannot inject HTTP headers", () => {
  assert.throws(() => presetJson("github"), /access token/);
  assert.throws(() => presetJson("github", { token: "private\nInjected: value" }), /one line/);
  assert.throws(() => presetJson("unknown"), /Choose/);
  const docs = Object.values(JSON.parse(presetJson("context7", { token: "Bearer fixture-token" })).mcpServers)[0];
  assert.equal(docs.headers.Authorization, "Bearer fixture-token");
});
