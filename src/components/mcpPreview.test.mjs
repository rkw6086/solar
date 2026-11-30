import assert from "node:assert/strict";
import test from "node:test";
import { previewMcpJson, mcpConnectionSummary } from "./mcpPreview.ts";

test("preview accepts common wrappers without persisting any supplied credentials", () => {
  for (const wrapper of ["mcpServers", "servers", "mcp_servers"]) {
    const server = previewMcpJson(JSON.stringify({ [wrapper]: { Example: { url: "https://example.test/mcp", headers: { Authorization: "fixture-secret" } } } }));
    assert.equal(server.name, "Example");
    assert.equal(server.transport, "http");
    assert.equal(JSON.stringify(server).includes("fixture-secret"), false);
    assert.equal(server.hasCredentials, false);
  }
});

test("preview editing preserves identity and validates local command arguments", () => {
  const existing = { id: "existing", name: "Old", transport: "stdio", enabled: false };
  const server = previewMcpJson('{"command":"npx","args":["package"],"env":{"TOKEN":"fixture-secret"}}', existing);
  assert.equal(server.id, existing.id);
  assert.equal(server.enabled, false);
  assert.equal(JSON.stringify(server).includes("fixture-secret"), false);
  assert.throws(() => previewMcpJson('{"command":"npx","args":[1]}', existing), /array of strings/);
  assert.throws(() => previewMcpJson('{"servers":{"one":{},"two":{}}}'), /one server/);
});

test("connection summaries never display query credentials or command arguments", () => {
  assert.equal(mcpConnectionSummary({ transport: "http", url: "https://example.test/mcp?token=secret" }), "Online server · example.test");
  assert.equal(mcpConnectionSummary({ transport: "stdio", command: "/usr/bin/npx", args: ["--token", "secret"] }), "Local server · npx");
});

test("preview preserves disabled configurations and rejects ambiguous or credential-bearing URLs", () => {
  assert.equal(previewMcpJson('{"url":"https://example.test/mcp","disabled":true}').enabled, false);
  assert.throws(() => previewMcpJson('{"url":"https://example.test/mcp","url":"https://other.test/mcp"}'), /duplicate fields/);
  assert.throws(() => previewMcpJson('{"url":"https://example.test/mcp?token=fixture-secret"}'), /credentials in headers/);
  assert.throws(() => previewMcpJson('{"url":"https://example.test/mcp","enabled":true,"disabled":true}'), /either enabled or disabled/);
});
