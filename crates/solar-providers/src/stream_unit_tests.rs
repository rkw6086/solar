use rig_core::error::ProviderError as CompletionError;
use rig_core::test_utils::{MockRuntime, MockScript};
use solar_agent_core::{AgentErrorKind, StopReason};

type MockModel = rig_core::Model<MockScript, MockRuntime>;

use super::{
    completion_error_stop_reason, domain_tool_call, is_keepalive_event, map_completion_error,
};

#[test]
fn domain_tool_call_prefers_responses_call_id() {
    let tool_call = rig_core::message::ToolCall::from_wire(
        "call_123",
        rig_core::message::ToolFunction::new(
            rig_core::message::ToolName::new("read_files").unwrap(),
            serde_json::json!({"files":["Cargo.toml"]}),
        ),
    );

    let call = domain_tool_call(tool_call);

    assert_eq!(call.id, "call_123");
    assert_eq!(call.name, "read_files");
}

#[test]
fn domain_tool_call_falls_back_to_wire_id_without_responses_call_id() {
    let tool_call = rig_core::message::ToolCall::from_wire(
        "fc_item_123",
        rig_core::message::ToolFunction::new(
            rig_core::message::ToolName::new("read_files").unwrap(),
            serde_json::json!({"files":["Cargo.toml"]}),
        ),
    );

    let call = domain_tool_call(tool_call);

    assert_eq!(call.id, "fc_item_123");
    assert_eq!(call.name, "read_files");
}

#[test]
fn provider_context_window_error_maps_to_semantic_stop_reason_and_kind() {
    let status = rig_core::http_client::Response::builder()
        .status(400)
        .body(())
        .unwrap()
        .status();
    let error = CompletionError::from_http_response(
        status,
        r#"{"error":{"message":"Your input exceeds the context window of this model. Please adjust your input and try again.","code":"400"}}"#,
    );

    assert_eq!(
        completion_error_stop_reason(&error),
        Some(StopReason::ContextWindowExceeded)
    );
    let mapped = map_completion_error(error);
    assert_eq!(mapped.kind, AgentErrorKind::ContextWindowExceeded);
    assert!(!mapped.recoverable);
}

#[test]
fn provider_context_length_string_maps_to_semantic_stop_reason() {
    let error = CompletionError::provider(std::io::Error::other(
        "context_length_exceeded: maximum context length is 128000 tokens",
    ));

    assert_eq!(
        completion_error_stop_reason(&error),
        Some(StopReason::ContextWindowExceeded)
    );
}

#[test]
fn gateway_stop_reason_and_rejection_map_to_context_overflow() {
    for message in [
        "Provider finish_reason: model_context_window_exceeded",
        "litellm.ContextWindowExceededError: Model=grok-4.6, Max Input Tokens=500000, Got=721000",
    ] {
        let error = CompletionError::provider(std::io::Error::other(message));
        assert_eq!(
            completion_error_stop_reason(&error),
            Some(StopReason::ContextWindowExceeded)
        );
        assert_eq!(
            map_completion_error(error).kind,
            AgentErrorKind::ContextWindowExceeded
        );
    }
    assert_eq!(
        completion_error_stop_reason(&CompletionError::provider(std::io::Error::other(
            "Image exceeds 3.75 MB"
        ))),
        None
    );
}

#[test]
fn provider_keepalive_event_is_a_transport_heartbeat() {
    assert!(is_keepalive_event(&serde_json::json!({
        "type": "keepalive",
        "sequence_number": 3,
    })));
    assert!(!is_keepalive_event(&serde_json::json!({
        "type": "unsupported",
    })));
}

#[test]
fn provider_server_error_is_recoverable() {
    let status = rig_core::http_client::Response::builder()
        .status(503)
        .body(())
        .unwrap()
        .status();
    let error = CompletionError::from_http_response(
        status,
        r#"{"error":{"message":"Service temporarily unavailable"}}"#,
    );

    let mapped = map_completion_error(error);
    assert_eq!(mapped.kind, AgentErrorKind::Provider);
    assert!(mapped.recoverable);
}

