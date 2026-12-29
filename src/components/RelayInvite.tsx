import { useEffect, useId, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Copy, LoaderCircle, RefreshCw } from "lucide-react";

type PairingCode = { link: string; width: number; modules: boolean[] };
type Invite = { link: string; qr?: PairingCode };
export type RelayDeviceRequest = { id: string; deviceId: string; code: string; expiresAt: number; role?: "owner" | "client" | "orbit" | "agent" };

function showError(reason: unknown) {
  return typeof reason === "string" ? reason : reason instanceof Error ? reason.message : "Solar could not complete this request.";
}

function RelayQr({ qr }: { qr: PairingCode }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const size = qr.width + 8;
  useEffect(() => {
    const context = canvas.current?.getContext("2d");
    if (!context) return;
    context.fillStyle = "#fff"; context.fillRect(0, 0, size, size);
    context.fillStyle = "#10121a";
    for (let row = 0; row < qr.width; row++) {
      for (let column = 0; column < qr.width; column++) {
        if (qr.modules[row * qr.width + column]) context.fillRect(column + 4, row + 4, 1, 1);
      }
    }
  }, [qr, size]);
  return <canvas ref={canvas} className="relay-qr" width={size} height={size} role="img"
    aria-label="QR code to pair another device with this Solar Relay" />;
}

export function RelayInvite({ relayId }: { relayId?: string }) {
  const linkId = useId();
  const [attempt, setAttempt] = useState(0);
  const [invite, setInvite] = useState<Invite>();
  const [error, setError] = useState("");
  const [feedback, setFeedback] = useState("");
  const [copying, setCopying] = useState(false);
  const linkInput = useRef<HTMLInputElement>(null);
  useEffect(() => {
    let current = true;
    setInvite(undefined); setError(""); setFeedback("");
    async function load() {
      try {
        // The native commands construct the link from locally verified Relay
        // trust. An inbox read and a failed QR renderer must not hide it.
        try {
          const qr = await invoke<PairingCode>("relay_pairing_qr", { relayId });
          if (!qr?.link) throw new Error("Missing pairing link");
          if (current) setInvite({ link: qr.link, qr: Number.isInteger(qr.width) && qr.width >= 21 && qr.width <= 177 && qr.modules?.length === qr.width * qr.width ? qr : undefined });
        } catch {
          if (!current) return;
          const link = await invoke<string>("relay_pairing_link", { relayId });
          if (!link) throw new Error("Solar could not create a trusted pairing link.");
          if (current) setInvite({ link });
        }
      } catch (reason) { if (current) setError(showError(reason)); }
    }
    void load(); return () => { current = false; };
  }, [attempt, relayId]);

  async function copy() {
    if (!invite || copying) return;
    setCopying(true);
    try {
      if (!navigator.clipboard) throw new Error();
      await navigator.clipboard.writeText(invite.link);
      setFeedback("Pairing link copied.");
    } catch {
      linkInput.current?.focus(); linkInput.current?.select();
      setFeedback("Clipboard access is unavailable. Copy the selected pairing link manually.");
    } finally { setCopying(false); }
  }
  return <div className="relay-invite">
    <h3>Pair another device</h3>
    {!invite && !error && <p role="status"><LoaderCircle size={14} className="spin" /> Preparing the pairing link…</p>}
    {error && <div className="inline-error" role="alert">{error} <button type="button" className="button button-quiet button-small"
      onClick={() => setAttempt(value => value + 1)}><RefreshCw size={13} /> Try again</button></div>}
    {invite && <>
      {invite.qr && <RelayQr qr={invite.qr} />}
      <p>{invite.qr ? "Scan the code in Solar on your phone, or paste the link in Connections on another device."
        : "Paste this link in Connections on the other device."} You can reuse the link. Each new device still needs approval.</p>
      <label htmlFor={linkId}>Pairing link</label>
      <input id={linkId} ref={linkInput} value={invite.link} type="text" readOnly onFocus={event => event.currentTarget.select()}
        autoComplete="off" spellCheck={false} />
      <button type="button" className="button button-secondary button-small" disabled={copying} onClick={() => void copy()}>
        <Copy size={14} /> Copy pairing link</button>
      {feedback && <p role="status">{feedback}</p>}
    </>}
  </div>;
}

