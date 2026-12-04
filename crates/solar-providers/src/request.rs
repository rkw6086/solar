use std::collections::HashMap;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use rig_core::completion::{CompletionRequest, ToolDefinition};
use rig_core::message::{
    AssistantContent, AssistantMessage, CallId, DocumentSourceKind, Image, ImageMediaType, Message,
    MimeType, ProviderCallId, ToolName, ToolResult, ToolResultContent, UserContent,
};
use solar_agent_core::{
    AgentError, AgentErrorKind, ContentPart, ConversationMessage, MessageContent, MessageRole,
    TurnRequest,
};

pub(crate) fn build_completion_request(
    request: TurnRequest,
    configured_max_output_tokens: Option<u64>,
    supports_system_messages: bool,
    encode_images_as_base64: bool,
    additional_params: Option<serde_json::Value>,
) -> Result<CompletionRequest, AgentError> {
    let mut messages = Vec::new();
    if let Some(system_prompt) = request.system_prompt {
        messages.push(if supports_system_messages {
            Message::system(system_prompt)
        } else {
            Message::user(system_prompt)
        });
    }
    messages.extend(convert_messages(request.messages, encode_images_as_base64)?);
    if messages.is_empty() {
        return Err(invalid(
            "a Rig turn requires at least one conversation message",
        ));
    }
    let tools = request
        .tools
        .into_iter()
        .map(|tool| {
            Ok(ToolDefinition::new(
                tool_name(&tool.name)?,
                tool.description,
                tool.input_schema,
            ))
        })
        .collect::<Result<Vec<_>, AgentError>>()?;
    Ok(CompletionRequest::from(messages)
        .model::<String>(Some(request.model.as_str().to_owned()))
        .additional_params(additional_params)
        .tools(tools)
        .max_tokens(request.max_output_tokens.or(configured_max_output_tokens))
        .record_content_telemetry(false))
}

pub(crate) fn convert_messages(
    messages: Vec<ConversationMessage>,
    encode_images_as_base64: bool,
) -> Result<Vec<Message>, AgentError> {
    let mut calls = HashMap::new();
    messages
        .into_iter()
        .map(|message| match message.role {
            MessageRole::User => Ok(Message::User {
                content: user_content(message.content, encode_images_as_base64, &calls)?,
            }),
            MessageRole::Assistant => Ok(Message::Assistant(AssistantMessage::new(
                assistant_content(message.content, encode_images_as_base64, &mut calls)?,
            ))),
        })
        .collect()
}

fn user_content(
    content: MessageContent,
    base64: bool,
    calls: &HashMap<String, ToolName>,
) -> Result<Vec<UserContent>, AgentError> {
    let parts = match content {
        MessageContent::Text(text) => vec![UserContent::text(text)],
        MessageContent::ToolResult {
            tool_use_id,
            content,
            is_error,
        } => vec![user_tool_result(tool_use_id, content, is_error, calls)?],
        MessageContent::MultiPart(parts) => parts
            .into_iter()
            .map(|part| match part {
                ContentPart::Text(text) => Ok(UserContent::text(text)),
                ContentPart::Image { data, mime_type } => {
                    Ok(UserContent::Image(image(data, &mime_type, base64)))
                }
                ContentPart::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => user_tool_result(tool_use_id, content, is_error, calls),
                ContentPart::ToolUse { .. } => Err(invalid_role("tool use", "user")),
                ContentPart::Reasoning { .. } => Err(invalid_role("reasoning", "user")),
            })
            .collect::<Result<_, _>>()?,
        MessageContent::ToolUse { .. } => return Err(invalid_role("tool use", "user")),
    };
    nonempty(parts, "user")
}

fn user_tool_result(
    id: String,
    content: String,
    is_error: bool,
    calls: &HashMap<String, ToolName>,
) -> Result<UserContent, AgentError> {
    let name = calls
        .get(&id)
        .cloned()
        .ok_or_else(|| invalid("tool result has no preceding matching tool call"))?;
    Ok(UserContent::ToolResult(ToolResult {
        call: call_id(&id)?,
        name,
        content: vec![ToolResultContent::text(if is_error {
            format!("[ERROR] {content}")
        } else {
            content
        })],
        is_error,
    }))
}

fn assistant_content(
    content: MessageContent,
    base64: bool,
    calls: &mut HashMap<String, ToolName>,
) -> Result<Vec<AssistantContent>, AgentError> {
    let parts = match content {
        MessageContent::Text(text) => vec![AssistantContent::text(text)],
        MessageContent::ToolUse {
            tool_use_id,
            name,
            input,
        } => vec![assistant_call(tool_use_id, name, input, calls)?],
        MessageContent::MultiPart(parts) => parts
            .into_iter()
            .map(|part| match part {
                ContentPart::Text(text) => Ok(AssistantContent::text(text)),
                ContentPart::Reasoning { text, signature } => Ok(reasoning(text, signature)),
                ContentPart::Image { data, mime_type } => {
                    Ok(AssistantContent::Image(image(data, &mime_type, base64)))
                }
                ContentPart::ToolUse {
                    tool_use_id,
                    name,
                    input,
                } => assistant_call(tool_use_id, name, input, calls),
                ContentPart::ToolResult { .. } => Err(invalid_role("tool result", "assistant")),
            })
            .collect::<Result<_, _>>()?,
        MessageContent::ToolResult { .. } => return Err(invalid_role("tool result", "assistant")),
    };
    nonempty(parts, "assistant")
}

