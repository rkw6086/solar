import type { McpServer } from "../types";

const INVALID_JSON = "This JSON is not valid yet. Check the highlighted lines, commas, and quotation marks.";
const DUPLICATE_JSON = "Duplicate JSON property names are not allowed. Keep one value for each property.";

/** JSON.parse alone silently keeps the last duplicate property. Validate every
 * object's decoded keys before returning data that a form or formatter may save. */
export function parseMcpJson(text: string): unknown {
  let value: unknown;
  try { value = JSON.parse(text); } catch { throw new Error(INVALID_JSON); }
  const objects: (Set<string> | null)[] = [];
  for (let index = 0; index < text.length; index += 1) {
    const character = text[index];
    if (character === "{") objects.push(new Set());
    else if (character === "[") objects.push(null);
    else if (character === "}" || character === "]") objects.pop();
    else if (character === '"') {
      const start = index;
      index += 1;
      while (index < text.length) {
        if (text[index] === "\\") index += 2;
        else if (text[index] === '"') break;
        else index += 1;
      }
      let next = index + 1;
      while (next < text.length && /\s/.test(text[next])) next += 1;
      if (text[next] === ":") {
        const keys = objects[objects.length - 1];
        const key = JSON.parse(text.slice(start, index + 1)) as string;
        if (keys?.has(key)) throw new Error(DUPLICATE_JSON);
        keys?.add(key);
      }
    }
  }
  return value;
}

function jsonFailure(error: unknown, fallback: string): string {
  return error instanceof Error && error.message === DUPLICATE_JSON ? DUPLICATE_JSON : fallback;
}

export interface McpImportSource {
  id: string;
  label: string;
  path: string;
  format: string;
}

export interface McpImportServer {
  key: string;
  name: string;
  transport: string;
  command?: string;
  url?: string;
  args?: string[];
  hasCredentials: boolean;
  enabled: boolean;
  warnings: string[];
  error?: string;
  alreadyAdded: boolean;
  inputs?: { key: string; label: string; variable: string }[];
}

export interface McpImportPreview {
  sourceId: string;
  fingerprint: string;
  servers: McpImportServer[];
}

export interface McpImportResult {
  saved: McpServer[];
  skipped: { key: string; message: string }[];
  errors: { key: string; message: string }[];
}

export interface McpFormFields {
  name: string;
  transport: "stdio" | "http";
  command: string;
  url: string;
  argsText: string;
  envText: string;
  headersText: string;
}

export function initialMcpForm(existing?: McpServer): McpFormFields {
  return { name: existing?.name ?? "", transport: existing?.transport ?? "http", command: existing?.command ?? "",
    url: existing?.url ?? "", argsText: JSON.stringify(existing?.args ?? [], null, 2), envText: "", headersText: "" };
}

function stringMap(value: unknown, label: string): Record<string, string> {
  if (!value || Array.isArray(value) || typeof value !== "object" || Object.values(value).some(item => typeof item !== "string")) {
    throw new Error(`${label} must be a JSON object with text values.`);
  }
  return value as Record<string, string>;
}

function fieldMap(text: string, label: string): Record<string, string> | undefined {
  if (!text.trim()) return undefined;
  let value: unknown;
  try { value = parseMcpJson(text); } catch (error) { throw new Error(jsonFailure(error, `${label} must be valid JSON.`)); }
  return stringMap(value, label);
}

export function mcpFormJson(form: McpFormFields, enabled: boolean): string {
  let args: unknown = [];
  if (form.transport === "stdio") {
    try { args = parseMcpJson(form.argsText); } catch (error) { throw new Error(jsonFailure(error, "Arguments must be a valid JSON array of text values.")); }
    if (!Array.isArray(args) || args.some(value => typeof value !== "string")) throw new Error("Arguments must be a JSON array of text values.");
  }
  const credentials = form.transport === "stdio" ? fieldMap(form.envText, "Environment variables") : fieldMap(form.headersText, "HTTP headers");
  const config = form.transport === "stdio"
    ? { command: form.command, args, enabled, ...(credentials !== undefined ? { env: credentials } : {}) }
    : { url: form.url, enabled, ...(credentials !== undefined ? { headers: credentials } : {}) };
  return JSON.stringify(form.name.trim() ? { mcpServers: { [form.name]: config } } : config, null, 2);
}

