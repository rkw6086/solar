//! Explicit Claude subscription tokens for the direct, Solar-owned runtime.
//! This is an unsupported authentication path; it never reads Claude Code's credentials.
use std::{collections::HashMap, sync::Arc};

use http::{HeaderMap, HeaderValue};
use rig_core::completion::{AssistantContent, CompletionRequest, Message};
use rig_core::http_client::{self, DynHttpClient, Exchange, HttpClientExt, HttpMiddleware};
use rig_core::message::{CallId, Origin, ToolName, UserContent};
use rig_core::providers::anthropic;
use rig_core::wasm_compat::WasmBoxedFuture;
use serde_json::json;
use solar_agent_core::{AgentError, AgentErrorKind, AgentEvent, ToolEvent};

use crate::http_client::DiagnosticHttpClient;

pub fn is_claude_subscription_token(credential: &str) -> bool {
    credential.trim().contains("sk-ant-oat")
}

// Pi OAuth compatibility profile, reviewed 2026-10-03:
// https://github.com/badlogic/pi-mono/blob/main/packages/ai/src/api/anthropic-messages.ts
// Keep this independent of the version of the separately installed ACP CLI.
const PI_CLAUDE_CODE_USER_AGENT: &str = "claude-cli/2.1.280";

pub(crate) const CLAUDE_CODE_IDENTITY: &str =
    "You are Claude Code, Anthropic's official CLI for Claude.";

/// Validate credentials before constructing a request. Header errors must never
/// echo a token into a user-visible provider error or remote diagnostics.
pub(crate) fn anthropic_headers(credential: &str) -> Result<HeaderMap, String> {
    let credential = credential.trim();
    let subscription = is_claude_subscription_token(credential);
    let value = if subscription {
        format!("Bearer {credential}")
    } else {
        credential.to_owned()
    };
    let mut value = HeaderValue::from_str(&value)
        .map_err(|_| "Could not configure Anthropic authentication.".to_string())?;
    value.set_sensitive(true);
    let mut headers = if subscription {
        subscription_headers()
    } else {
        HeaderMap::new()
    };
    headers.insert(
        if subscription {
            "authorization"
        } else {
            "x-api-key"
        },
        value,
    );
    headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
    Ok(headers)
}

fn anthropic_config(credential: &str) -> Result<anthropic::AnthropicConfig, String> {
    anthropic_headers(credential)?;
    let mut config = anthropic::AnthropicConfig::new(credential.trim());
    if is_claude_subscription_token(credential) {
        // The native Messages wire owns translation and streaming. OAuth sends
        // one bearer credential, never the API-key header as well.
        config.dialect.quirks.auth = anthropic::wire::Auth::OptionalBearer;
        config.betas = vec!["claude-code-20250219".into(), "oauth-2025-04-20".into()];
    }
    Ok(config)
}

struct SubscriptionHeaders;

impl HttpMiddleware for SubscriptionHeaders {
    fn before_request_headers<'a>(
        &'a self,
        _exchange: Exchange<'a>,
        headers: &'a mut HeaderMap,
    ) -> WasmBoxedFuture<'a, http_client::Result<()>> {
        Box::pin(async move {
            // Keep any beta flags the native wire adds for the selected model.
            for (name, value) in &subscription_headers() {
                if name != "anthropic-beta" || !headers.contains_key(name) {
                    headers.insert(name.clone(), value.clone());
                }
            }
            Ok(())
        })
    }
}

pub(crate) fn anthropic_client_with_http(
    credential: &str,
    http: impl HttpClientExt + 'static,
) -> Result<anthropic::Anthropic, String> {
    let config = anthropic_config(credential)?;
    let mut http = DynHttpClient::new(http);
    if is_claude_subscription_token(credential) {
        http = http.with_middleware(SubscriptionHeaders);
    }
    Ok(config.connect(http))
}

pub(crate) fn anthropic_client(credential: &str) -> Result<anthropic::Anthropic, String> {
    anthropic_client_with_http(credential, DiagnosticHttpClient::new())
}

const CLAUDE_CODE_TOOLS: &[&str] = &[
    "Read",
    "Write",
    "Edit",
    "Bash",
    "Grep",
    "Glob",
    "AskUserQuestion",
    "EnterPlanMode",
    "ExitPlanMode",
    "KillShell",
    "NotebookEdit",
    "Skill",
    "Task",
    "TaskOutput",
    "TodoWrite",
    "WebFetch",
    "WebSearch",
];

fn wire_tool_name(name: &str) -> String {
    CLAUDE_CODE_TOOLS
        .iter()
        .find(|candidate| candidate.eq_ignore_ascii_case(name))
        .copied()
        .unwrap_or(name)
        .to_string()
}

fn normalize_call_id(id: &mut CallId) {
    // Locally issued identities already have a safe spelling; keep their kind.
    let Some(provider) = id.provider() else {
        return;
    };
    let normalized: String = provider
        .as_str()
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
                character
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    *id = CallId::from_wire(normalized);
}

