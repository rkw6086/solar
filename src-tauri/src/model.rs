use serde::{Deserialize, Serialize};
use serde_json::Value;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use solar_providers::ProviderProfile;

pub fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}
pub fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Orbit {
    pub id: String,
    pub name: String,
    pub role: String,
    #[serde(default)]
    pub tasks: String,
    pub personality: String,
    pub instructions: String,
    pub color: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_seed: Option<String>,
    pub model: String,
    pub provider_id: String,
    pub autonomy: String,
    pub tool_grants: Vec<String>,
    pub project_ids: Vec<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub name: String,
    pub directory: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_identity: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDenial {
    pub project_id: String,
    #[serde(alias = "spriteId")]
    pub orbit_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) directory: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) git_identity: Option<String>,
}

/// An explicitly selected live link, available to all or selected Orbits.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SharedFolder {
    pub id: String,
    pub name: String,
    pub directory: String,
    pub mount_path: String,
    #[serde(default, alias = "allSprites")]
    pub all_orbits: bool,
    #[serde(default, alias = "spriteIds")]
    pub orbit_ids: Vec<String>,
    #[serde(default)]
    pub writable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_assistant_at: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub objective: String,
    pub orbit_ids: Vec<String>,
    pub lead_orbit_id: String,
    pub project_id: Option<String>,
    pub created_at: String,
    #[serde(default)]
    pub main_thread: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delegation_ancestry: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_id: Option<String>,
    // Older routine threads can be identified even when the routine was renamed or deleted.
    #[serde(default)]
    pub routine_run: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
}

impl Conversation {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub(crate) fn permits_responder(&self, orbit_id: &str) -> bool {
        if self.is_team() {
            self.orbit_ids.iter().any(|id| id == orbit_id)
        } else {
            self.lead_orbit_id == orbit_id
        }
    }

