use std::collections::HashMap;

use futures::{FutureExt, StreamExt};
use rig_core::completion::CompletionRequest;
use rig_core::error::ProviderError as CompletionError;
use rig_core::streaming::{Item, Part, PartKind, Relayed, StreamEvent};
use solar_agent_core::{
    AgentError, AgentErrorKind, AgentEvent, AgentEventStream, StopReason, ToolCall, TurnCommand,
    TurnControl, Usage,
};
use uuid::Uuid;

pub(crate) async fn start_model_turn<M>(
    model: M,
    completion_request: CompletionRequest,
    control: TurnControl,
    max_output_tokens: Option<u64>,
) -> Result<AgentEventStream, AgentError>
where
    M: Into<rig_core::DynModel<rig_core::operation::Completion>> + Send + 'static,
{
    let runtime_request_id = Uuid::new_v4().to_string();
    while let Ok(command) = control.try_receive() {
        if matches!(command, TurnCommand::Cancel) {
            return Ok(stopped_before_stream(runtime_request_id));
        }
    }
    let stream = match model.into().stream(completion_request) {
        Ok(stream) => stream,
        Err(error) => {
            if let Some(reason) = completion_error_stop_reason(&error) {
                return Ok(stopped_with_reason(runtime_request_id, reason));
            }
            return Err(map_completion_error(error));
        }
    };
    let mut rig_stream = stream.into_relay();
    let events = async_stream::stream! {
        yield Ok(AgentEvent::TurnStarted { runtime_request_id });
        let mut control_open = true;
        let mut last_usage = None;
        let mut progress = HashMap::<Part, ToolCallProgressState>::new();
        loop {
            let item = rig_stream.next().fuse();
            let command = if control_open {
                futures::future::Either::Left(control.receive())
            } else {
                futures::future::Either::Right(futures::future::pending())
            }.fuse();
            futures::pin_mut!(item, command);
            futures::select_biased! {
                command = command => match command {
                    Ok(TurnCommand::Cancel) => {
                        yield Ok(AgentEvent::TurnStopped { reason: StopReason::Cancelled });
                        return;
                    }
                    Ok(TurnCommand::Steer { .. }) => {},
                    Err(_) => control_open = false,
                },
                item = item => {
                    let Some(item) = item else {
                        let mut error = AgentError::new(AgentErrorKind::Transport,
                            "Provider stream ended before a final response. The turn is incomplete.");
                        error.recoverable = true;
                        yield Err(error);
                        return;
                    };
                    match item {
                        Ok(Relayed::Origin(_)) => {},
                        Ok(Relayed::Usage(usage)) => {
                            let usage = map_usage(usage);
                            if last_usage.as_ref() != Some(&usage) {
                                last_usage = Some(usage.clone());
                                yield Ok(AgentEvent::UsageUpdated { usage });
                            }
                        }
                        Ok(Relayed::Done(response)) => {
                            let usage = map_usage(response.usage);
                            if last_usage.as_ref() != Some(&usage) {
                                yield Ok(AgentEvent::UsageUpdated { usage: usage.clone() });
                            }
                            if let Some(error) = &response.error {
                                yield Err(map_completion_error(CompletionError::provider(
                                    std::io::Error::other(error.clone()),
                                )));
                                return;
                            }
                            let reason = match response.finish_reason() {
                                Some(rig_core::completion::FinishReason::Length) => StopReason::MaxTokens,
                                Some(rig_core::completion::FinishReason::ContentFilter) => StopReason::Refusal,
                                Some(rig_core::completion::FinishReason::Other(reason)) if text_indicates_context_window_exceeded(&reason) => StopReason::ContextWindowExceeded,
                                Some(rig_core::completion::FinishReason::Other(reason)) if !response.accepts_unknown_finish_reasons() => {
                                    yield Err(map_completion_error(CompletionError::provider(
                                        std::io::Error::other(format!("Provider finish_reason: {reason}")),
                                    )));
                                    return;
                                }
                                Some(rig_core::completion::FinishReason::Other(reason)) => StopReason::Other(reason),
                                _ if max_output_tokens.is_some_and(|max| usage.output_tokens >= max) => StopReason::MaxTokens,
                                _ => StopReason::Completed,
                            };
                            yield Ok(AgentEvent::TurnStopped { reason });
                            return;
                        }
                        Ok(Relayed::Item(Item::Event(event))) => match event {
                            StreamEvent::Start { part, kind: PartKind::ToolCall, name } => {
                                let state = ToolCallProgressState {
                                    call_id: format!("rig-part:{}", part.index()),
                                    name: name.map(|name| name.to_string()),
                                    arguments_bytes: 0,
                                };
                                yield Ok(AgentEvent::ToolCallProgress { call_id: state.call_id.clone(), name: state.name.clone(), arguments_bytes: 0 });
                                progress.insert(part, state);
                            }
                            StreamEvent::Start { .. } => {},
                            StreamEvent::Text { text, .. } if !text.is_empty() => yield Ok(AgentEvent::TextDelta { text }),
                            StreamEvent::Reasoning { text, .. } if !text.is_empty() => yield Ok(AgentEvent::ReasoningDelta { text }),
                            StreamEvent::Arguments { part, json } => {
                                let state = progress.entry(part).or_insert_with(|| ToolCallProgressState { call_id: format!("rig-part:{}", part.index()), ..Default::default() });
                                state.arguments_bytes = state.arguments_bytes.saturating_add(json.len() as u64);
                                yield Ok(AgentEvent::ToolCallProgress { call_id: state.call_id.clone(), name: state.name.clone(), arguments_bytes: state.arguments_bytes });
                            }
                            StreamEvent::End { part, content: rig_core::message::AssistantContent::ToolCall(call) } => {
                                let call = domain_tool_call(call);
                                if let Some(state) = progress.remove(&part) {
                                    yield Ok(AgentEvent::ToolCallProgress { call_id: call.id.clone(), name: Some(call.name.clone()), arguments_bytes: state.arguments_bytes });
                                }
                                yield Ok(AgentEvent::Tool { event: solar_agent_core::ToolEvent::Proposed { call } });
                            }
                            StreamEvent::End { content: rig_core::message::AssistantContent::Reasoning(reasoning), .. } => {
                                let content = rig_core::message::AssistantContent::Reasoning(reasoning.clone());
                                let signature = crate::rig_conversion::reasoning_signature(&content).ok().flatten().filter(|signature| !signature.is_empty());
                                if !reasoning.text.is_empty() || signature.is_some() {
                                    yield Ok(AgentEvent::ReasoningCompleted { text: reasoning.text, signature });
                                }
                            }
                            StreamEvent::End { content: rig_core::message::AssistantContent::Text(_), .. } => {},
                            StreamEvent::End { .. } => {
                                yield Err(AgentError::new(AgentErrorKind::Protocol, "Rig returned unsupported assistant content"));
                                return;
                            }
                            StreamEvent::Text { .. } | StreamEvent::Reasoning { .. } => {},
                        },
                        Ok(Relayed::Item(Item::Unknown(payload))) => {
                            let value = payload.value();
                            if value.get("type").and_then(serde_json::Value::as_str) == Some("response.metadata") { continue; }
                            if is_keepalive_event(value) { yield Ok(AgentEvent::KeepAlive); }
                            else {
                                let kind = value.get("type").and_then(serde_json::Value::as_str).unwrap_or("unspecified").chars().take(100).collect::<String>();
                                yield Err(AgentError::new(AgentErrorKind::Protocol, format!("Rig returned an unsupported provider event type: {kind}")));
                                return;
                            }
                        }
                        Err(report) => {
                            let error = CompletionError::Relayed(Box::new(report));
                            if let Some(reason) = completion_error_stop_reason(&error) {
                                yield Ok(AgentEvent::TurnStopped { reason });
                            } else { yield Err(map_completion_error(error)); }
                            return;
                        }
                    }
                }
            }
        }
    };
    Ok(Box::pin(events))
}

