import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import type { RemoteSprite } from "../../src/components/remoteSprites";
import type { RemoteSecretReference } from "../../src/types";
import "../../src/styles.css";
import "../../src/components/mobileApp.css";

const work: RemoteSprite = { hostId: "office", spriteId: "same/id", name: "Atlas", role: "Assistant",
  relayName: "Work Relay", color: "#6688bb", online: true };
const home = { ...work, hostId: "home", name: "Beacon", relayName: "Home Relay", container: true };
const legacy = { ...work, hostId: "legacy", name: "Luna", relayName: "Older Relay" };
const password = "synthetic fixture password";
const seed = "JBSWY3DPEHPK3PXP";
const fileName = "fixture-file.bin";
const fileData = btoa("\x00\xffopaque");
const code = "084219";

function expect(ok: unknown, message: string) { if (!ok) throw new Error(message); }
async function wait(check: () => unknown, message: string) {
  for (let i = 0; i < 150; i++) {
    if (check()) return;
    await new Promise(resolve => setTimeout(resolve, 10));
  }
  throw new Error(message);
}
const button = (name: string) => [...document.querySelectorAll("button")].find(el =>
  (el.getAttribute("aria-label") ?? el.textContent.trim()) === name && !el.closest("[inert]"));
function click(name: string) {
  const target = button(name);
  if (!target || target.disabled) throw new Error("Unavailable control: " + name);
  flushSync(() => target.click());
}
const nameInput = () => document.querySelector<HTMLInputElement>("input[data-dialog-initial-focus]");
function name(value: string) {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(nameInput(), value);
  flushSync(() => nameInput()!.dispatchEvent(new Event("input", { bubbles: true })));
}
function selectKind(kind: string) {
  const radio = [...document.querySelectorAll<HTMLInputElement>('input[type="radio"]')].find(input =>
    input.closest("label")?.textContent?.toLowerCase().includes(kind.toLowerCase()));
  if (!radio) throw new Error("Missing secret type " + kind);
  flushSync(() => radio.click());
}
function masked(value: string) {
  const field = document.querySelector<HTMLInputElement>('input[type="password"]');
  if (!field || field.value) throw new Error("Missing masked entry or prefilled value");
  field.value = value;
}
const card = (name: string) => [...document.querySelectorAll(".remote-secret-card")].find(el =>
  el.querySelector("h3")?.textContent === name);

