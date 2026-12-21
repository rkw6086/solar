import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { lazy, Suspense, useEffect, useState } from "react";
import type { TerminalDirectory } from "./terminalSession";

const TerminalPanel = lazy(() => import("./TerminalPanel"));

type ViewerOptions = {
  name: string;
  hostId?: string;
  hostName?: string;
  spriteId: string;
  kind: "terminal";
  directory: TerminalDirectory;
};

export function openViewer(options: ViewerOptions) {
  return invoke<void>("open_viewer", { options });
}

// The native window owns its target. Changing chats or hiding the launcher
// must not redirect a live shell or its input to another Sprite.
export function ViewerWindow() {
  const [options, setOptions] = useState<ViewerOptions>();
  const [error, setError] = useState(false);
  useEffect(() => {
    let mounted = true;
    invoke<ViewerOptions>("viewer_options").then(
      info => { if (mounted) setOptions(info); },
      () => { if (mounted) setError(true); },
    );
    return () => { mounted = false; };
  }, []);

  function close() {
    void getCurrentWindow().destroy().catch(() => setError(true));
  }

  if (error || (options && options.kind !== "terminal")) return <div className="global-error" role="alert">
    Solar couldn’t open this session. Close the window and try again from the Sprite’s chat.
    <button type="button" className="button" onClick={close}>Close</button>
  </div>;
  if (!options) return <div className="startup-black" aria-label="Opening terminal" aria-busy="true" />;
  const { name, spriteId, hostId, hostName } = options;
  return <Suspense fallback={<div className="startup-black" aria-label="Opening terminal" aria-busy="true" />}>
    <TerminalPanel standalone name={name} spriteId={spriteId} hostId={hostId}
      location={hostId ? hostName || "Remote host" : "This computer"} directory={options.directory} onClose={close} />
  </Suspense>;
}
