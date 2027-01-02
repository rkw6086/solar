import { isProviderConfigured } from "../types";
import type { ModelLadderView, Orbit, Provider, Task } from "../types";

export function orbitStatus(
  orbit: Orbit,
  tasks: Task[],
  providers: Provider[],
  ladder?: ModelLadderView,
): "Paused" | "Working" | "Ready" | "Needs a model" {
  if (!orbit.enabled) return "Paused";
  if (tasks.some(task => task.orbitId === orbit.id)) return "Working";
  const connected = (ladder?.entries ?? []).some(entry =>
    entry.enabled && providers.some(provider => provider.id === entry.providerId && isProviderConfigured(provider)),
  );
  return connected ? "Ready" : "Needs a model";
}
