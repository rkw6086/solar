import type { McpServer } from "../types";
import { parseMcpJson } from "./mcpSetupHelpers.ts";

function object(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

// Browser-only preview. Native saves always use the Rust validator and private
// credential store; this adapter intentionally never retains credential values.
export function previewMcpJson(json: string, existing: McpServer | undefined, defaultName?: string, enabled?: boolean): McpServer {
  if (json.length > 256 * 1024) throw new Error("This configuration is too large.");
  let parsed: unknown;
  try { parsed = parseMcpJson(json); } catch { throw new Error("Check the JSON syntax and remove any duplicate fields before saving."); }
  if (!object(parsed)) throw new Error("Use a JSON object for the server configuration.");
  let definition: Record<string, unknown>;
  let name: string;
  if ("command" in parsed || "url" in parsed || "serverUrl" in parsed) {
    definition = parsed;
    name = typeof parsed.name === "string" ? parsed.name : defaultName || existing?.name || "MCP server";
  } else {
    const wrapped = parsed.mcpServers ?? parsed.mcp_servers ?? parsed.servers ?? (object(parsed.mcp) ? parsed.mcp.servers : undefined) ?? parsed;
    if (!object(wrapped) || Object.keys(wrapped).length !== 1) throw new Error("Add one server at a time, or use Import to select several.");
    const entry = Object.entries(wrapped)[0];
    name = entry[0];
    if (!object(entry[1])) throw new Error("The server configuration must be an object.");
    definition = entry[1];
  }
  if (!name.trim() || name.length > 100) throw new Error("Enter a server name between 1 and 100 characters.");
  const command = definition.command;
  const url = definition.url ?? definition.serverUrl;
  if (Boolean(command) === Boolean(url)) throw new Error("Specify either a local command or a server URL.");
  if (command !== undefined && (typeof command !== "string" || !command.trim())) throw new Error("Enter a valid local command.");
  if (url !== undefined) {
    if (typeof url !== "string") throw new Error("Enter a valid server URL.");
    let location: URL;
    try { location = new URL(url); } catch { throw new Error("Enter a valid server URL."); }
    const credentialFields = ["token", "access_token", "api_key", "apikey", "password", "secret", "authorization"];
    if (!["http:", "https:"].includes(location.protocol) || location.username || location.password
        || location.hash || [...location.searchParams.keys()].some(key => credentialFields.includes(key.toLowerCase()))) {
      throw new Error("Use an HTTP or HTTPS URL without a fragment and put credentials in headers.");
    }
  }
  const args = definition.args ?? [];
  if (!Array.isArray(args) || args.some(value => typeof value !== "string")) throw new Error("Arguments must be an array of strings.");
  for (const key of ["env", "headers"]) {
    if (definition[key] !== undefined && (!object(definition[key]) || Object.values(definition[key]).some(value => typeof value !== "string"))) {
      throw new Error("Environment variables and headers must contain string values.");
    }
  }
  if ((definition.enabled !== undefined && typeof definition.enabled !== "boolean")
      || (definition.disabled !== undefined && typeof definition.disabled !== "boolean")
      || (definition.enabled !== undefined && definition.disabled !== undefined)) {
    throw new Error("Use either enabled or disabled with a true or false value.");
  }
  return {
    id: existing?.id ?? crypto.randomUUID(), name: name.trim(), transport: command ? "stdio" : "http",
    ...(command ? { command: command as string, args: args as string[] } : { url: url as string }),
    enabled: enabled ?? (typeof definition.enabled === "boolean" ? definition.enabled
      : typeof definition.disabled === "boolean" ? !definition.disabled : existing?.enabled ?? true),
    connected: false, hasCredentials: false,
  };
}

export function mcpConnectionSummary(server: McpServer): string {
  if (server.transport === "stdio") return `Local server · ${(server.command || "command").split(/[\\/]/).pop()}`;
  try { return `Online server · ${new URL(server.url || "").hostname}`; }
  catch { return "Online server"; }
}

function remoteMcpUrl(server: Pick<McpServer, "transport" | "url">): URL | undefined {
  if (server.transport !== "http" || !server.url) return undefined;
  try { return new URL(server.url); }
  catch { return undefined; }
}

export function supportsMcpBrowserSignIn(server: Pick<McpServer, "transport" | "url">): boolean {
  return remoteMcpUrl(server)?.protocol === "https:";
}

export function isFigmaRemoteMcp(server: Pick<McpServer, "transport" | "url">): boolean {
  return remoteMcpUrl(server)?.origin === "https://mcp.figma.com";
}
