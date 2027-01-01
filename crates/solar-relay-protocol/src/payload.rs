use serde::{Deserialize, Serialize};

use crate::Error;

/// How long a discovery request remains useful after it leaves a client.
pub const DISCOVERY_TTL_SECS: i64 = 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Attachment {
    pub name: String,
    /// File contents encoded as unpadded Base64URL.
    pub data: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskAction {
    Stop,
    Resume,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResourceKind {
    Memories,
    Skills,
    Routines,
    Secrets,
    Projects,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SecretKind {
    Text,
    File,
    Password,
    Otp,
}

/// A client cannot specify grants. The authenticated route selects exactly one Orbit.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum SecretChange {
    Save {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<String>,
        name: String,
        kind: SecretKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data_base64: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file_name: Option<String>,
    },
    Delete {
        id: String,
        revision: String,
    },
}

impl std::fmt::Debug for SecretChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretChange")
    }
}

impl Drop for SecretChange {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        if let Self::Save {
            value,
            data_base64,
            file_name,
            ..
        } = self
        {
            value.zeroize();
            data_base64.zeroize();
            file_name.zeroize();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum SecretAction {
    Change(Box<SecretChange>),
    Code {
        id: String,
        revision: String,
    },
    Reveal {
        id: String,
        revision: String,
        kind: SecretKind,
    },
}

/// Paired-user reply only. An OTP setup key has no representation here.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum SecretContent {
    Text { value: String },
    Password { value: String },
    File { name: String, data: String },
}

impl std::fmt::Debug for SecretContent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretContent")
    }
}

impl Drop for SecretContent {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        match self {
            Self::Text { value } | Self::Password { value } => value.zeroize(),
            Self::File { name, data } => {
                name.zeroize();
                data.zeroize();
            }
        }
    }
}

/// An OTP read only returns the time-limited code.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SecretCode {
    pub value: String,
    pub expires_at: i64,
}

impl std::fmt::Debug for SecretCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretCode")
    }
}

impl Drop for SecretCode {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.value.zeroize();
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContainerBusyMode {
    #[default]
    Queue,
    Steer,
}

/// A worker's public configuration, returned only to the requesting paired client.
/// This type deliberately has no credential field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContainerSettings {
    pub revision: String,
    pub name: String,
    pub role: String,
    pub personality: String,
    pub tasks: String,
    pub instructions: String,
    pub color: String,
    pub avatar_seed: Option<String>,
    pub autonomy: String,
    #[serde(default)]
    pub busy_message_mode: ContainerBusyMode,
    pub provider_kind: String,
    pub base_url: String,
    pub model: String,
    pub connected: bool,
}

/// Only write requests can carry a key. Do not format it into errors or traces.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContainerSettingsUpdate {
    #[serde(flatten)]
    pub settings: ContainerSettings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: bool,
}

impl std::fmt::Debug for ContainerSettingsUpdate {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ContainerSettingsUpdate")
            .finish_non_exhaustive()
    }
}

impl Drop for ContainerSettingsUpdate {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.api_key.zeroize();
    }
}

impl ContainerSettingsUpdate {
    pub fn validate(&self) -> Result<(), &'static str> {
        let s = &self.settings;
        if s.name.trim().is_empty()
            || s.name.len() > 100
            || s.name.chars().any(char::is_control)
            || s.role.trim().is_empty()
            || s.role.len() > 300
            || s.role.chars().any(char::is_control)
        {
            return Err("Enter a name and role on one line, up to 100 and 300 bytes respectively.");
        }
        if s.personality.len() > 8_000 || s.tasks.len() > 32_000 || s.instructions.len() > 32_000 {
            return Err(
                "Limit personality to 8,000 bytes and tasks and instructions to 32,000 bytes each.",
            );
        }
        if s.color.len() != 7
            || !s.color.starts_with('#')
            || !s.color.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
            || s.avatar_seed.as_deref().is_some_and(|seed| {
                seed.is_empty()
                    || seed.len() > 80
                    || !seed
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            })
        {
            return Err("Choose a valid Orbit color and avatar.");
        }
        if !matches!(s.autonomy.as_str(), "ask" | "workspace" | "trusted") {
            return Err("Choose a supported Orbit permission level.");
        }
        if !matches!(s.provider_kind.as_str(), "openai" | "litellm")
            || s.model.len() > 512
            || s.model.chars().any(char::is_control)
        {
            return Err("Select OpenAI-compatible or LiteLLM and a valid model ID.");
        }
        if s.base_url.len() > 2048
            || s.base_url.chars().any(char::is_control)
            || !url::Url::parse(s.base_url.trim()).is_ok_and(|url| {
                matches!(url.scheme(), "http" | "https")
                    && url.host_str().is_some()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none()
            })
        {
            return Err("Use an HTTP(S) provider URL without credentials, query, or fragment.");
        }
        if let Some(key) = &self.api_key {
            if key.len() > 32_768 || key.chars().any(char::is_control) {
                return Err("The provider key is invalid.");
            }
            if self.clear_api_key && !key.trim().is_empty() {
                return Err("Choose either a replacement key or removal of the saved key.");
            }
        }
        Ok(())
    }
}