/// Solar only passes signed reasoning while the history's saved provider and
/// model still match this run. Restore that provenance for Rig's native replay
/// check; unsigned or already attributed turns keep their original treatment.
pub(crate) fn restore_signed_reasoning_origin(
    request: &mut CompletionRequest,
    connected_model: &str,
) {
    let model = request
        .model
        .as_deref()
        .filter(|model| !model.is_empty())
        .unwrap_or(connected_model)
        .to_owned();
    for message in &mut request.chat_history {
        let Message::Assistant(turn) = message.as_ref() else {
            continue;
        };
        if turn.origin.is_some() {
            continue;
        }
        let signed = turn.content.iter().any(|part| match part {
            AssistantContent::Reasoning(reasoning) => reasoning
                .native
                .as_ref()
                .and_then(|native| native.item.get("signature"))
                .and_then(serde_json::Value::as_str)
                .is_some_and(|signature| !signature.is_empty()),
            _ => false,
        });
        if signed {
            let Message::Assistant(turn) = Arc::make_mut(message) else {
                unreachable!("only assistant turns reach provenance restoration")
            };
            turn.origin = Some(Origin::new("anthropic.messages", "anthropic", &model));
        }
    }
}

pub(crate) fn prepare_subscription_request(
    request: &mut CompletionRequest,
) -> Result<HashMap<String, String>, AgentError> {
    let mut aliases = HashMap::new();
    let mut tools = Vec::new();
    let tool_count = request.tools.len();
    for (index, tool) in request.tools.drain(..).enumerate() {
        let name = wire_tool_name(tool.name.as_str());
        if aliases
            .insert(name.clone(), tool.name.to_string())
            .is_some()
        {
            return Err(AgentError::new(
                AgentErrorKind::InvalidRequest,
                "Claude subscription tool names collide after canonical casing.",
            ));
        }
        // Pi's default non-strict schema preserves properties and required.
        let mut definition = json!({
            "name": name,
            "description": tool.description,
            "input_schema": {
                "type": "object",
                "properties": tool.parameters.get("properties").cloned().unwrap_or(json!({})),
                "required": tool.parameters.get("required").cloned().unwrap_or(json!([])),
            },
            "eager_input_streaming": true,
        });
        if index + 1 == tool_count {
            definition["cache_control"] = json!({"type": "ephemeral"});
        }
        tools.push(definition);
    }
    let mut history = Vec::new();
    let mut solar_system = Vec::new();
    for shared in request.chat_history.drain(..) {
        let mut message = Arc::unwrap_or_clone(shared);
        match &mut message {
            Message::System { content } => {
                solar_system.push(content.clone());
                continue;
            }
            Message::Assistant(assistant) => {
                for part in &mut assistant.content {
                    if let AssistantContent::ToolCall(call) = part {
                        call.function.name =
                            ToolName::new(wire_tool_name(call.function.name.as_str()))
                                .expect("a canonical tool name remains nonempty");
                        normalize_call_id(&mut call.id);
                    }
                }
            }
            Message::User { content } => {
                for part in content.iter_mut() {
                    if let UserContent::ToolResult(result) = part {
                        normalize_call_id(&mut result.call);
                        result.name = ToolName::new(wire_tool_name(result.name.as_str()))
                            .expect("a canonical tool name remains nonempty");
                    }
                }
            }
        }
        history.push(Arc::new(message));
    }
    if history.is_empty() {
        return Err(AgentError::new(
            AgentErrorKind::InvalidRequest,
            "Claude subscription requests require conversation content.",
        ));
    }
    request.chat_history = history;
    let mut system = vec![json!({
        "type": "text", "text": CLAUDE_CODE_IDENTITY,
        "cache_control": {"type": "ephemeral"},
    })];
    if !solar_system.is_empty() {
        system.push(json!({
            "type": "text", "text": solar_system.join("\n\n"),
            "cache_control": {"type": "ephemeral"},
        }));
    }
    let mut parameters = request.additional_params.take().unwrap_or(json!({}));
    let Some(parameters_map) = parameters.as_object_mut() else {
        return Err(AgentError::new(
            AgentErrorKind::InvalidRequest,
            "Claude subscription request parameters must be an object.",
        ));
    };
    parameters_map.insert("system".to_string(), system.into());
    if !tools.is_empty() {
        parameters_map.insert("tools".to_string(), tools.into());
    }
    request.additional_params = Some(parameters);
    Ok(aliases)
}

pub(crate) fn restore_tool_names(event: &mut AgentEvent, aliases: &HashMap<String, String>) {
    let name = match event {
        AgentEvent::Tool {
            event: ToolEvent::Proposed { call },
        } => Some(&mut call.name),
        AgentEvent::ToolCallProgress { name, .. } => name.as_mut(),
        _ => None,
    };
    if let Some(name) = name {
        // Pi matches against the advertised tools case-insensitively on return.
        if let Some(original) = aliases
            .iter()
            .find_map(|(wire, original)| wire.eq_ignore_ascii_case(name).then_some(original))
        {
            name.clone_from(original);
        }
    }
}

fn subscription_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
    headers.insert(
        "anthropic-beta",
        HeaderValue::from_static("claude-code-20250219,oauth-2025-04-20"),
    );
    headers.insert(
        "user-agent",
        HeaderValue::from_static(PI_CLAUDE_CODE_USER_AGENT),
    );
    headers.insert(
        "anthropic-dangerous-direct-browser-access",
        HeaderValue::from_static("true"),
    );
    headers.insert("x-app", HeaderValue::from_static("cli"));
    headers.insert("accept", HeaderValue::from_static("application/json"));
    headers
}

#[cfg(test)]
#[path = "anthropic_auth_tests.rs"]
mod tests;
