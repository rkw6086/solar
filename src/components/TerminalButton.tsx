import { lazy, Suspense, useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { Check, Folder, House, Terminal } from "lucide-react";
import { native } from "../api";
import type { TerminalDirectory } from "./terminalSession";
import { Modal } from "./Modal";
import { useMobileDialogHistory } from "./mobileNavigation";
import { openViewer } from "./ViewerWindow";
import "./terminalButton.css";

const TerminalPanel = lazy(() => import("./TerminalPanel"));

export function TerminalButton({ name, spriteId, hostId, hostName, relayName, mobile = false, enabled = true, online = true }: {
  name: string; spriteId: string; hostId?: string; hostName?: string; relayName?: string;
  mobile?: boolean; enabled?: boolean; online?: boolean;
}) {
  const [step, setStep] = useState<"closed" | "setup" | "shell">("closed");
  const [directory, setDirectory] = useState<TerminalDirectory>("workspace");
  const [opening, setOpening] = useState(false);
  const [failed, setFailed] = useState(false);
  const open = step !== "closed";
  const close = useMobileDialogHistory(open && mobile, () => setStep("closed"));
  useEffect(() => {
    if (open && (!enabled || !online)) close();
  }, [open, enabled, online, close]);
  if (!enabled) return null;

  const location = hostId ? [hostName || "Remote host", relayName].filter(Boolean).join(" · ") : "This computer";
  async function start() {
    if (!native || mobile) {
      setStep("shell");
      return;
    }
    setOpening(true);
    setFailed(false);
    try {
      await openViewer({ kind: "terminal", name, spriteId, hostId, hostName, directory });
      close();
    } catch {
      setFailed(true);
    } finally {
      setOpening(false);
    }
  }

  return <>
    <button type="button" className="icon-button terminal-button" title="Terminal" aria-label="Terminal"
      aria-haspopup="dialog" disabled={!online || opening} onClick={() => { setDirectory("workspace"); setFailed(false); setStep("setup"); }}>
      <Terminal size={17} aria-hidden="true" />
    </button>
    {open && online && createPortal(step === "setup"
      ? <Modal title={hostId ? "Remote terminal" : "Local terminal"} subtitle={name + " · " + location}
          onClose={() => close()} dismissible={!opening}>
        <div className="terminal-setup">
          <p>Choose a starting folder. {hostId
            ? "Commands run on the remote host under its user account. My home opens that account’s home folder."
            : "Commands run as your user on this computer. Your home folder stays the same in either location."}</p>
          <div role="group" aria-label="Starting folder">
            {(["workspace", "home"] as const).map(value =>
              <button type="button" key={value} disabled={opening} aria-pressed={directory === value} onClick={() => setDirectory(value)}>
                {value === "workspace" ? <Folder size={17} /> : <House size={17} />}
                {value === "workspace" ? "Sprite workspace" : "My home"}
                {directory === value && <Check size={16} aria-hidden="true" />}
              </button>)}
          </div>
          {failed && <p role="alert">Couldn’t open the terminal window. Please try again.</p>}
          <div className="button-row">
            <button type="button" className="button button-quiet" disabled={opening} onClick={() => close()}>Cancel</button>
            <button type="button" className="button button-primary" disabled={opening} onClick={start}>
              {opening ? "Opening…" : "Open terminal"}
            </button>
          </div>
        </div>
      </Modal>
      : <Suspense fallback={<Modal title="Opening terminal…" onClose={() => close()}>{null}</Modal>}>
          <TerminalPanel name={name} location={location} hostId={hostId} spriteId={spriteId} directory={directory}
            mobile={mobile} onClose={() => close()} />
        </Suspense>, (mobile && document.querySelector(".mobile-companion")) || document.body)}
  </>;
}
