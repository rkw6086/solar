import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api, native } from "../api";
import packageInfo from "../../package.json";
import { hasAvailableUpdate, shouldAnnounceUpdate } from "./updatePresentation";
import type { UpdateState } from "./updatePresentation";

// A webview session can remount the launcher. Keep “Later” effective until a new
// update is offered, without writing anything into the user's saved settings.
const shownUpdates = new Set<string>();
const initialState: UpdateState = {
  status: native ? "idle" : "disabled",
  channel: "development",
  currentVersion: packageInfo.version,
  currentCommit: null,
  restartRequired: false,
  message: native ? undefined : "Install Solar to check for and install updates. This browser is a preview.",
};

export function useUpdates(blocked: boolean) {
  const [state, setState] = useState<UpdateState>(initialState);
  const [open, setOpen] = useState(false);
  const [reviewRequested, setReviewRequested] = useState(false);
  const [visible, setVisible] = useState(() => !native && !document.hidden);
  const generation = useRef(0);
  const mounted = useRef(false);
  const stateRef = useRef(state);
  stateRef.current = state;

  useEffect(() => {
    let disposed = false;
    let cleanup: (() => void) | undefined;
    const updateVisibility = () => {
      if (native) void getCurrentWindow().isVisible().then(value => { if (!disposed) setVisible(value); }).catch(() => {});
      else setVisible(!document.hidden);
    };
    document.addEventListener("visibilitychange", updateVisibility);
    window.addEventListener("focus", updateVisibility);
    if (native) void getCurrentWindow().onFocusChanged(updateVisibility).then(unlisten => {
      if (disposed) unlisten();
      else cleanup = unlisten;
    }).catch(() => {});
    updateVisibility();
    return () => {
      disposed = true;
      cleanup?.();
      document.removeEventListener("visibilitychange", updateVisibility);
      window.removeEventListener("focus", updateVisibility);
    };
  }, [state.status, state.updateId]);

  useEffect(() => {
    mounted.current = true;
    if (!native) return () => { mounted.current = false; };
    let disposed = false;
    let cleanup: (() => void) | undefined;
    void listen<UpdateState>("solar-update", ({ payload }) => {
      if (disposed) return;
      generation.current += 1;
      setState(payload);
    }).then(async (unlisten) => {
      if (disposed) { unlisten(); return; }
      cleanup = unlisten;
      const expected = generation.current;
      try {
        const current = await api<UpdateState>("get_update_state");
        if (!disposed && generation.current === expected) setState(current);
      } catch {
        if (!disposed && generation.current === expected) setState(current => ({ ...current, status: "error", message: "Couldn’t check the update status. Please try again." }));
      }
    }).catch(() => {
      if (!disposed) setState(current => ({ ...current, status: "error", message: "Couldn’t check the update status. Please try again." }));
    });
    return () => {
      disposed = true;
      mounted.current = false;
      generation.current += 1;
      cleanup?.();
    };
  }, []);

  useEffect(() => {
    if (blocked || !visible || !hasAvailableUpdate(state)) return;
    if (state.restartRequired) {
      setOpen(true);
      return;
    }
    if (reviewRequested || shouldAnnounceUpdate(state, shownUpdates, false)) {
      shownUpdates.add(state.updateId!);
      setReviewRequested(false);
      setOpen(true);
    }
  }, [blocked, visible, state, reviewRequested]);

  const review = useCallback(() => setReviewRequested(true), []);
  const dismiss = useCallback(() => {
    if (stateRef.current.restartRequired || ["downloading", "installing"].includes(stateRef.current.status)) return;
    setReviewRequested(false);
    setOpen(false);
  }, []);

  const check = useCallback(async () => {
    if (!native || stateRef.current.restartRequired || ["checking", "downloading", "installing"].includes(stateRef.current.status)) return;
    const expected = ++generation.current;
    setState(current => ({ ...current, status: "checking", message: null }));
    try {
      const next = await api<UpdateState>("check_for_updates");
      if (!mounted.current) return;
      if (generation.current === expected) setState(next);
      if (hasAvailableUpdate(next)) setReviewRequested(true);
    } catch {
      if (mounted.current && generation.current === expected) setState(current => ({ ...current, status: "error", message: "Couldn’t check for updates. Check your connection and try again." }));
    }
  }, []);

  const install = useCallback(async () => {
    const current = stateRef.current;
    if (!native || current.restartRequired || current.manualRecovery || !current.updateId || ["checking", "downloading", "installing"].includes(current.status)) return;
    const expected = ++generation.current;
    setState(value => ({ ...value, status: "downloading", progress: null, message: null }));
    try {
      const next = await api<UpdateState>("install_update", { updateId: current.updateId });
      if (mounted.current && generation.current === expected) setState(next);
    } catch {
      if (mounted.current && generation.current === expected) setState(value => ({ ...value, status: "error", message: "Couldn’t install the update. Your current Solar is still available. Please try again." }));
    }
  }, []);

  const restart = useCallback(async () => {
    if (!native || !stateRef.current.restartRequired || stateRef.current.manualRecovery || stateRef.current.status === "installing") return;
    setState(value => ({ ...value, status: "installing", message: "Restarting Solar…" }));
    try {
      await api("restart_after_update");
    } catch {
      if (mounted.current) setState(value => ({ ...value, status: "error", message: "Couldn’t restart Solar. Quit and reopen Solar to continue." }));
    }
  }, []);

  return { state, open, review, dismiss, check, install, restart };
}

export type UpdatesController = ReturnType<typeof useUpdates>;