#[test]
fn flattened_bedrock_credential_errors_are_authentication_failures() {
    for message in [
        r#"{"__type":"ExpiredTokenException","message":"The security token included in the request is expired"}"#,
        "UnrecognizedClientException: The security token included in the request is invalid",
        "AccessDeniedException: not authorized to perform bedrock:ConverseStream",
        "UnauthorizedException: Session token not found or invalid",
        "SSO session has expired or is otherwise invalid",
        "Failed to load AWS credentials: credentials were not loaded",
        "Bedrock credentials not configured",
    ] {
        let mapped = map_completion_error(CompletionError::provider(std::io::Error::other(
            message.to_string(),
        )));
        assert_eq!(mapped.kind, AgentErrorKind::Authentication);
        assert!(!mapped.recoverable);
        assert!(mapped.user_message.is_some());
    }
}

#[test]
fn non_aws_authentication_errors_do_not_recommend_an_aws_login() {
    for error in [
        CompletionError::from_http_response(http::StatusCode::UNAUTHORIZED, "Invalid API key"),
        CompletionError::provider(std::io::Error::other(
            "AccessDenied: model access is not permitted",
        )),
    ] {
        let mapped = map_completion_error(error);
        assert_eq!(mapped.kind, AgentErrorKind::Authentication);
        assert!(!mapped.recoverable);
        let message = mapped.user_message.unwrap();
        assert!(message.contains("Provider authentication failed"));
        assert!(!message.contains("AWS"));
        assert!(!message.contains("Bedrock"));
    }
}

#[test]
fn unrelated_provider_failures_do_not_become_authentication_failures() {
    for message in [
        "HTTP client error: connection reset",
        "ProviderError: temporarily unavailable",
        "ValidationException: invalid model",
    ] {
        let mapped =
            map_completion_error(CompletionError::provider(std::io::Error::other(message)));
        assert_ne!(mapped.kind, AgentErrorKind::Authentication);
    }
}

#[test]
fn provider_errors_redact_echoed_credentials() {
    let mut error =
        solar_agent_core::AgentError::new(AgentErrorKind::Provider, "server echoed token-secret");
    error.user_message = Some("token-secret expired".into());
    let error = super::redact_provider_error(error, "token-secret");
    assert!(!error.message.contains("token-secret"));
    assert!(!error.user_message.unwrap().contains("token-secret"));
}

#[test]
fn rig47_transport_errors_keep_their_explicit_retry_classification() {
    for (transient, expected) in [(true, true), (false, false)] {
        let source = Box::new(std::io::Error::other("transport failed"));
        let error = if transient {
            rig_core::http_client::Error::Transient(source)
        } else {
            rig_core::http_client::Error::Permanent(source)
        };
        let mapped = map_completion_error(CompletionError::from_transport_error(error));
        assert_eq!(mapped.kind, AgentErrorKind::Transport);
        assert_eq!(mapped.recoverable, expected);
    }
}

#[tokio::test]
async fn rig47_stream_preserves_text_reasoning_usage_and_canonical_call_ids() {
    use futures::StreamExt;
    use rig_core::{
        completion::{CompletionRequest, Usage as RigUsage},
        test_utils::MockStreamEvent,
    };
    use solar_agent_core::{AgentEvent, ToolEvent};
    let model = MockModel::from_stream_turns([vec![
        MockStreamEvent::reasoning("plan"),
        MockStreamEvent::text("Hello"),
        MockStreamEvent::tool_call("fc-item", "read", serde_json::json!({"path":"a"}))
            .with_call_id("call-id"),
        MockStreamEvent::final_response(
            RigUsage::new()
                .input_tokens(40)
                .output_tokens(7)
                .total_tokens(47)
                .cached_input_tokens(12)
                .cache_creation_input_tokens(3),
        ),
    ]]);
    let (_sender, control) = solar_agent_core::turn_control();
    let events = super::start_model_turn(model, CompletionRequest::new("test"), control, None)
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Ok(AgentEvent::TextDelta {text}) if text == "Hello"))
    );
    assert!(events.iter().any(
        |event| matches!(event, Ok(AgentEvent::ReasoningCompleted {text,..}) if text == "plan")
    ));
    assert!(events.iter().any(|event| matches!(event, Ok(AgentEvent::Tool {event:ToolEvent::Proposed {call}}) if call.id == "call-id" && call.arguments["path"] == "a")));
    assert!(events.iter().any(|event| matches!(event, Ok(AgentEvent::UsageUpdated {usage}) if usage.input_tokens == 25 && usage.cached_input_tokens == 12 && usage.cache_creation_input_tokens == 3 && usage.output_tokens == 7)));
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, Ok(AgentEvent::UsageUpdated { .. })))
            .count(),
        1
    );
    assert!(matches!(
        events.last(),
        Some(Ok(AgentEvent::TurnStopped {
            reason: StopReason::Completed
        }))
    ));
}

