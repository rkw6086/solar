import { useEffect, useId, useRef, useState } from "react";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { Link2, LoaderCircle, QrCode, RadioTower, ScanLine } from "lucide-react";
import { RelaySyncControls } from "./RelaySyncControls";
import "./relayPairing.css";

type PairingState =
  | "unpaired" | "claimRequired" | "awaitingApproval" | "confirmRequired"
  | "connected" | "unreachable" | "rejected" | "expired";

interface PairingStatus {
  state: PairingState;
  paired?: boolean;
  url?: string;
  role?: "owner" | "client";
  code?: string;
  error?: string;
}

interface DeviceRequest {
  id: string;
  deviceId: string;
  code: string;
  expiresAt: number;
}

interface PairingCode {
  link: string;
  width: number;
  modules: boolean[];
}

function showError(failure: unknown) {
  return typeof failure === "string" ? failure : failure instanceof Error ? failure.message : "Solar could not complete pairing.";
}

function RelayQr({ qr }: { qr: PairingCode }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const size = qr.width + 8;
  useEffect(() => {
    const context = canvas.current?.getContext("2d");
    if (!context || qr.width < 21 || qr.modules.length !== qr.width * qr.width) return;
    context.fillStyle = "#fff";
    context.fillRect(0, 0, size, size);
    context.fillStyle = "#10121a";
    for (let row = 0; row < qr.width; row++) {
      for (let column = 0; column < qr.width; column++) {
        if (qr.modules[row * qr.width + column]) context.fillRect(column + 4, row + 4, 1, 1);
      }
    }
  }, [qr, size]);

  return <canvas ref={canvas} className="relay-qr" width={size} height={size}
    role="img" aria-label="QR code to pair a mobile device with this Solar Relay" />;
}

