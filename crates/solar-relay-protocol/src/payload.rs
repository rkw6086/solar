use serde::{Deserialize, Serialize};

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

/// Endpoint-to-endpoint message. Serialize this only inside an encrypted envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Payload {
    Ping,
    Pong {
        request_id: String,
    },
    Chat {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conversation_id: Option<String>,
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
