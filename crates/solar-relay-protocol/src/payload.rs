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
                    | Self::RoutineThreads { .. }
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
