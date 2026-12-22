import type { api } from "../api";
import type { Provider } from "../types";

type LoginStart = {
  userCode?: string;
  verificationUrl?: string;
  openFailed?: boolean;
};
type LoginStatus = { pending: boolean; connected: boolean; message?: string };

export type LoginProgress =
  | { phase: "starting" | "cancelling" | "discovering" }
  | ({ phase: "pending" } & LoginStart)
  | { phase: "error"; message: string };

export async function connectSubscription(
  provider: Provider,
  invoke: typeof api,
  signal: AbortSignal,
  update: (progress: LoginProgress) => void,
) {
  const providerId = provider.id;
  // The device authorization request can take longer than our first poll.
  // Keep the browser URL and any callback state out of React state.
  const { userCode, verificationUrl, openFailed } = await invoke<LoginStart>("start_login", { providerId });
  if (signal.aborted) return;
  update({ phase: "pending", userCode, verificationUrl, openFailed });
  for (;;) {
    await new Promise(resolve => setTimeout(resolve, 1500));
    if (signal.aborted) return;
    const status = await invoke<LoginStatus>("login_status", { providerId });
    if (signal.aborted) return;
    if (status.pending) continue;
    if (!status.connected) throw new Error(status.message || "Sign-in did not complete. Try again.");
    break;
  }

  // Existing model IDs can be custom picks. Never replace them automatically.
  if (provider.kind === "supergrok" && !provider.models.length) {
    update({ phase: "discovering" });
    try {
      const models = await invoke<string[]>("discover_models", { id: providerId });
      if (!models.length) throw new Error("No models were listed. Try Discover models again or enter a model ID in the connection settings.");
    } catch (failure) {
      const message = failure instanceof Error ? failure.message : String(failure);
      throw new Error(`Signed in to xAI. ${message}`);
    }
  }
}
