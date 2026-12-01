export interface UpdateState {
  status: "idle" | "checking" | "upToDate" | "available" | "downloading" | "installing" | "error" | "disabled";
  channel: "release" | "beta" | "development";
  currentVersion: string;
  currentCommit: string | null;
  version?: string | null;
  commit?: string | null;
  notes?: string | null;
  releaseUrl?: string | null;
  progress?: number | null;
  message?: string | null;
  updateId?: string | null;
  restartRequired: boolean;
  manualRecovery?: boolean;
}

export function updateChannelLabel(channel: UpdateState["channel"]) {
  return channel === "release" ? "Tagged releases" : channel === "beta" ? "Beta" : "Development build";
}

export function safeUpdateReleaseUrl(value?: string | null) {
  if (!value) return null;
  try {
    const url = new URL(value);
    return url.origin === "https://github.com" && !url.username && !url.password && !url.search && !url.hash
      && /^\/rkw6086\/solar\/releases\/(?:latest|tag\/(?:beta|\d+\.\d+\.\d+))$/.test(url.pathname)
      ? url.href : null;
  } catch {
    return null;
  }
}

export function updateProgress(progress?: number | null) {
  return typeof progress === "number" && Number.isFinite(progress)
    ? Math.round(Math.max(0, Math.min(1, progress)) * 100)
    : null;
}

export function hasAvailableUpdate(state: UpdateState) {
  return state.restartRequired || Boolean(state.updateId && state.version && ["available", "downloading", "installing", "error"].includes(state.status));
}

export function shouldAnnounceUpdate(state: UpdateState, shown: ReadonlySet<string>, blocked: boolean) {
  return !blocked && state.status === "available" && hasAvailableUpdate(state) && !shown.has(state.updateId!);
}

export function updateStatusText(state: UpdateState) {
  if (state.manualRecovery) return state.message || "Reinstall Solar from Releases to restore the app. Your saved data is unchanged.";
  if (state.restartRequired && state.status === "installing") return "Restarting Solar…";
  switch (state.status) {
    case "checking": return "Checking for updates…";
    case "upToDate": return "You’re up to date.";
    case "available": return state.channel === "beta" ? "A new beta is ready." : `Solar ${state.version} is ready.`;
    case "downloading": return "Downloading and checking your update…";
    case "installing": return "Installing your update. Solar will restart shortly…";
    case "error": return state.message || "Couldn’t finish the update. Please try again.";
    case "disabled": return state.message || "Updates are available in installed release builds.";
    default: return "Solar checks for updates automatically. You can check now, too.";
  }
}