export function RelayPairingPanel({ mobile = false }: { mobile?: boolean }) {
  const native = isTauri();
  const headingId = useId();
  const urlId = useId();
  const confirmationId = useId();
  const inProgress = useRef(false);
  const actionRevision = useRef(0);
  const [status, setStatus] = useState<PairingStatus>({ state: "unpaired" });
  const [url, setUrl] = useState("");
  const [confirmation, setConfirmation] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [pollError, setPollError] = useState("");
  const [devicePanel, setDevicePanel] = useState(false);
  const [qr, setQr] = useState<PairingCode>();
  const [requests, setRequests] = useState<DeviceRequest[]>([]);
  const [approved, setApproved] = useState<DeviceRequest>();
  const [copied, setCopied] = useState(false);
  const pending = status.state === "awaitingApproval" || status.state === "confirmRequired";
  const connected = status.state === "connected";
  const owner = connected && status.role === "owner";
  const offline = status.state === "unreachable";
  const knownDevice = pending || connected || offline;
  const canRetry = status.state === "rejected" || status.state === "expired";

  useEffect(() => {
    if (!native) return;
    let current = true;
    let timeout: ReturnType<typeof setTimeout>;
    async function poll() {
      const revision = actionRevision.current;
      const canApply = () => current && !inProgress.current && revision === actionRevision.current;
      try {
        if (!inProgress.current) {
          const next = await invoke<PairingStatus>("relay_pairing_status");
          if (canApply()) setStatus(previous => previous.state === "claimRequired" && next.state === "unpaired" ? previous : next);
          if (canApply() && devicePanel && next.state === "connected" && next.role === "owner") {
            const result = await invoke<{ requests: DeviceRequest[] }>("relay_pairing_requests");
            if (canApply()) setRequests(result.requests);
          }
          if (canApply()) setPollError("");
        }
      } catch (failure) {
        if (canApply()) setPollError(showError(failure));
      } finally {
        if (current) timeout = setTimeout(() => void poll(), pending || devicePanel ? 2500 : 15000);
      }
    }
    void poll();
    return () => {
      current = false;
      clearTimeout(timeout);
    };
  }, [native, pending, devicePanel]);

  async function perform(action: () => Promise<void>) {
    if (inProgress.current) return;
    actionRevision.current++;
    inProgress.current = true;
    setBusy(true);
    setError("");
    setPollError("");
    try {
      await action();
    } catch (failure) {
      setError(showError(failure));
    } finally {
      inProgress.current = false;
      setBusy(false);
    }
  }

  async function pair(link: string) {
    const value = link.trim();
    if (!value) return;
    const result = await invoke<PairingStatus>("relay_pair", { url: value });
    setStatus(result);
    setUrl("");
    setConfirmation("");
  }

  function scan() {
    void perform(async () => {
      const code = await invoke<{ content: string }>("plugin:barcode-scanner|scan", {
        windowed: false, formats: ["QR_CODE"],
      });
      await pair(code.content);
    });
  }

  function openDevices() {
    if (devicePanel) {
      setDevicePanel(false);
      setQr(undefined);
      setRequests([]);
      setCopied(false);
    } else {
      void perform(async () => {
        const code = await invoke<PairingCode>("relay_pairing_qr");
        const result = await invoke<{ requests: DeviceRequest[] }>("relay_pairing_requests");
        setQr(code);
        setRequests(result.requests);
        setDevicePanel(true);
      });
    }
  }

  function decide(request: DeviceRequest, allow: boolean) {
    void perform(async () => {
      await invoke("relay_approve_pairing", { id: request.id, allow, code: request.code });
      setRequests(items => items.filter(item => item.id !== request.id));
      if (allow) setApproved(request);
    });
  }

  return <section className="surface-card relay-pairing" aria-labelledby={headingId}>
    <div className="relay-pairing-header">
      <span className="provider-symbol"><RadioTower aria-hidden="true" size={22} /></span>
      <div>
        <h2 id={headingId}>Solar Relay</h2>
        <p>{connected ? status.url : "Pair this device with your Solar Relay."}</p>
      </div>
      {connected && <span className="status-pill connected"><span />{owner ? "Owner connected" : "Connected"}</span>}
    </div>

    {!native && <p className="relay-pairing-message">Open Solar to pair a device.</p>}

    {native && !knownDevice && !canRetry && <>
      {status.state === "claimRequired" && <p className="relay-pairing-message" role="status">
        This Relay is ready for its first owner. Use the private setup link from your Relay administrator.
      </p>}
      {mobile && <button type="button" className="button button-primary" disabled={busy} onClick={scan}>
        <ScanLine size={17} /> Scan pairing QR
      </button>}
      <form className="relay-form" onSubmit={event => {
        event.preventDefault();
        void perform(() => pair(url));
      }}>
        <label htmlFor={urlId}>{status.state === "claimRequired" ? "Private setup link" : "Relay URL or setup link"}</label>
        <div className="relay-form-row">
          <input id={urlId} type="text" inputMode="url" autoCorrect="off" autoCapitalize="none"
            autoComplete="off" spellCheck={false} maxLength={2048}
            placeholder="https://solar.example.com" value={url} disabled={busy}
            onChange={event => setUrl(event.currentTarget.value)} />
          <button className="button button-secondary" disabled={busy || !url.trim()}>
            {busy ? <LoaderCircle size={16} className="spin" /> : <Link2 size={16} />} Pair
          </button>
        </div>
      </form>
    </>}

    {pending && <div className="relay-pairing-message" aria-live="polite">
      <h3>{status.state === "awaitingApproval" ? "Waiting for the Relay owner" : "Verify the owner"}</h3>
      {status.state === "awaitingApproval" ? <>
        <p>Have the owner open Add a device and approve the request with this code.</p>
        {status.code && <code className="relay-comparison">{status.code}</code>}
      </> : <form className="relay-form" onSubmit={event => {
        event.preventDefault();
        void perform(async () => {
          const next = await invoke<PairingStatus>("relay_confirm_pairing", { code: confirmation });
          setStatus(next);
          setConfirmation("");
        });
      }}>
        <label htmlFor={confirmationId}>Enter the code shown on the owner’s device</label>
        <div className="relay-form-row">
          <input id={confirmationId} autoComplete="off" autoCapitalize="characters" spellCheck={false}
            maxLength={32} value={confirmation} disabled={busy} placeholder="1234-5678-ABCD-EF12"
            onChange={event => setConfirmation(event.currentTarget.value)} />
          <button className="button button-primary" disabled={busy || !confirmation.trim()}>Confirm</button>
        </div>
      </form>}
    </div>}

    {canRetry && <p className="relay-pairing-message" role="status">
      {status.state === "expired" ? "This request expired. Start a new pairing request." : "The Relay owner declined this request."}
    </p>}

    {(pending || canRetry || (offline && !status.paired)) && <button type="button" className="button button-quiet button-small" disabled={busy}
      onClick={() => void perform(async () => {
        await invoke("relay_cancel_pairing");
        setStatus({ state: "unpaired" });
        setUrl("");
        setConfirmation("");
      })}>{canRetry ? "Try again" : "Cancel pairing"}</button>}

    {status.state === "unreachable" && <p className="relay-pairing-message" role="status">
      Solar can’t reach this Relay right now. {status.paired && "It will retry automatically."}
    </p>}

    {native && !mobile && (connected || (offline && status.paired)) && <RelaySyncControls />}

    {owner && <div className="relay-owner-actions">
      <button type="button" className="button button-secondary" disabled={busy} aria-expanded={devicePanel}
        onClick={openDevices}><QrCode size={17} /> {devicePanel ? "Done" : "Add a device"}</button>
      {devicePanel && qr && <div className="relay-owner-devices">
        <div>
          <RelayQr qr={qr} />
          <p>Scan in Solar on your phone, or paste the pairing link on another desktop.</p>
          <button type="button" className="button button-quiet button-small relay-copy" onClick={() => {
            void perform(async () => {
              if (!navigator.clipboard) throw new Error("Clipboard access is unavailable. Enter the Relay URL on the other device.");
              await navigator.clipboard.writeText(qr.link);
              setCopied(true);
            });
          }} disabled={busy}>{copied ? "Link copied" : "Copy pairing link"}</button>
        </div>
        <div className="relay-request-list">
          <h3>Pairing requests</h3>
          {!requests.length && <p>Waiting for a device to request access.</p>}
          {requests.map(request => <div className="relay-request" key={request.id}>
            <code className="relay-comparison">{request.code}</code>
            <p>Compare this code on the other device before approving.</p>
            <div className="button-row">
              <button type="button" className="button button-primary button-small" disabled={busy}
                onClick={() => decide(request, true)}>Approve</button>
              <button type="button" className="button button-quiet button-small" disabled={busy}
                onClick={() => decide(request, false)}>Decline</button>
            </div>
          </div>)}
          {approved && <div className="relay-request" role="status">
            <p>Device approved. If asked, enter this code on the other device.</p>
            <code className="relay-comparison">{approved.code}</code>
          </div>}
        </div>
      </div>}
    </div>}
    {(error || status.error || pollError) && <div className="inline-error" role="alert">{error || status.error || pollError}</div>}
  </section>;
}
