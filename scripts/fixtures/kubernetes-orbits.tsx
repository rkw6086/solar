import { useState } from "react";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import "../../src/styles.css";

const wait = async <T,>(get: () => T | null | undefined | false, message: string) => {
  for (let i = 0; i < 200; i++) {
    const item = get();
    if (item) return item;
    await new Promise(resolve => setTimeout(resolve, 10));
  }
  throw new Error(message);
};
function assert(condition: unknown, message: string) {
  if (!condition) throw new Error(message);
}
function named(name: string) {
  return [...document.querySelectorAll("button")].find(button =>
    (button.getAttribute("aria-label") || button.textContent.trim()) === name);
}
async function click(name: string) {
  const button = await wait(() => named(name), `Missing ${name}`);
  flushSync(() => button.click());
}
function fill(name: string, value: string) {
  const field = [...document.querySelectorAll("label")].find(label =>
    label.querySelector("span")?.textContent === name)?.querySelector("input")!;
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(field, value);
  flushSync(() => field.dispatchEvent(new Event("input", { bubbles: true })));
}

async function test() {
  const context = "work";
  const image = "ghcr.io/rkw6086/solar-orbit:sha-" + "a".repeat(40);
  const old = { context, namespace: "lab", name: "mars", uid: "original",
    image: "ghcr.io/rkw6086/solar-orbit:sha-" + "b".repeat(40),
    helmManaged: true, upgradeAvailable: true, versionDiffers: true, needsPairing: false, ready: true };
  const other = { ...old, uid: "unknown", name: "untracked", upgradeAvailable: false };
  const owner = { id: "https://relay.example", url: "https://relay.example", name: "Research", role: "owner", paired: true };
  let contexts: string[] = [];
  const scans: any[] = [], mutations: any[] = [];
  let active = old;
  let warnOnce = false;
  Object.assign(window, { isTauri: true, __TAURI_INTERNALS__: {
    async invoke(command: string, args: any) {
      switch (command) {
        case "kubernetes_contexts": return { contexts, current: "elsewhere", image };
        case "kubernetes_orbits": scans.push(args); return [active, other];
        case "kubernetes_upgrade_orbit":
          mutations.push(args); return active = { ...old, image, upgradeAvailable: false, versionDiffers: false };
        case "kubernetes_deploy_orbit":
          mutations.push(args);
          if (warnOnce && !args.continueUnknown) {
            throw "Solar could not confirm that every device on this Relay has been updated. An older host would lose access if you approve this membership. Continue only if every desktop on this Relay is already updated.";
          }
          return { ...active, uid: "created", namespace: args.namespace, name: args.name };
        case "relay_connections": return [owner, { ...owner, id: "client", role: "client", name: "Guest" }];
        default: return null;
      }
    },
  }});
  const { KubernetesOrbits, useOrbitUpgrades } = await import("../../src/components/KubernetesOrbits");
  function Surface({ startup }: { startup: boolean }) {
    const [watched, setWatched] = useState(startup ? [{ context, namespace: old.namespace }] : []);
    const upgrades = useOrbitUpgrades({ onboardingComplete: true, orbitClusters: watched });
    const first = upgrades.offers[0];
    return <>
      {first && <button onClick={() => upgrades.setReview({ context: first.context, namespace: first.namespace })}>
        Review {upgrades.offers.length}
      </button>}
      <KubernetesOrbits upgrades={upgrades} watched={watched} onSave={async value => setWatched(value)} />
    </>;
  }
  const root = createRoot(document.getElementById("root")!);
  flushSync(() => root.render(<Surface key="empty" startup={false} />));
  await new Promise(resolve => setTimeout(resolve, 40));
  assert(!document.querySelector(".kube-panel"), "Advertised Kubernetes without a context");
  contexts = ["elsewhere", context];
  flushSync(() => root.render(<Surface key="first" startup={false} />));
  await wait(() => named("Find Orbits"), "No Kubernetes panel with configured contexts");
  assert(!scans.length && !mutations.length, "Probed an unselected cluster");
  flushSync(() => root.render(<Surface key="updated" startup />));
  await click("Review 1");
  await wait(() => named("Upgrade"), "No upgrade after reviewing the startup offer");
  assert(scans.length === 2 && scans.every(s => s.context === context && s.namespace === "lab"),
    "A startup check targeted an unselected context or namespace");
  assert(!!named("Review image") && !mutations.length, "Inferred relative age of an unknown hash or changed the cluster");
  await click("Upgrade");
  const modal = document.querySelector('[role="dialog"]')!;
  assert(!mutations.length && modal.textContent.includes(image) && modal.textContent.includes(old.image) &&
    modal.textContent.includes("Helm"), "Missing rollout review or Helm warning");
  await click("Cancel");
  assert(!mutations.length, "Cancel changed a workload");
  await click("Upgrade");
  await click("Upgrade Orbit");
  await wait(() => document.querySelector(".kube-success"), "Upgrade did not display status");
  assert(mutations[0]?.uid === old.uid && mutations[0].image === old.image && mutations[0].context === context,
    "Upgrade failed to bind the observed workload and image");
  await click("New Orbit");
  const dialog = document.querySelector('[role="dialog"]')!;
  assert(dialog.textContent.includes("Research") && !dialog.textContent.includes("Guest") && dialog.textContent.includes("10 GiB"),
    "New Orbit offered enrollment from a non-owner or omitted storage requirements");
  fill("Deployment name", "review-orbit");
  fill("Existing namespace", "new-space");
  await click("Deploy Orbit");
  await wait(() => document.querySelector(".kube-success"), "Deployment failed");
  assert(mutations.length === 2 && mutations[1].name === "review-orbit" && mutations[1].namespace === "new-space"
    && mutations[1].context === context && mutations[1].relayId === owner.id && mutations[1].uid === null,
    "Selected Relay, context or deployment changed");
  await click("Stop checking work · new-space at startup");
  assert(!named("Stop checking work · new-space at startup"), "Startup scope could not be removed");
  warnOnce = true;
  window.confirm = () => true;
  await click("New Orbit");
  fill("Deployment name", "continue-orbit");
  fill("Existing namespace", "warn-space");
  await click("Deploy Orbit");
  await wait(() => document.querySelector(".kube-success"), "Continued deployment failed");
  assert(mutations.length === 4 && mutations[2].continueUnknown !== true && mutations[3].continueUnknown === true,
    "Continued deploy did not retry with explicit confirmation");
  await wait(() => named("Stop checking work · warn-space at startup"),
    "Continued deploy did not keep the watch-this-cluster choice");
  root.unmount();
}
void test().then(() => { document.body.dataset.testResult = "passed"; }, error => { document.body.dataset.testResult = String(error); });