export function RelayApprovalInbox({ relayId, client, onBusy, approved, onApproved }: {
  relayId?: string; client: boolean; onBusy: (busy: boolean) => void; approved?: RelayDeviceRequest; onApproved: (request: RelayDeviceRequest) => void;
}) {
  const [requests, setRequests] = useState<RelayDeviceRequest[] | null>(null);
  const [declined, setDeclined] = useState(false);
  const [readError, setReadError] = useState("");
  const [actionError, setActionError] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [acting, setActing] = useState("");
  const [pendingContinue, setPendingContinue] = useState<RelayDeviceRequest>();
  const mounted = useRef(false);
  const inProgress = useRef(false);
  const revision = useRef(0);
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; onBusy(false); }; }, [onBusy]);
  useEffect(() => {
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    async function poll() {
      const started = revision.current;
      const usable = () => active && !inProgress.current && started === revision.current;
      try {
        if (!inProgress.current) {
          const result = await invoke<{ requests: RelayDeviceRequest[] }>("relay_pairing_requests", { relayId });
          if (usable()) { setRequests(result.requests); setReadError(""); }
        }
      } catch (reason) { if (usable()) { setRequests(null); setReadError(showError(reason)); } }
      finally { if (active) timer = setTimeout(() => void poll(), 2500); }
    }
    void poll(); return () => { active = false; clearTimeout(timer); };
  }, [attempt, relayId]);

  async function decide(request: RelayDeviceRequest, allow: boolean, continueUnknown = false) {
    if (inProgress.current) return;
    revision.current++; inProgress.current = true;
    onBusy(true); setActing(request.id); setActionError(""); setDeclined(false);
    try {
      await invoke("relay_approve_pairing", { id: request.id, allow, code: request.code, relayId, continueUnknown });
      if (mounted.current) {
        setRequests(items => items?.filter(item => item.id !== request.id) ?? []);
        if (allow) onApproved(request); else setDeclined(true);
      }
    } catch (reason) {
      if (mounted.current) {
        const message = showError(reason);
        setActionError(message);
        setPendingContinue(allow && message.includes("could not confirm that every device") ? request : undefined);
        setAttempt(value => value + 1);
      }
    } finally {
      inProgress.current = false;
      if (mounted.current) { onBusy(false); setActing(""); }
    }
  }
  return <div className="relay-request-list">
    <h3>Pairing requests</h3>
    {readError ? <div className="inline-error" role="alert">{readError} <button type="button" className="button button-quiet button-small"
      onClick={() => { setReadError(""); setAttempt(value => value + 1); }}>Retry requests</button></div>
      : !requests ? <p role="status">Checking for pairing requests…</p> : !requests.length && <p>Waiting for a device to request access.
        {client && " If the other device runs an older version of Solar, approve it on the owner’s device."}</p>}
    {requests?.map(request => <div className="relay-request" key={request.id} role="group" aria-label={`Pairing request ${request.code}`}>
      <code className="relay-comparison">{request.code}</code>
      <p>{request.role === "agent" ? "This is an MCP agent. Compare the confirmation code shown by the MCP client before approving." : "Compare the full code on the other device before approving."}</p>
      <div className="button-row">
        <button type="button" className="button button-primary button-small" disabled={!!acting} onClick={() => void decide(request, true)}>
          {acting === request.id && <LoaderCircle size={13} className="spin" />} Approve</button>
        <button type="button" className="button button-quiet button-small" disabled={!!acting} onClick={() => void decide(request, false)}>Decline</button>
      </div>
    </div>)}
    {approved && approved.expiresAt > Date.now() / 1000 && <div className="relay-request" role="status"><p>Device approved. If asked, enter this code on the other device.</p>
      <code className="relay-comparison">{approved.code}</code></div>}
    {declined && <p role="status">Pairing request declined.</p>}
    {actionError && <div className="inline-error" role="alert">{actionError}
      {pendingContinue &&
        <button type="button" className="button button-quiet button-small" disabled={!!acting}
          onClick={() => void decide(pendingContinue, true, true)}>Continue anyway</button>}
    </div>}
  </div>;
}
