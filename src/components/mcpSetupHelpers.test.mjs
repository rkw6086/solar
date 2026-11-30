import test from "node:test";
import assert from "node:assert/strict";
import { completedMcpKeys, formatMcpJson, importableMcpKeys, initialMcpForm, mcpEditorJson, mcpFormJson, mcpJsonEnabled, mcpJsonForm, missingMcpInputs, parseMcpJson, selectedMcpInputValues, setMcpJsonEnabled } from "./mcpSetupHelpers.ts";

test("editing uses saved public configuration and never introduces credential placeholders", () => {
  const value = JSON.parse(mcpEditorJson({ name: "My service", transport: "stdio", command: "node", args: ["server.js"], hasCredentials: true }));
  assert.deepEqual(value, { mcpServers: { "My service": { command: "node", args: ["server.js"] } } });
  assert.equal("env" in value.mcpServers["My service"], false);
  assert.equal("headers" in value.mcpServers["My service"], false);
  assert.deepEqual(JSON.parse(mcpEditorJson({ name: "Remote", transport: "http", url: "https://example.com/mcp", hasCredentials: true })), { mcpServers: { Remote: { url: "https://example.com/mcp" } } });
});

test("JSON formatting gives a useful error without repeating secret text", () => {
  assert.equal(formatMcpJson('{"command":"node"}').json, '{\n  "command": "node"\n}');
  const failure = formatMcpJson('{"token":"private-value" broken}');
  assert.match(failure.error, /not valid/);
  assert.equal(failure.error.includes("private-value"), false);
});

test("import selection excludes blocked and already added entries", () => {
  const preview = { sourceId: "test", fingerprint: "1", servers: [
    { key: "new", name: "New" }, { key: "blocked", name: "Blocked", error: "Not supported" },
    { key: "old", name: "Old", alreadyAdded: true },
  ] };
  assert.deepEqual(importableMcpKeys(preview), ["new"]);
});

test("partial imports only retry entries that were not saved or skipped", () => {
  const preview = { servers: [{ key: "one", name: "First" }, { key: "two", name: "Second" }, { key: "three", name: "Third" }] };
  const completed = completedMcpKeys(preview, { saved: [{ name: "FIRST" }], skipped: [{ key: "three", message: "Already exists" }], errors: [{ key: "two", message: "Failed" }] });
  assert.deepEqual([...completed].sort(), ["one", "three"]);
  assert.equal(completed.has("two"), false);
});

test("required import values block only selected servers and never send unselected secrets", () => {
  const preview = { servers: [
    { key: "one", inputs: [{ key: "header:Authorization", variable: "API_KEY", label: "API key" }] },
    { key: "two", inputs: [{ key: "env:TOKEN", variable: "OTHER_TOKEN", label: "Token" }] },
  ] };
  const selected = new Set(["one"]);
  assert.equal(missingMcpInputs(preview, selected, {}), true);
  assert.equal(missingMcpInputs(preview, selected, { one: { "header:Authorization": "  " } }), true);
  const values = { one: { "header:Authorization": "private-one", unknown: "discard-me" }, two: { "env:TOKEN": "private-two" } };
  assert.equal(missingMcpInputs(preview, selected, values), false);
  assert.deepEqual(selectedMcpInputValues(preview, selected, values), { one: { "header:Authorization": "private-one" } });
  assert.equal(missingMcpInputs(preview, new Set(), {}), false);
});

test("form and JSON round trips preserve names, argument boundaries, credentials, and disabled state", () => {
  const config = { mcpServers: { "My server": { command: "node", args: ["server path.js", "--token=fixture-value"], env: { API_KEY: "fixture-secret" }, enabled: false } } };
  const converted = mcpJsonForm(JSON.stringify(config));
  assert.equal(converted.enabled, false);
  assert.deepEqual(JSON.parse(mcpFormJson(converted.form, converted.enabled)), config);
  assert.deepEqual(JSON.parse(converted.form.argsText), ["server path.js", "--token=fixture-value"]);
  const remote = mcpJsonForm(JSON.stringify({ mcpServers: { Remote: { type: "streamable-http", serverUrl: "https://example.com/mcp", headers: { Authorization: "Bearer fixture-secret" }, disabled: true } } }));
  assert.deepEqual(JSON.parse(mcpFormJson(remote.form, remote.enabled)), { mcpServers: { Remote: { url: "https://example.com/mcp", headers: { Authorization: "Bearer fixture-secret" }, enabled: false } } });
});

