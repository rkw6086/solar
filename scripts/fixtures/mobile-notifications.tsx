import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";

const button = (label: string) => [...document.querySelectorAll("button")]
  .find(item => item.textContent === label);

async function waitFor<T>(read: () => T | undefined, message: string) {
  for (let attempt = 0; attempt < 100; attempt++) {
    const value = read();
    if (value) return value;
    await new Promise(resolve => setTimeout(resolve, 20));
  }
  throw new Error(message);
}

async function run() {
  const status = {
    notificationsEnabled: false, canRequestNotifications: true,
    backgroundEnabled: false, batteryUnrestricted: false,
  };
  const actions: string[] = [];
  Object.assign(window, { isTauri: true, __TAURI_INTERNALS__: {
    async invoke(command: string, arguments_: { action?: string } = {}) {
      if (command === "android_delivery_settings") return { ...status };
      const action = arguments_.action;
      if (command !== "configure_android_delivery" || !action) throw new Error("Unexpected Android request");
      actions.push(action);
      if (action === "requestNotifications") {
        status.notificationsEnabled = true;
        status.canRequestNotifications = false;
      }
      if (action === "enableBackground") status.backgroundEnabled = true;
      if (action === "disableBackground") status.backgroundEnabled = false;
      if (action === "openBatterySettings") status.batteryUnrestricted = true;
      return { ...status };
    },
  } });
  const { MobileNotificationSettings } = await import("../../src/components/MobileNotificationSettings");
  const root = createRoot(document.getElementById("root")!);
  flushSync(() => root.render(<MobileNotificationSettings />));
  const permission = await waitFor(() => button("Allow notifications"), "Android runtime permission action is missing");
  if (actions.length || !button("Start listening")?.disabled) throw new Error("Solar should wait for permission before enabling background delivery");
  permission.click();
  const start = await waitFor(() => {
    const action = button("Start listening");
    return action && !action.disabled ? action : undefined;
  }, "Background delivery stayed disabled after Android granted notifications");
  start.click();
  const stop = await waitFor(() => button("Stop listening"), "Background delivery did not start");
  stop.click();
  await waitFor(() => button("Start listening"), "Background delivery did not stop");
  button("Battery settings")?.click();
  await waitFor(() => document.body.textContent?.includes("Solar is exempt from battery optimization.") || undefined, "Battery settings status was not refreshed");
  if (actions.join(",") !== "requestNotifications,enableBackground,disableBackground,openBatterySettings") {
    throw new Error("Permission actions did not use Android's native delivery commands");
  }
  root.unmount();
}

void run().then(
  () => document.body.dataset.testResult = "passed",
  error => document.body.dataset.testResult = error.stack ?? String(error),
);
