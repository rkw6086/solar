import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { reportDiagnostic } from "./diagnostics";
import { orbitProfileNeedsGeneration } from "./components/orbitProfile";
import { previewProjectLocation, previewRepository } from "./projectLocation";
import { previewMcpJson } from "./components/mcpPreview";
import { ChatAttachmentPreviewStore } from "./chatAttachmentPreview";
import { isDirectThread, isTeamConversation, threadName } from "./components/conversationSidebar";
import { previewKey, previewSchemaVersion, readPreviewStorage } from "./previewStorage";
import { ensurePreviewMainThread } from "./previewMainThread";
import { activeTask } from "./types";
import type {
  AttentionItem,
  AttentionState,
  Bootstrap,
  Conversation,
  SendMessageReceipt,
  Memory,
  McpServer,
  Message,
  Orbit,
  Provider,
  Settings,
  Task,
  SharedFolder,
  Skill,
  SkillDraft,
  ThreadTask,
} from "./types";

export const native = isTauri();
const previewEvent = "solar-preview-change";

interface PreviewState extends Bootstrap {
  messages: Message[];
  memories: Memory[];
  skills: Skill[];
  threadTasks?: Record<string, ThreadTask[]>;
}

const now = () => new Date().toISOString();

function previewLadder(state: PreviewState) {
  const existing = state.modelLadder?.entries ?? [];
  const seen = new Set(existing.map((entry) => `${entry.providerId}:${entry.model}`));
  const entries = [...existing];
  for (const orbit of state.orbits) {
    const key = `${orbit.providerId}:${orbit.model}`;
    if (orbit.providerId && orbit.model && !seen.has(key)) {
      seen.add(key);
      entries.push({
        providerId: orbit.providerId,
        providerName: state.providers.find((provider) => provider.id === orbit.providerId)?.name ?? "Unknown provider",
        model: orbit.model,
        enabled: true,
        status: "unknown",
        contextWindow: 128000,
      });
    }
  }
  for (const provider of state.providers) {
    for (const model of provider.models) {
      const key = `${provider.id}:${model}`;
      if (!seen.has(key)) {
        seen.add(key);
        entries.push({
          providerId: provider.id,
          providerName: provider.name,
          model,
          enabled: true,
          status: "unknown",
          contextWindow: 128000,
        });
      }
    }
  }
  return { entries };
}

function initialPreview(): PreviewState {
  return {
    orbits: [],
    providers: [],
    projects: [],
    sharedFolders: [],
    conversations: [],
    routines: [],
    tasks: [],
    approvals: [],
    memories: [],
    skills: [],
    messages: [],
    mcpServers: [],
    sharingOrbitIds: [],
    modelLadder: { entries: [] },
    settings: {
      desktopEnabled: true,
      reducedMotion: false,
      maxConcurrent: 2,
      busyMessageMode: "queue",
      autoResumeCancelled: false,
      autonomousTasks: true,
      autoDelegateTasks: true,
      resumeUnfinishedJobs: true,
      maxConcurrentSubagents: 3,
      maxStalledAttempts: 3,
      notifyJobCompletion: true,
      unlimitedModelTurns: false,
      routineThreadRetentionHours: 72,
      experimentalClaude: false,
      onboardingComplete: false,
      onboardingStep: "birth",
      soundEffects: true,
      soundEffectsVolume: 0.25,
    },
  };
}

function readPreview(): PreviewState {
  try {
    const stored = readPreviewStorage(localStorage);
    if (stored) {
      const defaults = initialPreview();
      const state = { ...defaults, ...stored } as PreviewState;
      state.settings = { ...defaults.settings, ...state.settings };
      const missingMain = state.orbits.filter(orbit => !state.conversations.some(thread => thread.mainThread && isDirectThread(thread, orbit.id)));
      for (const orbit of missingMain) ensurePreviewMainThread(state.conversations, orbit);
      if (missingMain.length) persistPreview(state);
      return state;
    }
  } catch {
    /* A blocked or unavailable localStorage still allows the preview to run. */
  }
  return initialPreview();
}

let preview = native ? initialPreview() : readPreview();
const previewAttachments = new ChatAttachmentPreviewStore();
let previewAttention: AttentionItem[] = [];

function previewAttentionState(): AttentionState {
  return {
    items: structuredClone(previewAttention),
    current: previewAttention[0] ? structuredClone(previewAttention[0]) : undefined,
    geometry: { width: 454, height: 230, notchWidth: 0, notchHeight: 0, mode: "edge" },
    reducedMotion: Boolean(preview.settings.reducedMotion),
    soundEnabled: false,
  };
}

function emitPreviewAttention() {
  window.dispatchEvent(new CustomEvent("solar-preview-attention", {
    detail: previewAttentionState(),
  }));
  window.dispatchEvent(new Event(previewEvent));
}