export function mcpJsonForm(text: string, fallbackName = "", fallbackEnabled = true): { form: McpFormFields; enabled: boolean } {
  const failure = "This JSON cannot be shown in the form without losing options. Keep editing it in JSON.";
  let value: unknown;
  try { value = parseMcpJson(text); } catch (error) { throw new Error(jsonFailure(error, "Fix the JSON before switching to the form. Your JSON has been kept.")); }
  if (!value || Array.isArray(value) || typeof value !== "object") throw new Error(failure);
  let object = value as Record<string, unknown>;
  if (Object.keys(object).length === 1) {
    const wrapped = object.mcpServers ?? object.mcp_servers ?? object.servers;
    if (wrapped !== undefined) object = stringObject(wrapped, failure);
    else if (object.mcp !== undefined) {
      const mcp = stringObject(object.mcp, failure);
      if (Object.keys(mcp).length !== 1 || mcp.servers === undefined) throw new Error(failure);
      object = stringObject(mcp.servers, failure);
    }
  }
  let name = fallbackName;
  if (!("command" in object || "url" in object || "serverUrl" in object)) {
    const entries = Object.entries(object);
    if (entries.length !== 1) throw new Error("Choose one server before switching to the form. Your JSON has been kept.");
    name = entries[0][0];
    object = stringObject(entries[0][1], failure);
  } else if (object.name !== undefined) {
    if (typeof object.name !== "string") throw new Error(failure);
    name = object.name;
  }
  const allowed = ["name", "command", "args", "url", "serverUrl", "type", "transport", "env", "headers", "http_headers", "enabled", "disabled"];
  if (Object.keys(object).some(key => !allowed.includes(key))) throw new Error(failure);
  if (("type" in object && "transport" in object) || ("url" in object && "serverUrl" in object)
      || ("headers" in object && "http_headers" in object) || ("enabled" in object && "disabled" in object)) throw new Error(failure);
  const explicitTransport = object.type ?? object.transport;
  const transport = explicitTransport ?? (object.command !== undefined ? "stdio" : "http");
  if (!["stdio", "http", "streamable-http", "streamable_http"].includes(transport as string)) throw new Error(failure);
  const kind = transport === "stdio" ? "stdio" : "http";
  if ((kind === "stdio" && (object.url !== undefined || object.serverUrl !== undefined || object.headers !== undefined || object.http_headers !== undefined))
      || (kind === "http" && (object.command !== undefined || object.args !== undefined || object.env !== undefined))) throw new Error(failure);
  const command = object.command ?? "";
  const url = object.url ?? object.serverUrl ?? "";
  const args = object.args ?? [];
  if (typeof command !== "string" || typeof url !== "string" || !Array.isArray(args) || args.some(arg => typeof arg !== "string")) throw new Error(failure);
  if ((object.enabled !== undefined && typeof object.enabled !== "boolean") || (object.disabled !== undefined && typeof object.disabled !== "boolean")) throw new Error(failure);
  const env = object.env === undefined ? undefined : stringMap(object.env, "Environment variables");
  const headersValue = object.headers ?? object.http_headers;
  const headers = headersValue === undefined ? undefined : stringMap(headersValue, "HTTP headers");
  return { form: { name, transport: kind, command, url, argsText: JSON.stringify(args, null, 2),
    envText: env === undefined ? "" : JSON.stringify(env, null, 2), headersText: headers === undefined ? "" : JSON.stringify(headers, null, 2) },
  enabled: object.enabled as boolean | undefined ?? (object.disabled === undefined ? fallbackEnabled : !object.disabled) };
}

