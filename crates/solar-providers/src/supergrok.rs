//! Solar resolves the subscription on each turn. Rig handles xAI's Responses wire format.
use std::sync::Arc;

use async_trait::async_trait;
use futures::future::BoxFuture;
use rig_core::providers::{
    openai::{OpenAIConfig, wire::CallerIdentity},
    xai,
};
use solar_agent_core::{
    AgentError, AgentErrorKind, AgentEventStream, AgentRuntime, RuntimeCapabilities,
    RuntimeDescriptor, RuntimeKind, TurnControl, TurnRequest,
};

use crate::http_client::DiagnosticHttpClient;
use crate::request::build_completion_request;
use crate::stream::{protect_stream, redact_provider_error, start_model_turn};

type TokenResolver = Arc<dyn Fn() -> BoxFuture<'static, Result<String, String>> + Send + Sync>;

pub struct SuperGrokRuntime {
    descriptor: RuntimeDescriptor,
    model: String,
    resolve_token: TokenResolver,
    #[cfg(test)]
    test_endpoint: Option<String>,
}

impl SuperGrokRuntime {
    pub fn new(model: String, resolve_token: TokenResolver) -> Self {
        Self {
            descriptor: RuntimeDescriptor {
                id: format!("rig-supergrok-subscription:{model}"),
                display_name: format!("SuperGrok Subscription / {model}"),
                kind: RuntimeKind::Provider,
                capabilities: RuntimeCapabilities::provider(),
            },
            model,
            resolve_token,
            #[cfg(test)]
            test_endpoint: None,
        }
    }
}

#[async_trait]
impl AgentRuntime for SuperGrokRuntime {
    fn descriptor(&self) -> &RuntimeDescriptor {
        &self.descriptor
    }

    async fn start_turn(
        &self,
        request: TurnRequest,
        control: TurnControl,
    ) -> Result<AgentEventStream, AgentError> {
        let token = (self.resolve_token)()
            .await
            .map_err(|message| AgentError::new(AgentErrorKind::Authentication, message))?;
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(AgentError::new(
                AgentErrorKind::Authentication,
                "Invalid SuperGrok credentials. Reconnect SuperGrok in Connections.",
            ));
        }
        // Never send a subscription token to a profile URL or environment override.
        let mut config = OpenAIConfig::with_key(&xai::DIALECT, token.clone());
        config.identity = Some(CallerIdentity {
            originator: "solar".into(),
            user_agent: concat!("Solar/", env!("CARGO_PKG_VERSION")).into(),
        });
        #[cfg(test)]
        if let Some(endpoint) = &self.test_endpoint {
            assert_eq!(config.base_url, "https://api.x.ai");
            config.base_url.clone_from(endpoint);
        }
        let model = config
            .connect(DiagnosticHttpClient::new())
            .completion(&self.model);
        let max_output_tokens = request.max_output_tokens;
        // Solar replays the conversation, including any tool results, from its own history.
        let completion = build_completion_request(
            request,
            None,
            true,
            true,
            Some(serde_json::json!({"store": false, "include": ["reasoning.encrypted_content"]})),
        )?;
        let stream = start_model_turn(model, completion, control, max_output_tokens)
            .await
            .map_err(|error| redact_provider_error(error, &token))?;
        Ok(protect_stream(stream, token))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use futures::TryStreamExt;
    use serde_json::{Value, json};
    use solar_agent_core::{
        AgentEvent, ConversationMessage, MessageContent, MessageRole, StopReason, ToolDefinition,
        ToolEvent, turn_control,
    };
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    use super::*;

    const MODEL: &str = "grok-4.6";

    fn prompt() -> TurnRequest {
        TurnRequest::new(
            MODEL,
            vec![ConversationMessage {
                role: MessageRole::User,
                content: MessageContent::Text("Find the release".into()),
            }],
        )
    }