/// Display information published only inside a host's encrypted discovery response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostedOrbit {
    pub id: String,
    pub name: String,
    pub role: String,
    pub color: String,
    pub avatar_seed: String,
}

/// Deprecated. Hosts return an empty team list for archived teams.
/// A separately shared Team. It is published only to the Relay the owner selected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostedTeam {
    pub id: String,
    pub name: String,
    pub objective: String,
    #[serde(alias = "spriteIds")]
    pub orbit_ids: Vec<String>,
    #[serde(alias = "leadSpriteId")]
    pub lead_orbit_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RelayAttention {
    pub id: String,
    #[serde(alias = "sprite")]
    pub orbit: HostedOrbit,
    pub conversation_id: String,
    pub kind: String,
    pub title: String,
    pub created_at: String,
}

/// A human-operated terminal only accepts these two host-side starting folders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TerminalDirectory {
    Workspace,
    Home,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum TerminalAction {
    Open {
        directory: TerminalDirectory,
        cols: u16,
        rows: u16,
    },
    Exchange {
        session_id: String,
        sequence: u64,
        cursor: u64,
        input: String,
        cols: u16,
        rows: u16,
    },
    Close {
        session_id: String,
    },
}

impl std::fmt::Debug for TerminalAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Open { .. } => "TerminalOpen",
            Self::Exchange { .. } => "TerminalExchange",
            Self::Close { .. } => "TerminalClose",
        })
    }
}

/// Independent, single-use traffic keys. Only the addressed paired device
/// receives these inside its sealed reply. Never relay them into a webview.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TunnelKeys {
    pub to_host: [u8; 32],
    pub to_browser: [u8; 32],
}

impl Drop for TunnelKeys {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.to_host.zeroize();
        self.to_browser.zeroize();
    }
}

impl std::fmt::Debug for TunnelKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TunnelKeys(<redacted>)")
    }
}

/// Default stand-in wait before an authorized agent may answer an approval.
pub const STAND_IN_TIMEOUT_SECS: u64 = 15 * 60;
pub const STAND_IN_TIMEOUT_MIN_SECS: u64 = 60;
pub const STAND_IN_TIMEOUT_MAX_SECS: u64 = 24 * 60 * 60;
pub const MAX_STAND_IN_REASON_BYTES: usize = 500;

/// Per-Orbit stand-in policy stored on the host that runs the Orbit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StandInPolicy {
    #[serde(alias = "spriteId")]
    pub orbit_id: String,
    #[serde(default)]
    pub enabled: bool,
    /// When true, authorized agents may answer immediately instead of waiting.
    #[serde(default)]
    pub away: bool,
    #[serde(default = "default_stand_in_timeout")]
    pub timeout_secs: u64,
}

fn default_stand_in_timeout() -> u64 {
    STAND_IN_TIMEOUT_SECS
}

impl Default for StandInPolicy {
    fn default() -> Self {
        Self {
            orbit_id: String::new(),
            enabled: false,
            away: false,
            timeout_secs: STAND_IN_TIMEOUT_SECS,
        }
    }
}

impl StandInPolicy {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.orbit_id.is_empty()
            || self.orbit_id.len() > 128
            || self.orbit_id.chars().any(char::is_control)
        {
            return Err("Choose a valid Orbit for stand-in.");
        }
        if !(STAND_IN_TIMEOUT_MIN_SECS..=STAND_IN_TIMEOUT_MAX_SECS).contains(&self.timeout_secs) {
            return Err("Stand-in timeout must be between 1 minute and 24 hours.");
        }
        Ok(())
    }
}