function stringObject(value: unknown, message: string): Record<string, unknown> {
  if (!value || Array.isArray(value) || typeof value !== "object") throw new Error(message);
  return value as Record<string, unknown>;
}

function singleJsonDefinition(root: unknown): Record<string, unknown> {
  const message = "Use valid JSON for one server before changing its enabled setting.";
  let object = stringObject(root, message);
  if (Object.keys(object).length === 1) {
    const wrapped = object.mcpServers ?? object.mcp_servers ?? object.servers;
    if (wrapped !== undefined) object = stringObject(wrapped, message);
    else if (object.mcp !== undefined) {
      const mcp = stringObject(object.mcp, message);
      if (Object.keys(mcp).length !== 1 || mcp.servers === undefined) throw new Error(message);
      object = stringObject(mcp.servers, message);
    }
  }
  if (!("command" in object || "url" in object || "serverUrl" in object)) {
    const entries = Object.values(object);
    if (entries.length !== 1) throw new Error(message);
    object = stringObject(entries[0], message);
  }
  return object;
}

export function mcpJsonEnabled(text: string): boolean | undefined {
  try {
    const config = singleJsonDefinition(parseMcpJson(text));
    if (typeof config.enabled === "boolean" && config.disabled === undefined) return config.enabled;
    if (typeof config.disabled === "boolean" && config.enabled === undefined) return !config.disabled;
  } catch { /* Incomplete JSON stays editable; the backend validates on save. */ }
  return undefined;
}

export function setMcpJsonEnabled(text: string, enabled: boolean): string {
  let root: unknown;
  try { root = parseMcpJson(text); } catch (error) { throw new Error(jsonFailure(error, "Fix the JSON before changing its enabled setting.")); }
  const config = singleJsonDefinition(root);
  delete config.disabled;
  config.enabled = enabled;
  return JSON.stringify(root, null, 2);
}

export function mcpEditorJson(existing?: McpServer): string {
  if (!existing) return '{\n  "mcpServers": {\n    "My tools": {\n      "url": ""\n    }\n  }\n}';
  const configuration = existing.transport === "stdio"
    ? { command: existing.command ?? "", args: existing.args ?? [] }
    : { url: existing.url ?? "" };
  // Secrets are intentionally absent. Omitted env/headers retain saved values.
  return JSON.stringify({ mcpServers: { [existing.name]: configuration } }, null, 2);
}

export function formatMcpJson(value: string): { json: string; error?: undefined } | { error: string; json?: undefined } {
  try {
    return { json: JSON.stringify(parseMcpJson(value), null, 2) };
  } catch (error) {
    // JSON.parse errors can quote credentials from the pasted text.
    return { error: jsonFailure(error, INVALID_JSON) };
  }
}

export function importableMcpKeys(preview: McpImportPreview): string[] {
  return preview.servers.filter(server => !server.error && !server.alreadyAdded).map(server => server.key);
}

export function completedMcpKeys(preview: McpImportPreview, result: McpImportResult): Set<string> {
  const savedNames = new Set(result.saved.map(server => server.name.toLowerCase()));
  return new Set([
    ...result.skipped.map(server => server.key),
    ...preview.servers.filter(server => savedNames.has(server.name.toLowerCase())).map(server => server.key),
  ]);
}

export function missingMcpInputs(preview: McpImportPreview | null, selected: Set<string>, values: Record<string, Record<string, string>>): boolean {
  return !!preview?.servers.some(server => selected.has(server.key)
    && server.inputs?.some(input => !values[server.key]?.[input.key]?.trim()));
}

export function selectedMcpInputValues(preview: McpImportPreview, selected: Set<string>, values: Record<string, Record<string, string>>): Record<string, Record<string, string>> {
  return Object.fromEntries(preview.servers.filter(server => selected.has(server.key) && server.inputs?.length)
    .map(server => [server.key, Object.fromEntries(server.inputs!.map(input => [input.key, values[server.key]?.[input.key] ?? ""]))]));
}
