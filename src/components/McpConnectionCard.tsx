import { useId, useRef, useState } from "react";
import { ExternalLink, LoaderCircle, Radio, Settings2, Trash2 } from "lucide-react";
import { api, native } from "../api";
import { errorText } from "../types";
import type { McpServer } from "../types";
import { isFigmaRemoteMcp, mcpConnectionSummary, supportsMcpBrowserSignIn } from "./mcpPreview";
import "./mcpConnectionCard.css";

const figmaGuide = "https://developers.figma.com/docs/figma-mcp-server/remote-server-installation/";
type ConnectMethod = "direct" | "browser";

export function McpConnectionCard({ server, onConnected, onEdit, onRemove }: {
  server: McpServer;
  onConnected: () => Promise<void>;
  onEdit: () => void;
  onRemove: () => void;
}) {
  const inProgress = useRef(false);
  const [connecting, setConnecting] = useState<ConnectMethod>();
  const [error, setError] = useState("");
  const nameId = useId();
  const supportsBrowser = supportsMcpBrowserSignIn(server);
  const isFigma = isFigmaRemoteMcp(server);

  async function connect(method: ConnectMethod) {
    if (inProgress.current || !server.enabled) return;
    inProgress.current = true;
    setConnecting(method);
    setError("");
    try {
      await api<number>(method === "browser" ? "connect_mcp_oauth" : "connect_mcp", { id: server.id });
      await onConnected();
    } catch (failure) {
      setError(errorText(failure));
    } finally {
      inProgress.current = false;
      setConnecting(undefined);
    }
  }

  function openFigmaGuide() {
    if (!native) {
      window.open(figmaGuide, "_blank", "noopener,noreferrer");
      return;
    }
    void api("open_external_url", { url: figmaGuide }).catch(failure => setError(errorText(failure)));
  }

  return <article className="surface-card mcp-connection-card" aria-labelledby={nameId}>
    <div className="surface-card-title">
      <Radio size={21} />
      <span className={`status-pill ${connecting ? "working" : server.connected ? "connected" : ""}`}>
        <span />
        {connecting === "browser" ? "Waiting for sign-in" : connecting === "direct" ? "Connecting"
          : server.connected ? "Connected" : server.enabled ? "Enabled" : "Disabled"}
      </span>
    </div>
    <h3 id={nameId}>{server.name}</h3>
    <p>{mcpConnectionSummary(server)}{server.oauthConnected ? " · Browser sign-in saved" : ""}</p>
    <div className="button-row">
      {supportsBrowser && <button type="button" className="button button-secondary button-small"
        disabled={!server.enabled || Boolean(connecting)} onClick={() => void connect("browser")}>
        {connecting === "browser" ? <LoaderCircle size={14} className="spin" /> : <ExternalLink size={14} />}
        {connecting === "browser" ? "Signing in…" : server.oauthConnected ? "Sign in again" : "Sign in with browser"}
      </button>}
      <button type="button" className="button button-secondary button-small"
        disabled={!server.enabled || Boolean(connecting)} onClick={() => void connect("direct")}>
        {connecting === "direct" ? "Connecting…" : server.connected ? "Reconnect" : "Connect"}
      </button>
      <button type="button" className="icon-button" aria-label={`Edit ${server.name}`}
        disabled={Boolean(connecting)} onClick={onEdit}><Settings2 size={15} /></button>
      <button type="button" className="icon-button danger-text" aria-label={`Remove ${server.name}`}
        disabled={Boolean(connecting)} onClick={onRemove}><Trash2 size={15} /></button>
    </div>
    {connecting === "browser" && <p className="mcp-connection-progress" role="status">
      Approve access in your browser, then return to Solar.
    </p>}
    {error && <div className="inline-error mcp-connection-error" role="alert">{error}</div>}
    {isFigma && <div className="mcp-connection-progress">
      <p>Figma allows hosted MCP connections from clients in its catalog.</p>
      <button type="button" className="button button-quiet button-small" onClick={openFigmaGuide}>Figma setup instructions</button>
    </div>}
  </article>;
}
