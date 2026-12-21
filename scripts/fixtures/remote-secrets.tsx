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
const note = "a synthetic note\n<em>literal text</em>";
const seed = "JBSWY3DPEHPK3PXP";
const fileName = "fixture-file.bin";
const fileData = btoa("\x00\xffopaque");
const code = "084219";
const nextCode = "835407";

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
const unmasked = (field: Element) => getComputedStyle(field).getPropertyValue("-webkit-text-security") === "none";
function otpKey() {
  const field = document.querySelector<HTMLInputElement | HTMLTextAreaElement>(
    '.vault-form input[type="text"]:not([data-dialog-initial-focus]), .vault-form textarea',
  );
  if (!field || field.value || !unmasked(field) || document.querySelector('.vault-form input[type="password"]')) {
    throw new Error("Expected an unmasked, empty OTP setup field");
  }
  field.value = seed;
}
const card = (name: string) => [...document.querySelectorAll(".remote-secret-card")].find(el =>
  el.querySelector("h3")?.textContent === name);

async function verify() {
  type Change = Partial<RemoteSecretReference> & { action: string; value?: string; dataBase64?: string; fileName?: string };
  type Args = { hostId: string; spriteId: string; kind?: string; secretId?: string; revision?: string; change: Change };
  const writes: Args[] = [], codes: Args[] = [], reads: Args[] = [], downloads: Args[] = [], diagnostics: unknown[] = [];
  const items: RemoteSecretReference[] = [];
  // Start in the middle of a time step so a slow CI run cannot cross a boundary.
  let now = 1_800_000_015_000;
  Date.now = () => now;
  let delayed = false;
  let holdRead = false;
  let releaseRead: (() => void) | undefined;
  let releaseCode: (() => void) | undefined;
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
        if (args.hostId === home.hostId) return { canManageSecrets: true, items: [
          { ...common, name: "SHARED" },
          // An older vault can rotate a password but cannot reveal its contents.
          { ...common, id: "old", kind: "password", name: "ROTATE_ONLY", revision: "v1" },
          { ...common, id: "file", kind: "file", name: "LOCKED_FILE", fileName, canReveal: false, revision: "v1" },
        ] };
        return { canManageSecrets: true, items: [...items] };
      }
      if (command === "relay_remote_reveal_secret") {
        reads.push(args);
        if (holdRead) await new Promise<void>(resolve => { releaseRead = resolve; });
        return args.kind === "text" ? note : password;
      }
      if (command === "relay_remote_download_secret") {
        downloads.push(args);
        return downloads.length > 1; // First Save As cancelled, then accepted.
      }
      if (command === "relay_remote_secret_code") {
        codes.push(args);
        if (codes.length === 2) {
          await new Promise<void>(resolve => { releaseCode = resolve; });
          return nextCode;
        }
        if (delayed) now += 30_000;
        return code;
      }
      if (command === "relay_remote_change_secret") {
        writes.push(args);
        const change = args.change;
        const index = items.findIndex(item => item.id === change.id);
        if (change.action === "delete") { items.splice(index, 1); return; }
        const entry = { id: change.id ?? "secret-" + writes.length, name: change.name!, kind: change.kind!,
          revision: "revision-" + writes.length, spriteId: args.spriteId, canReveal: change.kind !== "otp",
          fileName: change.fileName ?? items[index]?.fileName };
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
    const surfaces = JSON.stringify([localStorage, sessionStorage, diagnostics]);
    for (const value of [password, seed, fileData, fileName, code, nextCode, note]) {
      expect(!surfaces.includes(JSON.stringify(value).slice(1, -1)), "The vault persisted a private value or sent it to diagnostics");
      if (value !== fileName) expect(!document.body.textContent?.includes(value) && !document.body.innerHTML.includes(value),
        "A hidden vault value remained on the page");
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
  expect(button("Edit ROTATE_ONLY for Beacon") && !button("Show password for ROTATE_ONLY") && card("ROTATE_ONLY")?.textContent?.includes("Update"),
    "A host lacking reveal support offered the wrong actions");
  expect(!button("Download file for LOCKED_FILE") && !card("LOCKED_FILE")?.textContent?.includes(fileName),
    "An unsupported download exposed the file name or offered to save it");
  expect(!localCodes && !codes.length && !reads.length && !downloads.length, "Listing credentials fetched sensitive data");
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
  click("Show password");
  const revealed = document.querySelector<HTMLInputElement>('.vault-form input[type="text"]:not([data-dialog-initial-focus])');
  expect(revealed?.value === password && unmasked(revealed) && !writes.length,
    "The eye button submitted, cleared or failed to reveal the password");
  click("Hide password");
  expect(document.querySelector<HTMLInputElement>('.vault-form input[type="password"]')?.value === password,
    "Hiding the password cleared the draft");
  click("Show password");
  choose(work);
  masked(password); // A draft entered for the previous destination must be cleared.
  const created = await save("LOGIN");
  expect(created.action === "save" && created.kind === "password" && created.value === password &&
    !created.id && !created.revision && !("spriteIds" in created), "Invalid password creation or remote grant escalation");
  flushSync(() => root.render(<RemoteSecretsButton sprite={work} />));
  click("Secrets");
  await wait(() => card("LOGIN") && button("Add secret"), "The remote chat did not show the selected Sprite’s vault");
  expect(!reads.length, "Listing the saved password fetched it without a gesture");
  click("Show password for LOGIN");
  await wait(() => card("LOGIN")?.textContent?.includes(password), "Remote password missing from its card");
  expect(reads.length === 1 && reads[0].secretId === "secret-1" && reads[0].revision === "revision-1" && reads[0].kind === "password" &&
    !nameInput(), "Card reveal did not request the correct password and revision directly");
  click("Hide password for LOGIN");
  privateDataHidden();
  holdRead = true;
  click("Show password for LOGIN");
  await wait(() => releaseRead, "The delayed read did not start");
  flushSync(() => window.dispatchEvent(new Event("blur")));
  releaseRead!();
  holdRead = false;
  await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  privateDataHidden();
  click("Edit LOGIN for Atlas");
  masked(""); name("WORK_LOGIN");
  const renamed = await save("WORK_LOGIN");
  expect(renamed.id === "secret-1" && renamed.revision === "revision-1" && !renamed.value,
    "Renaming the reference replaced its value or lost the previous revision");

  mobile(work); click("Secrets");
  await wait(() => card("WORK_LOGIN") && button("Add secret"), "Mobile secret actions missing");
  click("Show password for WORK_LOGIN");
  await wait(() => card("WORK_LOGIN")?.textContent?.includes(password), "Mobile did not reveal the saved password");
  fitsPhone();
  flushSync(() => window.dispatchEvent(new Event("blur")));
  privateDataHidden();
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
  const pickerName = () => document.querySelector(".vault-form .secret-file-name")?.textContent;
  expect(pickerName() === fileName && input.closest("label")?.querySelector("svg"), "The file picker omitted the icon or selected file name");
  const file = await save("SIGNING");
  expect(file.kind === "file" && file.dataBase64 === fileData && file.fileName === fileName && !file.value,
    "Mobile file submission changed bytes or leaked into a text field");
  expect(!downloads.length && card("SIGNING")?.textContent?.includes(fileName), "Remote file name not shown on the card");
  fitsPhone();
  click("Edit SIGNING for Atlas");
  expect(pickerName() === fileName, "Editing a saved file lost its name");
  click("Cancel");
  await wait(() => !nameInput(), "Could not close the file editor");
  for (let attempt = 1; attempt <= 2; attempt++) {
    click("Download file for SIGNING");
    await wait(() => downloads.length === attempt && !button("Download file for SIGNING")?.disabled, "Download action did not recover");
    const args = downloads[attempt - 1];
    expect(args.secretId === "secret-4" && args.revision === "revision-4" &&
      Object.keys(args).sort().join() === "hostId,revision,secretId,spriteId" && !card("SIGNING")?.querySelector('[role="alert"]'),
      "A download sent more than a scoped reference or reported cancellation as failure");
    privateDataHidden();
  }
  click("Add secret"); name("LOGIN_CODE"); selectKind("OTP"); otpKey();
  const otp = await save("LOGIN_CODE");
  expect(otp.kind === "otp" && otp.value === seed && !codes.length, "OTP provisioning generated a code automatically");
  click("Show code for LOGIN_CODE");
  await wait(() => document.body.textContent?.includes(code), "Missing generated code");
  const countdown = () => card("LOGIN_CODE")?.querySelector('[role="timer"]')?.textContent;
  expect(countdown()?.includes("15"), "Missing OTP countdown");
  now += 2_000;
  await wait(() => countdown()?.includes("13"), "The OTP countdown did not follow the clock");
  fitsPhone();
  expect(codes.length === 1 && codes[0].secretId === "secret-5" && codes[0].revision === "revision-5",
    "Wrong code requested or request lacked revision");
  now += 13_000;
  await wait(() => releaseCode && !countdown(), "The expired code stayed visible while waiting for the next one");
  privateDataHidden();
  releaseCode!();
  await wait(() => card("LOGIN_CODE")?.textContent?.includes(nextCode) && countdown()?.includes("30"),
    "A visible code did not refresh at the next period");
  click("Hide code for LOGIN_CODE");
  privateDataHidden();
  delayed = true;
  click("Show code for LOGIN_CODE");
  await wait(() => card("LOGIN_CODE")?.querySelector('[role="alert"]'), "Stale OTP reply was not rejected");
  expect(codes.length === 4, "A delayed code should get just one retry after rollover");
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
  click("Add secret"); name("NOTE"); selectKind("Text");
  const area = document.querySelector<HTMLTextAreaElement>(".vault-form textarea")!;
  expect(unmasked(area), "Text credentials remained masked by the stylesheet");
  area.value = note;
  const savedNote = await save("NOTE");
  expect(savedNote.value === note, "Multiline text was changed during save");
  click("Show text for NOTE");
  await wait(() => card("NOTE")?.textContent?.includes(note), "Secret text was truncated or interpreted as markup");
  expect(reads.at(-1)?.kind === "text" && reads.at(-1)?.revision === "revision-7", "Wrong note revision requested");
  click("Hide text for NOTE");
  privateDataHidden();
  expect([...writes, ...codes, ...reads, ...downloads].every(call => call.hostId === work.hostId && call.spriteId === work.spriteId),
    "Remote secrets crossed host or Sprite boundaries");

  // An unconfirmed write might already have succeeded on the host.
  simulateError = true;
  click("Edit LOGIN_CODE for Atlas");
  otpKey();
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
  for (const command of ["relay_remote_change_secret", "relay_remote_secret_code", "vault_secret_code", "relay_remote_resources",
    "relay_remote_reveal_secret", "relay_remote_download_secret", "reveal_vault_secret", "download_vault_secret"]) {
    await api(command, { kind: "secrets" }).catch(() => {});
  }
  privateDataHidden();
}

void verify().then(() => { document.body.dataset.testResult = "passed"; },
  reason => { document.body.dataset.testResult = String(reason); });
