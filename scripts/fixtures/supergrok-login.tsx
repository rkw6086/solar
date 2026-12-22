import { useState } from "react";
import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import { emptyBootstrap, type Provider } from "../../src/types";
import "../../src/styles.css";

function expect(value: unknown, message: string) { if (!value) throw new Error(message); }
async function until(read: () => unknown, message: string) {
  for (let i = 0; i < 150; i++) {
    if (read()) return;
    await new Promise(resolve => setTimeout(resolve, 15));
  }
  throw new Error(message);
}
const button = (label: string) => [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === label);
const click = (el: HTMLElement | undefined | null) => flushSync(() => el!.click());

async function check() {
  let saved: Provider | undefined, opened = "", attempts = 0, cancelled = 0;
  const verificationUrl = "https://auth.example.test/verify";
  Object.assign(window, { isTauri: true, __TAURI_INTERNALS__: {
    async invoke(command: string, args: Record<string, unknown>) {
      if (command === "save_provider") saved = args.provider as Provider;
      if (command === "start_login") return { verificationUrl, userCode: "TEST-" + ++attempts,
        url: verificationUrl + "?user_code=prefilled", openFailed: true };
      if (command === "open_external_url") opened = String(args.url);
      if (command === "logout_provider" && args.id === saved?.id) cancelled++;
      if (command === "login_status") return { connected: true, pending: false };
      if (command === "discover_models") {
        saved = { ...saved!, connected: true, models: ["grok-4.6"] };
        return saved.models;
      }
    },
  } });
  const { ProviderForm } = await import("../../src/components/Forms");
  const { ProviderActions, useProviderLogins } = await import("../../src/components/ProviderActions");
  function Setup({ desktop }: { desktop: boolean }) {
    const [provider, setProvider] = useState<Provider>();
    const logins = useProviderLogins(async () => setProvider(saved), () => {});
    return provider ? <ProviderActions provider={provider} logins={logins} onEdit={() => {}} onDiscover={() => {}}
      onDisconnect={desktop ? () => {} : undefined} />
      : <ProviderForm settings={emptyBootstrap.settings} onClose={() => {}} onSaved={() => setProvider(saved)} />;
  }

  const root = createRoot(document.getElementById("root")!);
  flushSync(() => root.render(<Setup desktop={false} />));
  for (const input of document.querySelectorAll<HTMLInputElement>('input[type="url"], input[type="password"]')) {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "draft");
    flushSync(() => input.dispatchEvent(new Event("input", { bubbles: true })));
  }
  const select = document.querySelector("select")!;
  const models = document.querySelector("textarea")!;
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(models, "previous-provider-model");
  flushSync(() => models.dispatchEvent(new Event("input", { bubbles: true })));
  select.value = "supergrok";
  flushSync(() => select.dispatchEvent(new Event("change", { bubbles: true })));
  expect(!document.querySelector('input[type="password"], input[type="url"]'), "Subscription still asks for API fields");
  expect(!document.querySelector("textarea")!.value, "Previous provider models would prevent discovery");
  click(button("Save connection"));
  await until(() => button("Sign in"), "No sign-in control after saving");
  expect(saved?.kind === "supergrok" && saved.name === "xAI SuperGrok subscription" && !saved.baseUrl &&
    !(saved as Provider & { apiKey?: string }).apiKey, "Stale API credentials sent to subscription provider");
  click(button("Sign in"));
  await until(() => document.querySelector("code")?.textContent === "TEST-1", "Missing device code");
  expect(document.body.textContent?.includes("couldn’t open your browser"), "Missing browser fallback");
  click(document.querySelector<HTMLAnchorElement>(".provider-verification a"));
  expect(opened === verificationUrl, "Manual link did not use native browser or exposed prefilled URL");
  click(button("Cancel sign-in"));
  await until(() => cancelled === 1 && button("Sign in"), "Cancelled sign-in cannot retry");
  click(button("Sign in"));
  await until(() => document.querySelector("code")?.textContent === "TEST-2", "Old device code remained on retry");
  flushSync(() => root.render(<Setup desktop />));
  expect(document.querySelector("code")?.textContent === "TEST-2", "Moving to Connections lost device code");
  await until(() => document.querySelector('[aria-label^="Disconnect"]'), "Approval failed to offer Disconnect");
  expect(saved?.models.length && !document.querySelector("code") && !button("Sign in"), "Missing discovery or stale login UI");
}

void check().then(
  () => { document.body.dataset.testResult = "passed"; },
  error => { document.body.dataset.testResult = String(error); },
);
