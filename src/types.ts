export type Autonomy = "ask" | "workspace" | "trusted";
export const providerNames = {
  openai: "OpenAI compatible",
  litellm: "LiteLLM",
  chatgpt: "ChatGPT subscription",
  claude: "Claude subscription",
  supergrok: "xAI SuperGrok subscription",
};
export type ProviderKind = keyof typeof providerNames;

export interface Orbit {
  id: string;
  name: string;
  role: string;
  personality: string;
  instructions: string;
  tasks?: string;
  color: string;
  avatarSeed?: string;
  model: string;
  providerId: string;
  autonomy: Autonomy;
  toolGrants: string[];
  projectIds: string[];
  x?: number;
  y?: number;
  enabled: boolean;
}

export interface Provider {
  id: string;
  name: string;
  kind: ProviderKind;
  baseUrl: string;
  models: string[];
  connected: boolean;
  experimental: boolean;
}

export type ModelHealthStatus = "healthy" | "disabledToday" | "unknown";

export interface ModelLadderEntry {
  providerId: string;
  model: string;
  enabled: boolean;
}

export interface ModelLadderEntryView extends ModelLadderEntry {
  providerName: string;
  status: ModelHealthStatus;
  lastCheckedAt?: string;
  reason?: string;
  contextWindow: number;
}

export interface ModelLadderView {
  entries: ModelLadderEntryView[];
}

export interface Project {
  id: string;
  name: string;
  directory: string;
  description: string;
  gitUrl?: string | null;
}

export interface SharedFolder {
  id: string;
  name: string;
  directory: string;
  mountPath: string;
  allOrbits: boolean;
  orbitIds: string[];
  writable: boolean;
}

export interface HomeShareCandidate {
  id: string;
  name: string;
  directory: string;
  mountPath: string;
  description: string;
  sensitive: boolean;
}

export interface Conversation {
  latestAssistantAt?: string;
  id: string;
  title: string;
  objective?: string;
  orbitIds: string[];
  leadOrbitId: string;
  projectId?: string;
  createdAt: string;
  routineId?: string;
  routineRun?: boolean;
  mainThread?: boolean;
  parentConversationId?: string;
  parentItemId?: string;
  archived?: boolean;
}

export interface ChatAttachment {
  id: string;
  name: string;
  mimeType: string;
  size: number;
  kind: "image" | "text";
}

export interface Message {
  id: string;
  conversationId: string;
  orbitId?: string;
  /** Present on a run's cancellation or interruption notice. */
  taskId?: string;
  role: "user" | "assistant" | "tool" | "system";
  content: string;
  createdAt: string;
  toolActivity?: ToolActivity;
  attachments?: ChatAttachment[];
}

export type SkillScope = "system" | "orbit" | "project";

export interface Skill {
  id: string;
  title: string;
  description: string;
  instructions: string;
  scope: SkillScope;
  orbitIds: string[];
  projectIds: string[];
  updatedAt: string;
}

export type SkillDraft = Omit<Skill, "id" | "updatedAt"> & { id?: string };

export interface ToolFileDiff {
  path: string;
  patch: string;
  truncated: boolean;
}

export interface ToolActivity {
  callId: string;
  taskId?: string;
  name: string;
  status: "running" | "completed" | "failed" | "denied" | "cancelled" | "interrupted";
  arguments: unknown;
  output: string;
  truncated: boolean;
  exitCode?: number;
  diffs: ToolFileDiff[];
  diffsPartial?: boolean;
}

export interface Task {
  id: string;
  conversationId: string;
  orbitId: string;
  status: string;
  summary: string;
  error?: string;
  createdAt: string;
  canResume?: boolean;
  resumedFromTaskId?: string;
  userMessageId?: string;
}

export type BusyMessageMode = "queue" | "steer";
export interface SendMessageReceipt {
  delivery: "started" | "queued" | "steered";
  taskId: string;
}

export interface ThreadGoal {
  id: string;
  conversationId: string;
  title: string;
  objective: string;
  successCriteria: string;
  summary: string;
  priority: "normal" | "high";
  status: "active" | "paused" | "blocked" | "completed";
  createdAt: string;
  updatedAt: string;
  current: boolean;
  inherited?: boolean;
  completed: number;
  total: number;
}

export interface ThreadTask {
  id: string;
  title: string;
  goal?: ThreadGoal;
  completedDay?: string;
  prompt?: string;
  successCriteria?: string;
  progress?: string;
  verification?: string;
  dependsOn?: string[];
  jobPaused?: boolean;
  jobId?: string;
  status: "pending" | "in_progress" | "completed" | "blocked";
  priority: "high" | "normal";
  carryover?: boolean;
  threadId?: string | null;
  orbitId: string;
}

export interface Approval {
  id: string;
  taskId: string;
  orbitId: string;
  tool: string;
  arguments: unknown;
}

