//! Boundaries between Solar's UI/tool types and Rig's canonical conversation.
//! Rig retains provider-native history; the Solar projection rejects content it
//! cannot represent instead of silently discarding signed or encrypted payloads.
use std::borrow::Borrow;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use rig_core::completion::Usage as RigUsage;
use rig_core::message::{
    AssistantContent, DocumentSourceKind, Image, Message, MimeType, ToolCall as RigToolCall,
    ToolFunction, ToolResult as RigToolResult, ToolResultContent, UserContent,
};
use solar_agent_core::{
    AgentError, AgentErrorKind, ContentPart, ConversationMessage, MessageContent, MessageRole,
    ToolCall, ToolResult, ToolResultStatus, Usage,
};

pub fn solar_messages_to_rig(
    messages: Vec<ConversationMessage>,
) -> Result<Vec<Message>, AgentError> {
    crate::request::convert_messages(messages, false)
}

pub fn rig_messages_to_solar<T: Borrow<Message>>(
    messages: &[T],
) -> Result<Vec<ConversationMessage>, AgentError> {
    messages
        .iter()
        .map(|message| match message.borrow() {
            Message::System { .. } => Err(unsupported("system messages in conversation history")),
            Message::User { content } => {
                let mut parts = Vec::new();
                let mut images = Vec::new();
                for item in content {
                    match item {
                        UserContent::Text(text) => parts.push(ContentPart::Text(text.text.clone())),
                        UserContent::Image(image) => parts.push(image_part(image)?),
                        UserContent::ToolResult(result) => {
                            let call_id = result.call.to_string();
                            let mut text = Vec::new();
                            let mut result_images = Vec::new();
                            for output in &result.content {
                                match output {
                                    ToolResultContent::Text(value) => text.push(value.text.clone()),
                                    ToolResultContent::Json { value } => {
                                        text.push(value.to_string())
                                    }
                                    ToolResultContent::Image(image) => {
                                        result_images.push(image_part(image)?)
                                    }
                                }
                            }
                            parts.push(ContentPart::ToolResult {
                                tool_use_id: call_id.clone(),
                                content: text.join("\n"),
                                is_error: result.is_error,
                            });
                            if !result_images.is_empty() {
                                images.push(ContentPart::Text(format!(
                                    "Images returned by tool call {call_id}:"
                                )));
                                images.extend(result_images);
                            }
                        }
                        UserContent::Audio(_) => return Err(unsupported("audio content")),
                        UserContent::Video(_) => return Err(unsupported("video content")),
                        UserContent::Document(_) => return Err(unsupported("document content")),
                    }
                }
                parts.extend(images);
                Ok(ConversationMessage {
                    role: MessageRole::User,
                    content: collapse(parts)?,
                })
            }
            Message::Assistant(reply) => {
                let mut parts = Vec::new();
                for item in &reply.content {
                    match item {
                        AssistantContent::Text(text) => {
                            parts.push(ContentPart::Text(text.text.clone()))
                        }
                        AssistantContent::ToolCall(call) => {
                            let call = rig_tool_call_to_solar(call);
                            parts.push(ContentPart::ToolUse {
                                tool_use_id: call.id,
                                name: call.name,
                                input: call.arguments,
                            });
                        }
                        AssistantContent::Image(image) => parts.push(image_part(image)?),
                        AssistantContent::Reasoning(reasoning) => {
                            parts.push(ContentPart::Reasoning {
                                text: reasoning.text.clone(),
                                signature: reasoning_signature(item)?,
                            })
                        }
                        _ => return Err(unsupported("opaque assistant content")),
                    }
                }
                Ok(ConversationMessage {
                    role: MessageRole::Assistant,
                    content: collapse(parts)?,
                })
            }
        })
        .collect()
}

pub fn solar_tool_call_to_rig(call: &ToolCall) -> Result<RigToolCall, AgentError> {
    Ok(RigToolCall::new(
        crate::request::call_id(&call.id)?,
        ToolFunction::new(
            crate::request::tool_name(&call.name)?,
            call.arguments.clone(),
        ),
    ))
}

