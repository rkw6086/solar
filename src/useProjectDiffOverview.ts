import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState } from "react";
import { api, native } from "./api";
import { errorText } from "./types";

export interface ProjectDiffRow {
  projectId: string;
  spriteId: string | null;
  additions: number;
  deletions: number;
  fileCount: number;
  truncated: boolean;
  revision?: string;
}

export interface ProjectDiffOverview {
  rows: ProjectDiffRow[];
  partial: boolean;
}

const REFRESH_INTERVAL = 4_000;

export function useProjectDiffOverview(enabled: boolean, spriteId?: string) {
  const key = enabled ? spriteId ?? "" : null;
  const [snapshot, setSnapshot] = useState<{
    key: string;
    overview: ProjectDiffOverview | null;
    error: string;
  } | null>(null);
  const refreshNow = useRef<() => void>(() => undefined);
  const refresh = useCallback(() => refreshNow.current(), []);

  useEffect(() => {
    if (key === null || !native) return;
    const snapshotKey = key;
    let disposed = false;
    let running = false;
    let pending = false;
    let timer: number | undefined;
    let unlisten: (() => void) | undefined;

    function schedule(delay: number) {
      window.clearTimeout(timer);
      if (!disposed && !document.hidden) {
        timer = window.setTimeout(() => void load(), delay);
      }
    }

    async function load() {
      if (disposed || document.hidden) return;
      if (running) {
        pending = true;
        return;
      }
      running = true;
      try {
        const overview = await api<ProjectDiffOverview>("get_project_diff_overview", { spriteId: spriteId ?? null });
        if (disposed) return;
        setSnapshot(previous => previous?.key === snapshotKey && !previous.error &&
          JSON.stringify(previous.overview) === JSON.stringify(overview) ? previous : { key: snapshotKey, overview, error: "" });
      } catch (failure) {
        const error = errorText(failure);
        if (!disposed) setSnapshot(previous => previous?.key === snapshotKey && previous.error === error ? previous : {
          key: snapshotKey,
          overview: previous?.key === snapshotKey ? previous.overview : null,
          error,
        });
      } finally {
        running = false;
        schedule(pending ? 150 : REFRESH_INTERVAL);
        pending = false;
      }
    }

    const refreshVisible = () => schedule(0);
    refreshNow.current = refreshVisible;
    document.addEventListener("visibilitychange", refreshVisible);
    void listen("solar://project-diffs", () => schedule(150))
      .then(cleanup => { if (disposed) cleanup(); else unlisten = cleanup; })
      .catch(() => undefined);
    void load();
    return () => {
      disposed = true;
      refreshNow.current = () => undefined;
      window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", refreshVisible);
      unlisten?.();
    };
  }, [key, spriteId]);

  const current = snapshot?.key === key ? snapshot : null;
  return {
    overview: current?.overview ?? null,
    loading: native && key !== null && !current,
    error: current?.error ?? "",
    refresh,
  };
}
