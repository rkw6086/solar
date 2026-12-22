import { useEffect, useRef, useState } from "react";
import { ArrowRight, LoaderCircle, Settings2, Unplug } from "lucide-react";
import { api } from "../api";
import { errorText, isProviderConfigured, isSubscription } from "../types";
import type { Provider } from "../types";
import { connectSubscription } from "./subscriptionLogin";
import type { LoginProgress } from "./subscriptionLogin";

// Keep pending logins alive when switching between onboarding and Connections.
export function useProviderLogins(refresh: () => Promise<void>, toast: (message: string) => void) {
  const attempts = useRef(new Map<string, AbortController>());
  const [progress, setProgress] = useState<Record<string, LoginProgress | undefined>>({});
  useEffect(() => {
    const active = attempts.current;
    return () => {
      active.forEach(attempt => attempt.abort());
      active.clear();
    };
  }, []);

  function update(id: string, value?: LoginProgress) {
    setProgress(current => ({ ...current, [id]: value }));
  }

  async function start(provider: Provider) {
    const { id } = provider;
    if (attempts.current.has(id)) return;
    const attempt = new AbortController();
    attempts.current.set(id, attempt);
    update(id, { phase: "starting" });
    try {
      await connectSubscription(provider, api, attempt.signal, state => update(id, state));
      if (attempt.signal.aborted) return;
      toast("Subscription connected.");
      update(id);
    } catch (failure) {
      if (!attempt.signal.aborted) update(id, { phase: "error", message: errorText(failure) });
    } finally {
      if (!attempt.signal.aborted) {
        attempts.current.delete(id);
        void refresh();
      }
    }
  }

  async function cancel(id: string) {
    attempts.current.get(id)?.abort();
    update(id, { phase: "cancelling" });
    try {
      await api("logout_provider", { id });
      update(id);
    } catch (failure) {
      update(id, { phase: "error", message: errorText(failure) });
    } finally {
      attempts.current.delete(id);
      void refresh();
    }
  }

  function clearError(id: string) {
    if (progress[id]?.phase === "error") update(id);
  }

  return { progress, start, cancel, clearError };
}

function DeviceVerification({ code, url, openFailed }: { code: string; url: string; openFailed?: boolean }) {
  const [failed, setFailed] = useState(openFailed);
  return <div className="provider-verification" role="status">
    {failed && <span>Solar couldn’t open your browser. Paste this link into your browser to continue.</span>}
    <span>Approve access at <a href={url} target="_blank" rel="noopener noreferrer" onClick={event => {
      event.preventDefault();
      void api("open_external_url", { url }).then(() => setFailed(false)).catch(() => setFailed(true));
    }}>{url}</a> and enter this code if asked.</span>
    <code>{code}</code>
  </div>;
}

export function ProviderActions({ provider, logins, onDiscover, onEdit, onDisconnect, busy }: {
  provider: Provider;
  logins: ReturnType<typeof useProviderLogins>;
  onDiscover: () => void;
  onEdit: () => void;
  onDisconnect?: () => void;
  busy?: boolean;
}) {
  const progress = logins.progress[provider.id];
  const pending = progress?.phase === "pending";
  const active = progress && progress.phase !== "error";
  return <div className={onDisconnect ? "button-row wrap" : "onboarding-small-actions"}>
    {active ? <>
      <span className="provider-login-progress" role="status">
        <LoaderCircle className="spin" size={13} />
        {progress.phase === "starting" ? "Opening sign-in…" : progress.phase === "cancelling" ? "Cancelling…"
          : progress.phase === "discovering" ? "Finding models…" : "Finish sign-in in your browser."}
      </span>
      {pending && !provider.connected && <button type="button" className="button button-quiet button-small"
        onClick={() => void logins.cancel(provider.id)}>Cancel sign-in</button>}
      {pending && progress.userCode && progress.verificationUrl && <DeviceVerification
        code={progress.userCode} url={progress.verificationUrl} openFailed={progress.openFailed} />}
    </> : <>
      {isSubscription(provider.kind) && !provider.connected && <button type="button"
        className="button button-primary button-small" onClick={() => void logins.start(provider)}>
        Sign in <ArrowRight size={13} />
      </button>}
      <button type="button" className="button button-secondary button-small"
        disabled={busy || !isProviderConfigured(provider)}
        onClick={() => { logins.clearError(provider.id); onDiscover(); }}>Discover models</button>
      <button type="button" className="icon-button" aria-label={`Edit ${provider.name}`}
        onClick={() => { logins.clearError(provider.id); onEdit(); }}>
        <Settings2 size={15} />
      </button>
      {provider.connected && onDisconnect && <button type="button" className="icon-button"
        aria-label={`Disconnect ${provider.name}`} onClick={() => { logins.clearError(provider.id); onDisconnect(); }}>
        <Unplug size={15} />
      </button>}
      {progress?.phase === "error" && <div className="inline-error" role="alert">{progress.message}</div>}
    </>}
  </div>;
}
