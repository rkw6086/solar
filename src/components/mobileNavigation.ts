export type MobileRoute = { page: "inbox" | "settings" } | { page: "chat"; hostId: string; spriteId: string; threadId?: string };

const home = "#relay-mobile";
export function readMobileRoute(hash: string): MobileRoute {
  const [root, page, host, sprite, thread] = hash.split("/");
  if (root !== home) return { page: "inbox" };
  if (page === "settings") return { page };
  if (page === "chat" && host && sprite) {
    try { return { page, hostId: decodeURIComponent(host), spriteId: decodeURIComponent(sprite), threadId: thread ? decodeURIComponent(thread) : undefined }; }
    catch { /* A broken link can always return to the inbox. */ }
  }
  return { page: "inbox" };
}
export function mobileHash(route: MobileRoute) {
  if (route.page !== "chat") return route.page === "settings" ? home + "/settings" : home;
  return [home, "chat", route.hostId, route.spriteId, ...(route.threadId ? [route.threadId] : [])]
    .map((segment, i) => i < 2 ? segment : encodeURIComponent(segment)).join("/");
}
export function openMobile(route: MobileRoute, replace = false) {
  const hash = mobileHash(route);
  if (hash === window.location.hash) return;
  const previous = replace ? window.history.state?.solarMobilePrevious : window.location.hash;
  window.history[replace ? "replaceState" : "pushState"]({ solarMobilePrevious: previous }, "", hash);
  window.dispatchEvent(new Event("hashchange"));
}
export function backToMobile(route: MobileRoute) {
  if (window.history.state?.solarMobilePrevious === mobileHash(route)) window.history.back();
  else openMobile(route, true);
}

export type MobileChatSettings = { largerText: boolean; enterToSend: boolean };
const key = "solar.mobile.chat.settings.v1";
export function readMobileChatSettings(): MobileChatSettings {
  try {
    const value = JSON.parse(localStorage.getItem(key) ?? "{}");
    return { largerText: value?.largerText === true, enterToSend: value?.enterToSend === true };
  } catch { return { largerText: false, enterToSend: false }; }
}
export function writeMobileChatSettings(value: MobileChatSettings): boolean {
  try { localStorage.setItem(key, JSON.stringify(value)); return true; }
  catch { return false; }
}
