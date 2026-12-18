import { api } from "../api";

export type TerminalStatus = "connecting" | "live" | "ended" | "expired" | "unavailable" | "disconnected";
export type TerminalDirectory = "workspace" | "home";
type Size = { cols: number; rows: number };
type Action = ({ kind: "open"; directory: TerminalDirectory } & Size)
  | ({ kind: "exchange"; sessionId: string; sequence: number; cursor: number; input: string } & Size)
  | { kind: "close"; sessionId: string };
type Result = { sessionId: string; cursor: number; output: string; truncated: boolean; exited: boolean };

const maxInput = 8192;
const timeout = 30_000;
const idleLimit = 10 * 60_000;

export function connectTerminal({ hostId, spriteId, directory }: {
  hostId?: string; spriteId: string; directory: TerminalDirectory;
}, target: {
  size: () => Size;
  output: (bytes: Uint8Array) => void;
  status: (state: TerminalStatus) => void;
  warning: (message: string) => void;
}) {
  const request = (action: Action) => hostId === undefined
    ? api<Result>("local_terminal", { spriteId, action })
    : api<Result>("relay_remote_terminal", { hostId, spriteId, action });
  const pending = new Uint8Array(maxInput);
  const encoder = new TextEncoder();
  let queued = 0;
  let sessionId = "";
  let cursor = 0;
  let sequence = 1;
  let busy = false;
  let stopped = false;
  let inFlight: Promise<void> | undefined;
  let closing: Promise<void> | undefined;
  let delay = 120;
  let poll: ReturnType<typeof setTimeout>;
  let expiry: ReturnType<typeof setTimeout>;

  function closeHost() {
    if (!sessionId) return;
    closing = request({ kind: "close", sessionId }).then(() => {}, () => {});
    sessionId = "";
  }
  function stop(reason?: TerminalStatus) {
    if (stopped) return;
    stopped = true;
    clearTimeout(poll);
    clearTimeout(expiry);
    pending.fill(0);
    if (!busy) closeHost();
    if (reason) target.status(reason);
  }
  function resetExpiry() {
    clearTimeout(expiry);
    expiry = setTimeout(() => stop("expired"), idleLimit);
  }
  function schedule(ms: number) {
    if (stopped || busy) return;
    clearTimeout(poll);
    poll = setTimeout(() => { inFlight = exchange(); }, ms);
  }

  async function exchange() {
    if (stopped || busy) return;
    busy = true;
    const deadline = setTimeout(() => {
      stop("disconnected");
      closeHost();
    }, timeout);
    try {
      const size = target.size();
      const opening = !sessionId;
      const input = btoa(String.fromCharCode(...pending.subarray(0, queued)));
      pending.fill(0, 0, queued);
      queued = 0;
      const reply = await request(opening ? { kind: "open", directory, ...size }
        : { kind: "exchange", sessionId, sequence, cursor, input, ...size });
      // An open request can finish after navigation. Release that shell too.
      if (opening) sessionId = reply.sessionId;
      if (stopped) return;
      if (!sessionId || reply.sessionId !== sessionId || !Number.isSafeInteger(reply.cursor) || reply.cursor < cursor) {
        stop("disconnected");
        return;
      }
      if (opening) {
        resetExpiry();
        target.status("live");
      } else {
        cursor = reply.cursor;
        sequence++;
      }
      if (reply.truncated) target.warning("Some output was skipped. Review the result before continuing.");
      if (reply.output) target.output(Uint8Array.from(atob(reply.output), ch => ch.charCodeAt(0)));
      if (reply.exited) {
        sessionId = "";
        stop("ended");
      }
      delay = opening || input || reply.output ? (hostId === undefined ? 30 : 90) : Math.min(1500, Math.ceil(delay * 1.7));
    } catch {
      // An interrupted command might already have run. Never replay input or reopen a shell.
      stop(sessionId ? "disconnected" : "unavailable");
    } finally {
      clearTimeout(deadline);
      busy = false;
      if (stopped) closeHost();
      else schedule(queued ? 0 : delay);
    }
  }

  schedule(0);
  return {
    send(text: string) {
      if (!sessionId || stopped || !text) return;
      const bytes = text.length <= maxInput ? encoder.encode(text) : null;
      if (!bytes || queued + bytes.length > maxInput) {
        target.warning("Input buffer full. That input was skipped. Send smaller chunks under 8 KiB.");
        return;
      }
      pending.set(bytes, queued);
      queued += bytes.length;
      resetExpiry();
      if (queued === bytes.length) schedule(12);
    },
    resize: () => schedule(70),
    async close() {
      stop();
      // An in-flight open may be the only way to learn which shell to close.
      // Keep the viewer alive through its reply and the single close request.
      await inFlight;
      await closing;
    },
  };
}
