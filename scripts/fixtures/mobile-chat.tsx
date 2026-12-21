import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import "../../src/styles.css";

function expect(check: unknown, why: string) { if (!check) throw new Error(why); }
async function wait<T>(read: () => T | null | false | undefined, why: string) {
  for (let n=0; n<180; n++) { const value=read(); if (value) return value; await new Promise(r=>setTimeout(r, 20)); }
  throw new Error(why);
}
const find = (selector: string) => document.querySelector<HTMLElement>(selector);
const visible = (el: HTMLElement | null) => !!el?.getClientRects().length && !el.closest("[inert]");
const button = (label: string) => [...document.querySelectorAll<HTMLButtonElement>("button")]
  .find(el => visible(el) && (el.getAttribute("aria-label") || el.textContent.trim()) === label);
const click = (el: HTMLElement | undefined | null) => { if (!el) throw new Error("Missing button"); flushSync(()=>el.click()); };
const inboxRow = (name: string) => [...document.querySelectorAll<HTMLButtonElement>(".mobile-chat-list:not(.mobile-attention) button")]
  .find(row => row.querySelector("strong")?.textContent === name);
const words = () => document.body.textContent ?? "";
const setInput = (el: HTMLInputElement | HTMLTextAreaElement, value: string) => {
  const prototype = el instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
  Object.getOwnPropertyDescriptor(prototype,"value")!.set!.call(el,value);
  flushSync(()=>el.dispatchEvent(new Event("input",{bubbles:true})));
};
const threadChoice = (title: string) => [...document.querySelectorAll<HTMLButtonElement>('[role="dialog"] .thread-choice')]
  .find(el => el.querySelector("strong")?.textContent === title);

