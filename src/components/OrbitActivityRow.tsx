import type { McpServer, Message } from "../types";
import { orbitActivityLabel, type OrbitActivityGroup } from "./orbitActivity";
import { ToolActivityPanel } from "./ToolActivityPanel";

export function OrbitActivityRow({ group, servers }: { group: OrbitActivityGroup; servers?: McpServer[] }) {
  return <details className="orbit-activity">
    <summary>
      <span>{orbitActivityLabel(group)}</span>
      <span className="orbit-activity-status">{group.status}</span>
    </summary>
    <div className="orbit-activity-body">
      {group.messages.map(message => <OrbitActivityLine key={message.id} message={message} servers={servers} />)}
    </div>
  </details>;
}

function OrbitActivityLine({ message, servers }: { message: Message; servers?: McpServer[] }) {
  if (message.role === "tool") return <ToolActivityPanel message={message} servers={servers} />;
  return <p className="orbit-activity-line">
    {message.content}
    <small>{message.role === "assistant" ? "Reply" : message.role === "user" ? "Request" : "Status"}</small>
  </p>;
}
