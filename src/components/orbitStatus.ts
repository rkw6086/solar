import { isProviderConfigured } from "../types";
import type { Orbit, Provider, Task } from "../types";

export function orbitStatus(orbit: Orbit, tasks: Task[], providers: Provider[]): "Paused" | "Working" | "Ready" | "Needs a model" {
  if (!orbit.enabled) return "Paused";
  if (tasks.some(task => task.orbitId === orbit.id)) return "Working";
  const connected = providers.some(provider => provider.id === orbit.providerId && isProviderConfigured(provider));
  return connected ? "Ready" : "Needs a model";
}
