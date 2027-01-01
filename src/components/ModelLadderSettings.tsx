import { useState } from "react";
import { GripVertical, RefreshCw } from "lucide-react";
import { api } from "../api";
import { errorText } from "../types";
import type { Bootstrap, ModelLadderEntry, ModelLadderView } from "../types";

const statusLabel = {
  healthy: "Healthy",
  disabledToday: "Disabled today",
  unknown: "Unknown",
} as const;

function formatChecked(value?: string) {
  if (!value) return "Not checked yet";
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? value : date.toLocaleString();
}

function formatWindow(tokens: number) {
  if (tokens >= 1000) return `${Math.round(tokens / 1000)}k context`;
  return `${tokens} context`;
}

export function ModelLadderSettings({
  data,
  onChanged,
}: {
  data: Bootstrap;
  onChanged: () => Promise<void> | void;
}) {
  const ladder = data.modelLadder ?? { entries: [] };
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [dragIndex, setDragIndex] = useState<number | null>(null);

  async function save(entries: ModelLadderEntry[]) {
    setBusy(true);
    setError("");
    try {
      await api<ModelLadderView>("save_model_ladder", { entries });
      await onChanged();
    } catch (failure) {
      setError(errorText(failure));
    } finally {
      setBusy(false);
    }
  }

  async function refresh() {
    setBusy(true);
    setError("");
    try {
      await api<ModelLadderView>("refresh_model_health");
      await onChanged();
    } catch (failure) {
      setError(errorText(failure));
    } finally {
      setBusy(false);
    }
  }

  function move(from: number, to: number) {
    if (from === to || from < 0 || to < 0 || to >= ladder.entries.length) return;
    const entries = ladder.entries.map(({ providerId, model, enabled }) => ({ providerId, model, enabled }));
    const [item] = entries.splice(from, 1);
    entries.splice(to, 0, item);
    void save(entries);
  }

  return (
    <section className="settings-section" aria-labelledby="settings-models-heading">
      <div className="model-ladder-heading">
        <div>
          <h2 id="settings-models-heading">Models</h2>
          <p className="model-ladder-copy">
            Every Orbit uses this ordered list. Drag to set priority. Solar checks each enabled model once a day and falls back when a model is unavailable.
          </p>
        </div>
        <button type="button" className="button button-secondary" disabled={busy || !ladder.entries.length} onClick={() => void refresh()}>
          <RefreshCw size={14} /> Refresh health
        </button>
      </div>
      {error && <p className="form-error" role="alert">{error}</p>}
      {!ladder.entries.length ? (
        <p className="model-ladder-empty">Connect a provider and discover its models to build the ladder.</p>
      ) : (
        <ol className="model-ladder-list">
          {ladder.entries.map((entry, index) => (
            <li
              key={`${entry.providerId}:${entry.model}`}
              className={`model-ladder-row${dragIndex === index ? " is-dragging" : ""}`}
              draggable={!busy}
              onDragStart={() => setDragIndex(index)}
              onDragOver={(event) => event.preventDefault()}
              onDrop={() => {
                if (dragIndex !== null) move(dragIndex, index);
                setDragIndex(null);
              }}
              onDragEnd={() => setDragIndex(null)}
            >
              <span className="model-ladder-handle" aria-hidden="true"><GripVertical size={16} /></span>
              <span className={`model-ladder-dot status-${entry.status}`} title={statusLabel[entry.status]} />
              <div className="model-ladder-meta">
                <strong>{entry.model}</strong>
                <small>{entry.providerName} · {formatWindow(entry.contextWindow)}</small>
                <small>{statusLabel[entry.status]} · {formatChecked(entry.lastCheckedAt)}{entry.reason ? ` · ${entry.reason}` : ""}</small>
              </div>
              <button
                type="button"
                className={`switch ${entry.enabled ? "on" : ""}`}
                role="switch"
                aria-checked={entry.enabled}
                aria-label={`${entry.enabled ? "Disable" : "Enable"} ${entry.model}`}
                disabled={busy}
                onClick={() => {
                  const entries = ladder.entries.map((item, itemIndex) => ({
                    providerId: item.providerId,
                    model: item.model,
                    enabled: itemIndex === index ? !item.enabled : item.enabled,
                  }));
                  void save(entries);
                }}
              >
                <span />
              </button>
            </li>
          ))}
        </ol>
      )}
    </section>
  );
}
