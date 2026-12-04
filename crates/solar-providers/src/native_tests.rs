use rig_core::test_utils::{MockHttpResponse, SequencedHttpClient};
use serde_json::json;

use super::*;

fn page(value: serde_json::Value) -> MockHttpResponse {
    MockHttpResponse::success(value.to_string())
}

#[tokio::test]
async fn model_discovery_keeps_live_limits_and_follows_all_pages() {
    let http = SequencedHttpClient::new([
        page(json!({"data":[{"id":"new-model","display_name":"New model",
            "max_input_tokens":123456,"max_tokens":12345,
            "capabilities":{"effort":{"supported":true,"high":{"supported":true}}}}],
            "has_more":true,"last_id":"new-model"})),
        page(json!({"data":[{"id":"another-model"}],"has_more":false})),
    ]);
    let models = discover_anthropic_models_with_http("sk-ant-api03-test", http.clone())
        .await
        .unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].context_size, Some(123456));
    assert_eq!(models[0].max_output_tokens, Some(12345));
    assert_eq!(models[0].reasoning_efforts, ["high"]);
    assert_eq!(models[1].display_name, "another-model");
    let requests = http.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].uri.ends_with("?limit=1000&after_id=new-model"));
    assert_eq!(requests[0].headers["x-api-key"], "sk-ant-api03-test");
    assert!(requests[0].headers["x-api-key"].is_sensitive());
    assert!(!requests[0].headers.contains_key("authorization"));
}

#[tokio::test]
async fn subscription_model_discovery_uses_same_bearer_profile_as_completions() {
    let http = SequencedHttpClient::new([page(json!({"data":[],"has_more":false}))]);
    discover_anthropic_models_with_http("sk-ant-oat01-test", http.clone())
        .await
        .unwrap();
    let requests = http.requests();
    let headers = &requests[0].headers;
    assert_eq!(headers["authorization"], "Bearer sk-ant-oat01-test");
    assert!(headers["authorization"].is_sensitive());
    assert!(!headers.contains_key("x-api-key"));
    assert_eq!(headers["user-agent"], "claude-cli/2.1.280");
}

#[tokio::test]
async fn model_discovery_rejects_repeated_pagination_without_looping() {
    let response = json!({"data":[],"has_more":true,"last_id":"same"});
    let http = SequencedHttpClient::new([page(response.clone()), page(response)]);
    let error = discover_anthropic_models_with_http("test", http.clone())
        .await
        .unwrap_err();
    assert_eq!(error, "Anthropic model pagination did not advance.");
    assert_eq!(http.requests().len(), 2);
}

#[test]
fn bundled_limits_remain_fallback_metadata_for_available_models() {
    let limits: serde_json::Value =
        serde_json::from_str(include_str!("../data/anthropic_limits.json")).unwrap();
    let (id, expected) = limits["models"].as_object().unwrap().iter().next().unwrap();
    let model = anthropic_model_info(&json!({"id":id})).unwrap();
    assert_eq!(
        model.context_size,
        positive_token_limit(&expected["context"])
    );
    assert_eq!(
        model.max_output_tokens,
        positive_token_limit(&expected["output"])
    );
    let unknown = anthropic_model_info(&json!({"id":"unlisted-future-model"})).unwrap();
    assert_eq!(unknown.context_size, None);
    assert_eq!(unknown.max_output_tokens, None);
}

#[tokio::test]
async fn credential_resolver_errors_do_not_start_a_provider_request() {
    let runtime = AnthropicRuntime::new(AnthropicRuntimeConfig {
        api_key: "old-key".into(),
        model: "test".into(),
        max_output_tokens: None,
    })
    .with_credential_resolver(Arc::new(|| {
        Box::pin(async { Err("Reconnect Claude".into()) })
    }));
    let request = TurnRequest::new("test", vec![]);
    let (_sender, control) = solar_agent_core::turn_control();
    let Err(error) = runtime.start_turn(request, control).await else {
        panic!("resolver must fail")
    };
    assert_eq!(error.kind, AgentErrorKind::Configuration);
    assert_eq!(error.message, "Reconnect Claude");
}
