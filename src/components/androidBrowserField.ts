import { api } from "../api";

export interface AndroidBrowserField {
  id: string;
  name?: string;
  kind: string;
  origin: string;
}

// The native sheet requires an explicit Fill after a provider selection.
// It receives the HTTPS origin and field metadata, never the current value.
export async function requestAndroidField(field: AndroidBrowserField): Promise<string | null> {
  const url = new URL(field.origin);
  if (url.protocol !== "https:" || url.origin !== field.origin || !field.id) return null;
  return api<string | null>("android_browser_field", { field });
}