fn assistant_call(
    id: String,
    name: String,
    input: serde_json::Value,
    calls: &mut HashMap<String, ToolName>,
) -> Result<AssistantContent, AgentError> {
    let name = tool_name(&name)?;
    let call = rig_core::message::ToolCall::new(
        call_id(&id)?,
        rig_core::message::ToolFunction::new(name.clone(), input),
    );
    calls.insert(id, name);
    Ok(AssistantContent::ToolCall(call))
}

pub(crate) fn image(data: Vec<u8>, mime_type: &str, base64: bool) -> Image {
    Image {
        data: if base64 {
            DocumentSourceKind::Base64(BASE64_STANDARD.encode(data))
        } else {
            DocumentSourceKind::Raw(data)
        },
        media_type: ImageMediaType::from_mime_type(mime_type),
        ..Image::default()
    }
}

pub(crate) fn reasoning(text: String, signature: Option<String>) -> AssistantContent {
    let mut content = AssistantContent::reasoning(text.clone());
    if let Some(signature) = signature {
        content = content.with_native(
            serde_json::json!({"type":"thinking", "thinking":text, "signature":signature}),
        );
        if let AssistantContent::Reasoning(reasoning) = &mut content {
            reasoning
                .native
                .as_mut()
                .expect("native item was just set")
                .blob_slot = Some("/signature".into());
        }
    }
    content
}

pub(crate) fn tool_name(name: &str) -> Result<ToolName, AgentError> {
    ToolName::new(name).map_err(|_| invalid("tool name cannot be empty"))
}

pub(crate) fn call_id(id: &str) -> Result<CallId, AgentError> {
    ProviderCallId::new(id)
        .map(CallId::from)
        .ok_or_else(|| invalid("tool call id cannot be empty"))
}

fn nonempty<T>(parts: Vec<T>, role: &str) -> Result<Vec<T>, AgentError> {
    if parts.is_empty() {
        Err(invalid(format!("{role} message has no content")))
    } else {
        Ok(parts)
    }
}

fn invalid(message: impl Into<String>) -> AgentError {
    AgentError::new(AgentErrorKind::InvalidRequest, message)
}
fn invalid_role(content: &str, role: &str) -> AgentError {
    invalid(format!(
        "{content} content cannot appear in a {role} message"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_builder_preserves_roles_limits_parameters_and_named_error_results() {
        let mut request = TurnRequest::new(
            "model",
            vec![
                ConversationMessage {
                    role: MessageRole::Assistant,
                    content: MessageContent::ToolUse {
                        tool_use_id: "call".into(),
                        name: "read".into(),
                        input: serde_json::json!({"path":"a"}),
                    },
                },
                ConversationMessage {
                    role: MessageRole::User,
                    content: MessageContent::ToolResult {
                        tool_use_id: "call".into(),
                        content: "failed".into(),
                        is_error: true,
                    },
                },
            ],
        );
        request.system_prompt = Some("system instructions".into());
        request.max_output_tokens = Some(25);
        request.tools.push(solar_agent_core::ToolDefinition {
            name: "read".into(),
            description: "Read a file".into(),
            input_schema: serde_json::json!({"type":"object"}),
        });
        let built = build_completion_request(
            request,
            Some(50),
            false,
            false,
            Some(serde_json::json!({"custom":"value"})),
        )
        .unwrap();
        assert_eq!(built.model.as_deref(), Some("model"));
        assert_eq!(built.max_tokens, Some(25));
        assert_eq!(built.additional_params.unwrap()["custom"], "value");
        assert!(!built.record_telemetry_content);
        assert_eq!(built.tools[0].name.as_str(), "read");
        assert!(matches!(
            built.chat_history[0].as_ref(),
            Message::User { .. }
        ));
        let Message::User { content } = built.chat_history[2].as_ref() else {
            panic!("expected result")
        };
        let UserContent::ToolResult(result) = &content[0] else {
            panic!("expected result")
        };
        assert_eq!(result.name.as_str(), "read");
        assert_eq!(result.call.to_string(), "call");
        assert!(result.is_error);
        assert_eq!(result.content[0].as_text(), Some("[ERROR] failed"));
    }

    #[test]
    fn missing_tool_identity_and_empty_messages_fail_before_the_provider_request() {
        let orphan = ConversationMessage {
            role: MessageRole::User,
            content: MessageContent::ToolResult {
                tool_use_id: "unknown".into(),
                content: "result".into(),
                is_error: false,
            },
        };
        assert!(convert_messages(vec![orphan], false).is_err());
        assert!(
            build_completion_request(TurnRequest::new("model", vec![]), None, true, false, None)
                .is_err()
        );
        assert!(tool_name("").is_err());
        assert!(call_id("").is_err());
    }
}