    pub fn is_team(&self) -> bool {
        self.orbit_ids.len() > 1
            && !self.main_thread
            && !self.routine_run
            && self.routine_id.is_none()
            && self.parent_conversation_id.is_none()
            && self.delegation_ancestry.is_empty()
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub(crate) fn is_routine(&self) -> bool {
        self.routine_run || self.routine_id.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatAttachment {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub size: usize,
    pub kind: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    pub conversation_id: String,
    pub orbit_id: Option<String>,
    pub role: String,
    pub content: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<ChatAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_activity: Option<ToolActivity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDiff {
    pub path: String,
    pub patch: String,
    pub truncated: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectDiff {
    pub(crate) is_git: bool,
    pub(crate) checkouts: Vec<CheckoutDiff>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CheckoutDiff {
    pub(crate) orbit_id: Option<String>,
    pub(crate) files: Vec<FileDiff>,
    pub(crate) truncated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolActivity {
    pub task_id: String,
    pub call_id: String,
    pub name: String,
    pub status: String,
    pub arguments: Value,
    pub output: String,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(default)]
    pub diffs: Vec<FileDiff>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub diffs_partial: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    pub conversation_id: String,
    pub orbit_id: String,
    pub status: String,
    pub summary: String,
    pub error: Option<String>,
    pub created_at: String,
    #[serde(default)]
    pub user_message_id: Option<String>,
    #[serde(default)]
    pub can_resume: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumed_from_task_id: Option<String>,
    #[serde(default)]
    pub automatic_resume: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Approval {
    pub id: String,
    pub task_id: String,
    pub orbit_id: String,
    pub tool: String,
    pub arguments: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttentionItem {
    pub id: String,
    pub orbit_id: String,
    pub task_id: String,
    pub conversation_id: String,
    pub kind: String,
    pub title: String,
    pub created_at: String,
}

#[cfg(any(feature = "desktop", feature = "relay-mobile"))]
impl AttentionItem {
    pub(crate) fn supersedes(&self, other: &Self) -> bool {
        self.orbit_id == other.orbit_id
            && self.id != other.id
            && self.kind != "approval"
            && other.kind != "approval"
            && !self.id.starts_with("preview:")
            && !other.id.starts_with("preview:")
    }
}

// Group after checking chat visibility. A reply to an open conversation must
// not hide a different thread's alert. Keep the first slot and the newest
// content, with outstanding permission requests ahead of ordinary replies.
pub(crate) fn grouped_notifications<'a, T: Clone>(
    items: &'a [T],
    identify: impl Fn(&'a T) -> (Option<&'a str>, &'a AttentionItem),
) -> Vec<T> {
    let mut grouped: Vec<&T> = Vec::new();
    let mut positions = std::collections::HashMap::new();
    for entry in items {
        let (host, item) = identify(entry);
        if item.id.starts_with("preview:") {
            grouped.push(entry);
            continue;
        }
        let key = (host, item.orbit_id.as_str());
        let index = *positions.entry(key).or_insert(grouped.len());
        if index == grouped.len() {
            grouped.push(entry);
        } else {
            let (_, current) = identify(grouped[index]);
            if current.kind != "approval"
                && (item.kind == "approval" || item.created_at >= current.created_at)
            {
                grouped[index] = entry;
            }
        }
    }
    grouped.into_iter().cloned().collect()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Memory {
    pub id: String,
    #[serde(default, alias = "spriteIds")]
    pub orbit_ids: Vec<String>,
    #[serde(default)]
    pub project_ids: Vec<String>,
    #[serde(alias = "spriteId")]
    pub orbit_id: Option<String>,
    pub project_id: Option<String>,
    pub content: String,
    pub created_at: String,
}

impl Memory {
    pub fn orbit_ids(&self) -> Vec<String> {
        let mut ids = self.orbit_ids.clone();
        ids.extend(self.orbit_id.iter().cloned());
        ids.sort();
        ids.dedup();
        ids
    }
    pub fn project_ids(&self) -> Vec<String> {
        let mut ids = self.project_ids.clone();
        ids.extend(self.project_id.iter().cloned());
        ids.sort();
        ids.dedup();
        ids
    }
    pub fn is_system(&self) -> bool {
        self.orbit_ids().is_empty() && self.project_ids().is_empty()
    }
    pub fn visible_to(&self, orbit_id: &str, project_ids: &[String]) -> bool {
        if !self.orbit_ids().is_empty() {
            return self.orbit_ids().iter().any(|id| id == orbit_id);
        }
        self.is_system() || self.project_ids().iter().any(|id| project_ids.contains(id))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Routine {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub cron: String,
    #[serde(alias = "spriteId")]
    pub orbit_id: String,
    pub prompt: String,
    pub interval_minutes: u32,
    pub enabled: bool,
    pub project_id: Option<String>,
    pub trigger: String,
    #[serde(default)]
    pub last_run_at: Option<String>,
    #[serde(default)]
    pub observed_signature: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BusyMessageMode {
    #[default]
    Queue,
    Steer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatDelivery {
    Started,
    Queued,
    Steered,
}

/// Identifies the run responsible for the accepted chat message.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSubmission {
    pub task_id: String,
    pub delivery: ChatDelivery,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OrbitCluster {
    pub context: String,
    pub namespace: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub orbit_clusters: Vec<OrbitCluster>,
    pub desktop_enabled: bool,
    pub reduced_motion: bool,
    pub max_concurrent: usize,
    /// Opt out of the per-run model turn cap. Tool approvals and deadlines are separate.
    pub unlimited_model_turns: bool,
    pub busy_message_mode: BusyMessageMode,
    pub auto_resume_cancelled: bool,
    /// Follow through only on checklist items tied to an authorized job.
    pub autonomous_tasks: bool,
    pub auto_delegate_tasks: bool,
    pub resume_unfinished_jobs: bool,
    pub max_concurrent_subagents: usize,
    pub max_stalled_attempts: usize,
    pub notify_job_completion: bool,
    /// Hours since a routine thread's last activity. Zero keeps it indefinitely.
    pub routine_thread_retention_hours: u32,
    pub experimental_claude: bool,
    pub attention_sound: bool,
    pub attention_volume: f32,
    pub onboarding_complete: bool,
    pub onboarding_step: String,
    #[serde(alias = "onboardingMusic")]
    pub sound_effects: bool,
    #[serde(alias = "onboardingVolume")]
    pub sound_effects_volume: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            orbit_clusters: Vec::new(),
            desktop_enabled: true,
            reduced_motion: false,
            max_concurrent: 2,
            unlimited_model_turns: false,
            busy_message_mode: BusyMessageMode::Queue,
            auto_resume_cancelled: false,
            autonomous_tasks: true,
            auto_delegate_tasks: true,
            resume_unfinished_jobs: true,
            max_concurrent_subagents: 3,
            max_stalled_attempts: 3,
            notify_job_completion: true,
            routine_thread_retention_hours: 72,
            experimental_claude: false,
            attention_sound: true,
            attention_volume: 0.35,
            onboarding_complete: false,
            onboarding_step: "birth".into(),
            sound_effects: true,
            sound_effects_volume: 0.25,
        }
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
impl Settings {
    pub(crate) fn model_turn_limit(&self, delegated: bool) -> Option<usize> {
        (!self.unlimited_model_turns).then_some(if delegated { 16 } else { 32 })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServer {
    pub id: String,
    pub name: String,
    pub transport: String,
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    pub url: Option<String>,
    pub enabled: bool,
    #[serde(default)]
    pub connected: bool,
    #[serde(default)]
    pub has_credentials: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub oauth_connected: bool,
    #[serde(default)]
    pub revision: u64,
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderView {
    #[serde(flatten)]
    pub profile: ProviderProfile,
    pub connected: bool,
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bootstrap {
    pub orbits: Vec<Orbit>,
    pub providers: Vec<ProviderView>,
    pub projects: Vec<Project>,
    pub project_denials: Vec<ProjectDenial>,
    pub shared_folders: Vec<SharedFolder>,
    pub conversations: Vec<Conversation>,
    pub routines: Vec<Routine>,
    pub tasks: Vec<Task>,
    pub approvals: Vec<Approval>,
    pub settings: Settings,
    pub model_ladder: crate::model_ladder::ModelLadderView,
    pub mcp_servers: Vec<McpServer>,
    pub sharing_orbit_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sharing_conversation_id: Option<String>,
    pub desktop_expanded: bool,
    pub attention_items: Vec<AttentionItem>,
}

#[derive(Clone, Debug, Serialize)]
pub enum AppEvent {
    State,
    Message(Message),
    Task(Task),
    Approval(Approval),
    Attention,
    ProjectDiffs,
}
