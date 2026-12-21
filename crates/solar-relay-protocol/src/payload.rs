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

/// A client cannot specify grants. The authenticated route selects exactly one Sprite.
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
            return Err("Choose a valid Sprite color and avatar.");
        }
        if !matches!(s.autonomy.as_str(), "ask" | "workspace" | "trusted") {
            return Err("Choose a supported Sprite permission level.");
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
pub struct HostedSprite {
    pub id: String,
    pub name: String,
    pub role: String,
    pub color: String,
    pub avatar_seed: String,
}

/// A separately shared Team. It is published only to the Relay the owner selected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostedTeam {
    pub id: String,
    pub name: String,
    pub objective: String,
    pub sprite_ids: Vec<String>,
    pub lead_sprite_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RelayAttention {
    pub id: String,
    pub sprite: HostedSprite,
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

/// Direct, human-operated control of the host browser. Event validation is
/// delegated to the same fixed input protocol as the local browser.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum BrowserAction {
    Open {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval_id: Option<String>,
    },
    Frame {
        lease: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        previous: Option<String>,
    },
    Input {
        lease: String,
        document_id: String,
        event: serde_json::Value,
        sequence: u64,
    },
    Release {
        lease: String,
    },
}

impl std::fmt::Debug for BrowserAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Open { .. } => "BrowserOpen",
            Self::Frame { .. } => "BrowserFrame",
            Self::Input { .. } => "BrowserInput",
            Self::Release { .. } => "BrowserRelease",
        })
    }
}

/// Keep private browser pixels and capabilities out of general State payloads.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BrowserReply(pub serde_json::Value);

impl std::fmt::Debug for BrowserReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BrowserReply")
    }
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
        sprites: Vec<HostedSprite>,
    },
    /// Independent discovery keeps existing Sprite clients compatible with new hosts.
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
        sprites: Vec<HostedSprite>,
        expires_at: i64,
    },
    /// A host can ask connected clients to refresh the affected Sprites' views.
    HostActivity {
        sprite_ids: Vec<String>,
    },
    HostAttention {
        items: Vec<RelayAttention>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval_ids: Option<Vec<String>>,
        /// Host observation time, represented as Unix milliseconds.
        sampled_at: i64,
    },
    /// Address one of the multiple Sprites on a paired desktop host.
    ForSprite {
        sprite_id: String,
        payload: Box<Payload>,
    },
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recipient_sprite_id: Option<String>,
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
    SpriteResources {
        kind: ResourceKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
    },
    Secret {
        sprite_id: String,
        expires_at: i64,
        action: SecretAction,
    },
    SecretResult {
        request_id: String,
        sprite_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<SecretCode>,
    },
    SecretValue {
        request_id: String,
        sprite_id: String,
        id: String,
        revision: String,
        content: SecretContent,
    },
    /// Direct worker operation. It must never be routable inside ForSprite or ForTeam.
    ContainerSettings {
        sprite_id: String,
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
    Browser {
        expires_at: i64,
        action: BrowserAction,
    },
    BrowserResult {
        request_id: String,
        reply: BrowserReply,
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
    },
    Action {
        task_id: String,
        action: TaskAction,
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
            | Self::BrowserResult { request_id, .. }
            | Self::ChatResult { request_id, .. } => Some(request_id),
            Self::State { request_id, .. } | Self::File { request_id, .. } => request_id.as_deref(),
            _ => None,
        }
    }

    /// A desktop host dispatches only ordinary Sprite requests inside `ForSprite`.
    pub fn is_sprite_request(&self) -> bool {
        matches!(
            self,
            Self::Ping
                | Self::Chat { .. }
                | Self::Status { .. }
                | Self::Threads { .. }
                | Self::RoutineThreads { .. }
                | Self::SpriteResources { .. }
                | Self::Secret { .. }
                | Self::OpenTunnel { .. }
                | Self::Browser { .. }
                | Self::Terminal { .. }
                | Self::ProjectDiff { .. }
                | Self::AttachmentRequest { .. }
                | Self::FilePart { .. }
                | Self::Approval { .. }
                | Self::Action { .. }
        )
    }

    pub fn for_sprite(sprite_id: String, payload: Self) -> Result<Self, Error> {
        if !valid_sprite_target(&sprite_id) || !payload.is_sprite_request() {
            return Err(Error::InvalidPayload);
        }
        Ok(Self::ForSprite {
            sprite_id,
            payload: Box::new(payload),
        })
    }

    pub fn for_team(team_id: String, payload: Self) -> Result<Self, Error> {
        if !valid_sprite_target(&team_id)
            || !payload.is_sprite_request()
            || matches!(
                payload,
                Self::SpriteResources { .. }
                    | Self::Secret { .. }
                    | Self::RoutineThreads { .. }
                    | Self::OpenTunnel { .. }
                    | Self::Browser { .. }
                    | Self::Terminal { .. }
                    | Self::ProjectDiff { .. }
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
    pub fn sprite_request(&self) -> Result<Option<(&str, &Self)>, Error> {
        match self {
            Self::ForSprite { sprite_id, payload } => {
                if !valid_sprite_target(sprite_id) || !payload.is_sprite_request() {
                    return Err(Error::InvalidPayload);
                }
                Ok(Some((sprite_id, payload)))
            }
            _ => Ok(None),
        }
    }
}

fn valid_sprite_target(id: &str) -> bool {
    !id.is_empty()
        && id == id.trim()
        && id.len() <= 128
        && !id.chars().any(char::is_control)
        && !id.contains(['/', '\\'])
        && !matches!(id, "." | "..")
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
    assert!(Payload::for_sprite("alpha".into(), request).is_ok());
    assert!(
        serde_json::from_value::<TerminalAction>(serde_json::json!({
            "kind":"open", "directory":"/other", "cols":80, "rows":24
        }))
        .is_err()
    );
}

#[test]
fn browser_is_direct_only_and_debug_omits_pixels_and_input() {
    let action: BrowserAction = serde_json::from_value(serde_json::json!({
        "kind":"input","lease":"private-lease","documentId":"private-document",
        "sequence":1,"event":{"kind":"text","text":"private-text"}
    }))
    .unwrap();
    let request = Payload::Browser {
        expires_at: 123,
        action,
    };
    assert!(Payload::for_team("team".into(), request.clone()).is_err());
    let routed = Payload::for_sprite("alpha".into(), request).unwrap();
    let reply = Payload::BrowserResult {
        request_id: "envelope".into(),
        reply: BrowserReply(serde_json::json!({"jpeg":"private-pixels","lease":"private-lease"})),
    };
    assert_eq!(reply.response_to(), Some("envelope"));
    for payload in [routed, reply] {
        assert!(!format!("{payload:?}").contains("private-"));
        assert_eq!(
            payload,
            serde_json::from_slice(&serde_json::to_vec(&payload).unwrap()).unwrap()
        );
    }
}