pub fn rig_tool_call_to_solar(call: &RigToolCall) -> ToolCall {
    ToolCall {
        id: call.id.to_string(),
        name: call.function.name.to_string(),
        arguments: call
            .function
            .invalid_arguments
            .as_ref()
            .map(|raw| serde_json::Value::String(raw.clone()))
            .unwrap_or_else(|| serde_json::Value::Object(call.function.arguments.clone())),
    }
}

/// Return canonical tool output for a Rig host effect. The call that answers it
/// supplies identity/name; typed disposition preserves denial and cancellation.
pub fn solar_tool_result_output(result: ToolResult) -> rig_core::tool::ToolResult {
    use rig_core::tool::{ToolExecutionError, ToolOutput, ToolResult as Result};
    let mut content = vec![ToolResultContent::text(result.content)];
    for image in result.images {
        content.push(ToolResultContent::Image(crate::request::image(
            image.data,
            &image.mime_type,
            false,
        )));
    }
    let output = ToolOutput::content(content).expect("tool output always has one text block");
    match result.status {
        ToolResultStatus::Success => Result::success(output),
        ToolResultStatus::Error => Result::failed(
            ToolExecutionError::other("Solar tool execution failed").with_model_output(output),
        ),
        ToolResultStatus::Denied => Result::failed(
            ToolExecutionError::refused("Solar denied this tool call").with_model_output(output),
        ),
        ToolResultStatus::Cancelled => Result::failed(
            ToolExecutionError::cancelled("Solar cancelled this tool call")
                .with_model_output(output),
        ),
    }
}

pub fn solar_tool_result_to_rig(result: ToolResult, name: &str) -> Result<UserContent, AgentError> {
    let call = crate::request::call_id(&result.call_id)?;
    let name = crate::request::tool_name(name)?;
    let output = solar_tool_result_output(result);
    Ok(UserContent::ToolResult(RigToolResult {
        call,
        name,
        content: output.output().clone().into_content(),
        is_error: !output.is_success(),
    }))
}

pub fn rig_usage_to_solar(usage: RigUsage) -> Usage {
    crate::stream::map_usage(usage)
}

pub fn solar_usage_to_rig(usage: &Usage) -> RigUsage {
    RigUsage::new()
        .input_tokens(
            usage
                .input_tokens
                .saturating_add(usage.cached_input_tokens)
                .saturating_add(usage.cache_creation_input_tokens),
        )
        .output_tokens(usage.output_tokens)
        .total_tokens(usage.total_tokens())
        .cached_input_tokens(usage.cached_input_tokens)
        .cache_creation_input_tokens(usage.cache_creation_input_tokens)
}

pub(crate) fn reasoning_signature(
    content: &AssistantContent,
) -> Result<Option<String>, AgentError> {
    let AssistantContent::Reasoning(reasoning) = content else {
        return Ok(None);
    };
    if reasoning.redacted {
        return Err(unsupported("opaque reasoning content"));
    }
    if let Some(native) = content.native_item() {
        if reasoning
            .native
            .as_ref()
            .and_then(|native| native.reasoning_blob())
            .is_some_and(|blob| blob.key != "/signature")
        {
            return Err(unsupported("opaque reasoning content"));
        }
        if native.get("encrypted_content").is_some()
            || native.get("type").and_then(serde_json::Value::as_str) == Some("redacted_thinking")
        {
            return Err(unsupported("opaque reasoning content"));
        }
        return Ok(native
            .get("signature")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned));
    }
    Ok(None)
}

fn image_part(image: &Image) -> Result<ContentPart, AgentError> {
    let data = match &image.data {
        DocumentSourceKind::Raw(bytes) => bytes.clone(),
        DocumentSourceKind::Base64(encoded) => BASE64_STANDARD
            .decode(encoded)
            .map_err(|_| unsupported("invalid base64 image data"))?,
        _ => return Err(unsupported("non-inline image source")),
    };
    let mime_type = image
        .media_type
        .as_ref()
        .map(MimeType::to_mime_type)
        .ok_or_else(|| unsupported("image without a media type"))?
        .to_owned();
    Ok(ContentPart::Image { data, mime_type })
}

