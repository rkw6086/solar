import { useCallback, useEffect, useState } from "react";
import { api, native } from "../api";
import { errorText } from "../types";

export interface RelayProfile {
  id: string;
  url: string;
  name?: string;
  paired: boolean;
  role?: "owner" | "client" | "sprite";
  state: string;
}

const profilesChanged = "solar:relay-profiles-changed";

export function refreshRelayProfiles() {
  window.dispatchEvent(new Event(profilesChanged));
}

export function useRelayProfiles() {
  const [profiles, setProfiles] = useState<RelayProfile[]>([]);
  const [error, setError] = useState("");
  const [loaded, setLoaded] = useState(!native);
  const [revision, setRevision] = useState(0);
  const refresh = useCallback(() => setRevision(value => value + 1), []);
  useEffect(() => {
    if (!native) return;
    let current = true;
    let timeout: ReturnType<typeof setTimeout>;
    async function load() {
      try {
        const profiles = await api<RelayProfile[]>("relay_connections");
        if (current) { setProfiles(profiles ?? []); setError(""); }
      } catch (failure) { if (current) setError(errorText(failure)); }
      finally { if (current) { setLoaded(true); timeout = setTimeout(() => void load(), 15000); } }
    }
    window.addEventListener(profilesChanged, refresh);
    void load();
    return () => { current = false; clearTimeout(timeout); window.removeEventListener(profilesChanged, refresh); };
  }, [refresh, revision]);
  return { profiles, error, loaded, refresh };
}