#[derive(Default)]
struct ToolCallProgressState {
    call_id: String,
    name: Option<String>,
    arguments_bytes: u64,
}

pub(crate) fn redact_provider_error(mut error: AgentError, credential: &str) -> AgentError {
    if !credential.is_empty() {
        error.message = error.message.replace(credential, "<redacted>");
        error.user_message = error
            .user_message
            .map(|message| message.replace(credential, "<redacted>"));
    }
    error
}

pub(crate) fn protect_stream(stream: AgentEventStream, credential: String) -> AgentEventStream {
    Box::pin(
        stream.map(move |result| result.map_err(|error| redact_provider_error(error, &credential))),
    )
}

fn domain_tool_call(call: rig_core::message::ToolCall) -> ToolCall {
    crate::rig_conversion::rig_tool_call_to_solar(&call)
}

fn stopped_before_stream(runtime_request_id: String) -> AgentEventStream {
    stopped_with_reason(runtime_request_id, StopReason::Cancelled)
}

fn stopped_with_reason(runtime_request_id: String, reason: StopReason) -> AgentEventStream {
    Box::pin(futures::stream::iter([
        Ok(AgentEvent::TurnStarted { runtime_request_id }),
        Ok(AgentEvent::TurnStopped { reason }),
    ]))
}