function withdrawPreviewApprovals(taskId: string): boolean {
  const count = preview.approvals.length + previewAttention.length;
  preview.approvals = preview.approvals.filter(approval => approval.taskId !== taskId);
  previewAttention = previewAttention.filter(item => item.kind !== "approval" || item.taskId !== taskId);
  return count !== preview.approvals.length + previewAttention.length;
}

function persistPreview(state: PreviewState) {
  try {
    localStorage.setItem(previewKey, JSON.stringify({ ...state, schemaVersion: previewSchemaVersion }));
  } catch {
    /* Private browser sessions can disable storage. */
  }
}

function savePreview() {
  persistPreview(preview);
  window.dispatchEvent(new Event(previewEvent));
}

function previewHasNewerWork(task: Task) {
  return preview.tasks.some(other => other.conversationId === task.conversationId
    && (other.resumedFromTaskId === task.id || (other.userMessageId && other.createdAt > task.createdAt)))
    || preview.messages.some(message => message.conversationId === task.conversationId && message.role === "user"
      && message.id !== task.userMessageId && message.taskId !== task.id && message.createdAt > task.createdAt);
}

function previewCanResume(task: Task) {
  return Boolean(task.canResume && (task.status === "cancelled" || task.status === "interrupted")
    && !previewHasNewerWork(task));
}

function dismissPreviewRecoveries(conversationId: string) {
  for (const task of preview.tasks) {
    if (task.conversationId === conversationId && (task.status === "cancelled" || task.status === "interrupted"))
      task.canResume = false;
  }
}

function replaceById<T extends { id: string }>(items: T[], item: T): T[] {
  return items.some((existing) => existing.id === item.id)
    ? items.map((existing) => (existing.id === item.id ? item : existing))
    : [...items, item];
}

function previewProjectAccess(orbitId: string, projectId: string, allowed: boolean) {
  const other = (preview.projectDenials ?? []).filter(entry => entry.orbitId !== orbitId || entry.projectId !== projectId);
  preview.projectDenials = allowed ? other : [...other, { projectId, orbitId }];
}

function updatePreviewProjectAccess(previous: Orbit | undefined, draft: Orbit) {
  for (const id of previous?.projectIds ?? []) if (!draft.projectIds.includes(id)) previewProjectAccess(draft.id, id, false);
  for (const id of draft.projectIds) previewProjectAccess(draft.id, id, true);
}

function requiredString(args: Record<string, unknown>, key: string) {
  const value = args[key];
  if (typeof value !== "string") throw new Error(`Missing ${key}`);
  return value;
}

// Browser preview simulates generation locally; native profiles use the selected model.
function previewOrbitProfile(draft: Orbit, existing?: Orbit): Orbit {
  if (existing && !orbitProfileNeedsGeneration(draft, existing)) {
    return { ...draft, instructions: existing.instructions };
  }
  const tasks = (draft.tasks ?? "").trim();
  if (!draft.name.trim() || !draft.personality.trim() || !tasks) throw new Error("Name, personality, and tasks are required.");
  const primary = (preview.modelLadder?.entries ?? []).find((entry) => entry.enabled);
  if (!primary) throw new Error("Add a model in Settings → Models.");
  draft = { ...draft, providerId: primary.providerId, model: primary.model };
  const name = draft.name.trim();
  const personality = draft.personality.trim();
  const role = existing ? draft.role.trim() : "Personal Orbit";
  if (!role) throw new Error("Role is required.");
  return {
    ...draft, name, personality, tasks, role, toolGrants: ["*"],
    instructions: [
      `You are ${name}, a ${role} in Solar.`,
      `Personality: ${personality}`,
      `Responsibilities: ${tasks}`,
      "Use available tools to complete the user's request. Gather evidence, respect their boundaries, and report outcomes clearly.",
    ].filter(Boolean).join("\n\n"),
  };
}