#[tokio::test]
async fn rig47_stream_progress_keeps_final_correlation_and_truncation_is_retryable() {
    use futures::StreamExt;
    use rig_core::{completion::CompletionRequest, test_utils::MockStreamEvent};
    use solar_agent_core::{AgentEvent, ToolEvent};
    let model = MockModel::from_stream_turns([vec![
        MockStreamEvent::tool_call_name_delta("tool-id", "read"),
        MockStreamEvent::tool_call_arguments_delta("tool-id", "{\"path\":"),
        MockStreamEvent::tool_call_arguments_delta("tool-id", "\"file\"}"),
        MockStreamEvent::tool_call_end("tool-id"),
        MockStreamEvent::final_response_with_default_usage(),
    ]]);
    let (_sender, control) = solar_agent_core::turn_control();
    let events = super::start_model_turn(model, CompletionRequest::new("test"), control, None)
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert!(events.iter().any(|event| matches!(event, Ok(AgentEvent::ToolCallProgress {arguments_bytes,..}) if *arguments_bytes > 0)));
    assert!(events.iter().any(|event| matches!(event, Ok(AgentEvent::Tool {event:ToolEvent::Proposed {call}}) if call.id == "tool-id" && call.arguments["path"] == "file")));
    let model = MockModel::from_stream_turns([vec![MockStreamEvent::text("partial")]]);
    let (_sender, control) = solar_agent_core::turn_control();
    let events = super::start_model_turn(model, CompletionRequest::new("test"), control, None)
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert!(
        matches!(events.last(),Some(Err(error)) if error.kind == AgentErrorKind::Transport && error.recoverable)
    );
}

#[tokio::test]
async fn rig47_cancelled_before_poll_does_not_send_the_request() {
    use futures::StreamExt;
    use rig_core::completion::CompletionRequest;
    use solar_agent_core::{AgentEvent, TurnCommand};
    let model = MockModel::text("unused");
    let (sender, control) = solar_agent_core::turn_control();
    sender.try_send(TurnCommand::Cancel).unwrap();
    let events =
        super::start_model_turn(model.clone(), CompletionRequest::new("test"), control, None)
            .await
            .unwrap()
            .collect::<Vec<_>>()
            .await;
    assert_eq!(model.request_count(), 0);
    assert!(matches!(
        events.last(),
        Some(Ok(AgentEvent::TurnStopped {
            reason: StopReason::Cancelled
        }))
    ));
}

#[test]
fn rig47_missing_usage_stays_zero_without_counting_cached_tokens_twice() {
    use rig_core::completion::Usage;
    assert_eq!(
        super::map_usage(Usage::new()),
        solar_agent_core::Usage::default()
    );
    assert_eq!(
        super::map_usage(Usage::new().input_tokens(10).cached_input_tokens(4)).input_tokens,
        6
    );
    let usage = super::map_usage(
        Usage::new()
            .total_tokens(15)
            .output_tokens(5)
            .cached_input_tokens(4),
    );
    assert_eq!(usage.input_tokens, 6);
    assert_eq!(
        super::map_usage(Usage::new().total_tokens(15)).total_tokens(),
        15
    );
}

#[tokio::test]
async fn rig47_unknown_events_do_not_expose_raw_provider_payloads() {
    use futures::StreamExt;
    use rig_core::{completion::CompletionRequest, test_utils::MockStreamEvent};
    let model = MockModel::from_stream_turns([vec![MockStreamEvent::unknown(
        serde_json::json!({"type":"unsupported", "private":"DO_NOT_EXPOSE"}),
    )]]);
    let (_sender, control) = solar_agent_core::turn_control();
    let events = super::start_model_turn(model, CompletionRequest::new("test"), control, None)
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    let Some(Err(error)) = events.last() else {
        panic!("expected protocol error")
    };
    assert!(error.message.contains("unsupported"));
    assert!(!error.message.contains("DO_NOT_EXPOSE"));
}
