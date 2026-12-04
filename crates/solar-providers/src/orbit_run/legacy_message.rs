//! Frozen Solar 0.41 transcript decoding for journals written before v2.
//! Do not route new provider traffic through this module.
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use rig_core_041::OneOrMany;
use rig_core_041::message::{
    AssistantContent, DocumentSourceKind, Image, ImageMediaType, Message, MimeType,
    ReasoningContent, ToolCall as RigToolCall, ToolResult as RigToolResult, ToolResultContent,
    UserContent,
};
use solar_agent_core::{
    AgentError, AgentErrorKind, ContentPart, ConversationMessage, MessageContent, MessageRole,
    ToolCall, ToolResult, ToolResultStatus,
};

pub(super) fn rig_messages_to_solar(
    messages: &[Message],
) -> Result<Vec<ConversationMessage>, AgentError> {
    messages
        .iter()
        .map(|message| match message {
            Message::System { .. } => Err(unsupported("system messages in conversation history")),
            Message::User { content } => {
                let mut parts = Vec::new();
                let mut images = Vec::new();
                for item in content.iter() {
                    match item {
                        UserContent::Text(text) => parts.push(ContentPart::Text(text.text.clone())),
                        UserContent::Image(image) => parts.push(image_part(image)?),
                        UserContent::ToolResult(result) => {
                            let call_id = correlation_id(&result.id, result.call_id.as_deref());
                            let mut text = Vec::new();
                            let mut result_images = Vec::new();
                            for output in result.content.iter() {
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
                                tool_use_id: call_id.to_owned(),
                                content: text.join("\n"),
                                is_error: false,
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
                // Keep every tool result before attached user images, as required
                // by OpenAI's tool-result batch ordering.
                parts.extend(images);
                Ok(ConversationMessage {
                    role: MessageRole::User,
                    content: collapse(parts)?,
                })
            }
            Message::Assistant { content, .. } => {
                let mut parts = Vec::new();
                for item in content.iter() {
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
                            for block in &reasoning.content {
                                match block {
                                    ReasoningContent::Text { text, signature } => {
                                        parts.push(ContentPart::Reasoning {
                                            text: text.clone(),
                                            signature: signature.clone(),
                                        });
                                    }
                                    ReasoningContent::Summary(text) => {
                                        parts.push(ContentPart::Reasoning {
                                            text: text.clone(),
                                            signature: None,
                                        })
                                    }
                                    // These are opaque provider payloads. Flattening
                                    // them to visible text would corrupt replay.
                                    _ => return Err(unsupported("opaque reasoning content")),
                                }
                            }
                        }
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

pub(super) fn rig_tool_call_to_solar(call: &RigToolCall) -> ToolCall {
    ToolCall {
        id: correlation_id(&call.id, call.call_id.as_deref()).to_owned(),
        name: call.function.name.clone(),
        arguments: call.function.arguments.clone(),
    }
}

/// A tool result sent back to Rig keeps image data attached to its call.
/// Error status is carried in model-visible feedback because Rig's message
/// representation has no separate execution-status field.
pub(super) fn solar_tool_result_to_rig(result: ToolResult) -> Result<UserContent, AgentError> {
    let error = !matches!(result.status, ToolResultStatus::Success);
    let text = if error {
        format!("[ERROR] {}", result.content)
    } else {
        result.content
    };
    let mut content = vec![ToolResultContent::text(text)];
    for image in result.images {
        content.push(ToolResultContent::Image(Image {
            data: DocumentSourceKind::Raw(image.data),
            media_type: ImageMediaType::from_mime_type(&image.mime_type),
            detail: None,
            additional_params: None,
        }));
    }
    Ok(UserContent::ToolResult(RigToolResult {
        id: result.call_id.clone(),
        call_id: Some(result.call_id),
        content: OneOrMany::many(content).map_err(|_| unsupported("empty tool result"))?,
    }))
}

fn correlation_id<'a>(id: &'a str, call_id: Option<&'a str>) -> &'a str {
    call_id.filter(|value| !value.is_empty()).unwrap_or(id)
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
