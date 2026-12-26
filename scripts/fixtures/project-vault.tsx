import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import type { Bootstrap, Orbit, Project } from "../../src/types";
import type { VaultSecret } from "../../src/components/SecretsVault";
import type { RemoteOrbit } from "../../src/components/remoteOrbits";

function expect(value: unknown, message: string) { if (!value) throw new Error(message); }
const tick = () => new Promise<void>(resolve => setTimeout(resolve, 10));
async function wait(check: () => unknown, message: string) {
  for (let i = 0; i < 50; i++) { if (check()) return; await tick(); }
  throw new Error(message);
}
const button = (name: string) => [...document.querySelectorAll("button")].find(el => (el.getAttribute("aria-label") ?? el.textContent.trim()) === name);
function click(el: HTMLElement | null | undefined) { if (!el) throw new Error("Control missing"); flushSync(() => el.click()); }
function text(input: HTMLInputElement | HTMLTextAreaElement, value: string) {
  Object.getOwnPropertyDescriptor(input instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype, "value")!.set!.call(input, value);
  flushSync(() => input.dispatchEvent(new Event("input", { bubbles: true })));
}

async function check() {
  const orbit = { id: "orbit-1", name: "Halo", projectIds: [] } as unknown as Orbit;
  const project: Project = { id: "p", directory: "", description: "", name: "example", gitUrl: "https://example.test/owner/example.git" };
  const data = { orbits: [orbit], projects: [project], projectDenials: [] } as unknown as Bootstrap;
  let saved: Project | undefined, grant: Record<string, unknown> | undefined, fileSaved = false, textSaved = false, metadataOnly = false;
  let entries: VaultSecret[] = [];
  const reads: Record<string, unknown>[] = [], downloads: Record<string, unknown>[] = [];
  const fakeValue = "synthetic-vault-fixture-value";
  const remoteValue = "synthetic-remote-vault-value";
  const remoteFile = "synthetic-remote-file-name.pem";
  const work: RemoteOrbit = { hostId: "work/host", orbitId: "atlas", name: "Atlas", role: "Assistant", color: "#6688bb", online: true, relayName: "Work Relay" };
  const teammate = { ...work, orbitId: "beacon", name: "Beacon" };
  const home = { ...work, hostId: "home/host", relayName: "Home Relay" };
  const inactive = { ...work, hostId: "inactive/host", online: false };
  Object.assign(window, { isTauri: true, __TAURI_INTERNALS__: {
    async invoke(command: string, args: Record<string, unknown>) {
      if (command === "get_project_diff") {
        expect(args.projectId === project.id, "Diff used wrong project");
        return { isGit: true, checkouts: [{ orbitId: orbit.id, files: [{ path: "settings.toml", patch: "-old\n+new", truncated: false }], truncated: false },
          { orbitId: "archived", files: [], truncated: false }] };
      }
      if (command === "set_project_orbit_access") {
        grant = args; data.projectDenials = args.allowed ? [] : [{ projectId: project.id, orbitId: orbit.id }];
        orbit.projectIds = args.allowed ? [project.id] : []; return orbit;
      }
      if (command === "choose_project_directory") return { directory: "/projects/example", name: "example", isGitRoot: true };
      if (command === "resolve_project_directory") return { directory: "/projects/example", name: "example", isGitRoot: true };
      if (command === "save_project") { saved = args.project as Project; return saved; }
      if (command === "list_vault_secrets") return entries;
      if (command === "reveal_vault_secret") { reads.push(args); return fakeValue; }
      if (command === "download_vault_secret") { downloads.push(args); return true; }
      if (command === "relay_remote_resources") {
        expect(args.kind === "secrets" && args.hostId !== inactive.hostId, "Vault requested the wrong resource or contacted an offline host");
        return { items: [{ id: "same-id", name: args.hostId === work.hostId ? "WORK_DEPLOY" : "HOME_DEPLOY",
          kind: "file", orbitId: args.orbitId, value: remoteValue, fileName: remoteFile },
        { id: "ungranted", name: "UNGRANTED", kind: "text", orbitId: "another-orbit" }] };
      }
      if (command === "save_vault_secret") {
        const draft = args.draft as Partial<VaultSecret> & { value?: string; dataBase64?: string };
        if (draft.kind === "text" && !draft.id) {
          expect(draft.value === fakeValue && draft.name === "DEPLOY" && !draft.orbitIds?.length, "New text or default access was wrong");
          textSaved = true;
        } else if (draft.kind === "file") {
          expect(draft.fileName === "config.txt" && draft.dataBase64 === btoa("fixture") && !draft.value, "File was not sent as an opaque payload");
          fileSaved = true;
        } else {
          expect(!("value" in draft) && !("dataBase64" in draft) && draft.orbitIds?.[0] === orbit.id, "Editing grants replaced or disclosed a value");
          metadataOnly = true;
        }
        const metadata = { id: draft.id ?? draft.name!, name: draft.name!, kind: draft.kind!, orbitIds: draft.orbitIds!, fileName: draft.fileName };
        entries = [...entries.filter(entry => entry.id !== metadata.id), metadata]; return metadata;
      }
      if (command === "delete_vault_secret") { entries = entries.filter(entry => entry.id !== args.secretId); return; }
      if (command === "report_frontend_event") return;
      throw new Error("Unexpected fixture command");
    },
  } });
  const { ProjectControls } = await import("../../src/components/ProjectControls");
  const { ProjectForm } = await import("../../src/components/Forms");
  const { SecretsVault } = await import("../../src/components/SecretsVault");
  const root = createRoot(document.getElementById("root")!);
  const render = (ui: React.ReactNode) => flushSync(() => root.render(ui));
  render(<ProjectForm onClose={() => {}} onSaved={() => {}} />);
  click([...document.querySelectorAll("label")].find(el => el.textContent === " Remote Git repository"));
  const url = document.querySelector<HTMLInputElement>('input[placeholder^="https://"]')!;
  text(url, project.gitUrl!);
  click(button("Save project")); await wait(() => saved?.gitUrl === project.gitUrl && saved?.directory === "", "Git project form required a local folder");
  render(<ProjectForm key="local" onClose={() => {}} onSaved={() => {}} />);
  click(button("Choose folder")); await wait(() => document.querySelector('input[readonly]')?.getAttribute("value") === "example", "Folder picker did not use the Git root name");
  click(button("Save project")); await wait(() => saved?.directory === "/projects/example" && !saved.gitUrl, "Local project retained a remote URL");
  render(<ProjectControls project={project} data={data} refresh={async () => {}} />);
  click(button("Orbit access for example"));
  const select = document.querySelector<HTMLSelectElement>('select[aria-label="Project access for Halo"]')!;
  expect(select.value === "auto", "Unassigned Orbit was shown as explicitly allowed or blocked");
  select.value = "block"; flushSync(() => select.dispatchEvent(new Event("change", { bubbles: true })));
  await wait(() => grant?.allowed === false && grant?.orbitId === orbit.id && grant?.projectId === project.id && select.value === "block" && !select.disabled, "Could not block an unassigned Orbit");
  orbit.projectIds = [project.id];
  render(<ProjectControls project={project} data={data} refresh={async () => {}} />);
  expect(select.value === "block", "A stale alias grant hid the effective block");
  select.value = "allow"; flushSync(() => select.dispatchEvent(new Event("change", { bubbles: true })));
  await wait(() => grant?.allowed === true && select.value === "allow" && !select.disabled, "Explicitly allowing the Orbit did not clear its block");
  click(button("Close dialog")); click(button("Review changes in example"));
  await wait(() => document.querySelector("summary")?.textContent?.includes("settings.toml"), "Diff skipped checkout");
  expect(!document.querySelector('pre') && document.body.textContent?.includes("Halo’s checkout") && document.body.textContent?.includes("No uncommitted changes"), "Diff rows or clean checkout state are wrong");
  click(document.querySelector("summary")); await wait(() => document.querySelector('pre')?.textContent?.includes("+new"), "Expansion did not show Git changes");

  const vault = (remoteOrbits: RemoteOrbit[]) => render(<SecretsVault orbits={[orbit]} remoteOrbits={remoteOrbits} />);
  const remoteCards = () => [...document.querySelectorAll<HTMLElement>(".remote-secret-card")];
  vault([work, teammate, home, inactive]); await wait(() => button("Add secret"), "Vault didn't open");
  await wait(() => remoteCards().length === 3, "Grants for same-ID references collided across Orbits or Relays");
  expect(remoteCards().every(card => card.querySelector(".remote-orbit-badge")?.textContent === "Remote" && !card.querySelector("button"))
    && remoteCards().some(card => card.textContent?.includes("Beacon · Work Relay") && card.textContent.includes("SOLAR_SECRET_WORK_DEPLOY"))
    && remoteCards().some(card => card.textContent?.includes("Atlas · Home Relay") && card.textContent.includes("SOLAR_SECRET_HOME_DEPLOY")),
  "Remote cards lost an Orbit or Relay source, exposed editing controls, or did not show usable references");
  expect(![remoteValue, remoteFile, "UNGRANTED"].some(value => document.body.innerHTML.includes(value) || JSON.stringify(localStorage).includes(value)),
    "An unexpected secret value, filename, or ungranted reference appeared on the client");
  click(button("Add secret")); text(document.querySelector("input[data-dialog-initial-focus]")!, "deploy");
  text(document.querySelector("textarea")!, fakeValue); click(button("Save secret"));
  await wait(() => textSaved && button("Edit DEPLOY"), "No text reference saved");
  expect(!reads.length && !document.body.textContent?.includes(fakeValue), "Listing secrets automatically fetched or showed text");
  click(button("Show text for DEPLOY"));
  await wait(() => document.body.textContent?.includes(fakeValue), "Text was unavailable on its card");
  expect(reads.length === 1 && reads[0].secretId === "DEPLOY" && reads[0].kind === "text" &&
    !document.querySelector(".vault-form") && !JSON.stringify([localStorage, sessionStorage]).includes(fakeValue),
    "Showing text opened the editor, used the wrong secret or persisted a value");
  click(button("Hide text for DEPLOY"));
  expect(!document.body.innerHTML.includes(fakeValue), "Hiding text left the saved value in the DOM");
  click(button("Edit DEPLOY")); expect(document.querySelector("textarea")?.value === "", "Stored value was echoed back");
  click(document.querySelector('input[type="checkbox"]')); click(button("Save secret"));
  await wait(() => metadataOnly && document.body.textContent?.includes("Shared with Halo"), "Grant change failed");
  click(button("Add secret")); text(document.querySelector("input[data-dialog-initial-focus]")!, "DEPLOY_FILE");
  click([...document.querySelectorAll("label")].find(el => el.textContent === "File"));
  const list = new DataTransfer(); list.items.add(new File(["fixture"], "config.txt"));
  document.querySelector<HTMLInputElement>('input[type="file"]')!.files = list.files; click(button("Save secret"));
  await wait(() => fileSaved && button("Delete DEPLOY_FILE"), "File reference was not saved");
  expect(!downloads.length && document.body.textContent?.includes("config.txt"), "The file name was missing or caused an automatic download");
  click(button("Download file for DEPLOY_FILE"));
  await wait(() => downloads.length === 1 && !button("Download file for DEPLOY_FILE")?.disabled, "The file download did not complete");
  expect(downloads[0].secretId === "DEPLOY_FILE" && Object.keys(downloads[0]).length === 1 && !document.querySelector(".vault-form"),
    "Download must send only the ID without opening the editor");
  click(button("Delete DEPLOY_FILE")); expect(entries.length === 2, "Delete bypassed confirmation");
  click(button("Delete secret")); await wait(() => !button("Delete DEPLOY_FILE") && entries.length === 1, "Delete didn't remove the selected reference");
  vault([home]);
  expect(!remoteCards().some(card => card.textContent?.includes("Work Relay")), "Revoked references were kept while refreshing");
  await wait(() => remoteCards().length === 1 && remoteCards()[0].textContent?.includes("Atlas · Home Relay"), "The still-shared Relay did not reload");
  root.unmount();
}
void check().then(() => { document.body.dataset.testResult = "passed"; }, reason => { document.body.dataset.testResult = String(reason); });
