import { useEffect, useLayoutEffect, useRef } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";

/** Keep the webview alive until the terminal or browser has released its session. */
export function useViewerClose(standalone: boolean | undefined, dismiss: () => void) {
  const latest = useRef(dismiss);
  useLayoutEffect(() => { latest.current = dismiss; }, [dismiss]);

  useEffect(() => {
    if (!standalone) return;
    let active = true;
    const listener = getCurrentWindow().onCloseRequested(event => {
      event.preventDefault();
      if (active) latest.current();
    }).catch(() => {
      // Do not leave a live session in a window whose close we cannot observe.
      if (active) latest.current();
    });
    return () => {
      active = false;
      void listener.then(stop => stop?.()).catch(() => {});
    };
  }, [standalone]);
}