fn collapse(mut parts: Vec<ContentPart>) -> Result<MessageContent, AgentError> {
    if parts.is_empty() {
        return Err(unsupported("empty message"));
    }
    if parts.len() != 1 {
        return Ok(MessageContent::MultiPart(parts));
    }
    Ok(match parts.pop().expect("one content part") {
        ContentPart::Text(text) => MessageContent::Text(text),
        ContentPart::ToolUse {
            tool_use_id,
            name,
            input,
        } => MessageContent::ToolUse {
            tool_use_id,
            name,
            input,
        },
        ContentPart::ToolResult {
            tool_use_id,
            content,
            is_error,
        } => MessageContent::ToolResult {
            tool_use_id,
            content,
            is_error,
        },
        part => MessageContent::MultiPart(vec![part]),
    })
}
fn unsupported(content: &str) -> AgentError {
    AgentError::new(
        AgentErrorKind::InvalidRequest,
        format!("Solar cannot represent Rig {content}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rig_core::message::{AssistantMessage, ImageMediaType, Reasoning};
    use solar_agent_core::ToolResultImage;

    #[test]
    fn conversation_roundtrip_preserves_tool_correlation_reasoning_and_images() {
        let original = vec![
            ConversationMessage {
                role: MessageRole::User,
                content: MessageContent::Text("Inspect this".into()),
            },
            ConversationMessage {
                role: MessageRole::Assistant,
                content: MessageContent::MultiPart(vec![
                    ContentPart::Reasoning {
                        text: "Inspect the file".into(),
                        signature: Some("signature".into()),
                    },
                    ContentPart::Text("Checking".into()),
                    ContentPart::ToolUse {
                        tool_use_id: "call-123".into(),
                        name: "files_read".into(),
                        input: serde_json::json!({"path":"note.txt"}),
                    },
                ]),
            },
            ConversationMessage {
                role: MessageRole::User,
                content: MessageContent::MultiPart(vec![
                    ContentPart::ToolResult {
                        tool_use_id: "call-123".into(),
                        content: "File read".into(),
                        is_error: false,
                    },
                    ContentPart::Image {
                        data: vec![1, 2, 3],
                        mime_type: "image/png".into(),
                    },
                ]),
            },
        ];
        let rig = solar_messages_to_rig(original.clone()).unwrap();
        assert_eq!(rig_messages_to_solar(&rig).unwrap(), original);
    }

    #[test]
    fn responses_item_id_does_not_replace_the_tool_correlation_id() {
        let call = solar_tool_call_to_rig(&ToolCall {
            id: "call-correlation".into(),
            name: "web_fetch".into(),
            arguments: serde_json::json!({}),
        })
        .unwrap();
        let content = AssistantContent::ToolCall(call).with_native(serde_json::json!({"id":"fc-provider-item", "call_id":"call-correlation", "type":"function_call"}));
        let AssistantContent::ToolCall(call) = content else {
            unreachable!()
        };
        let converted = rig_tool_call_to_solar(&call);
        assert_eq!(converted.id, "call-correlation");
        assert_eq!(
            solar_tool_call_to_rig(&converted).unwrap().id.to_string(),
            "call-correlation"
        );
    }

    #[test]
    fn tool_images_and_typed_error_feedback_survive_conversion() {
        let result = solar_tool_result_to_rig(
            ToolResult {
                call_id: "call-screen".into(),
                content: "Partial capture".into(),
                status: ToolResultStatus::Error,
                images: vec![ToolResultImage {
                    data: vec![0, 1, 2],
                    mime_type: "image/png".into(),
                }],
            },
            "screen_capture",
        )
        .unwrap();
        let messages = rig_messages_to_solar(&[Message::User {
            content: vec![result],
        }])
        .unwrap();
        assert_eq!(
            messages[0].content,
            MessageContent::MultiPart(vec![
                ContentPart::ToolResult {
                    tool_use_id: "call-screen".into(),
                    content: "Partial capture".into(),
                    is_error: true
                },
                ContentPart::Text("Images returned by tool call call-screen:".into()),
                ContentPart::Image {
                    data: vec![0, 1, 2],
                    mime_type: "image/png".into()
                },
            ])
        );
    }

    #[test]
    fn effect_results_preserve_failure_kinds_and_literal_content() {
        for status in [
            ToolResultStatus::Success,
            ToolResultStatus::Error,
            ToolResultStatus::Denied,
            ToolResultStatus::Cancelled,
        ] {
            let result = solar_tool_result_output(ToolResult {
                call_id: "id".into(),
                content: "[ERROR] literal source".into(),
                status,
                images: vec![],
            });
            assert_eq!(result.is_success(), status == ToolResultStatus::Success);
            assert_eq!(result.output().as_text(), Some("[ERROR] literal source"));
            assert_eq!(result.is_refused(), status == ToolResultStatus::Denied);
        }
    }

    #[test]
    fn a_literal_error_prefix_is_never_interpreted_as_execution_status() {
        let message = Message::User {
            content: vec![UserContent::tool_result(
                crate::request::call_id("call").unwrap(),
                crate::request::tool_name("read").unwrap(),
                vec![ToolResultContent::text("[ERROR] quoted file contents")],
            )],
        };
        let converted = rig_messages_to_solar(&[message]).unwrap();
        assert_eq!(
            converted[0].content,
            MessageContent::ToolResult {
                tool_use_id: "call".into(),
                content: "[ERROR] quoted file contents".into(),
                is_error: false
            }
        );
    }

    #[test]
    fn tool_result_batches_keep_images_after_all_correlated_results() {
        let results = ["call-a", "call-b"]
            .into_iter()
            .map(|id| {
                solar_tool_result_to_rig(
                    ToolResult {
                        call_id: id.into(),
                        content: id.into(),
                        status: ToolResultStatus::Success,
                        images: vec![ToolResultImage {
                            data: vec![42],
                            mime_type: "image/png".into(),
                        }],
                    },
                    "read",
                )
                .unwrap()
            })
            .collect();
        let converted = rig_messages_to_solar(&[Message::User { content: results }]).unwrap();
        let MessageContent::MultiPart(parts) = &converted[0].content else {
            panic!("expected result batch")
        };
        assert!(
            matches!(&parts[0], ContentPart::ToolResult {tool_use_id,..} if tool_use_id == "call-a")
        );
        assert!(
            matches!(&parts[1], ContentPart::ToolResult {tool_use_id,..} if tool_use_id == "call-b")
        );
        assert_eq!(parts.len(), 6);
        assert!(matches!(&parts[2], ContentPart::Text(text) if text.ends_with("call-a:")));
        assert!(matches!(&parts[4], ContentPart::Text(text) if text.ends_with("call-b:")));
    }

    #[test]
    fn base64_images_decode_without_changing_bytes_or_media_type() {
        let converted = rig_messages_to_solar(&[Message::User {
            content: vec![UserContent::image_base64(
                "AAECAw==",
                Some(ImageMediaType::PNG),
                None,
            )],
        }])
        .unwrap();
        assert_eq!(
            converted[0].content,
            MessageContent::MultiPart(vec![ContentPart::Image {
                data: vec![0, 1, 2, 3],
                mime_type: "image/png".into()
            }])
        );
    }

    #[test]
    fn unsupported_roles_and_opaque_reasoning_fail_without_silent_data_loss() {
        assert!(rig_messages_to_solar(&[Message::system("instructions")]).is_err());
        let reasoning =
            Message::Assistant(AssistantMessage::new(vec![AssistantContent::Reasoning(
                Reasoning {
                    redacted: true,
                    ..Reasoning::new("")
                },
            )]));
        assert!(rig_messages_to_solar(&[reasoning]).is_err());
        let invalid = ConversationMessage {
            role: MessageRole::User,
            content: MessageContent::ToolUse {
                tool_use_id: "call".into(),
                name: "read".into(),
                input: serde_json::json!({}),
            },
        };
        assert!(solar_messages_to_rig(vec![invalid]).is_err());
    }

    #[test]
    fn cached_and_uncached_usage_roundtrip_without_double_counting() {
        let usage = Usage {
            input_tokens: 11,
            output_tokens: 7,
            cached_input_tokens: 13,
            cache_creation_input_tokens: 17,
        };
        assert_eq!(rig_usage_to_solar(solar_usage_to_rig(&usage)), usage);
    }
}