/// Partial owner update. Omitted fields keep their stored values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StandInUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub away: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

/// Host-side grant listing which Orbits one MCP agent may use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentGrant {
    pub device_id: String,
    pub name: String,
    #[serde(default, alias = "spriteIds")]
    pub orbit_ids: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

impl AgentGrant {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.device_id.is_empty()
            || self.device_id.len() > 128
            || self.device_id.chars().any(char::is_control)
        {
            return Err("Choose a valid MCP agent.");
        }
        if self.name.trim().is_empty()
            || self.name.len() > 80
            || self.name.chars().any(char::is_control)
        {
            return Err("Enter an MCP agent name on one line, up to 80 bytes.");
        }
        if self.orbit_ids.len() > 128
            || self
                .orbit_ids
                .iter()
                .any(|id| id.is_empty() || id.len() > 128 || id.chars().any(char::is_control))
        {
            return Err("Choose valid Orbits for this MCP agent.");
        }
        Ok(())
    }

    pub fn permits_orbit(&self, orbit_id: &str) -> bool {
        self.enabled && self.orbit_ids.iter().any(|id| id == orbit_id)
    }
}

/// One recorded stand-in approval or denial.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StandInDecision {
    pub id: String,
    pub approval_id: String,
    #[serde(alias = "spriteId")]
    pub orbit_id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub allow: bool,
    pub reason: String,
    pub decided_at: String,
}

/// Endpoint-to-endpoint message. Serialize this only inside an encrypted envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Payload {
    Discover {
        expires_at: i64,
    },
    HostInventory {
        request_id: String,
        host_name: String,
        version: String,
        #[serde(alias = "sprites")]
        orbits: Vec<HostedOrbit>,
    },
    /// Independent discovery keeps existing Orbit clients compatible with new hosts.
    DiscoverTeams {
        expires_at: i64,
    },
    HostTeams {
        request_id: String,
        host_name: String,
        teams: Vec<HostedTeam>,
    },
    /// A fresh full inventory published by a paired desktop without a request.
    HostSnapshot {
        host_name: String,
        version: String,
        #[serde(alias = "sprites")]
        orbits: Vec<HostedOrbit>,
        expires_at: i64,
    },
    /// A host can ask connected clients to refresh the affected Orbits' views.
    HostActivity {
        #[serde(alias = "spriteIds")]
        orbit_ids: Vec<String>,
    },
    HostAttention {
        items: Vec<RelayAttention>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval_ids: Option<Vec<String>>,
        /// Host observation time, represented as Unix milliseconds.
        sampled_at: i64,
    },
    /// Address one of the multiple Orbits on a paired desktop host.
    #[serde(alias = "forSprite")]
    ForOrbit {
        #[serde(alias = "spriteId")]
        orbit_id: String,
        payload: Box<Payload>,
    },
    /// Deprecated. Older clients may still address a team chat.
    ForTeam {
        team_id: String,
        payload: Box<Payload>,
    },
    Ping,
    Pong {
        request_id: String,
    },
    Chat {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conversation_id: Option<String>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            alias = "recipientSpriteId"
        )]
        recipient_orbit_id: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachment_transfers: Vec<String>,
    },
    ChatResult {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conversation_id: Option<String>,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Status {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conversation_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u16>,
    },
    Threads {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u16>,
    },
    RoutineThreads {
        routine_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u16>,
    },
    #[serde(alias = "spriteResources")]
    OrbitResources {
        kind: ResourceKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
    },
    Secret {
        #[serde(alias = "spriteId")]
        orbit_id: String,
        expires_at: i64,
        action: SecretAction,
    },
    SecretResult {
        request_id: String,
        #[serde(alias = "spriteId")]
        orbit_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<SecretCode>,
    },
    SecretValue {
        request_id: String,
        #[serde(alias = "spriteId")]
        orbit_id: String,
        id: String,
        revision: String,
        content: SecretContent,
    },
    /// Direct worker operation. It must never be routable inside ForOrbit or ForTeam.
    ContainerSettings {
        #[serde(alias = "spriteId")]
        orbit_id: String,
        expires_at: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        update: Option<Box<ContainerSettingsUpdate>>,
    },
    OpenTunnel {
        expires_at: i64,
        session_id: String,
    },
    TunnelReady {
        request_id: String,
        keys: Box<TunnelKeys>,
    },
    Terminal {
        expires_at: i64,
        action: TerminalAction,
    },
    ProjectDiff {
        project_id: String,
    },
    State {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        name: String,
        version: String,
        details: serde_json::Value,
    },
    AttachmentRequest {
        conversation_id: String,
        attachment_id: String,
    },
    /// Single-message file upload, with data encoded as unpadded Base64URL.
    File {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        name: String,
        data: String,
    },
    /// One part of a multi-message upload, with data encoded as unpadded Base64URL.
    FilePart {
        transfer_id: String,
        index: u16,
        total: u16,
        name: String,
        data: String,
    },
    Approval {
        approval_id: String,
        allow: bool,
        /// Retained so older hosts and clients can still exchange approval
        /// payloads. Current hosts ignore the flag and use the ordinary allow
        /// or deny decision.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reviewed_command: bool,
        /// Required for stand-in agent decisions. User devices omit this field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Action {
        task_id: String,
        action: TaskAction,
    },
    /// Read or update per-Orbit stand-in policy. Direct worker and ForOrbit only.
    StandIn {
        #[serde(alias = "spriteId")]
        orbit_id: String,
        expires_at: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        update: Option<StandInUpdate>,
    },
    /// List pending approvals visible to an MCP agent, with stand-in eligibility.
    AgentApprovals {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[serde(alias = "spriteId")]
        orbit_id: Option<String>,
    },
    /// Owner/client grant of Orbits to one paired MCP agent.
    AgentGrant {
        device_id: String,
        expires_at: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        update: Option<AgentGrant>,
    },
    /// Recent stand-in decisions for Solar history.
    StandInHistory {
        #[serde(default, skip_serializing_if = "Option::is_none", alias = "spriteId")]
        orbit_id: Option<String>,
    },
    /// List pending MCP OAuth client approvals on a paired agent.
    McpOauthApprovals {
        expires_at: i64,
    },
    /// Owner/client decision for one MCP OAuth confirmation code.
    McpOauthDecision {
        request_id: String,
        allow: bool,
        code: String,
        expires_at: i64,
    },
    /// List OAuth clients currently granted to a paired MCP agent.
    McpOauthClients {
        expires_at: i64,
    },
    /// Revoke one OAuth client grant on a paired MCP agent.
    McpOauthRevoke {
        client_id: String,
        expires_at: i64,
    },
}

