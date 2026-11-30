export interface McpPresetField {
  key: string;
  label: string;
  placeholder: string;
  required: boolean;
  secret: boolean;
  help?: string;
}

export interface McpPreset {
  id: string;
  name: string;
  description: string;
  requirement: string;
  fields: McpPresetField[];
  url: string;
}

// Maintained connection recipes from the projects' own documentation. Choosing
// a recipe only prepares configuration; connecting remains an explicit action.
export const MCP_PRESETS: McpPreset[] = [
  {
    id: "github", name: "GitHub", description: "Work with repositories, issues, and pull requests.",
    requirement: "Requires a GitHub personal access token for the repositories you want to use.",
    fields: [{ key: "token", label: "GitHub access token", placeholder: "Paste your access token", required: true, secret: true,
      help: "Use a token with access only to the repositories and actions you need." }],
    url: "https://github.com/github/github-mcp-server",
  },
  {
    id: "playwright", name: "Browser automation", description: "Let your Sprites browse and test websites with Playwright.",
    requirement: "Requires Node.js and Chrome on macOS or Linux. Uses a separate, temporary browser session.",
    fields: [], url: "https://github.com/microsoft/playwright-mcp",
  },
  {
    id: "context7", name: "Documentation search", description: "Find current software documentation with Context7.",
    requirement: "An API key is optional and provides higher usage limits.",
    fields: [{ key: "token", label: "Context7 API key", placeholder: "Optional API key", required: false, secret: true }],
    url: "https://github.com/upstash/context7",
  },
];

export function presetJson(id: string, values: Record<string, string> = {}): string {
  const preset = MCP_PRESETS.find(item => item.id === id);
  if (!preset) throw new Error("Choose one of the available connections.");
  let token = (values.token ?? "").trim().replace(/^Bearer\s+/i, "");
  if (token.length > 8192 || /[\r\n\0]/.test(token)) throw new Error("Enter a valid access token on one line.");
  if (preset.fields.some(field => field.required) && !token) throw new Error("Enter the access token to continue.");
  const server = id === "playwright"
    ? { command: "npx", args: ["-y", "@playwright/mcp@latest", "--isolated"] }
    : { url: id === "github" ? "https://api.githubcopilot.com/mcp/" : "https://mcp.context7.com/mcp",
      ...(token ? { headers: { Authorization: `Bearer ${token}` } } : {}) };
  return JSON.stringify({ mcpServers: { [preset.name]: server } }, null, 2);
}
