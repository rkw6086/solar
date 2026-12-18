import { useEffect, useRef, useState } from "react";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { LockKeyhole, Terminal as TerminalIcon, X } from "lucide-react";
import { useDialogFocus } from "./useDialogFocus";
import { useViewerClose } from "./useViewerClose";
import { connectTerminal, type TerminalDirectory, type TerminalStatus } from "./terminalSession";
import "@xterm/xterm/css/xterm.css";
import "./terminalPanel.css";

const statusText: Record<TerminalStatus, string> = {
  connecting: "Connecting…",
  live: "Connected",
  ended: "Shell closed",
  unavailable: "Couldn’t start the shell. Check the Sprite’s access and the starting folder.",
  expired: "Session ended after 10 minutes without input.",
  disconnected: "Disconnected. Check the host before repeating a command.",
};

const keys = [
  ["Ctrl+C", "\x03"], ["Esc", "\x1b"], ["Tab", "\t"],
  ["←", "\x1b[D"], ["↑", "\x1b[A"], ["↓", "\x1b[B"], ["→", "\x1b[C"],
] as const;

// Never forward onData. It also carries replies to queries from the host.
// Keyboard keys come from onKey. A phone IME may only commit text or composition events.
function listenForInput(terminal: Terminal, send: (text: string) => void) {
  terminal.onKey(({ key, domEvent }) => {
    // Some printable keys arrive via keypress. Suppress the browser's matching
    // insertText, which would otherwise send those characters a second time.
    domEvent.preventDefault();
    send(key);
  });
  const input = terminal.textarea!;
  input.setAttribute("aria-label", "Terminal input");
  input.setAttribute("autocorrect", "off");
  input.setAttribute("autocomplete", "off");
  input.setAttribute("autocapitalize", "off");
  input.spellcheck = false;
  input.addEventListener("compositionend", event => send(event.data));
  input.addEventListener("input", event => {
    if (!(event instanceof InputEvent) || event.isComposing) return;
    if (event.inputType === "insertText" && event.data) send(event.data);
    else if (event.inputType === "deleteContentBackward") send("\x7f");
    else if (event.inputType === "insertLineBreak") send("\r");
  });
  input.addEventListener("paste", event => {
    event.preventDefault();
    event.stopImmediatePropagation();
    const text = event.clipboardData?.getData("text/plain").replace(/\r?\n/g, "\r");
    if (text) send(terminal.modes.bracketedPasteMode ? "\x1b[200~" + text + "\x1b[201~" : text);
  }, true);
}

export default function TerminalPanel({ name, location, hostId, spriteId, mobile = false, standalone, directory, onClose }: {
  name: string; location: string; hostId?: string; spriteId: string; mobile?: boolean; standalone?: boolean;
  directory: TerminalDirectory; onClose: () => void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const mount = useRef<HTMLDivElement>(null);
  const sendKey = useRef<(key: string) => void>(() => {});
  const session = useRef<ReturnType<typeof connectTerminal> | null>(null);
  const closing = useRef(false);
  const [finishing, setFinishing] = useState(false);
  const [status, setStatus] = useState<TerminalStatus>("connecting");
  const [warning, setWarning] = useState("");

  async function dismiss() {
    if (closing.current) return;
    if (!standalone) return onClose();
    closing.current = true;
    setFinishing(true);
    await session.current?.close();
    onClose();
  }
  useDialogFocus(panel, standalone ? undefined : dismiss);
  useViewerClose(standalone, dismiss);

  useEffect(() => {
    const element = mount.current!;
    const terminal = new Terminal({
      fontSize: mobile ? 13 : 14, lineHeight: 1.18,
      fontFamily: "ui-monospace, Menlo, Consolas, monospace",
      theme: { background: "#0e1418", foreground: "#e2e9e6", cursor: "#ffc877", selectionBackground: "#3c5364" },
      logLevel: "off", disableStdin: true, scrollback: 1000,
      linkHandler: { activate() {} }, windowOptions: {},
    });
    // Ignore title, hyperlink, clipboard, notification and window manipulation instructions.
    for (const code of [0, 1, 2, 8, 9, 52, 777]) terminal.parser.registerOscHandler(code, () => true);
    terminal.parser.registerCsiHandler({ final: "t" }, () => true);
    const fit = new FitAddon();
    terminal.loadAddon(fit);
    terminal.open(element);
    function measure() {
      const size = fit.proposeDimensions();
      if (size) terminal.resize(Math.max(20, Math.min(240, size.cols)), Math.max(5, Math.min(100, size.rows)));
    }
    measure();
    const connection = connectTerminal({ hostId, spriteId, directory }, {
      size: () => ({ cols: terminal.cols, rows: terminal.rows }),
      output: bytes => terminal.write(bytes),
      status: next => {
        terminal.options.disableStdin = next !== "live";
        terminal.options.cursorBlink = next === "live";
        setStatus(next);
        if (next === "live") terminal.focus();
      },
      warning: setWarning,
    });
    session.current = connection;
    listenForInput(terminal, connection.send);
    sendKey.current = key => { connection.send(key); terminal.focus(); };
    const observer = new ResizeObserver(() => {
      const { cols, rows } = terminal;
      measure();
      if (cols !== terminal.cols || rows !== terminal.rows) connection.resize();
    });
    observer.observe(element);
    const disconnect = () => {
      void connection.close();
      setStatus(current => current === "live" || current === "connecting" ? "disconnected" : current);
    };
    window.addEventListener("pagehide", disconnect);
    return () => {
      window.removeEventListener("pagehide", disconnect);
      observer.disconnect();
      session.current = null;
      void connection.close();
      terminal.dispose();
    };
  }, [hostId, spriteId, mobile, directory]);

  return <div className={standalone ? "terminal-window" : "modal-backdrop terminal-backdrop"}>
    <div className={standalone ? "terminal-panel" : "modal terminal-panel"} role={standalone ? "main" : "dialog"}
      aria-label={hostId ? "Remote terminal" : "Local terminal"} aria-modal={standalone ? undefined : true} ref={panel} tabIndex={-1}>
      <header>
        <TerminalIcon size={20} aria-hidden="true" />
        <div>
          <h2>{name} · Terminal</h2>
          <p>{location}</p>
        </div>
        <button type="button" className="icon-button" aria-label="Close terminal" disabled={finishing} onClick={dismiss}><X size={19} /></button>
      </header>
      <div className="terminal-status" role="status">
        <LockKeyhole size={13} aria-hidden="true" />
        <span>{finishing ? "Closing terminal…" : statusText[status]}</span>
        {!finishing && status === "live" && <span>{hostId ? "Host" : "Local"} shell · Outside chat</span>}
      </div>
      {warning && <div className="terminal-warning" role="alert"><span>{warning}</span>
        <button className="icon-button" type="button" aria-label="Dismiss terminal warning" onClick={() => setWarning("")}>
          <X size={15} />
        </button>
      </div>}
      <div className="terminal-screen" ref={mount} />
      {mobile && <div className="terminal-keys" role="group" aria-label="Terminal keys">
        {keys.map(([label, sequence]) => <button type="button" key={label} disabled={status !== "live"}
          onMouseDown={event => event.preventDefault()} onClick={() => sendKey.current(sequence)}>{label}</button>)}
      </div>}
    </div>
  </div>;
}