    async fn exchange(
        runtime: &SuperGrokRuntime,
        listener: &TcpListener,
        request: TurnRequest,
        reply: &str,
    ) -> (String, Value, Result<Vec<AgentEvent>, AgentError>) {
        let server = async {
            let (socket, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(socket);
            let mut headers = String::new();
            while reader.read_line(&mut headers).await.unwrap() > 0
                && !headers.ends_with("\r\n\r\n")
            {}
            let headers = headers.to_ascii_lowercase();
            let size = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .unwrap()
                .parse::<usize>()
                .unwrap();
            let mut body = vec![0; size];
            reader.read_exact(&mut body).await.unwrap();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
            reader
                .into_inner()
                .write_all(response.as_bytes())
                .await
                .unwrap();
            (headers, serde_json::from_slice(&body).unwrap())
        };
        let client = async {
            let (_sender, control) = turn_control();
            runtime
                .start_turn(request, control)
                .await
                .unwrap()
                .try_collect()
                .await
        };
        let ((headers, body), events) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(server, client)
        })
        .await
        .unwrap();
        (headers, body, events)
    }

    #[tokio::test]
    async fn xai_streams_text_and_tools_and_resolves_credentials_again_on_followup() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let count = AtomicUsize::new(1);
        let mut runtime = SuperGrokRuntime::new(
            MODEL.into(),
            Arc::new(move || {
                let n = count.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move { Ok(format!("token-{n}")) })
            }),
        );
        runtime.test_endpoint = Some(format!("http://{}", listener.local_addr().unwrap()));
        let mut request = prompt();
        request.system_prompt = Some("Use lookup.".into());
        request.tools.push(ToolDefinition {
            name: "lookup".into(),
            description: "Find a release".into(),
            input_schema: json!({"type":"object","properties":{"id":{"type":"integer"}}}),
        });
        let reply = r#"data: {"type":"response.output_text.delta","item_id":"msg_1","output_index":0,"content_index":0,"sequence_number":1,"delta":"Checking."}

data: {"type":"response.output_item.done","output_index":1,"sequence_number":2,"item":{"type":"function_call","id":"fc_1","name":"lookup","arguments":"{\"id\":5}","call_id":"call_1","status":"completed"}}

data: {"type":"response.completed","sequence_number":3,"response":{"id":"resp_1","model":"grok-4.6","status":"completed","output":[],"usage":{"input_tokens":4,"output_tokens":8,"total_tokens":12}}}

data: [DONE]

"#;
        let (headers, body, events) = exchange(&runtime, &listener, request.clone(), reply).await;
        assert!(headers.starts_with("post /v1/responses "));
        assert!(headers.contains("authorization: bearer token-1\r\n"));
        assert!(headers.contains("user-agent: solar/"));
        assert_eq!(body["model"], MODEL);
        assert_eq!(body["stream"], true);
        assert_eq!(body["store"], false);
        assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
        assert_eq!(body["input"][0]["role"], "system");
        assert!(body.get("instructions").is_none());
        assert_eq!(body["tools"][0]["name"], "lookup");
        let events = events.unwrap();
        assert!(
            events.iter().any(
                |event| matches!(event, AgentEvent::TextDelta { text } if text == "Checking.")
            )
        );
        let call = events
            .iter()
            .find_map(|event| match event {
                AgentEvent::Tool {
                    event: ToolEvent::Proposed { call },
                } => Some(call),
                _ => None,
            })
            .unwrap();
        assert_eq!(call.id, "call_1");
        assert_eq!(call.name, "lookup");
        assert_eq!(call.arguments, json!({"id":5}));
        assert!(matches!(
            events.last(),
            Some(AgentEvent::TurnStopped {
                reason: StopReason::Completed
            })
        ));
        request.messages.extend([
            ConversationMessage {
                role: MessageRole::Assistant,
                content: MessageContent::ToolUse {
                    tool_use_id: call.id.clone(),
                    name: call.name.clone(),
                    input: call.arguments.clone(),
                },
            },
            ConversationMessage {
                role: MessageRole::User,
                content: MessageContent::ToolResult {
                    tool_use_id: call.id.clone(),
                    content: "Found".into(),
                    is_error: false,
                },
            },
        ]);
        let failure = "data: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\",\"error\":{\"message\":\"provider echoed token-2\"}}}\n\n";
        let (headers, body, events) = exchange(&runtime, &listener, request, failure).await;
        assert!(headers.contains("authorization: bearer token-2\r\n"));
        assert!(
            body["input"].as_array().unwrap().iter().any(|item| {
                item["type"] == "function_call_output" && item["call_id"] == "call_1"
            })
        );
        let error = events.unwrap_err();
        assert!(!error.message.contains("token-2"));
        assert!(
            error.message.contains("provider echoed <redacted>"),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn invalid_or_missing_credentials_fail_before_connecting() {
        for token in [Err("Sign in first"), Ok(""), Ok("private\nvalue")] {
            let runtime = SuperGrokRuntime::new(
                MODEL.into(),
                Arc::new(move || {
                    Box::pin(async move { token.map(str::to_owned).map_err(str::to_owned) })
                }),
            );
            let (_sender, control) = turn_control();
            let Err(error) = runtime.start_turn(prompt(), control).await else {
                panic!("invalid credentials must never reach the provider");
            };
            assert_eq!(error.kind, AgentErrorKind::Authentication);
            assert!(!error.message.contains("private"));
        }
    }
}
