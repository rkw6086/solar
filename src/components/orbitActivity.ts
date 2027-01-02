import type { Message, Orbit } from "../types";

export interface OrbitActivityGroup {
  id: string;
  direction: "sent" | "received";
  orbitName: string;
  status: string;
  messages: Message[];
}

const asked = /^Asked (.+?) to help:/;
const delegated = /^Delegated to (.+)$/;

function parseJson(value: string): Record<string, unknown> {
  try {
    const parsed = JSON.parse(value);
    return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? parsed as Record<string, unknown> : {};
  } catch {
    return {};
  }
}

function toolName(message: Message): string {
  return message.toolActivity?.name ?? "";
}

function orbitName(id: string | undefined, orbits: Pick<Orbit, "id" | "name">[], fallback = "Orbit"): string {
  return orbits.find(orbit => orbit.id === id)?.name ?? fallback;
}

function statusOf(messages: Message[]): string {
  const tool = [...messages].reverse().find(message => message.role === "tool");
  const status = tool?.toolActivity?.status;
  if (status === "running") return "In progress";
  if (status === "failed") return "Couldn’t finish";
  if (status === "denied") return "Not allowed";
  if (status === "cancelled" || status === "interrupted") return "Stopped";
  if (status === "completed") return "Complete";
  return "In progress";
}

function targetFromDelegate(message: Message, orbits: Pick<Orbit, "id" | "name">[]): string {
  const args = message.toolActivity?.arguments;
  const record = args && typeof args === "object" && !Array.isArray(args) ? args as Record<string, unknown> : {};
  const id = typeof record.orbitId === "string" ? record.orbitId : undefined;
  if (id) return orbitName(id, orbits);
  const output = parseJson(message.toolActivity?.output ?? "");
  if (typeof output.orbitId === "string") return orbitName(output.orbitId, orbits);
  return "Orbit";
}

export function orbitActivityLabel(group: OrbitActivityGroup): string {
  return group.direction === "sent"
    ? `Sent messages to ${group.orbitName}`
    : `Received messages from ${group.orbitName}`;
}

/** Collapse inter-Orbit tool and system traffic into status groups. */
export function groupOrbitActivity(messages: Message[], orbits: Pick<Orbit, "id" | "name">[], viewerOrbitId?: string): Array<Message | OrbitActivityGroup> {
  const items: Array<Message | OrbitActivityGroup> = [];
  let open: OrbitActivityGroup | undefined;

  const flush = () => {
    if (!open) return;
    open.status = statusOf(open.messages);
    items.push(open);
    open = undefined;
  };

  for (const message of messages) {
    const name = toolName(message);
    if (message.role === "tool" && (name === "orbit_delegate" || name === "task_delegate")) {
      flush();
      open = {
        id: message.id,
        direction: "sent",
        orbitName: targetFromDelegate(message, orbits),
        status: "In progress",
        messages: [message],
      };
      continue;
    }
    const askedMatch = message.role === "system" ? asked.exec(message.content) : null;
    if (askedMatch) {
      if (open && open.direction === "sent") {
        open.orbitName = askedMatch[1];
        open.messages.push(message);
      } else {
        flush();
        open = { id: message.id, direction: "sent", orbitName: askedMatch[1], status: "In progress", messages: [message] };
      }
      continue;
    }
    if (message.role === "system" && delegated.test(message.content) && message.orbitId && message.orbitId !== viewerOrbitId) {
      flush();
      open = {
        id: message.id,
        direction: "received",
        orbitName: orbitName(message.orbitId, orbits),
        status: "In progress",
        messages: [message],
      };
      continue;
    }
    if (open) {
      const sameChild = message.orbitId && orbits.some(orbit => orbit.name === open?.orbitName && orbit.id === message.orbitId);
      const continues = sameChild || message.role === "tool" || (message.role === "assistant" && message.orbitId && message.orbitId !== viewerOrbitId);
      if (continues) {
        open.messages.push(message);
        if (message.role === "tool" && (toolName(message) === "orbit_delegate" || toolName(message) === "task_delegate") && message.toolActivity?.status !== "running") {
          flush();
        }
        continue;
      }
      flush();
    }
    items.push(message);
  }
  flush();
  return items;
}

export function isOrbitActivity(item: Message | OrbitActivityGroup): item is OrbitActivityGroup {
  return "direction" in item && "orbitName" in item;
}