export interface AttentionItem {
  id: string;
  orbitId: string;
  taskId: string;
  conversationId: string;
  kind: "approval" | "failed" | "message";
  title: string;
  createdAt: string;
  remote?: import("./components/remoteOrbits").RemoteOrbit;
}

export interface AttentionState {
  items: AttentionItem[];
  current?: AttentionItem;
  geometry: { width: number; height: number; notchWidth: number; notchHeight: number; mode: "notch" | "edge" };
  reducedMotion: boolean;
  soundEnabled: boolean;
}

export interface Memory {
  id: string;
  orbitIds?: string[];
  projectIds?: string[];
  orbitId?: string;
  projectId?: string;
  content: string;
  createdAt: string;
}

export interface Routine {
  id: string;
  title?: string;
  cron?: string;
  orbitId: string;
  prompt: string;
  intervalMinutes: number;
  enabled: boolean;
  projectId?: string;
  trigger: "cron" | "interval" | "folder" | "completion";
  lastRunAt?: string;
  observedSignature?: string;
}

export type SecretKind = "text" | "file" | "password" | "otp";

export interface RemoteSecretReference {
  id: string;
  name: string;
  kind: SecretKind;
  orbitId: string;
  revision?: string;
  canReveal?: boolean;
  fileName?: string;
}

export interface RemoteProject {
  id: string;
  orbitId: string;
  name: string;
  source: "folder" | "git";
  diff?: {
    additions: number;
    deletions: number;
    fileCount: number;
    truncated: boolean;
    revision?: string;
  };
}

export interface Settings {
  orbitClusters?: { context: string; namespace: string }[];
  busyMessageMode?: BusyMessageMode;
  autoResumeCancelled?: boolean;
  autonomousTasks?: boolean;
  autoDelegateTasks?: boolean;
  resumeUnfinishedJobs?: boolean;
  maxConcurrentSubagents?: number;
  maxStalledAttempts?: number;
  notifyJobCompletion?: boolean;
  unlimitedModelTurns?: boolean;
  routineThreadRetentionHours?: number;
  reducedMotion?: boolean;
  desktopEnabled?: boolean;
  attentionSound?: boolean;
  attentionVolume?: number;
  onboardingComplete?: boolean;
  onboardingStep?: string;
  soundEffects?: boolean;
  soundEffectsVolume?: number;
  [key: string]: unknown;
}

export interface McpServer {
  id: string;
  name: string;
  transport: "stdio" | "http";
  command?: string;
  args?: string[];
  url?: string;
  enabled: boolean;
  connected?: boolean;
  oauthConnected?: boolean;
  hasCredentials?: boolean;
}

export interface Bootstrap {
  orbits: Orbit[];
  providers: Provider[];
  projects: Project[];
  projectDenials?: { projectId: string; orbitId: string }[];
  sharedFolders?: SharedFolder[];
  conversations: Conversation[];
  routines: Routine[];
  tasks: Task[];
  approvals: Approval[];
  settings: Settings;
  modelLadder?: ModelLadderView;
  mcpServers?: McpServer[];
  sharingOrbitIds?: string[];
  sharingConversationId?: string;
  desktopExpanded?: boolean;
  attentionItems?: AttentionItem[];
}

export const emptyBootstrap: Bootstrap = {
  orbits: [],
  providers: [],
  projects: [],
  sharedFolders: [],
  conversations: [],
  routines: [],
  tasks: [],
  approvals: [],
  settings: {},
  modelLadder: { entries: [] },
};

export const tools = [
  {
    id: "files",
    name: "Files",
    description: "Read and edit granted project files",
  },
  {
    id: "web",
    name: "Web",
    description: "Retrieve web pages and research sources",
  },
  {
    id: "browser",
    name: "Browser",
    description: "Open and inspect pages in a separate Chrome window",
  },
  {
    id: "shell",
    name: "Shell",
    description: "Run commands inside approved workspace access",
  },
  {
    id: "screen",
    name: "Screen sharing",
    description: "View a task-scoped screen share",
  },
  {
    id: "computer",
    name: "Computer use",
    description: "Interact with approved applications",
  },
  { id: "mcp", name: "MCP tools", description: "Use connected tool servers" },
  {
    id: "collaboration",
    name: "Collaboration",
    description: "Request help from other Orbits",
  },
];

export const activeTask = (task: Task) =>
  ["queued", "running", "awaiting_approval", "waiting", "working"].includes(
    task.status,
  );
export const errorText = (error: unknown) =>
  error instanceof Error ? error.message : String(error);

export function isSubscription(kind: ProviderKind) {
  return kind === "chatgpt" || kind === "claude" || kind === "supergrok";
}

export function providerDescription(provider: Provider) {
  if (!isSubscription(provider.kind)) return provider.baseUrl;
  return providerNames[provider.kind] + (provider.kind === "chatgpt" ? " · native Rig" : " · experimental");
}

export function isProviderConfigured(provider: Provider) {
  return provider.connected || (!isSubscription(provider.kind) && Boolean(provider.baseUrl));
}