async function previewCommand(
  command: string,
  args: Record<string, unknown>,
): Promise<unknown> {
  switch (command) {
    case "create_orbit": {
      const draft = args.orbit as Orbit;
      if (preview.orbits.some((item) => item.id === draft.id)) throw new Error("This Orbit already exists.");
      const orbit = previewOrbitProfile(draft);
      preview.orbits = [...preview.orbits, orbit];
      ensurePreviewMainThread(preview.conversations, orbit);
      savePreview();
      return orbit;
    }
    case "update_orbit_profile": {
      const draft = args.orbit as Orbit;
      const existing = preview.orbits.find((item) => item.id === draft.id);
      if (!existing) throw new Error("This Orbit no longer exists.");
      const orbit = previewOrbitProfile(draft, existing);
      updatePreviewProjectAccess(existing, orbit);
      preview.orbits = replaceById(preview.orbits, orbit);
      ensurePreviewMainThread(preview.conversations, orbit);
      savePreview();
      return orbit;
    }
    case "set_orbit_avatar": {
      const orbitId = requiredString(args, "orbitId");
      const avatarSeed = requiredString(args, "avatarSeed");
      const existing = preview.orbits.find((item) => item.id === orbitId);
      if (!existing) throw new Error("This Orbit no longer exists.");
      if (!/^[a-zA-Z0-9_-]{1,80}$/.test(avatarSeed)) throw new Error("Invalid avatar seed");
      const orbit = { ...existing, avatarSeed };
      preview.orbits = replaceById(preview.orbits, orbit);
      savePreview();
      return orbit;
    }
    case "cancel_orbit_prompt_analysis":
      return;
    case "get_bootstrap": {
      preview.modelLadder = previewLadder(preview);
      const { messages: _messages, memories: _memories, skills: _skills, threadTasks: _threadTasks, ...bootstrap } = preview;
      const tasks = bootstrap.tasks.map(task => task.canResume && !previewCanResume(task)
        ? { ...task, canResume: false } : task);
      return structuredClone({ ...bootstrap, tasks, attentionItems: previewAttention });
    }
    case "save_onboarding_progress": {
      const step = requiredString(args, "step");
      if (!["birth", "welcome", "team", "desktop", "connection", "orbit", "workspace", "ready"].includes(step)) throw new Error("Unknown welcome step");
      preview.settings = { ...preview.settings, onboardingStep: step };
      savePreview();
      return preview.settings;
    }
    case "complete_onboarding":
      preview.settings = { ...preview.settings, onboardingComplete: true, onboardingStep: "ready" };
      savePreview();
      return preview.settings;
    case "play_sound_effect":
      return false;
    case "stop_sound_effects":
    case "set_intro_fullscreen":
      return;
    case "reset_solar":
      if (args.confirmed !== true) throw new Error("Confirm Reset Solar before continuing.");
      preview = initialPreview();
      previewAttachments.clear();
      previewAttention = [];
      savePreview();
      emitPreviewAttention();
      return;
    case "get_attention_state":
      return previewAttentionState();
    case "attention_ready":
    case "attention_bounds":
      return;
    case "preview_attention": {
      const orbit = preview.orbits.find((item) => item.id === args.orbitId && item.enabled);
      if (!orbit) throw new Error("Choose an enabled Orbit to preview.");
      const conversation = preview.conversations.find((item) =>
        isDirectThread(item, orbit.id),
      );
      previewAttention = [{
        id: `preview:${crypto.randomUUID()}`,
        orbitId: orbit.id,
        taskId: "preview",
        conversationId: conversation?.id ?? "preview",
        kind: "message",
        title: "Your update is ready",
        createdAt: now(),
      }];
      emitPreviewAttention();
      window.location.hash = "attention";
      return;
    }
    case "dismiss_attention":
    case "open_attention": {
      const item = previewAttention.find((attention) => attention.id === args.id);
      if (!item) throw new Error("This attention request is no longer waiting.");
      previewAttention = previewAttention.filter((attention) => attention.id !== item.id);
      emitPreviewAttention();
      if (command === "open_attention") window.location.hash = `chat/${item.orbitId}`;
      else if (!previewAttention.length) window.location.hash = "";
      return;
    }
    case "get_messages":
      return preview.messages.filter(
        (message) => message.conversationId === args.conversationId,
      );
    case "get_current_goal":
    case "get_thread_tasks": {
      const id = requiredString(args, "conversationId");
      if (!preview.conversations.some(thread => thread.id === id)) throw new Error("This thread is no longer available.");
      const items = preview.threadTasks?.[id] ?? [];
      if (command === "get_current_goal") return structuredClone(items.find(task => task.goal?.current)?.goal ?? null);
      return structuredClone(items);
    }
    case "open_goal_thread": {
      const id = requiredString(args, "conversationId");
      const goalId = requiredString(args, "goalId");
      const source = preview.conversations.find(thread => thread.id === id);
      const items = preview.threadTasks?.[id] ?? [];
      const goal = items.find(task => task.goal?.id === goalId)?.goal;
      if (!source || !isDirectThread(source, source.leadOrbitId, source.projectId)
        || !goal || goal.inherited || goal.status === "completed")
        throw new Error("This goal cannot be opened in a new thread.");
      const thread: Conversation = {
        id: crypto.randomUUID(), title: goal.title, createdAt: now(), projectId: source.projectId,
        orbitIds: [...source.orbitIds], leadOrbitId: source.leadOrbitId,
      };
      preview.conversations.unshift(thread);
      preview.threadTasks ??= {};
      preview.threadTasks[thread.id] = items.flatMap(task => task.goal && !task.goal.inherited
        ? [{ ...task, goal: { ...task.goal, current: task.goal.id === goalId } }] : []);
      savePreview();
      return thread;
    }
    case "set_current_goal":
    case "set_task_autonomy_paused": {
      const id = requiredString(args, "conversationId");
      if (!preview.conversations.some(thread => thread.id === id)) throw new Error("This thread is no longer available.");
      const items = preview.threadTasks?.[id] ?? [];
      const selecting = command === "set_current_goal";
      const goalId = selecting ? requiredString(args, "goalId") : args.goalId;
      if (goalId && !items.some(task => task.goal?.id === goalId && !task.goal?.inherited && task.goal?.status !== "completed"))
        throw new Error("This goal is no longer available.");
      if (selecting) {
        for (const task of items) {
          if (task.goal) task.goal.current = task.goal.id === goalId;
        }
      } else {
        if (typeof args.paused !== "boolean") throw new Error("Choose whether to pause task autonomy.");
        for (const task of items) {
          if (task.goal?.id !== goalId) continue;
          if (task.goal) task.goal.status = args.paused ? "paused" : "active";
          if (task.jobId && task.status !== "completed") task.jobPaused = args.paused;
        }
      }
      savePreview();
      return;
    }
    case "save_orbit": {
      const orbit = args.orbit as Orbit;
      updatePreviewProjectAccess(preview.orbits.find(orbit => orbit.id === orbit.id), orbit);
      preview.orbits = replaceById(preview.orbits, orbit);
      ensurePreviewMainThread(preview.conversations, orbit);
      savePreview();
      return orbit;
    }
    case "get_orbit_cli_setup": {
      const orbitId = requiredString(args, "orbitId");
      const orbit = preview.orbits.find((item) => item.id === orbitId);
      if (!orbit) throw new Error("This Orbit no longer exists.");
      const folder = orbit.id.replace(/[^a-zA-Z0-9_-]/g, "_") || "orbit";
      const base = `/Users/you/.solar/orbits/${folder}`;
      return {
        shell: "/bin/zsh",
        home: "/Users/you",
        workspace: `${base}/workspace`,
        configDirectory: "/Users/you/.config",
        command: `cd '${base}/workspace' && exec /bin/zsh -i -l`,
      };
    }
    case "open_orbit_cli_setup":
      throw new Error("Open Solar’s desktop app to launch your terminal in this Orbit’s workspace.");
    case "reset_orbit": {
      if (args.confirmed !== true) throw new Error("Confirm before clearing this Orbit's saved data.");
      const privateIds = new Set(preview.conversations.filter((chat) => chat.orbitIds.length === 1 && chat.orbitIds[0] === args.orbitId).map((chat) => chat.id));
      preview.conversations = preview.conversations.filter((chat) => !privateIds.has(chat.id));
      preview.messages = preview.messages.filter((message) => !privateIds.has(message.conversationId));
      preview.memories = preview.memories.filter((memory) => memory.orbitId !== args.orbitId);
      preview.tasks = preview.tasks.filter((task) => task.orbitId !== args.orbitId);
      const owner = preview.orbits.find(orbit => orbit.id === args.orbitId);
      if (owner) ensurePreviewMainThread(preview.conversations, owner);
      previewAttention = previewAttention.filter((item) => item.orbitId !== args.orbitId);
      savePreview();
      emitPreviewAttention();
      return;
    }
    case "delete_orbit":
      preview.memories = preview.memories.flatMap(memory => {
        const ids = [...new Set([...(memory.orbitIds ?? []), ...(memory.orbitId ? [memory.orbitId] : [])])];
        if (!ids.includes(String(args.id))) return [memory];
        const remaining = ids.filter(id => id !== args.id);
        return remaining.length ? [{ ...memory, orbitIds: remaining, orbitId: undefined }] : [];
      });
      preview.orbits = preview.orbits.filter((orbit) => orbit.id !== args.id);
      previewAttention = previewAttention.filter((item) => item.orbitId !== args.id);
      if ([`chat/${String(args.id)}`, `orbit/${String(args.id)}`].includes(window.location.hash.slice(1))) window.location.hash = "";
      savePreview();
      emitPreviewAttention();
      return;
    case "save_provider": {
      const input = args.provider as Provider & { apiKey?: string };
      const provider: Provider = {
        id: input.id,
        name: input.name,
        kind: input.kind,
        baseUrl: input.baseUrl,
        models: input.models,
        connected: false,
        experimental: input.experimental,
      };
      preview.providers = replaceById(preview.providers, provider);
      preview.modelLadder = previewLadder(preview);
      savePreview();
      return provider;
    }
    case "save_model_ladder": {
      const incoming = args.entries as { providerId: string; model: string; enabled: boolean }[];
      const current = previewLadder(preview);
      preview.modelLadder = {
        entries: incoming.map((entry) => {
          const previous = current.entries.find((item) => item.providerId === entry.providerId && item.model === entry.model);
          return {
            providerId: entry.providerId,
            providerName: previous?.providerName ?? preview.providers.find((provider) => provider.id === entry.providerId)?.name ?? "Unknown provider",
            model: entry.model,
            enabled: entry.enabled,
            status: previous?.status ?? "unknown",
            lastCheckedAt: previous?.lastCheckedAt,
            reason: previous?.reason,
            contextWindow: previous?.contextWindow ?? 128000,
          };
        }),
      };
      savePreview();
      return preview.modelLadder;
    }
    case "refresh_model_health": {
      const checkedAt = now();
      preview.modelLadder = {
        entries: previewLadder(preview).entries.map((entry) => ({
          ...entry,
          status: entry.enabled ? "healthy" : entry.status,
          lastCheckedAt: checkedAt,
          reason: entry.enabled ? "Healthy" : entry.reason,
        })),
      };
      savePreview();
      return preview.modelLadder;
    }
    case "discover_models":
    case "start_login":
      throw new Error(
        "Provider connections run in the native Solar app. This browser is a UI preview.",
      );
    case "logout_provider":
      preview.providers = preview.providers.map((provider) =>
        provider.id === args.id ? { ...provider, connected: false } : provider,
      );
      savePreview();
      return;
    case "open_main_thread": {
      const orbit = preview.orbits.find(item => item.id === args.orbitId);
      if (!orbit) throw new Error("This Orbit no longer exists.");
      const main = ensurePreviewMainThread(preview.conversations, orbit);
      savePreview();
      return main;
    }
    case "rename_thread": {
      const thread = preview.conversations.find(item => item.id === args.conversationId);
      if (!thread) throw new Error("This thread is no longer available.");
      if (thread.mainThread) throw new Error("The main thread follows the Orbit’s name.");
      thread.title = threadName(requiredString(args, "title"));
      savePreview();
      return thread;
    }
    case "create_team":
    case "update_team": {
      const conversation = command === "update_team" ? preview.conversations.find(item => item.id === args.conversationId && isTeamConversation(item)) : undefined;
      if (command === "update_team" && !conversation) throw new Error("This team is no longer available.");
      const orbitIds = [...new Set(args.orbitIds as string[])];
      const leadOrbitId = requiredString(args, "leadOrbitId");
      if (orbitIds.length < 2 || !orbitIds.includes(leadOrbitId)) throw new Error("Choose at least two Orbits and pick one to lead the team.");
      if (orbitIds.some(id => !preview.orbits.some(orbit => orbit.id === id && (orbit.enabled || conversation?.orbitIds.includes(id))))) {
        throw new Error("Choose Orbits that are available for this team.");
      }
      const objective = typeof args.objective === "string" ? args.objective.trim() : undefined;
      if ((!conversation && !objective) || objective === "" || Array.from(objective ?? "").length > 2000) {
        throw new Error("Enter a team objective between 1 and 2,000 characters.");
      }
      const title = threadName(requiredString(args, "title"));
      if (!conversation) return previewCommand("create_conversation", { orbitIds, leadOrbitId, title, objective, projectId: args.projectId });
      Object.assign(conversation, { orbitIds, leadOrbitId, title, objective: objective ?? conversation.objective });
      savePreview();
      return conversation;
    }
    case "delete_team_chat": {
      const teamId = requiredString(args, "conversationId");
      const team = preview.conversations.find(item => item.id === teamId);
      if (!team || !isTeamConversation(team)) throw new Error("This team chat is no longer available.");
      const related = new Set([teamId]);
      for (const id of related) {
        for (const thread of preview.conversations) {
          if (thread.parentConversationId === id) related.add(thread.id);
        }
      }
      if (preview.tasks.some(task => related.has(task.conversationId) && activeTask(task))) {
        throw new Error("Stop or finish the Team’s active work before deleting the chat.");
      }
      preview.conversations = preview.conversations.filter(thread => !related.has(thread.id));
      preview.messages = preview.messages.filter(message => !related.has(message.conversationId));
      preview.tasks = preview.tasks.filter(task => !related.has(task.conversationId));
      previewAttachments.clearThreads(related);
      previewAttention = previewAttention.filter(item => !related.has(item.conversationId));
      savePreview();
      emitPreviewAttention();
      return;
    }
    case "create_conversation": {
      const ids = args.orbitIds as string[];
      if (ids.length === 1) {
        if (!args.projectId) return previewCommand("open_main_thread", { orbitId: ids[0] });
        const existing = preview.conversations.find(item => isDirectThread(item, ids[0], args.projectId as string | undefined));
        if (existing) return existing;
      }
      const conversation = {
        ...args,
        id: crypto.randomUUID(),
        createdAt: now(),
      } as unknown as Conversation;
      preview.conversations = [conversation, ...preview.conversations];
      savePreview();
      return conversation;
    }
    case "send_message": {
      const conversationId = requiredString(args, "conversationId");
      const content = requiredString(args, "content");
      const conversation = preview.conversations.find(
        (item) => item.id === conversationId,
      );
      if (!conversation) throw new Error("This conversation no longer exists.");
      const attachmentIds = args.attachmentIds ?? [];
      if (!Array.isArray(attachmentIds) || attachmentIds.some(id => typeof id !== "string")) throw new Error("Choose valid attachments before sending.");
      if (!content.trim() && !attachmentIds.length) throw new Error("Write a message or attach a file.");
      const active = preview.tasks.filter(task => task.conversationId === conversationId && activeTask(task));
      const current = active.find(task => task.orbitId === conversation.leadOrbitId && task.status !== "queued");
      const recipient = preview.settings.busyMessageMode === "steer" ? current : undefined;
      const delivery = recipient ? "steered" : active.length ? "queued" : "started";
      const taskId = recipient?.id ?? crypto.randomUUID();
      const userMessageId = crypto.randomUUID();
      const attachments = previewAttachments.commit(conversationId, attachmentIds);
      dismissPreviewRecoveries(conversationId);
      const withdrew = delivery === "steered" && withdrawPreviewApprovals(taskId);
      if (withdrew && current) {
        current.status = "running";
        current.summary = "Reviewing new guidance";
      }
      if (delivery === "queued") preview.tasks.push({
        id: taskId, conversationId, orbitId: conversation.leadOrbitId, status: "queued", summary: "Queued follow-up", createdAt: now(), userMessageId,
      });
      preview.messages.push({
        id: userMessageId,
        conversationId,
        taskId,
        role: "user",
        content,
        attachments,
        createdAt: now(),
      });
      if (delivery === "started") preview.messages.push({
        id: crypto.randomUUID(),
        conversationId,
        orbitId: conversation.leadOrbitId,
        role: "system",
        content:
          "UI preview — this message was saved locally. Open the native Solar app and connect a model to receive a real response.",
        createdAt: now(),
      });
      savePreview();
      if (withdrew) emitPreviewAttention();
      return { delivery, taskId } satisfies SendMessageReceipt;
    }
    case "stage_chat_attachments": {
      const conversationId = requiredString(args, "conversationId");
      if (!preview.conversations.some(item => item.id === conversationId)) throw new Error("This conversation no longer exists.");
      if (!Array.isArray(args.files) || args.files.some(file => !file || typeof file !== "object")) throw new Error("Choose files to attach.");
      return previewAttachments.stage(conversationId, args.files as { name: string; dataBase64: string }[]);
    }
    case "get_chat_attachment_preview":
      return previewAttachments.preview(requiredString(args, "conversationId"), requiredString(args, "attachmentId"));
    case "discard_chat_attachment":
      previewAttachments.discard(requiredString(args, "conversationId"), requiredString(args, "attachmentId"));
      return;
    case "choose_project_directory":
      throw new Error("Folder selection is available in the desktop app. Paste a folder path to preview a project here.");
    case "choose_shared_directory":
      throw new Error("Folder selection is available in the desktop app. Paste a folder path to preview sharing here.");
    case "discover_home_shares":
      // The browser preview cannot inspect the computer's home directory.
      return [];
    case "save_shared_folder": {
      const folder = args.folder as SharedFolder;
      if (!folder.name.trim() || !folder.directory.trim()) throw new Error("Choose a folder and give it a name.");
      const mountPath = folder.mountPath.trim() || `shared/${folder.id}`;
      if (mountPath.startsWith("/") || mountPath.split(/[\\/]/).some(part => !part || part === "." || part === "..")) throw new Error("The workspace link must be a relative path without parent shortcuts.");
      if (!folder.allOrbits && !folder.orbitIds.length) throw new Error("Choose at least one Orbit, or share with all Orbits.");
      const saved = { ...folder, name: folder.name.trim(), directory: folder.directory.trim(), mountPath };
      preview.sharedFolders = replaceById(preview.sharedFolders ?? [], saved);
      savePreview();
      return saved;
    }
    case "delete_shared_folder":
      preview.sharedFolders = (preview.sharedFolders ?? []).filter(folder => folder.id !== args.id);
      savePreview();
      return;
    case "resolve_project_directory":
      return previewProjectLocation(requiredString(args, "directory"));
    case "save_project": {
      const project = args.project as PreviewState["projects"][number];
      const resolved = project.gitUrl ? previewRepository(project.gitUrl) : previewProjectLocation(project.directory);
      const saved = { ...project, name: resolved.name, directory: resolved.directory, gitUrl: "gitUrl" in resolved ? resolved.gitUrl : null };
      preview.projects = replaceById(
        preview.projects,
        saved,
      );
      savePreview();
      return saved;
    }
    case "set_project_orbit_access": {
      const projectId = requiredString(args, "projectId");
      const orbit = preview.orbits.find(item => item.id === args.orbitId);
      if (!orbit || !preview.projects.some(item => item.id === projectId)) throw new Error("The project or Orbit is no longer available.");
      const allowed = args.allowed === true;
      previewProjectAccess(orbit.id, projectId, allowed);
      const ids = orbit.projectIds.filter(id => id !== projectId);
      orbit.projectIds = allowed ? [...ids, projectId] : ids;
      savePreview();
      return structuredClone(orbit);
    }
    case "save_routine":
      if (!preview.routines.some(routine => routine.id === (args.routine as {id: string}).id)) throw new Error("Ask an Orbit to create a routine in chat first.");
      preview.routines = replaceById(
        preview.routines,
        args.routine as PreviewState["routines"][number],
      );
      savePreview();
      return args.routine;
    case "delete_routine":
      preview.routines = preview.routines.filter(routine => routine.id !== args.id);
      savePreview();
      return;
    case "run_routine":
      throw new Error("Run routines in the desktop app with a connected Orbit.");
    case "get_memories":
      return preview.memories.filter((memory) =>
        args.orbitId
          ? memory.orbitId === args.orbitId || memory.orbitIds?.includes(String(args.orbitId))
          : args.projectId
            ? memory.projectId === args.projectId || memory.projectIds?.includes(String(args.projectId))
            : true,
      );
    case "save_memory":
      preview.memories = replaceById(preview.memories, args.memory as Memory);
      savePreview();
      return args.memory;
    case "delete_memory":
      preview.memories = preview.memories.filter(
        (memory) => memory.id !== args.id,
      );
      savePreview();
      return;
    case "list_skills":
      return structuredClone(preview.skills).sort((left, right) => left.title.localeCompare(right.title));
    case "save_skill": {
      const draft = args.skill as SkillDraft;
      if (draft.id && !preview.skills.some(skill => skill.id === draft.id)) throw new Error("This skill is no longer available.");
      const skill: Skill = { ...draft, id: draft.id || crypto.randomUUID(), updatedAt: now() };
      preview.skills = replaceById(preview.skills, skill);
      savePreview();
      return skill;
    }
    case "delete_skill":
      preview.skills = preview.skills.filter(skill => skill.id !== args.skillId);
      savePreview();
      return;
    case "save_settings":
      preview.settings = {
        ...preview.settings,
        ...(args.settings as Settings),
        onboardingStep: preview.settings.onboardingStep,
        onboardingComplete: preview.settings.onboardingComplete,
      };
      savePreview();
      emitPreviewAttention();
      return preview.settings;
    case "save_mcp_json": {
      const existing = (preview.mcpServers ?? []).find(server => server.id === args.existingId);
      const server = previewMcpJson(String(args.json ?? ""), existing,
        typeof args.defaultName === "string" ? args.defaultName : undefined,
        typeof args.enabled === "boolean" ? args.enabled : undefined);
      preview.mcpServers = replaceById(preview.mcpServers ?? [], server);
      savePreview();
      return server;
    }
    case "list_mcp_import_sources":
      return [];
    case "choose_mcp_import_file":
      return null;
    case "save_mcp_server": {
      const input = args.server as McpServer;
      const server: McpServer = {
        id: input.id,
        name: input.name,
        transport: input.transport,
        command: input.command,
        args: input.args,
        url: input.url,
        enabled: input.enabled,
        connected: false,
        hasCredentials: false,
      };
      preview.mcpServers = replaceById(preview.mcpServers ?? [], server);
      savePreview();
      return;
    }
    case "connect_mcp":
    case "connect_mcp_oauth":
      throw new Error("MCP connections run in the native Solar app.");
    case "delete_mcp_server":
      preview.mcpServers = preview.mcpServers?.filter(
        (server) => server.id !== args.id,
      );
      savePreview();
      return;
    case "save_position":
      preview.orbits = preview.orbits.map((orbit) =>
        orbit.id === args.orbitId
          ? { ...orbit, x: Number(args.x), y: Number(args.y) }
          : orbit,
      );
      savePreview();
      return;
    case "export_orbit":
      return JSON.stringify(
        {
          schemaVersion: 1,
          orbit: preview.orbits.find((orbit) => orbit.id === args.id),
        },
        null,
        2,
      );
    case "import_orbit": {
      const data = JSON.parse(requiredString(args, "profileJson")) as {
        orbit: Orbit;
      };
      if (!data.orbit?.name || !data.orbit?.role)
        throw new Error("Choose an exported Solar Orbit profile.");
      const orbit = {
        ...data.orbit,
        id: crypto.randomUUID(),
        providerId: "",
        projectIds: [],
        enabled: true,
      };
      preview.orbits.push(orbit);
      ensurePreviewMainThread(preview.conversations, orbit);
      savePreview();
      return orbit;
    }
    case "toggle_desktop_expanded":
      preview.desktopExpanded = !preview.desktopExpanded;
      savePreview();
      return preview.desktopExpanded;
    case "set_desktop_expanded":
      preview.desktopExpanded = Boolean(args.expanded);
      savePreview();
      return;
    case "set_active_chat":
      return;
    case "open_orbit_chat":
      window.location.hash = `chat/${String(args.orbitId)}`;
      return;
    case "open_orbit_settings":
      sessionStorage.setItem("solar.preview.edit-orbit", String(args.orbitId));
      window.location.hash = "";
      window.dispatchEvent(new CustomEvent("solar-preview-edit-orbit", { detail: { orbitId: args.orbitId } }));
      return;
    case "open_launcher":
      window.location.hash = "";
      return;
    case "start_screen_share":
      throw new Error(
        "Screen sharing requires the native Solar app and macOS permission.",
      );
    case "stop_screen_share":
      return;
    case "stop_task": {
      const taskId = requiredString(args, "taskId");
      const task = preview.tasks.find(item => item.id === taskId);
      if (task && activeTask(task)) {
        const withdrew = withdrawPreviewApprovals(task.id);
        task.status = "cancelled";
        task.summary = "Stopped";
        task.canResume = Boolean(task.userMessageId && !previewHasNewerWork(task));
        preview.messages.push({ id: crypto.randomUUID(), conversationId: task.conversationId,
          orbitId: task.orbitId, taskId: task.id, role: "system", content: "Run stopped.", createdAt: now() });
        savePreview();
        if (withdrew) emitPreviewAttention();
      }
      return;
    }
    case "get_resumable_task": {
      const taskId = requiredString(args, "taskId");
      const task = preview.tasks.find(item => item.id === taskId);
      return task && previewCanResume(task) ? task : null;
    }
    case "resume_task": {
      const taskId = requiredString(args, "taskId");
      const previous = preview.tasks.find(item => item.resumedFromTaskId === taskId);
      if (previous) return previous;
      const task = preview.tasks.find(item => item.id === taskId);
      if (!task || !previewCanResume(task)) throw new Error("This run cannot be resumed.");
      const busy = preview.tasks.some(item => item.orbitId === task.orbitId && activeTask(item));
      const next: Task = { id: crypto.randomUUID(), conversationId: task.conversationId, orbitId: task.orbitId,
        userMessageId: task.userMessageId, resumedFromTaskId: task.id, status: busy ? "queued" : "completed",
        summary: busy ? "Queued to resume" : "Resume preview saved", createdAt: now() };
      preview.tasks.push(next);
      dismissPreviewRecoveries(task.conversationId);
      savePreview();
      return next;
    }
    case "resolve_approval":
      return;
    default:
      throw new Error(`The preview does not implement ${command}.`);
  }
}

