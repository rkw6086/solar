//! Bounded upload shape shared with the remote-only mobile companion.
use serde::Deserialize;

pub(crate) const MAX_ATTACHMENTS: usize = 8;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttachmentUpload {
    pub name: String,
    pub data_base64: String,
}
