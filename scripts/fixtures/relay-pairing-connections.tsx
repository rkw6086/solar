import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import type { PermissionState } from "@tauri-apps/api/core";
import { emptyBootstrap } from "../../src/types";
import "../../src/styles.css";

function expect(value: unknown, message: string) { if (!value) throw new Error(message); }
async function until<T>(read: () => T | null | undefined | false, why: string) {
  for (let n = 0; n < 200; n++) { const value = read(); if (value) return value; await new Promise(resolve => setTimeout(resolve, 15)); }
  throw new Error(why);
}
const button = (name: string) => [...document.querySelectorAll<HTMLButtonElement>("button")]
  .find(el => (el.getAttribute("aria-label") ?? el.textContent.trim()) === name);
function click(el: HTMLElement | null | undefined) { if (!el) throw new Error("Missing fixture control"); flushSync(() => el.click()); }
const text = () => document.body.textContent ?? "";
type Status = { state: string; role?: string; canApprovePairing?: boolean; paired?: boolean; code?: string };
async function check() {
  let status: Status = { state: "connected", role: "client", paired: true, canApprovePairing: true };
  let listFails = true, qrFails = false, clipboardFails = false, statusFails = false, serial = 0;
  const firstRelay = "https://relay.example.test/team";
  const secondRelay = "https://second-relay.example.test";
  const thirdRelay = "https://third-relay.example.test";
  const setupLink = (url: string) => `${url}/setup#owner=fixture-public-owner`;
  const link = setupLink(firstRelay);
  const qr = { link, width: 21, modules: Array.from({ length: 21 * 21 }, (_, i) => i % 2 === 0) };
  const request = { id:"request-1",deviceId:"fixture-client-2",code:"1234-5678-ABCD-EF12",expiresAt:Math.floor(Date.now()/1000)+600 };
  let requests = [request];
  let camera: PermissionState = "prompt", allowCamera = true;
  const calls: { command: string; args: Record<string,unknown> }[] = [];
  let multiple = false;
  const relays = new Map<string, Status>([
    [firstRelay, { state: "connected", paired: true, role: "owner", canApprovePairing: true }],
    [secondRelay, { state: "connected", paired: true, role: "client", canApprovePairing: false }],
  ]);
  let complete: (()=>void) | undefined, copied = "";
  const count = (command: string) => calls.filter(item => item.command === command).length;
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { async writeText(value: string) {
    if (clipboardFails) throw new Error("Denied"); copied = value;
  } } });
  Object.assign(window, { isTauri:true, __TAURI_EVENT_PLUGIN_INTERNALS__:{unregisterListener(){}}, __TAURI_INTERNALS__:{
    metadata:{currentWindow:{label:"main"},currentWebview:{label:"main",windowLabel:"main"}},
    transformCallback: () => ++serial, unregisterCallback() {},
    async invoke(command: string, args: Record<string,unknown> = {}) {
      calls.push({command,args});
      if (command === "plugin:event|listen") return args.handler;
      if (command === "get_bootstrap") return {...emptyBootstrap, settings:{onboardingComplete:true,desktopEnabled:false,reducedMotion:true}};
      if (command === "relay_remote_sprites" || command === "get_remote_attention") return [];
      if (command === "get_update_state") return {status:"idle",channel:"development",currentVersion:"1.0.9"};
      if (command === "plugin:app|version") return "1.0.9";
      if (command === "relay_connections") return multiple ? [...relays].map(([url, entry]) => ({
        id: url, url, state: entry.state, paired: !!entry.paired,
      })) : [];
      if (command === "relay_pairing_status") {
        if (statusFails) throw new Error("Status read failed");
        if (multiple) {
          const url = String(args.relayId ?? firstRelay);
          if (!url) return { state: "unpaired" };
          const relay = relays.get(url);
          if (!relay) throw new Error("Unknown Relay");
          return { ...relay, url, deviceId: `fixture-device-${url}` };
        }
        return { ...status, url: firstRelay, deviceId:"fixture-device" };
      }
      if (command === "plugin:barcode-scanner|check_permissions") return {camera};
      if (command === "plugin:barcode-scanner|request_permissions") {
        camera = allowCamera ? "granted" : "denied";
        return {camera};
      }
      if (command === "plugin:barcode-scanner|open_app_settings") { camera = "granted"; return; }
      if (command === "plugin:barcode-scanner|scan") return {content:link};
      if (command === "relay_pair") {
        if (multiple) {
          if (args.url !== thirdRelay) throw new Error("Pairing submitted to the wrong Relay");
          const status = {state:"confirmRequired",role:"client",code:request.code};
          relays.set(thirdRelay, status);
          return {...status, url: thirdRelay};
        }
        status = {state:"awaitingApproval",role:"client",code:request.code};
        return status;
      }
      if (command === "relay_confirm_pairing" && multiple) {
        if (args.relayId !== thirdRelay || args.code !== request.code) throw new Error("Code submitted to the wrong Relay");
        const status = {state:"connected",role:"client",paired:true,canApprovePairing:true};
        relays.set(thirdRelay, status);
        return {...status, url: thirdRelay};
      }
      if (command === "relay_pairing_qr") {
        if (qrFails) throw new Error("QR unavailable");
        return multiple ? {...qr, link:setupLink(String(args.relayId))} : qr;
      }
      if (command === "relay_pairing_link") return multiple ? setupLink(String(args.relayId)) : link;
      if (command === "relay_pairing_requests") { if (listFails) throw new Error("Request inbox unavailable"); return {requests}; }
      if (command === "relay_approve_pairing") { await new Promise<void>(resolve => {complete = resolve;}); requests = []; return; }
      return null;
    }
  } });
  const { App } = await import("../../src/App");
  const { RelayPairingPanel } = await import("../../src/components/RelayPairingPanel");
  const root = createRoot(document.getElementById("root")!);
  flushSync(() => root.render(<App />)); click(await until(() => button("Connections"), "Could not find Connections in launcher"));
  await until(() => button("Add a device"), "Approved client could not invite a device");
  const sections = [document.querySelector(".connections-page > .relay-pairing"),document.querySelector('section[aria-labelledby="connections-models-heading"]'),
    document.querySelector('section[aria-labelledby="connections-tools-heading"]')];
  const rules = [...document.querySelectorAll<HTMLElement>(".connections-page > hr.connections-divider")];
  expect(sections.every(Boolean) && rules.length === 2, "Connections did not separate Relay, models, and MCP");
  expect(parseFloat(getComputedStyle(sections[0]!).paddingTop) >= 20, "Relay card lacks breathing room");
  rules.forEach((rule,i)=>{
    expect(parseFloat(getComputedStyle(rule).borderTopWidth) >= 1 && rule.getBoundingClientRect().width > 200, "Connections separator is not visible");
    expect(rule.getBoundingClientRect().top - sections[i]!.getBoundingClientRect().bottom >= 15 &&
      sections[i+1]!.getBoundingClientRect().top - rule.getBoundingClientRect().bottom >= 15, "Connections separator crowds a neighboring section");
  });
  click(button("Add a device"));
  const invite = () => document.querySelector<HTMLInputElement>(".relay-invite input[readonly]");
  await until(() => invite()?.value === link && text().includes("Request inbox unavailable"), "Inbox failure hid the approved client's link");
  expect(document.querySelector("canvas.relay-qr"), "Trusted QR code not shown");
  click(button("Copy pairing link")); await until(() => copied === link && text().includes("Pairing link copied."), "Copy did not use the full trusted link");
  listFails = false; click(button("Retry requests"));
  await until(() => button("Approve") && text().includes(request.code), "Capable client did not receive the complete comparison code");
  click(button("Approve"));
  expect(count("relay_approve_pairing") === 1 && calls.find(call=>call.command==="relay_approve_pairing")?.args.code === request.code && button("Done")?.disabled,
    "Approval omitted the comparison code or allowed conflicting actions");
  complete!(); await until(() => text().includes("Device approved") && !button("Done")?.disabled, "Approved client saw no confirmation");
  click(button("Done")); click(button("Add a device")); await until(() => invite()?.value === link && text().includes(request.code), "Reopening lost the link or recent approval code");
  let mount = 0;
  function panel(next: Status, mobile=false) { status=next; flushSync(()=>root.render(<RelayPairingPanel mobile={mobile} key={++mount} />)); }

  for (const flag of [false, undefined]) {
    panel({ state:"connected", paired:true, role:"client", canApprovePairing:flag }); qrFails = true;
    const reads = count("relay_pairing_requests"); click(await until(()=>button("Add a device"), "Legacy client lost access to the link"));
    await until(()=>invite()?.value === link && text().includes("update your Relay"), "Legacy approval guidance or QR fallback missing");
    expect(!document.querySelector("canvas.relay-qr") && !button("Approve") && count("relay_pairing_requests")===reads, "Legacy client issued privileged requests");
    clipboardFails = true; click(button("Copy pairing link")); await until(()=>text().includes("Copy the selected pairing link manually"), "Clipboard denial left no manual copy path");
    expect(document.activeElement===invite() && invite()?.selectionEnd===link.length, "Trusted link was not selected for manual copy");
  }
  qrFails=false; clipboardFails=false; requests=[request];
  panel({state:"connected",role:"owner",paired:true},true); click(await until(()=>button("Add a device"), "Legacy owner lost approval tools"));
  click(await until(()=>button("Decline"), "Owner did not receive requests")); complete!();
  await until(()=>text().includes("Pairing request declined."), "Decline had no confirmation");
  const last = calls.filter(call=>call.command==="relay_approve_pairing").at(-1)?.args;
  expect(last?.allow===false && last?.id===request.id && last?.code === request.code, "Decline did not identify the full request");

  const reads = count("relay_pairing_requests");
  panel({state:"unreachable",role:"client",paired:true}); click(await until(()=>button("Add a device"), "Existing offline pairing lost local trusted link"));
  await until(()=>invite()?.value===link && text().includes("Reconnect to the Relay"), "Offline controls implied approvals were available");
  expect(count("relay_pairing_requests")===reads && !button("Approve"), "Offline device offered approval");
  panel({state:"awaitingApproval",role:"client",code:request.code}); await until(()=>text().includes("Waiting for device approval"), "Joining status missing");
  expect(!button("Add a device") && !button("Approve"), "Pending client could invite or approve");
  panel({state:"connected",role:"sprite",paired:true,canApprovePairing:true}); await until(()=>text().includes("Connected") && !text().includes("Checking Relay connection"), "Sprite status missing");
  expect(!button("Add a device"), "A Sprite process was offered pairing management");
  statusFails=true; panel({state:"unpaired"}); await until(()=>button("Retry connection"), "Missing initial status retry");
  expect(!button("Pair"), "A failed status check misrepresented a saved pairing as unpaired");
  statusFails=false; click(button("Retry connection")); await until(()=>button("Pair"), "Connection status retry did not recover");

  const cameraCalls = () => calls.filter(call => call.command.startsWith("plugin:barcode-scanner|"))
    .map(call => call.command.split("|")[1]).join(",");
  panel({state:"unpaired"},true);
  await until(()=>button("Scan pairing QR"), "Mobile QR scan missing");
  expect(!cameraCalls(), "Camera permissions were checked before the Scan pairing QR button was pressed");
  click(button("Scan pairing QR"));
  await until(()=>text().includes("Waiting for device approval"), "QR data did not go through Relay pairing after permission grant");
  expect(cameraCalls()==="check_permissions,request_permissions,scan", "First tap did not request camera permission before scanning");
  expect(calls.findLast(call=>call.command==="relay_pair")?.args.url===link, "Scanned link changed before Relay pairing");

  camera="prompt-with-rationale"; allowCamera=false;
  panel({state:"unpaired"},true);
  click(await until(()=>button("Scan pairing QR"), "Expected Scan button before permission denial"));
  await until(()=>button("Open app settings") && text().includes("Allow camera access in Settings"), "Permission denial lacks recovery guidance");
  expect(cameraCalls()==="check_permissions,request_permissions,scan,check_permissions,request_permissions", "Denied permission still started scanning");
  const pairingUrl = document.querySelector<HTMLInputElement>(".relay-form input")!;
  expect(!pairingUrl.disabled, "Camera denial disabled the URL fallback");
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(pairingUrl, link);
  flushSync(()=>pairingUrl.dispatchEvent(new Event("input",{bubbles:true})));
  await until(()=>button("Pair")?.disabled===false, "URL fallback did not accept a pairing link after denial");
  click(button("Pair"));
  await until(()=>text().includes("Waiting for device approval"), "URL fallback did not submit to Relay pairing");

  panel({state:"unpaired"},true);
  click(await until(()=>button("Scan pairing QR"), "Expected Scan button after permission denial"));
  click(await until(()=>button("Open app settings"), "App settings recovery was unavailable"));
  await until(()=>button("Scan pairing QR")?.disabled===false && count("plugin:barcode-scanner|open_app_settings")===1, "App settings action was not sent");
  click(button("Scan pairing QR"));
  await until(()=>text().includes("Waiting for device approval"), "QR scanning did not recover after permission was granted in settings");
  expect(cameraCalls()==="check_permissions,request_permissions,scan,check_permissions,request_permissions,check_permissions,open_app_settings,check_permissions,scan",
    "Settings recovery issued an unnecessary permission request");

  multiple = true;
  requests = [request];
  const scopedCalls = calls.length;
  const select = () => document.querySelector<HTMLSelectElement>(".relay-pairing select");
  const selectRelay = (id: string) => {
    const control = select()!;
    flushSync(() => { control.value = id; control.dispatchEvent(new Event("change", { bubbles: true })); });
  };
  const enter = (input: HTMLInputElement, value: string) => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    flushSync(() => input.dispatchEvent(new Event("input", { bubbles: true })));
  };
  panel({state:"unpaired"});
  await until(() => select()?.options.length === 3 && text().includes("Owner connected"), "Two saved Relays were not selectable");
  click(button("Add a device"));
  await until(() => invite()?.value === setupLink(firstRelay) && button("Approve"), "First Relay did not open its trusted link and approval inbox");
  selectRelay(secondRelay);
  await until(() => select()?.value === secondRelay && text().includes(secondRelay) && button("Add a device"), "Switching to the second Relay did not load its status");
  click(button("Add a device"));
  await until(() => invite()?.value === setupLink(secondRelay) && text().includes("update your Relay"), "Second Relay did not show its own trusted link and limited permissions");
  expect(!button("Approve"), "Second Relay inherited the first Relay’s approval controls");

  selectRelay("");
  await until(() => button("Pair"), "Adding a third Relay was unavailable while paired to others");
  enter(document.querySelector<HTMLInputElement>(".relay-form input")!, thirdRelay);
  click(button("Pair"));
  await until(() => text().includes("Verify the pairing code") && select()?.value === thirdRelay, "Pairing did not select the new Relay for confirmation");
  enter(document.querySelector<HTMLInputElement>(".relay-form input")!, request.code);
  click(button("Confirm"));
  await until(() => select()?.options.length === 4 && button("Add a device") && text().includes(thirdRelay), "Confirmed Relay did not join the list with the previously paired Relays");

  selectRelay(firstRelay);
  click(await until(() => text().includes("Owner connected") && button("Add a device"), "Returning to the first Relay did not restore its status"));
  click(await until(() => invite()?.value === setupLink(firstRelay) && button("Approve"), "Returning to the first Relay did not restore its trusted inbox"));
  complete!();
  await until(() => text().includes("Device approved"), "Approval did not complete on the selected Relay");
  const scoped = calls.slice(scopedCalls);
  expect([firstRelay, secondRelay].every(id => scoped.some(call => call.command === "relay_pairing_qr" && call.args.relayId === id)),
    "QR generation did not use the selected Relay");
  expect([firstRelay, secondRelay, thirdRelay].every(id => scoped.some(call => call.command === "relay_pairing_status" && call.args.relayId === id)),
    "Selected Relay status did not use the requested Relay ID");
  expect(scoped.filter(call => call.command === "relay_pairing_requests").every(call => call.args.relayId === firstRelay),
    "Approval request polling leaked across Relays");
  expect(scoped.find(call => call.command === "relay_approve_pairing")?.args.relayId === firstRelay &&
    scoped.find(call => call.command === "relay_confirm_pairing")?.args.relayId === thirdRelay, "Approval or confirmation used the wrong Relay");
  root.unmount();
}
void check().then(()=>{document.body.dataset.testResult="passed";}, reason=>{document.body.dataset.testResult=String(reason);});