async function run() {
  const calls: {command:string;args:Record<string,unknown>}[] = [];
  const terminal: { kind: string; sessionId: string; cursor: number; sequence: number; input: string; cols: number; rows: number; directory?: string }[] = [];
  let continueRead: (() => void) | undefined;
  Object.defineProperty(navigator, "userAgent", { value: "Android Solar WebView" });
  let widgetTarget: Record<string, string> = {};
  let paired = false, online = true, approvals = true, serial = 0, threadWorking = true;
  const at = "2026-12-10T11:00:00.000Z";
  const code = "<b>Plain & safe</b>";
  const projectPatch = `@@ -1 +1 @@\n-old line\n+<b data-untrusted>${"new line ".repeat(120)}</b>\n`;
  const callbacks = new Map(), listeners = new Map();
  function emit(event: string, payload: unknown) {
    for (const [id,name] of listeners) if (name === event) callbacks.get(id)?.({ event,id,payload });
  }
  Object.assign(window, { isTauri:true, __TAURI_EVENT_PLUGIN_INTERNALS__:{unregisterListener(){}}, __TAURI_INTERNALS__:{
    metadata:{currentWindow:{label:"main"},currentWebview:{label:"main",windowLabel:"main"}}, unregisterCallback() {},
    transformCallback(cb: unknown) { callbacks.set(++serial,cb); return serial; },
    async invoke(command: string, args: Record<string,unknown> = {}) {
      calls.push({command,args});
      if (command === "take_android_widget_target") {
        const target = widgetTarget;
        widgetTarget = {};
        return target;
      }
      if (command === "plugin:event|listen") { listeners.set(args.handler,args.event); return args.handler; }
      if (command === "plugin:event|unlisten") { listeners.delete(args.eventId); return; }
      if (command === "relay_pair" || command === "relay_pairing_status") {
        if (command === "relay_pair") paired=true;
        return paired ? {state:"connected",paired:true,url:"https://fixture.invalid",deviceId:"mobile",role:"client"} : {state:"unpaired"};
      }
      if (command === "relay_remote_sprites") return [
        {spriteId:"same/id",hostId:"office",name:"Nova",role:"Researcher",color:"#00aa99",hostName:"Office",relayName:"lab.example",online},
        {spriteId:"zephyr",hostId:"office",name:"Zephyr",role:"Analyst",color:"#00aa99",hostName:"Office",relayName:"lab.example",online},
        {spriteId:"survey",hostId:"office",name:"Planning",role:"Team",color:"#114488",hostName:"Office",relayName:"lab.example",kind:"team",online},
        {spriteId:"same/id",hostId:"studio",name:"Indigo",role:"Writer",color:"#114488",hostName:"Studio",relayName:"team.example",online:true},
        {spriteId:"survey",hostId:"work",name:"Survey",role:"Team",color:"#114488",hostName:"Work",relayName:"team.example",kind:"team",objective:"Review the survey results.",online:true}];
      if (command === "relay_remote_resources") {
        if (args.hostId !== "office" || args.spriteId !== "same/id") throw new Error("Wrong mobile resource route");
        if (args.kind === "routines") return {items:[{id:"report",spriteId:"same/id",title:"Overnight report",prompt:"Publish the **report**.",trigger:"cron",cron:"0 9 * * 1-5",enabled:true,intervalMinutes:0}]};
        if (args.kind === "memories") return {items:[{id:"memory",spriteIds:["same/id","zephyr"],content:"Research preferences\n\nUse the **project brief**.",createdAt:at},
          {id:"private",spriteIds:["same/id","unshared"],content:"Private note content",createdAt:at}]};
        if (args.kind === "skills") return {items:[{id:"skill",title:"Summarize updates",description:"Weekly reporting",instructions:"Summarize **new findings**.",scope:"sprite",spriteIds:["same/id"],projectIds:[],updatedAt:at}]};
        if (args.kind === "secrets") return {items:[
          {id:"publish",name:"PUBLISH_TOKEN",kind:"text",spriteId:"same/id",value:"test-secret-value"},
          {id:"signing",name:"SIGNING_FILE",kind:"file",spriteId:"same/id",fileName:"private-file.fixture",dataBase64:"dGVzdC1maWxl"},
          {id:"private",name:"OTHER_TOKEN",kind:"text",spriteId:"zephyr"}]};
        if (args.kind === "projects") return {items:[
          {id:"field-notes",name:"Field notes",source:"git",spriteId:"same/id",diff:{additions:1,deletions:1,fileCount:1,truncated:false},directory:"/private/field-notes"},
          {id:"zephyr-project",name:"Another Sprite’s project",source:"folder",spriteId:"zephyr"}]};
      }
      if (command === "relay_remote_project_diff") {
        if (args.hostId !== "office" || args.spriteId !== "same/id" || args.projectId !== "field-notes") throw new Error("Wrong mobile project diff route");
        return {isGit:true,checkouts:[{spriteId:"same/id",files:[{path:"notes.md",patch:projectPatch,truncated:false}],truncated:false}]};
      }
      if (command === "relay_remote_threads") {
        const thread = {spriteIds:["same/id"],leadSpriteId:"same/id",createdAt:at};
        if (args.routineId === "report") return {conversations:[{...thread,id:"night",title:"Latest report run",routineId:"report",routineRun:true}]};
        const activeConversations = threadWorking ? [{...thread,id:"active-task",title:"Older task thread",parentConversationId:"main-thread"}] : [];
        return args.before === "day" ? {conversations:[{...thread,id:"night",title:"Nightly report",routineRun:true}],activeConversations}
          : {conversations:[{...thread,id:"main-thread",title:"Nova",mainThread:true},{...thread,id:"day",title:"Daily review"}],nextCursor:"day",activeConversations};
      }
      if (command === "relay_remote_terminal") {
        const action = args.action as typeof terminal[number];
        terminal.push(action);
        const reply = {sessionId:"shell", cursor:0, output:"", exited:false, truncated:false};
        if (action.kind === "exchange") {
          if (action.sequence === 1) {
            const output = "\x1b[6n\x1b]2;UNTRUSTED\x07\x1b]8;;https://example.test\x07hello\x1b]8;;\x07";
            return {...reply, cursor:output.length, output:btoa(output), truncated:true};
          }
          if (action.sequence === 2) await new Promise<void>(resolve => { continueRead = resolve; });
          if (action.sequence === 3) throw new Error("PRIVATE_TERMINAL_FAILURE");
        }
        return {...reply, cursor:action.cursor ?? 0};
      }
      if (command === "relay_remote_history") { const id = args.conversationId || "main-thread";
        return {conversationId:id,messages:[{id:"m",spriteId:"same/id",conversationId:id,role:"assistant",content:id==="night"?"Routine history":"Hi from Office",createdAt:at,
          attachments:[{id:"txt",name:"note.txt",kind:"text",size:20,mimeType:"text/plain"}]}],providerConnected:true,
          tasks: approvals ? [{id:"task",spriteId:"same/id",conversationId:id,status:"running",createdAt:at}] : [],
          terminalEnabled: id === "main-thread",
          checklistItems: id === "main-thread" ? [{id:"step", spriteId:"same/id", title:"Review comments", priority:"normal", status:"pending",
            goal:{id:"draft", title:"Publish the draft", priority:"normal", status:"active", current:true, completed:1, total:2,
              conversationId:id, objective:"Publish after review", successCriteria:"", summary:"", createdAt:at, updatedAt:at}}] : [],
          approvals: approvals ? [{id:"approval",taskId:"task",spriteId:"same/id",tool:"shell_run",arguments:{command:"pwd"}}] : []};
      }
      if (command === "relay_remote_send") return {submission:{delivery:"started",taskId:"sent"}};
      if (command === "relay_remote_approval") { approvals=false;return; }
      if (command === "relay_remote_attachment_data") return {name:"note.txt",mimeType:"text/plain",dataBase64:btoa(code)};
      return null;
    }
  } });
  history.replaceState({},"","#relay-mobile");
  const root=createRoot(document.getElementById("root")!);
  const {MobileApp}=await import("../../src/components/MobileApp");
  function Surface() {
    const [hash,setHash]=useState(location.hash);
    useEffect(()=>{const update=()=>setHash(location.hash);window.addEventListener("hashchange",update);return()=>window.removeEventListener("hashchange",update);},[]);
    return <div id="mobile-viewport" style={{ width: 375 }}><MobileApp routeHash={hash} /></div>;
  }
  flushSync(()=>root.render(<Surface/>));
  click(await wait(()=>button("Open Relay settings"),"Unpaired mobile launch did not explain setup"));
  await wait(()=>button("Scan pairing QR"),"Mobile settings did not expose QR pairing");
  // Simulate native approval finishing on the second device.
  paired=true;
  const switches=[...document.querySelectorAll<HTMLInputElement>('input[role=switch]')];
  expect(switches.length===2 && switches.every(input=>!input.checked), "Unexpected chat preferences");
  click(switches[0]); click(switches[1]);
  click(button("Back to Sprite inbox")); await wait(()=>find(".mobile-sprite"),"Paired directory failed");
  const categories = () => [...document.querySelectorAll(".mobile-chat-list[aria-label]")].map(section =>
    [section.getAttribute("aria-label"), ...[...section.querySelectorAll("strong")].map(row => row.textContent)].join("/")).join(",");
  expect(categories()==="Direct messages/Indigo/Nova/Zephyr,Teams/Planning/Survey","Chats should be separated by type across all Relays");
  expect(inboxRow("Nova")?.textContent?.includes("lab.example · Office") && inboxRow("Indigo")?.textContent?.includes("team.example · Studio"),
    "Removing host headings lost the source for a Sprite with the same ID on another host");
  expect(inboxRow("Planning")?.querySelector(".mobile-team-avatar") && inboxRow("Nova")?.querySelector(".planet-art"),
    "Team rows should be visually distinct from Sprite chats");
  const filter=document.querySelector<HTMLInputElement>(".mobile-search input")!;
  setInput(filter,"LAB.EXAMPLE");
  expect(categories()==="Direct messages/Nova/Zephyr,Teams/Planning","Relay search should keep both categories");
  setInput(filter,"survey");
  expect(categories()==="Teams/Survey","A Team-only search showed an empty Sprite section");
  setInput(filter,"unknown");
  expect(!categories() && words().includes("No matching chats"),"Missing empty chat search state");
  setInput(filter,"");
  await wait(()=>!button("Refresh chats")?.disabled,"Refresh never enabled");
  click(button("Refresh chats")); await wait(()=>calls.some(call=>call.command==="relay_sync" && call.args.direction==="receive"),"Refresh did not request fresh host inventories");
  click(inboxRow("Nova")); await wait(()=>words().includes("Hi from Office") && button("Allow once"),"Main chat, transcript, or approvals missing");
  expect(location.hash.includes("office/same%2Fid") && find(".large-chat-text"),"Host selection or saved chat size lost");
  click(button("Allow once")); await wait(()=>!button("Allow once"),"Approval did not refresh");
  const banner = await wait(()=>find(".chat-header + .thread-goal-slot .thread-goal-banner"),"Missing goal below the chat header");
  expect(banner.textContent?.includes("Publish the draft") && banner.textContent.includes("1/2")
    && banner.scrollWidth <= banner.clientWidth, "Remote goal title or count was missing or overflowed");
  click(banner);
  await wait(()=>words().includes("Review comments"), "Mobile banner did not open the current task list");
  expect(!button("Pause goal") && !button("Make current"),"Mobile offered host-only actions");
  history.back(); await wait(()=>!find(".thread-tasks-popover") && button("Back to Sprite inbox"),"System Back did not close goals");
  click(button("Terminal"));
  expect(button("Sprite workspace")?.getAttribute("aria-pressed") === "true" && words().includes("remote host")
    && !terminal.length, "Opening the chooser started a terminal or omitted its remote destination");
  click(button("My home"));
  click(button("Open terminal"));
  const screen = await wait(()=>find(".terminal-screen .xterm-rows")?.textContent?.includes("hello") && find(".terminal-screen"),
    "Remote terminal did not render host output");
  expect(words().includes("Some output was skipped") && !document.title.includes("UNTRUSTED")
    && !screen.querySelector("a"), "Output truncation or terminal escape handling failed");
  await wait(()=>continueRead,"Terminal stopped polling");
  expect(terminal[0].kind === "open" && terminal[0].directory === "home" && terminal[0].cols >= 20 && terminal[0].rows >= 5
    && terminal[1].sequence === 1 && terminal[1].cursor === 0 && terminal[2].cursor > 0
    && !terminal[1].input && !terminal[2].input, "Bad terminal sequencing or host output generated input");
  const entry = screen.querySelector("textarea")!;
  const paste = new DataTransfer();
  paste.setData("text/plain", "a".repeat(8200));
  entry.dispatchEvent(new ClipboardEvent("paste", {clipboardData: paste, bubbles:true,cancelable:true}));
  await wait(()=>words().includes("Input buffer full"), "Oversized paste was not rejected");
  const uppercase = new KeyboardEvent("keypress", {key:"A", charCode:65, which:65, bubbles:true, cancelable:true});
  entry.dispatchEvent(uppercase);
  expect(uppercase.defaultPrevented, "A physical key could be sent twice by a matching browser text input event");
  entry.dispatchEvent(new InputEvent("input",{inputType:"insertText",data:"hé",bubbles:true}));
  click(button("Ctrl+C")); click(button("Tab")); click(button("Esc")); click(button("↑"));
  await new Promise(resolve=>setTimeout(resolve,50));
  expect(terminal.length === 3, "Overlapping terminal requests");
  continueRead!();
  await wait(()=>terminal.at(-1)?.kind === "close" && words().includes("Disconnected"), "An interrupted session was not closed");
  const bytes = Uint8Array.from(atob(terminal[3].input), ch => ch.charCodeAt(0));
  expect(new TextDecoder().decode(bytes) === "Ahé\x03\t\x1b\x1b[A" && terminal[3].cursor === terminal[2].cursor &&
    terminal[3].sequence === 3 && terminal[3].sessionId === "shell", "Terminal input was replayed, corrupted or dropped");
  expect(!words().includes("PRIVATE_TERMINAL_FAILURE") && !calls.some(c=>c.command==="report_frontend_event"
    && JSON.stringify(c.args).includes("PRIVATE_TERMINAL_FAILURE")), "Sensitive failure leaked to diagnostics or the UI");
  expect(!calls.some(c=>c.command==="relay_remote_send") && terminal.length === 5, "Terminal data was sent to chat or auto-replayed");
  history.back(); await wait(()=>!find(".terminal-panel") && button("Terminal"), "System Back did not dismiss terminal");
  click(button("Terminal"));
  click(button("Open terminal"));
  await wait(()=>terminal.length > 5 && button("Close terminal"), "Explicit second session did not open");
  expect(terminal[5].directory === "workspace" && !calls.some(c=>c.command==="local_terminal"), "The next remote session lost its default workspace or used a local shell");
  click(button("Close terminal"));
  await wait(()=>!find(".terminal-panel") && terminal.at(-1)?.kind === "close", "Closing a connected terminal left the session running");
  click(button("Download note.txt")); await wait(()=>find(".mobile-file pre")?.textContent===code,"Plain file was not previewed verbatim");
  expect(!find(".mobile-file pre b"),"File preview rendered untrusted markup");
  history.back(); await wait(()=>!find(".mobile-file") && button("Back to Sprite inbox"),"System Back left the chat instead of closing its attachment");
  const threadsButton=await wait(()=>button("Browse threads"),"The remote chat did not expose the shared Threads control");
  threadsButton.focus(); click(threadsButton);
  const dialog=()=>find('[role="dialog"][aria-modal="true"]');
  const opened=await wait(dialog,"The shared thread picker did not open");
  expect(opened.contains(document.activeElement),"The thread picker did not receive focus");
  expect(document.getElementById(opened.getAttribute("aria-labelledby") ?? "")?.textContent==="Nova’s threads","The thread picker did not have the Sprite’s accessible name");
  const chatHash=location.hash;
  flushSync(()=>document.activeElement?.dispatchEvent(new KeyboardEvent("keydown",{key:"Escape",bubbles:true,cancelable:true})));
  await wait(()=>!dialog() && document.activeElement===threadsButton && location.hash===chatHash,"Escape did not close the picker and restore chat focus");
  click(threadsButton);
  await wait(dialog,"The thread picker did not reopen after Escape");
  history.back();
  await wait(()=>!dialog() && location.hash===chatHash,"System Back left the chat instead of closing its thread picker");
  click(threadsButton);
  const picker=await wait(dialog,"The thread picker did not reopen after Back");
  const main=await wait(()=>threadChoice("Nova"),"The main thread was not listed");
  expect(main.closest("li")?.matches(".thread-pinned") && main.getAttribute("aria-current")==="page","The main thread was not pinned and marked active");
  const active=threadChoice("Older task thread");
  expect(active===picker.querySelector(".thread-choice") && active?.querySelector(".thread-working-icon") && active.textContent.includes("Working"),
    "A working task outside the history page did not appear above the idle main thread with a spinner");
  expect(!button("Rename Daily review"),"The remote thread picker offered a local rename action");
  click(await wait(()=>{
    const more=button("More threads");
    return more && !more.disabled && more;
  },"The next Relay page was unavailable"));
  const night=await wait(()=>threadChoice("Nightly report"),"The next Relay page did not show its thread");
  expect(night.textContent.includes("Routine run"),"The remote routine lost its thread type");
  expect(calls.some(call=>call.command==="relay_remote_threads" && call.args.before==="day" && call.args.hostId==="office" && call.args.spriteId==="same/id"),"Pagination lost the Relay cursor or Sprite scope");
  threadWorking=false;
  emit("solar://relay-remote-updated", {hostId:"office",spriteId:"same/id"});
  await wait(()=>!threadChoice("Older task thread") && threadChoice("Nightly report") && picker.querySelector(".thread-choice")===main,
    "Completing a working thread did not restore the main thread to the top while retaining loaded history");
  const search=picker.querySelector<HTMLInputElement>('input[type="search"]')!;
  setInput(search,"NIGHT");
  expect(threadChoice("Nightly report") && threadChoice("Nova") && !threadChoice("Daily review"),"The shared search did not filter remote threads and keep the main thread pinned");
  click(threadChoice("Nightly report"));
  await wait(()=>!dialog(),"Selecting a remote thread did not close the picker");
  await wait(()=>words().includes("Routine history"),"Remote thread history not loaded");
  expect(!find(".thread-goal-banner") && !button("Terminal"), "Previous remote goal or terminal grant followed the user into a routine thread");
  const input=document.querySelector("textarea")!;
  setInput(input,"Hi from mobile");
  const transfer=new DataTransfer();transfer.items.add(new File(["hello"],"upload.txt",{type:"text/plain"}));
  const fileInput=document.querySelector<HTMLInputElement>('input[type="file"]')!;
  flushSync(()=>{fileInput.files=transfer.files;fileInput.dispatchEvent(new Event("change",{bubbles:true}));});
  const enter=new KeyboardEvent("keydown",{key:"Enter",bubbles:true,cancelable:true});flushSync(()=>input.dispatchEvent(enter));
  const sent=await wait(()=>calls.find(call=>call.command==="relay_remote_send"),"Saved Enter preference didn't send");
  expect(enter.defaultPrevented && sent.args.hostId==="office" && sent.args.spriteId==="same/id" && sent.args.conversationId==="night" && (sent.args.files as {name:string}[])[0]?.name==="upload.txt","Wrong chat target, attachment, or Enter behavior");
  history.back(); await wait(()=>words().includes("Hi from Office"),"System Back did not return to main chat");
  history.forward(); await wait(()=>words().includes("Routine history"),"System Forward did not reopen the thread");
  click(button("Browse threads"));
  click(await wait(()=>threadChoice("Nova"),"The pinned main thread could not be selected"));
  await wait(()=>!dialog() && location.hash===chatHash && words().includes("Hi from Office"),"Selecting the pinned main thread did not return to the main chat");
  const detailsButton=await wait(()=>button("View shared Sprite details"),"Shared Sprite details were not accessible in the chat header");
  const detailsDraft=document.querySelector("textarea")!;
  setInput(detailsDraft,"Keep this draft");
  detailsButton.focus(); click(detailsButton);
  await wait(()=>find(".remote-routine-card .remote-sprite-badge")?.textContent==="Remote","Remote routine did not load with its source label");
  click(button("Run history for Overnight report"));
  await wait(()=>threadChoice("Latest report run"),"Mobile routine history did not load");
  expect(calls.some(call=>call.command==="relay_remote_threads" && call.args.routineId==="report" && call.args.hostId==="office" && call.args.spriteId==="same/id"),"Routine history lost its Sprite, host, or routine scope");
  history.back();
  await wait(()=>!threadChoice("Latest report run") && button("Memories"),"Back from run history did not return to Sprite details");
  click(button("Memories"));
  const note=await wait(()=>find(".mobile-resource-card summary"),"A memory shared by two Sprites was unavailable");
  expect(words().includes("Nova, Zephyr") && !words().includes("Private note content"),"Mobile resource audience was lost or exposed a private Sprite");
  click(note);
  await wait(()=>find(".mobile-resource-card .routine-markdown strong")?.textContent==="project brief","Mobile did not format the remote memory");
  click(button("Skills"));
  await wait(()=>find(".mobile-resource-card summary")?.textContent==="Summarize updates","Mobile did not load the shared skill");
  click(button("Secrets"));
  await wait(()=>words().includes("SOLAR_SECRET_PUBLISH_TOKEN") && words().includes("SOLAR_SECRET_SIGNING_FILE"),"Mobile did not show granted secret references");
  expect(calls.some(call=>call.command==="relay_remote_resources" && call.args.kind==="secrets" && call.args.hostId==="office" && call.args.spriteId==="same/id"),"Secrets did not use the selected Sprite and host");
  expect(document.querySelectorAll(".remote-secret-card .remote-sprite-badge").length===2 &&
    !["test-secret-value","private-file.fixture","dGVzdC1maWxl","OTHER_TOKEN"].some(text=>words().includes(text)),"Mobile revealed secret contents or an ungranted reference");
  expect(!button("Add secret") && !find(".remote-secret-card button"),"An older host without secret management offered write controls");
  click(button("Projects"));
  const projectCard=await wait(()=>find(".remote-project-card"),"Assigned remote project was unavailable");
  expect(projectCard.textContent?.includes("Field notes") && projectCard.querySelector(".remote-sprite-badge")?.textContent==="Remote" &&
    !words().includes("Another Sprite’s project") && !words().includes("/private/field-notes"),"Mobile revealed another Sprite's project or its host path");
  expect(!calls.some(call=>call.command==="relay_remote_project_diff"),"Mobile loaded a patch before review was requested");
  const reviewButton=await wait(()=>button("Review changes in Field notes"),"Remote project lacks an accessible review action");
  reviewButton.focus(); click(reviewButton);
  const diffFile=await wait(()=>find(".mobile-project-review .tool-file-diff summary"),"Mobile project review did not load the patch");
  expect(calls.some(call=>call.command==="relay_remote_project_diff" && call.args.hostId==="office" && call.args.spriteId==="same/id" && call.args.projectId==="field-notes"),"Project diff lost its Relay, Sprite, or project identity");
  click(diffFile);
  const patch=await wait(()=>find('.mobile-project-review pre[aria-label="Changes in notes.md"]'),"Mobile patch did not open the selected file");
  expect(patch.textContent?.includes("+<b data-untrusted>") && !patch.querySelector("[data-untrusted]"),"Mobile patch rendered active markup");
  expect(patch.scrollWidth>patch.clientWidth,`Long patch lines should scroll (${patch.scrollWidth}/${patch.clientWidth})`);
  expect(diffFile.getBoundingClientRect().height>=44,`Patch file opener was too small (${diffFile.getBoundingClientRect().height})`);
  history.back();
  await wait(()=>!find(".mobile-project-review") && document.activeElement===reviewButton,"Back from a project diff did not return focus to its project");
  history.back();
  await wait(()=>!dialog() && document.activeElement===detailsButton,"Closing Sprite details did not restore chat focus");
  expect(location.hash===chatHash && detailsDraft.value==="Keep this draft","Browsing Sprite details lost the active chat or draft");
  click(button("View shared Sprite details"));
  click(await wait(()=>button("Run history for Overnight report"),"The routine did not reload"));
  click(await wait(()=>threadChoice("Latest report run"),"The run history did not reopen"));
  await wait(()=>!dialog() && words().includes("Routine history"),"Selecting a routine run did not open its chat");
  history.back();
  await wait(()=>!dialog() && location.hash===chatHash && words().includes("Hi from Office"),"Back from the run did not return to the Sprite’s main chat");
  online=false;emit("solar://relay-remote-updated",{hostId:"office"});
  await wait(()=>document.querySelector<HTMLTextAreaElement>("textarea")?.disabled && words().includes("offline"),"Offline Sprite allowed sending");
  click(button("Back to Sprite inbox")); await wait(()=>button("Open mobile settings"),"Back to inbox failed");
  click(button("Open mobile settings")); await wait(()=>document.querySelector<HTMLInputElement>('input[role=switch]')?.checked,"Preferences were not saved");
  click(document.querySelectorAll<HTMLInputElement>('input[role=switch]')[1]);
  click(button("Back to Sprite inbox")); online=true;click(await wait(()=>inboxRow("Nova"),"Back to inbox failed"));
  await wait(()=>words().includes("Hi from Office"),"Chat did not reopen");
  const multiline=document.querySelector("textarea")!;setInput(multiline,"draft");
  const newline=new KeyboardEvent("keydown",{key:"Enter",bubbles:true,cancelable:true});flushSync(()=>multiline.dispatchEvent(newline));
  expect(!newline.defaultPrevented && multiline.value==="draft" && calls.filter(i=>i.command==="relay_remote_send").length===1,"Enter could accidentally send a multiline draft");
  expect(!calls.some(call=>["get_bootstrap","play_sound_effect","stop_sound_effects","shell_run","get_messages"].includes(call.command)),"Desktop-only IPC on mobile");
  const pane=find(".chat-messages")!, composer=find(".composer")!;
  expect(pane.clientHeight>15 && composer.getBoundingClientRect().right<=380,"Composer or transcript did not fit a phone viewport");
  const viewport = find("#mobile-viewport")!;
  expect(!visible(find(".mobile-inbox")), "The cover screen should show only the active chat");
  multiline.focus();
  multiline.setSelectionRange(2, 2);
  viewport.style.width = "720px";
  await wait(() => visible(find(".mobile-inbox")), "Unfolding did not bring back the Sprite inbox");
  const roster = find(".mobile-inbox")!.getBoundingClientRect();
  const conversation = find(".mobile-conversation")!.getBoundingClientRect();
  expect(roster.width > 0 && roster.right <= conversation.left + 1 && conversation.right <= viewport.getBoundingClientRect().right,
    "The inbox and chat must fit side by side on the inner screen");
  expect(find('.mobile-sprite[aria-current="true"]')?.textContent?.includes("Nova"), "The active Sprite was not marked in the unfolded inbox");
  const sidebar = find(".mobile-inbox .mobile-body")!;
  expect(sidebar.scrollWidth <= sidebar.clientWidth && !!inboxRow("Survey"),"Unfolded chat lists do not fit the sidebar");
  expect(document.activeElement === multiline && multiline.value === "draft" && multiline.selectionStart === 2,
    "Unfolding lost the chat draft or caret");
  viewport.style.width = "320px";
  await wait(() => !visible(find(".mobile-inbox")), "Refolding did not return to full-width chat");
  expect(document.activeElement === multiline && multiline.value === "draft" && multiline.selectionStart === 2,
    "Refolding lost the chat draft or caret");
  expect(composer.getBoundingClientRect().right <= viewport.getBoundingClientRect().right, "Composer overflowed the cover screen after refolding");
  click(button("Back to Sprite inbox"));await wait(()=>button("Open mobile settings"),"Back from main chat failed");
  await wait(()=>calls.some(call=>call.command==="get_remote_attention"),"Mobile did not listen for attention");
  const notice={id:"relay:office:approval:review",taskId:"t",spriteId:"same/id",conversationId:"night",kind:"approval",
    title:"Review the overnight run",createdAt:new Date(Date.parse(at)+1000).toISOString(),remote:{hostId:"office",spriteId:"same/id"}};
  const update={...notice,id:"relay:office:task:latest",conversationId:"day",kind:"message",title:"Daily review ready"};
  emit("solar://relay-attention",[notice,update,{...update,id:"relay:studio:task:latest",remote:{...notice.remote,hostId:"studio"}}]);
  const notifications=()=>[...document.querySelectorAll<HTMLButtonElement>(".mobile-attention button")];
  const nova=await wait(()=>notifications().find(row=>row.querySelector("strong")?.textContent==="Nova"),"A pending approval did not show in the inbox");
  expect(notifications().length===2 && notifications().some(row=>row.textContent.includes("Indigo")),
    "Attention should group threads from one Sprite but preserve another host with the same Sprite ID");
  click(nova);
  await wait(()=>location.hash===chatHash && words().includes("Hi from Office"),"Attention did not open the Sprite’s main chat");
  expect(calls.some(call=>call.command==="dismiss_remote_attention" && call.args.id===notice.id),"Opening the Sprite did not dismiss its notice");
  emit("solar://relay-attention",[]);
  click(button("Browse threads"));
  await wait(()=>threadChoice("Daily review")?.querySelector(".thread-unread-dot"),"Opening the main chat cleared another thread’s unread dot");
  click(await wait(()=>{const more=button("More threads");return more && !more.disabled && more;},"Thread history was unavailable"));
  await wait(()=>threadChoice("Nightly report")?.querySelector(".thread-unread-dot"),"The approval's thread lost its unread dot");
  history.back();
  await wait(()=>!dialog(),"Back did not close the thread picker");
  click(button("Back to Sprite inbox"));await wait(()=>visible(find(".mobile-search")),"Back from an attention link did not return to the inbox");
  click(inboxRow("Survey"));
  await wait(() => visible(find(".remote-chat")) && words().includes("Review the survey results."), "The shared Team did not show its objective");
  expect(find(".remote-chat .chat-heading")?.textContent?.includes("team.example"), "The shared Team did not identify its Relay");
  await wait(() => calls.some(call => call.command === "relay_remote_history" && call.args.hostId === "work" && call.args.spriteId === "survey"), "The shared Team opened against the wrong Relay host");
  widgetTarget = {page:"chat",hostId:"office",spriteId:"same/id",threadId:"night"};
  window.dispatchEvent(new Event("solar-widget-open"));
  await wait(()=>location.hash.endsWith("office/same%2Fid/night") && words().includes("Routine history"),
    "An attention widget failed to open the specific host and thread");
  widgetTarget = {page:"inbox"};
  window.dispatchEvent(new Event("solar-widget-open"));
  await wait(()=>location.hash==="#relay-mobile" && visible(find(".mobile-inbox")), "The Sun failed to reopen the inbox");
  flushSync(()=>root.render(null));
  widgetTarget = {page:"chat",hostId:"studio",spriteId:"same/id"};
  flushSync(()=>root.render(<Surface/>));
  await wait(()=>location.hash==="#relay-mobile/chat/studio/same%2Fid" &&
    calls.some(call=>call.command==="relay_remote_history" && call.args.hostId==="studio" && call.args.spriteId==="same/id"),
    "A cold widget launch lost the host of a Sprite with the same local ID");
  root.unmount();
}
void run().then(()=>document.body.dataset.testResult="passed",err=>document.body.dataset.testResult=err.stack ?? String(err));