async function verify() {
  type Change = Partial<RemoteSecretReference> & { action: string; value?: string; dataBase64?: string; fileName?: string };
  type Args = { hostId: string; spriteId: string; kind?: string; secretId?: string; revision?: string; change: Change };
  const writes: Args[] = [], codes: Args[] = [], diagnostics: unknown[] = [];
  const items: RemoteSecretReference[] = [];
  // Start in the middle of a time step so a slow CI run cannot cross a boundary.
  let now = 1_800_000_015_000;
  Date.now = () => now;
  let delayed = false;
  let localCodes = 0;
  let simulateError = false;
  Object.assign(window, { isTauri: true, __TAURI_INTERNALS__: {
    async invoke(command: string, args: Args) {
      if (command === "report_frontend_event") { diagnostics.push(args); return; }
      if (simulateError) throw new Error(password);
      if (command === "list_vault_secrets") return [{ id: "local", name: "LOCAL_CODE", kind: "otp", spriteIds: [] }];
      if (command === "vault_secret_code" && args.secretId === "local") { localCodes++; return code; }
      if (command === "relay_remote_resources") {
        if (args.kind !== "secrets") return { items: [] };
        const common = { id: "secret-1", spriteId: args.spriteId, kind: "text" };
        if (args.hostId === legacy.hostId) return { items: [{ ...common, name: "LEGACY" }] };
        if (args.hostId === home.hostId) return { canManageSecrets: true, items: [{ ...common, name: "SHARED" }] };
        return { canManageSecrets: true, items: [...items] };
      }
      if (command === "relay_remote_secret_code") {
        codes.push(args);
        if (delayed) now += 30_000;
        return code;
      }
      if (command === "relay_remote_change_secret") {
        writes.push(args);
        const change = args.change;
        const index = items.findIndex(item => item.id === change.id);
        if (change.action === "delete") { items.splice(index, 1); return; }
        const entry = { id: change.id ?? "secret-" + writes.length, name: change.name!, kind: change.kind!,
          revision: "revision-" + writes.length, spriteId: args.spriteId };
        if (index === -1) items.push(entry);
        else items[index] = entry;
        return;
      }
      throw new Error("Unexpected command " + command);
    },
  } });

  const [{ SecretsVault }, { MobileSpriteResources }, { RemoteSecretsButton }] = await Promise.all([
    import("../../src/components/SecretsVault"), import("../../src/components/MobileSpriteResources"),
    import("../../src/components/RemoteSecrets"),
  ]);
  const root = createRoot(document.getElementById("root")!);
  const mobile = (sprite: RemoteSprite) => flushSync(() => root.render(
    // Keep fixed-position dialogs within a folded phone’s cover display.
    <main className="mobile-companion" style={{ width: 320, transform: "translateZ(0)" }}>
      <MobileSpriteResources sprite={sprite} hostSprites={[sprite]} onClose={() => {}} onOpenThread={() => {}} />
    </main>));
  function fitsPhone() {
    const modal = [...document.querySelectorAll<HTMLElement>(".mobile-companion [role=dialog]")].at(-1)!;
    expect(modal.clientWidth > 0 && modal.clientWidth <= 320 && modal.scrollWidth <= modal.clientWidth + 1,
      `Secret dialog overflows a phone (${modal.scrollWidth}/${modal.clientWidth})`);
  }
  function privateDataHidden() {
    const surfaces = [document.body.innerHTML, JSON.stringify(localStorage), JSON.stringify(sessionStorage), JSON.stringify(diagnostics)];
    for (const value of [password, seed, fileData, fileName, code]) {
      expect(surfaces.every(surface => !surface.includes(value)), "A private value leaked from the vault");
    }
  }
  async function save(label: string) {
    const before = writes.length;
    click("Save secret");
    await wait(() => !nameInput() && card(label) && writes.length === before + 1, "Saved reference missing: " + label);
    privateDataHidden();
    return writes[before].change;
  }

  flushSync(() => root.render(<SecretsVault sprites={[]} remoteSprites={[legacy, work, home]} />));
  await wait(() => card("LEGACY") && card("SHARED") && button("Add remote secret"), "Remote vault unavailable");
  expect(!card("LEGACY")?.querySelector("button") && !card("SHARED")?.querySelector("button"),
    "Legacy or multi-Sprite grants became editable");
  expect(!localCodes && !codes.length, "Generated codes during listing");
  click("Show code for LOCAL_CODE");
  await wait(() => localCodes === 1 && document.body.textContent?.includes(code), "Local code not generated");
  click("Hide code for LOCAL_CODE");
  privateDataHidden();

  // Two hosts share a Sprite ID. An empty vault must still allow adding a first secret.
  click("Add remote secret");
  const picker = document.querySelector<HTMLSelectElement>('select[aria-label="Remote Sprite"]')!;
  const option = [...picker.options].find(option => option.text.includes(work.name));
  expect(!picker.value && option && ![...picker.options].some(o => o.text.includes(legacy.name)),
    "A target was chosen implicitly or an unsupported host was selectable");
  function choose(target: RemoteSprite) {
    picker.value = [...picker.options].find(option => option.text.includes(target.name))!.value;
    flushSync(() => picker.dispatchEvent(new Event("change", { bubbles: true })));
  }
  choose(home);
  name("LOGIN"); selectKind("Password"); masked(password);
  choose(work);
  masked(password); // A draft entered for the previous destination must be cleared.
  const created = await save("LOGIN");
  expect(created.action === "save" && created.kind === "password" && created.value === password &&
    !created.id && !created.revision && !("spriteIds" in created), "Invalid password creation or remote grant escalation");
  flushSync(() => root.render(<RemoteSecretsButton sprite={work} />));
  click("Secrets");
  await wait(() => card("LOGIN") && button("Add secret"), "The remote chat did not show the selected Sprite’s vault");
  click("Edit LOGIN for Atlas");
  masked(""); name("WORK_LOGIN");
  const renamed = await save("WORK_LOGIN");
  expect(renamed.id === "secret-1" && renamed.revision === "revision-1" && !renamed.value,
    "Renaming the reference replaced its value or lost the previous revision");

  mobile(work); click("Secrets");
  await wait(() => card("WORK_LOGIN") && button("Add secret"), "Mobile secret actions missing");
  click("Edit WORK_LOGIN for Atlas");
  masked(password + " updated");
  const edit = await save("WORK_LOGIN");
  expect(edit.value === password + " updated" && edit.revision === "revision-2", "Mobile rotation used stale metadata");
  click("Add secret"); name("SIGNING"); selectKind("File");
  fitsPhone();
  const transfer = new DataTransfer();
  transfer.items.add(new File([Uint8Array.from(atob(fileData), b => b.charCodeAt(0))], fileName));
  const input = document.querySelector<HTMLInputElement>('input[type="file"]')!;
  input.files = transfer.files;
  flushSync(() => input.dispatchEvent(new Event("change", { bubbles: true })));
  const file = await save("SIGNING");
  expect(file.kind === "file" && file.dataBase64 === fileData && file.fileName === fileName && !file.value,
    "Mobile file submission changed bytes or leaked into a text field");
  click("Add secret"); name("LOGIN_CODE"); selectKind("OTP"); masked(seed);
  const otp = await save("LOGIN_CODE");
  expect(otp.kind === "otp" && otp.value === seed && !codes.length, "OTP provisioning generated a code automatically");
  click("Show code for LOGIN_CODE");
  await wait(() => document.body.textContent?.includes(code), "Missing generated code");
  fitsPhone();
  expect(codes.length === 1 && codes[0].secretId === "secret-5" && codes[0].revision === "revision-5",
    "Wrong code requested or request lacked revision");
  click("Hide code for LOGIN_CODE");
  privateDataHidden();
  delayed = true;
  click("Show code for LOGIN_CODE");
  await wait(() => card("LOGIN_CODE")?.querySelector('[role="alert"]'), "Stale OTP reply was not rejected");
  privateDataHidden();
  delayed = false;
  click("Show code for LOGIN_CODE");
  await wait(() => document.body.textContent?.includes(code), "Could not request a fresh code");
  flushSync(() => window.dispatchEvent(new Event("blur")));
  privateDataHidden();
  click("Delete WORK_LOGIN for Atlas");
  expect(writes.length === 5, "Remote deletion bypassed confirmation");
  click("Delete secret");
  await wait(() => !card("WORK_LOGIN") && card("SIGNING") && writes.length === 6, "Mobile deletion did not update the list");
  const deleted = writes[5].change;
  expect(deleted.action === "delete" && deleted.id === "secret-1" && deleted.revision === "revision-3",
    "Delete targeted the wrong reference");
  expect([...writes, ...codes].every(call => call.hostId === work.hostId && call.spriteId === work.spriteId),
    "Remote secrets crossed host or Sprite boundaries");

  // An unconfirmed write might already have succeeded on the host.
  simulateError = true;
  click("Edit LOGIN_CODE for Atlas");
  masked(seed);
  click("Save secret");
  await wait(() => document.querySelector('[role="dialog"] form [role="alert"]'), "Failed write silently dismissed");
  privateDataHidden();
  simulateError = false;
  click("Cancel");
  await wait(() => !nameInput(), "Could not exit a failed write");
  click("Show code for LOGIN_CODE");
  await wait(() => document.body.textContent?.includes(code), "Could not reveal the code again");
  mobile({ ...work, online: false });
  expect(!card("LOGIN_CODE") && !button("Add secret"), "Offline Sprite retained live vault controls");
  privateDataHidden();
  root.unmount();

  // Simulate a failing native call whose exception happens to contain a secret.
  // Even if validation fails before reading the arguments, don't log its text.
  const { api } = await import("../../src/api");
  simulateError = true;
  for (const command of ["relay_remote_change_secret", "relay_remote_secret_code", "vault_secret_code", "relay_remote_resources"]) {
    await api(command, { kind: "secrets" }).catch(() => {});
  }
  privateDataHidden();
}

void verify().then(() => { document.body.dataset.testResult = "passed"; },
  reason => { document.body.dataset.testResult = String(reason); });
