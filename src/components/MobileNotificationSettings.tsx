import { useEffect, useRef, useState } from "react";
import { api, native } from "../api";
import { errorText } from "../types";

type DeliverySettings = {
  notificationsEnabled: boolean;
  canRequestNotifications: boolean;
  backgroundEnabled: boolean;
  batteryUnrestricted: boolean;
};

type DeliveryAction = "requestNotifications" | "openNotificationSettings" | "enableBackground" |
  "disableBackground" | "openBatterySettings";

export function MobileNotificationSettings() {
  const [settings, setSettings] = useState<DeliverySettings | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const request = useRef(0);

  useEffect(() => {
    if (!native) return;
    let active = true;
    async function refresh() {
      const current = request.current;
      try {
        const next = await api<DeliverySettings | null>("android_delivery_settings");
        if (active && current === request.current) setSettings(next);
      } catch { /* The settings card is available only in Android builds. */ }
    }
    const visible = () => {
      if (document.visibilityState === "visible") void refresh();
    };
    window.addEventListener("focus", visible);
    document.addEventListener("visibilitychange", visible);
    void refresh();
    return () => {
      active = false;
      window.removeEventListener("focus", visible);
      document.removeEventListener("visibilitychange", visible);
    };
  }, []);

  async function apply(action: DeliveryAction) {
    setBusy(true);
    setError("");
    request.current += 1;
    try {
      setSettings(await api<DeliverySettings | null>("configure_android_delivery", { action }));
    } catch (failure) {
      setError(errorText(failure));
    } finally {
      request.current += 1;
      setBusy(false);
    }
  }

  if (!settings) return null;
  return <section className="mobile-settings-card mobile-delivery-card" aria-labelledby="mobile-delivery-settings">
    <h2 id="mobile-delivery-settings">Android notifications</h2>
    <div className="mobile-setting">
      <span><strong>Sprite alerts</strong><small>{settings.notificationsEnabled ? "Android notifications are on." : "Let Android show new messages and approvals."}</small></span>
      <button type="button" className="button button-secondary" disabled={busy}
        onClick={() => void apply(settings.canRequestNotifications ? "requestNotifications" : "openNotificationSettings")}>
        {settings.canRequestNotifications ? "Allow notifications" : "Notification settings"}
      </button>
    </div>
    <div className="mobile-setting">
      <span><strong>Listen in background</strong><small>Keep Relay alerts connected while using another app. Android shows a notice you can use to stop listening.</small></span>
      <button type="button" className="button button-secondary" disabled={busy || !settings.notificationsEnabled && !settings.backgroundEnabled}
        onClick={() => void apply(settings.backgroundEnabled ? "disableBackground" : "enableBackground")}>
        {settings.backgroundEnabled ? "Stop listening" : "Start listening"}
      </button>
    </div>
    <div className="mobile-setting">
      <span><strong>Battery optimization</strong><small>{settings.batteryUnrestricted ? "Solar is exempt from battery optimization." : "Allow Solar to use the network when Android puts apps to sleep."}</small></span>
      <button type="button" className="button button-secondary" disabled={busy}
        onClick={() => void apply("openBatterySettings")}>Battery settings</button>
    </div>
    {error && <p className="inline-error" role="alert">{error}</p>}
  </section>;
}
