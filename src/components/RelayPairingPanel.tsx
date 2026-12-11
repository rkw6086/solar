import { useEffect, useId, useRef, useState } from "react";
import { checkPermissions, invoke, isTauri, requestPermissions, type PermissionState } from "@tauri-apps/api/core";
import { Link2, LoaderCircle, QrCode, RadioTower, ScanLine } from "lucide-react";
import { RelayApprovalInbox, RelayInvite } from "./RelayInvite";
import type { RelayDeviceRequest } from "./RelayInvite";
import { refreshRelayProfiles, useRelayProfiles } from "./relayProfiles";
import "./relayPairing.css";

type PairingState =
  | "unpaired" | "claimRequired" | "awaitingApproval" | "confirmRequired"
  | "connected" | "unreachable" | "rejected" | "expired";

type CameraPermission = { camera: PermissionState };
const barcodeScanner = "barcode-scanner";

export interface PairingStatus {
  state: PairingState;
  paired?: boolean;
  url?: string;
  role?: "owner" | "client";
  deviceId?: string;
  canApprovePairing?: boolean;
  code?: string;
  error?: string;
}

function showError(failure: unknown) {
  return typeof failure === "string" ? failure : failure instanceof Error ? failure.message : "Solar could not complete pairing.";
}

export function RelayPairingPanel({ mobile = false, onStatusChange }: { mobile?: boolean; onStatusChange?: (status: PairingStatus) => void }) {
  const native = isTauri();
  const headingId = useId();
  const urlId = useId();
  const confirmationId = useId();
  const devicesId = useId();
  const inProgress = useRef(false);
  const actionRevision = useRef(0);
  const { profiles } = useRelayProfiles();
  const [relayId, setRelayId] = useState<string>();
  const [status, setStatus] = useState<PairingStatus>({ state: "unpaired" });
  const selectedRelay = relayId ?? status.url ?? profiles[0]?.id;
  const [url, setUrl] = useState("");
  const [confirmation, setConfirmation] = useState("");
  const [busy, setBusy] = useState(false);
  const [cameraDenied, setCameraDenied] = useState(false);
  const [error, setError] = useState("");
  const [pollError, setPollError] = useState("");
  const [openIdentity, setOpenIdentity] = useState<string | null>(null);
  const [deciding, setDeciding] = useState(false);
  const [lastApproval, setLastApproval] = useState<{ identity: string; request: RelayDeviceRequest }>();
  const [checking, setChecking] = useState(native);
  const [statusLoaded, setStatusLoaded] = useState(false);
  const [statusAttempt, setStatusAttempt] = useState(0);
  const pending = status.state === "awaitingApproval" || status.state === "confirmRequired";
  const connected = status.state === "connected";
  const owner = connected && status.role === "owner";
  const offline = status.state === "unreachable";
  const knownDevice = pending || connected || offline;
  const canRetry = status.state === "rejected" || status.state === "expired";
  const humanDevice = status.role === "owner" || status.role === "client";
  const shareIdentity = humanDevice && (connected || (offline && status.paired)) ? JSON.stringify([status.url, status.role, status.deviceId]) : null;
  const devicePanel = shareIdentity !== null && openIdentity === shareIdentity;
  // Older desktops reported no capability flag. That protocol only
  // authenticated the owner for request listing and signed decisions.
  const canApprove = connected && humanDevice && (status.canApprovePairing ?? owner);

  useEffect(() => {
    if (!native) return;
    let current = true;
    let timeout: ReturnType<typeof setTimeout>;
    async function poll() {
      const revision = actionRevision.current;
      const canApply = () => current && !inProgress.current && revision === actionRevision.current;
      try {
        if (!inProgress.current) {
          const next = await invoke<PairingStatus>("relay_pairing_status", { relayId });
          if (canApply()) {
            setStatus(previous => previous.state === "claimRequired" && next.state === "unpaired" ? previous : next);
            setStatusLoaded(true);
          }
          if (canApply()) setPollError("");
        }
      } catch (failure) {
        if (canApply()) setPollError(showError(failure));
      } finally {
        if (canApply()) setChecking(false);
        if (current) timeout = setTimeout(() => void poll(), pending ? 2500 : 15000);
      }
    }
    void poll();
    return () => {
      current = false;
      clearTimeout(timeout);
    };
  }, [native, pending, devicePanel, statusAttempt, relayId]);

  useEffect(() => { if (statusLoaded) onStatusChange?.(status); }, [status, statusLoaded, onStatusChange]);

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
    if (result.url) setRelayId(result.url);
    refreshRelayProfiles();
    setUrl("");
    setConfirmation("");
  }

  function scan() {
    void perform(async () => {
      setCameraDenied(false);
      let { camera } = await checkPermissions<CameraPermission>(barcodeScanner);
      if (camera === "prompt" || camera === "prompt-with-rationale") {
        ({ camera } = await requestPermissions<CameraPermission>(barcodeScanner));
      }
      if (camera !== "granted") {
        setCameraDenied(true);
        return;
      }
      const code = await invoke<{ content: string }>(`plugin:${barcodeScanner}|scan`, {
        windowed: false, formats: ["QR_CODE"],
      });
      await pair(code.content);
    });
  }

  return <section className="surface-card relay-pairing" aria-labelledby={headingId}>
    <div className="relay-pairing-header">
      <span className="provider-symbol"><RadioTower aria-hidden="true" size={22} /></span>
      <div>
        <h2 id={headingId}>Solar Relay</h2>
        <p>{shareIdentity ? status.url : "Pair this device with your Solar Relay."}</p>
      </div>
      {connected && <span className="status-pill connected"><span />{owner ? "Owner connected" : "Connected"}</span>}
    </div>

    {native && (profiles.length > 0 || knownDevice) && <div className="relay-form">
      <label htmlFor={`${urlId}-relay`}>Relay connection</label>
      <select id={`${urlId}-relay`} value={selectedRelay ?? status.url ?? ""} disabled={busy || deciding}
        onChange={event => {
          const next = event.target.value;
          actionRevision.current++;
          setRelayId(next);
          setStatus({ state: "unpaired" });
          setStatusLoaded(false);
          setChecking(true);
          setError("");
          setPollError("");
          setOpenIdentity(null);
          setCameraDenied(false);
          setConfirmation("");
          setUrl("");
        }}>
        {profiles.map(profile => <option key={profile.id} value={profile.id}>{profile.name ?? profile.url}</option>)}
        {status.url && !profiles.some(profile => profile.id === status.url) && <option value={status.url}>{status.url}</option>}
        <option value="">Add another Relay</option>
      </select>
    </div>}

    {!native && <p className="relay-pairing-message">Open Solar to pair a device.</p>}

    {checking && <p className="relay-pairing-message" role="status"><LoaderCircle size={15} className="spin" /> Checking Relay connection…</p>}

    {native && statusLoaded && !knownDevice && !canRetry && <>
      {status.state === "claimRequired" && <p className="relay-pairing-message" role="status">
        This Relay is ready for its first owner. Use the private setup link from your Relay administrator.
      </p>}
      {mobile && <button type="button" className="button button-primary" disabled={busy} onClick={scan}>
        <ScanLine size={17} /> Scan pairing QR
      </button>}
      {mobile && cameraDenied && <div className="inline-error" role="alert">
        Allow camera access in Settings to scan, or paste the pairing link below.
        <button type="button" className="button button-quiet button-small" disabled={busy}
          onClick={() => void perform(() => invoke<void>(`plugin:${barcodeScanner}|open_app_settings`))}>Open app settings</button>
      </div>}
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
      <h3>{status.state === "awaitingApproval" ? "Waiting for device approval" : "Verify the pairing code"}</h3>
      {status.state === "awaitingApproval" ? <>
        <p>On an approved device, open Connections → Solar Relay → Add a device. Compare the full code before approving.</p>
        {status.code && <code className="relay-comparison">{status.code}</code>}
      </> : <form className="relay-form" onSubmit={event => {
        event.preventDefault();
        void perform(async () => {
          const next = await invoke<PairingStatus>("relay_confirm_pairing", { code: confirmation, relayId: status.url });
          setStatus(next);
          refreshRelayProfiles();
          setConfirmation("");
        });
      }}>
        <label htmlFor={confirmationId}>Enter the code shown on the device that approved this request</label>
        <div className="relay-form-row">
          <input id={confirmationId} autoComplete="off" autoCapitalize="characters" spellCheck={false}
            maxLength={32} value={confirmation} disabled={busy} placeholder="1234-5678-ABCD-EF12"
            onChange={event => setConfirmation(event.currentTarget.value)} />
          <button className="button button-primary" disabled={busy || !confirmation.trim()}>Confirm</button>
        </div>
      </form>}
    </div>}

    {canRetry && <p className="relay-pairing-message" role="status">
      {status.state === "expired" ? "This request expired. Start a new pairing request." : "This pairing request was declined."}
    </p>}

    {(pending || canRetry || (offline && !status.paired)) && <button type="button" className="button button-quiet button-small" disabled={busy}
      onClick={() => void perform(async () => {
        await invoke("relay_cancel_pairing", { relayId: status.url });
        setRelayId("");
        refreshRelayProfiles();
        setStatus({ state: "unpaired" });
        setUrl("");
        setConfirmation("");
      })}>{canRetry ? "Try again" : "Cancel pairing"}</button>}

    {status.state === "unreachable" && <p className="relay-pairing-message" role="status">
      Solar can’t reach this Relay right now. {status.paired && "It will retry automatically."}
    </p>}

    {shareIdentity && <div className="relay-device-actions">
      <div className="relay-device-prompt">
        <p>Share a pairing link with another desktop or phone.{canApprove && " You can also approve incoming requests here."}</p>
        <button type="button" className="button button-secondary" disabled={busy || deciding}
          aria-expanded={devicePanel} aria-controls={devicePanel ? devicesId : undefined}
          onClick={() => setOpenIdentity(devicePanel ? null : shareIdentity)}>
          <QrCode size={17} aria-hidden="true" /> {devicePanel ? "Done" : "Add a device"}
        </button>
      </div>
      {devicePanel && <div key={shareIdentity} id={devicesId} className="relay-device-panel">
        <RelayInvite relayId={status.url} />
        {canApprove ? <RelayApprovalInbox relayId={status.url} client={!owner} onBusy={setDeciding} approved={lastApproval?.identity === shareIdentity ? lastApproval?.request : undefined}
          onApproved={request => setLastApproval({ identity: shareIdentity, request })} /> : <div className="relay-request-list">
          <h3>Pairing requests</h3>
          <p>{offline ? "Reconnect to the Relay to check for pairing requests." : status.role === "client"
            ? "You can share the link. To approve requests from this device, update your Relay. Until then, use the owner’s device for approvals."
            : "This device does not currently have approval access."}</p>
        </div>}
      </div>}
    </div>}
    {(error || status.error || pollError) && <div className="inline-error" role="alert">{error || status.error || pollError}
      {(pollError || offline) && <button type="button" className="button button-quiet button-small" disabled={busy || checking}
        onClick={() => { if (!statusLoaded) setChecking(true); setStatusAttempt(value => value + 1); }}>Retry connection</button>}
    </div>}
  </section>;
}