export async function api<T = void>(
  command: string,
  args: Record<string, unknown> = {},
): Promise<T> {
  if (native) {
    try {
      return await invoke<T>(command, args);
    } catch (error) {
      if (command.startsWith("browser_") || command.endsWith("orbit_shell_access") || command === "local_terminal" || command === "relay_remote_terminal" ||
        command.startsWith("tunnel_") || command.startsWith("android_vpn_") || command === "relay_tunnel_access" || command === "relay_set_tunnel_access" ||
        command === "relay_terminal_access" || command === "relay_set_terminal_access" ||
        command === "relay_remote_change_secret" || command === "relay_remote_secret_code" ||
        command === "relay_remote_reveal_secret" || command === "relay_remote_download_secret" ||
        command === "reveal_vault_secret" || command === "download_vault_secret" ||
        command === "vault_secret_code" ||
        (command === "relay_remote_resources" && args.kind === "secrets")) throw error;
      const sensitive = command.endsWith("_vault_secret") || command === "list_vault_secrets"
        || command.endsWith("_orbit_settings") || command.startsWith("kubernetes_");
      reportDiagnostic("command_failed", sensitive ? "Private operation failed" : error, { command });
      throw error;
    }
  }
  return previewCommand(command, args) as Promise<T>;
}

export async function subscribe(onChange: () => void): Promise<() => void> {
  if (!native) {
    window.addEventListener(previewEvent, onChange);
    return () => window.removeEventListener(previewEvent, onChange);
  }
  // One action can change the task, attention and approval state together.
  // Chat owns message events, which do not change anything in Bootstrap.
  let timer: ReturnType<typeof setTimeout> | undefined;
  const invalidate = () => {
    if (timer !== undefined) return;
    timer = setTimeout(() => { timer = undefined; onChange(); }, 40);
  };
  const cleanup = await Promise.all(
    [
      "solar://state",
      "solar://task",
      "solar://approval",
      "solar://attention",
    ].map((event) => listen(event, invalidate)),
  );
  return () => {
    clearTimeout(timer);
    cleanup.forEach((unlisten) => unlisten());
  };
}
