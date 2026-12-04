import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import type { McpServer } from "../../src/types";

function expect(condition: unknown, message: string) { if (!condition) throw new Error(message); }
const settle = () => new Promise<void>(resolve => setTimeout(resolve, 0));

async function check() {
  const calls: { command: string; args: Record<string, unknown> }[] = [];
  let request: { resolve: (n: number) => void; reject: (error: Error) => void } | undefined;
  Object.assign(window, {
    isTauri: true,
    __TAURI_INTERNALS__: {
      invoke(command: string, args: Record<string, unknown>) {
        calls.push({ command, args });
        if (command === "report_frontend_event") return Promise.resolve();
        return new Promise<number>((resolve, reject) => { request = { resolve, reject }; });
      },
    },
  });
  const { McpConnectionCard } = await import("../../src/components/McpConnectionCard");
  const root = createRoot(document.getElementById("root")!);
  const remote: McpServer = {
    id: "figma", name: "Figma", transport: "http", url: "https://mcp.figma.com/mcp", enabled: true,
  };
  let refreshed = 0;
  const render = (server: McpServer) => flushSync(() => root.render(<McpConnectionCard server={server}
    onConnected={async () => { refreshed++; }} onEdit={() => {}} onRemove={() => {}} />));
  const text = () => document.getElementById("root")!.textContent;
  const button = (label: string) => [...document.querySelectorAll("button")].find(item => item.textContent === label);
  render(remote);
  expect(calls.length === 0 && text()?.includes("clients in its catalog"), "Figma card opened sign-in automatically or omitted catalog eligibility");
  const signIn = button("Sign in with browser")!;
  flushSync(() => signIn.click());
  expect(calls[0]?.command === "connect_mcp_oauth" && calls[0].args.id === "figma", "Browser sign-in did not call the native OAuth command");
  expect(button("Connect")?.disabled && button("Signing in…")?.disabled &&
    document.querySelector('[role="status"]')?.textContent?.includes("Approve access"),
    "Waiting state did not prevent competing actions or explain the browser step");
  request!.reject(new Error("The service declined authorization."));
  await settle();
  expect(document.querySelector('[role="alert"]')?.textContent === "The service declined authorization." &&
    !button("Sign in with browser")?.disabled, "Failed authorization did not offer a retry");
  flushSync(() => button("Sign in with browser")!.click());
  request!.resolve(3);
  await settle();
  render({ ...remote, oauthConnected: true, connected: true });
  expect(refreshed === 1 && button("Sign in again") && button("Reconnect"), "Successful sign-in did not refresh or allow reconnect");
  flushSync(() => button("Reconnect")!.click());
  expect(calls.at(-1)?.command === "connect_mcp", "Ordinary reconnect did not reuse the normal connection path");
  request!.resolve(3);
  await settle();
  render({ ...remote, url: "http://127.0.0.1:3845/mcp" });
  expect(button("Connect") && !button("Sign in with browser") && !text()?.includes("clients in its catalog"),
    "The Desktop MCP endpoint was treated as hosted OAuth");
}

void check().then(
  () => { document.body.dataset.testResult = "passed"; },
  error => { document.body.dataset.testResult = String(error); },
);