pub(crate) fn map_usage(usage: rig_core::completion::Usage) -> Usage {
    // Rig47 normalizes all providers to inclusive input tokens. Missing totals
    // stay unknown in Rig; the smaller Solar projection uses zero for unknown.
    let cached = usage.cached_input_tokens.unwrap_or(0);
    let created = usage.cache_creation_input_tokens.unwrap_or(0);
    let output = usage.output_tokens.unwrap_or(0);
    let input = usage
        .input_tokens
        .or_else(|| usage.total_tokens.map(|total| total.saturating_sub(output)))
        .unwrap_or_else(|| cached.saturating_add(created));
    Usage {
        input_tokens: input.saturating_sub(cached).saturating_sub(created),
        output_tokens: output,
        cached_input_tokens: cached,
        cache_creation_input_tokens: created,
    }
}

pub(crate) fn completion_error_stop_reason(error: &CompletionError) -> Option<StopReason> {
    if error.kind() == rig_core::error::ErrorKind::Cancelled {
        return Some(StopReason::Cancelled);
    }
    if completion_error_indicates_context_window_exceeded(error) {
        return Some(StopReason::ContextWindowExceeded);
    }

    match error {
        // rig-bedrock 0.40 currently surfaces Bedrock's MaxTokens stop as a
        // provider error. Normalize it here so the UI sees the same semantic
        // stop reason as every other Rig-backed provider.
        CompletionError::Provider(message) if message.to_string() == "Exceeded max tokens" => {
            Some(StopReason::MaxTokens)
        }
        _ => None,
    }
}

fn completion_error_indicates_context_window_exceeded(error: &CompletionError) -> bool {
    if let Ok(Some(value)) = error.provider_response_json()
        && json_value_indicates_context_window_exceeded(&value)
    {
        return true;
    }

    error
        .provider_response_body()
        .is_some_and(text_indicates_context_window_exceeded)
        || text_indicates_context_window_exceeded(&error.to_string())
}

fn json_value_indicates_context_window_exceeded(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::String(text) => text_indicates_context_window_exceeded(text),
        serde_json::Value::Array(values) => values
            .iter()
            .any(json_value_indicates_context_window_exceeded),
        serde_json::Value::Object(map) => map
            .values()
            .any(json_value_indicates_context_window_exceeded),
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {
            false
        }
    }
}

fn is_keepalive_event(value: &serde_json::Value) -> bool {
    value.get("type").and_then(serde_json::Value::as_str) == Some("keepalive")
}

fn text_indicates_context_window_exceeded(text: &str) -> bool {
    let normalized = text.to_ascii_lowercase();
    normalized.contains("contextwindowexceeded")
        || normalized.contains("context_window_exceeded")
        || normalized.contains("context_length_exceeded")
        || normalized.contains("context window")
        || normalized.contains("context length")
        || normalized.contains("too many tokens")
        || normalized.contains("maximum context")
        || normalized.contains("max input tokens=")
        || normalized.contains("maximum prompt tokens")
        || normalized.contains("prompt is too long")
        || normalized.contains("input is too long")
        || (normalized.contains("input exceeds") && normalized.contains("context"))
        || normalized.contains("exceeds the context")
}

fn completion_error_indicates_recoverable_transport(error: &CompletionError) -> bool {
    if matches!(
        error,
        CompletionError::Truncated | CompletionError::Stalled(_)
    ) {
        return true;
    }
    if matches!(
        error.kind(),
        rig_core::error::ErrorKind::Http | rig_core::error::ErrorKind::Timeout
    ) {
        return error.is_retryable();
    }
    match error {
        // Rig flattens non-status SSE transport failures into ProviderError.
        // Preserve their transport semantics so the durable provider run can
        // retry a truncated or otherwise interrupted response stream.
        CompletionError::Provider(message) => {
            let normalized = message.to_string().to_ascii_lowercase();
            normalized.starts_with("http client error:")
                || text_indicates_interrupted_stream(&normalized)
        }
        _ => text_indicates_interrupted_stream(&error.to_string().to_ascii_lowercase()),
    }
}

fn completion_error_indicates_transient_provider_failure(error: &CompletionError) -> bool {
    error
        .provider_response_body()
        .is_some_and(text_indicates_transient_provider_failure)
        || text_indicates_transient_provider_failure(&error.to_string())
}

