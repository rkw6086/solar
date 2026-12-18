import { StrictMode } from "react";
import { createRoot, type Root } from "react-dom/client";

type Options = { kind: string; name: string; spriteId: string; hostId?: string; approvalId?: string };

// Stand in for the second Tauri window without replacing the real viewer or
// closing the chat. Keep the desktop and phone paths in the same fixture.
export function browserViewer(callbacks: {
  open: (options: Options) => void; done: (options: Options) => void | Promise<void>; destroy: () => void;
}) {
  const host = document.createElement("div");
  document.body.appendChild(host);
  let options: Options;
  let root: Root | undefined;
  return {
    handles(command: string) {
      return ["open_viewer", "viewer_options", "viewer_done", "plugin:window|destroy"].includes(command);
    },
    async invoke(command: string, args: Record<string, any>) {
      if (command === "open_viewer") {
        options = args.options;
        callbacks.open(options);
        const { ViewerWindow } = await import("../../src/components/ViewerWindow");
        root = createRoot(host);
        root.render(<StrictMode><ViewerWindow /></StrictMode>);
      } else if (command === "viewer_options") return options;
      else if (command === "viewer_done") await callbacks.done(options);
      else if (command === "plugin:window|destroy") {
        callbacks.destroy();
        root?.unmount();
        root = undefined;
      }
    },
  };
}