test("form keeps omitted credentials distinct from an explicit empty credential map", () => {
  const form = initialMcpForm({ name: "Saved", transport: "http", url: "https://example.com/mcp", hasCredentials: true });
  assert.equal("headers" in JSON.parse(mcpFormJson(form, true)).mcpServers.Saved, false);
  const cleared = { ...form, headersText: "{}" };
  const parsed = mcpJsonForm(mcpFormJson(cleared, true));
  assert.equal(parsed.form.headersText, "{}");
  assert.deepEqual(JSON.parse(mcpFormJson(parsed.form, true)).mcpServers.Saved.headers, {});
});

test("unsupported JSON stays in JSON rather than losing options on a form conversion", () => {
  for (const config of [
    { mcpServers: { One: { command: "npx", cwd: "/somewhere" } } },
    { mcpServers: { One: { command: "npx" }, Two: { command: "node" } } },
    { command: "node", env: { KEY: 42 } },
  ]) assert.throws(() => mcpJsonForm(JSON.stringify(config)));
  assert.throws(() => mcpFormJson({ ...initialMcpForm(), transport: "stdio", argsText: '["fixture-secret" broken]' }, true), error => !error.message.includes("fixture-secret"));
});

test("explicit JSON enabled state is honored and toggling it preserves all other values", () => {
  const original = { mcpServers: { Remote: { url: "https://example.com/mcp", headers: { Authorization: "Bearer fixture-secret" }, disabled: true } } };
  assert.equal(mcpJsonEnabled(JSON.stringify(original)), false);
  const enabled = JSON.parse(setMcpJsonEnabled(JSON.stringify(original), true));
  assert.deepEqual(enabled.mcpServers.Remote, { url: "https://example.com/mcp", headers: { Authorization: "Bearer fixture-secret" }, enabled: true });
  assert.equal(mcpJsonEnabled('{"command":"node","enabled":false}'), false);
  assert.equal(mcpJsonEnabled('{"command":"node"}'), undefined);
});

test("duplicate keys cannot be formatted, converted, or toggled into a silently changed configuration", () => {
  const original = '{"mcpServers":{"Remote":{"url":"https://example.com/mcp","headers":{"Authorization":"private-first","Authorization":"private-second"}}}}';
  for (const operation of [parseMcpJson, mcpJsonForm, text => setMcpJsonEnabled(text, true)]) {
    assert.throws(() => operation(original), error => {
      assert.match(error.message, /Duplicate JSON property/);
      assert.equal(error.message.includes("Authorization"), false);
      assert.equal(error.message.includes("private-first"), false);
      assert.equal(error.message.includes("private-second"), false);
      return true;
    });
  }
  const formatted = formatMcpJson(original);
  assert.equal(formatted.json, undefined);
  assert.match(formatted.error, /Duplicate JSON property/);
  assert.equal(mcpJsonEnabled(original), undefined);
  assert.equal(original.includes('"Authorization":"private-first","Authorization":"private-second"'), true);
});

test("duplicate detection decodes escaped-equivalent keys at every object depth", () => {
  for (const text of [
    String.raw`{"command":"first","\u0063ommand":"second"}`,
    String.raw`{"mcpServers":{"One":{"env":{"API_KEY":"first","API_\u004bEY":"second"}}}}`,
    String.raw`[{"nested":{"x":1,"\u0078":2}}]`,
    String.raw`{"a\"b":1,"a\u0022b":2}`,
  ]) assert.throws(() => parseMcpJson(text), /Duplicate JSON property/);
});

test("equal keys in separate objects and escaped punctuation inside values remain valid", () => {
  const text = String.raw`{"one":{"key":"{[\"key\": \"value\"]}"},"two":{"key":"second"},"list":[{"key":1},{"key":2}]}`;
  assert.deepEqual(parseMcpJson(text), JSON.parse(text));
  assert.equal(formatMcpJson(text).error, undefined);
  assert.throws(() => mcpFormJson({ ...initialMcpForm(), headersText: '{"X-Key":"first","X-Key":"second"}' }, true), /Duplicate JSON property/);
});