impl Payload {
    /// Identifies a reply to an earlier request envelope. Activity hints are unsolicited.
    pub fn response_to(&self) -> Option<&str> {
        match self {
            Self::HostInventory { request_id, .. }
            | Self::HostTeams { request_id, .. }
            | Self::Pong { request_id }
            | Self::TunnelReady { request_id, .. }
            | Self::SecretResult { request_id, .. }
            | Self::SecretValue { request_id, .. }
            | Self::ChatResult { request_id, .. } => Some(request_id),
            Self::State { request_id, .. } | Self::File { request_id, .. } => request_id.as_deref(),
            _ => None,
        }
    }

    /// A desktop host dispatches only ordinary Orbit requests inside `ForOrbit`.
    pub fn is_orbit_request(&self) -> bool {
        matches!(
            self,
            Self::Ping
                | Self::Chat { .. }
                | Self::Status { .. }
                | Self::Threads { .. }
                | Self::RoutineThreads { .. }
                | Self::OrbitResources { .. }
                | Self::Secret { .. }
                | Self::OpenTunnel { .. }
                | Self::Terminal { .. }
                | Self::ProjectDiff { .. }
                | Self::AttachmentRequest { .. }
                | Self::FilePart { .. }
                | Self::Approval { .. }
                | Self::Action { .. }
                | Self::StandIn { .. }
                | Self::AgentApprovals { .. }
                | Self::StandInHistory { .. }
        )
    }

    pub fn for_orbit(orbit_id: String, payload: Self) -> Result<Self, Error> {
        if !valid_orbit_target(&orbit_id) || !payload.is_orbit_request() {
            return Err(Error::InvalidPayload);
        }
        Ok(Self::ForOrbit {
            orbit_id,
            payload: Box::new(payload),
        })
    }