fn text_indicates_transient_provider_failure(text: &str) -> bool {
    let normalized = text.to_ascii_lowercase();
    normalized.contains("server_is_overloaded")
        || normalized.contains("service_unavailable_error")
        || normalized.contains("temporarily unavailable")
        || normalized.contains("service unavailable")
        || normalized.contains("server is overloaded")
        || normalized.contains("servers are currently overloaded")
        || normalized.contains("overload")
        || normalized.contains("bad gateway")
        || normalized.contains("gateway timeout")
        || normalized.contains("upstream connect error")
        || normalized.contains("upstream request timeout")
        || normalized.contains("upstream timed out")
        || normalized.contains("upstream unavailable")
}

fn text_indicates_interrupted_stream(text: &str) -> bool {
    text.contains("unexpected eof")
        || text.contains("unexpected end of file")
        || text.contains("stream terminated")
        || text.contains("stream ended")
        || text.contains("stream closed")
        || text.contains("connection reset")
        || text.contains("connection closed")
        || text.contains("incomplete message")
}

fn map_completion_error(error: CompletionError) -> AgentError {
    let is_context_window_exceeded = completion_error_indicates_context_window_exceeded(&error);
    let is_authentication_failure = completion_error_indicates_authentication_failure(&error);
    let is_recoverable_transport = completion_error_indicates_recoverable_transport(&error);
    let is_transient_provider_failure =
        completion_error_indicates_transient_provider_failure(&error);
    let status = error
        .provider_response_status()
        .map(|status| status.as_u16());
    let kind = if is_context_window_exceeded {
        AgentErrorKind::ContextWindowExceeded
    } else if is_authentication_failure {
        // Bedrock sometimes returns credential errors as a provider error with no
        // HTTP status (and Rig can flatten the response body). Classify by the
        // service error code as well as status so the host can run its existing
        // credential refresh/login flow.
        AgentErrorKind::Authentication
    } else if is_recoverable_transport || matches!(status, Some(408 | 425)) {
        AgentErrorKind::Transport
    } else {
        match status {
            Some(401 | 403) => AgentErrorKind::Authentication,
            Some(429) => AgentErrorKind::RateLimited,
            Some(400 | 404 | 413 | 422) => AgentErrorKind::InvalidRequest,
            Some(500..=599) => AgentErrorKind::Provider,
            Some(_) => AgentErrorKind::Provider,
            None => match error.kind() {
                rig_core::error::ErrorKind::Http
                | rig_core::error::ErrorKind::Url
                | rig_core::error::ErrorKind::Timeout => AgentErrorKind::Transport,
                rig_core::error::ErrorKind::Request => AgentErrorKind::InvalidRequest,
                rig_core::error::ErrorKind::Json
                | rig_core::error::ErrorKind::Response
                | rig_core::error::ErrorKind::ProviderResponse => AgentErrorKind::Protocol,
                rig_core::error::ErrorKind::Cancelled => AgentErrorKind::Cancelled,
                _ => AgentErrorKind::Provider,
            },
        }
    };
    let mut mapped = AgentError::new(kind, completion_error_message(&error));
    if kind == AgentErrorKind::Authentication {
        mapped.user_message = Some(
            "Provider authentication failed. Check the credentials and access permissions for this connection, then try again."
                .to_string(),
        );
    }
    mapped.recoverable = error.is_retryable()
        || is_recoverable_transport
        || matches!(kind, AgentErrorKind::RateLimited)
        || status.is_some_and(|status| {
            matches!(status, 408 | 425 | 502 | 503 | 504) || (500..=599).contains(&status)
        })
        || is_transient_provider_failure;
    mapped
}

fn completion_error_message(error: &CompletionError) -> String {
    if let Some(body) = error
        .provider_response_body()
        .filter(|body| !body.is_empty())
    {
        return body.to_owned();
    }
    if let CompletionError::Provider(cause) = error {
        return cause.to_string();
    }
    error.to_string()
}

fn completion_error_indicates_authentication_failure(error: &CompletionError) -> bool {
    error
        .provider_response_body()
        .is_some_and(text_indicates_authentication_failure)
        || text_indicates_authentication_failure(&error.to_string())
}

fn text_indicates_authentication_failure(text: &str) -> bool {
    let normalized = text.to_ascii_lowercase();
    [
        "accessdenied",
        "access denied",
        "expiredtoken",
        "expired token",
        "invalidclienttokenid",
        "invalid client token",
        "unrecognizedclient",
        "unrecognized client",
        "security token included in the request is invalid",
        "unable to locate credentials",
        "unauthorizedexception",
        "session token not found or invalid",
        "sso session has expired",
        "failed to load aws credentials",
        "bedrock credentials not configured",
        "credential should be scoped to a valid region",
    ]
    .iter()
    .any(|marker| normalized.contains(marker))
}

#[cfg(test)]
#[path = "stream_unit_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "stream_tests.rs"]
mod regression_tests;