    pub fn for_team(team_id: String, payload: Self) -> Result<Self, Error> {
        if !valid_orbit_target(&team_id)
            || !payload.is_orbit_request()
            || matches!(
                payload,
                Self::OrbitResources { .. }
                    | Self::Secret { .. }
                    | Self::RoutineThreads { .. }
                    | Self::OpenTunnel { .. }
                    | Self::Terminal { .. }
                    | Self::ProjectDiff { .. }
                    | Self::StandIn { .. }
                    | Self::AgentApprovals { .. }
                    | Self::StandInHistory { .. }
            )
        {
            return Err(Error::InvalidPayload);
        }
        Ok(Self::ForTeam {
            team_id,
            payload: Box::new(payload),
        })
    }

    /// Validate routing after decoding an authenticated envelope from a peer.
    pub fn orbit_request(&self) -> Result<Option<(&str, &Self)>, Error> {
        match self {
            Self::ForOrbit { orbit_id, payload } => {
                if !valid_orbit_target(orbit_id) || !payload.is_orbit_request() {
                    return Err(Error::InvalidPayload);
                }
                Ok(Some((orbit_id, payload)))
            }
            _ => Ok(None),
        }
    }
}

fn valid_orbit_target(id: &str) -> bool {
    !id.is_empty()
        && id == id.trim()
        && id.len() <= 128
        && !id.chars().any(char::is_control)
        && !id.contains(['/', '\\'])
        && !matches!(id, "." | "..")
}

#[test]
fn legacy_approvals_never_imply_a_reviewed_command() {
    use serde_json::json;
    for allow in [false, true] {
        let legacy = json!({"type":"approval","approvalId":"fixture","allow":allow});
        let request = serde_json::from_value::<Payload>(legacy.clone()).unwrap();
        assert!(matches!(
            request,
            Payload::Approval {
                reviewed_command: false,
                reason: None,
                ..
            }
        ));
        assert_eq!(serde_json::to_value(&request).unwrap(), legacy);
    }
    let request = Payload::Approval {
        approval_id: "fixture".into(),
        allow: true,
        reviewed_command: true,
        reason: None,
    };
    for routed in [
        request.clone(),
        Payload::for_orbit("alpha".into(), request.clone()).unwrap(),
        Payload::for_team("team".into(), request).unwrap(),
    ] {
        let wire = serde_json::to_string(&routed).unwrap();
        assert!(wire.contains(r#""reviewedCommand":true"#));
        assert_eq!(serde_json::from_str::<Payload>(&wire).unwrap(), routed);
    }
}

#[test]
fn terminal_input_uses_direct_encrypted_dispatch_only_and_debug_is_redacted() {
    let action: TerminalAction = serde_json::from_value(serde_json::json!({
        "kind":"exchange", "sessionId":"private-session", "cursor":0, "sequence":1,
        "input":"private-input", "cols":80, "rows":24,
    }))
    .unwrap();
    let request = Payload::Terminal {
        expires_at: 123,
        action,
    };
    assert!(!format!("{request:?}").contains("private-"));
    assert!(Payload::for_team("team".into(), request.clone()).is_err());
    assert!(Payload::for_orbit("alpha".into(), request).is_ok());
    assert!(
        serde_json::from_value::<TerminalAction>(serde_json::json!({
            "kind":"open", "directory":"/other", "cols":80, "rows":24
        }))
        .is_err()
    );
}

#[test]
fn retired_browser_control_is_rejected_without_affecting_the_network_tunnel() {
    use serde_json::json;
    let control = json!({"type":"browser", "expiresAt":123, "action":{"kind":"open"}});
    for retired in [
        control.clone(),
        json!({"type":"forOrbit", "orbitId":"alpha", "payload":control}),
        json!({"type":"forTeam", "teamId":"team", "payload":control}),
        json!({"type":"browserResult", "requestId":"envelope", "reply":{"jpeg":"frame"}}),
    ] {
        assert!(serde_json::from_value::<Payload>(retired).is_err());
    }

    let tunnel = Payload::OpenTunnel {
        expires_at: 123,
        session_id: "session".into(),
    };
    assert!(Payload::for_team("team".into(), tunnel.clone()).is_err());
    let routed = Payload::for_orbit("alpha".into(), tunnel).unwrap();
    assert_eq!(
        routed,
        serde_json::from_slice(&serde_json::to_vec(&routed).unwrap()).unwrap()
    );
}
