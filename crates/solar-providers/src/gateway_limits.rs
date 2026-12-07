//! The selected alias keeps the input ceiling published by its LiteLLM connection.
use crate::service::bounded_json;
use rig_core::catalog::ModelFacts;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

type ProviderCache = Arc<tokio::sync::Mutex<Option<CachedLimits>>>;

#[derive(Clone, Default)]
pub(crate) struct GatewayLimits(Arc<Mutex<HashMap<String, ProviderCache>>>);

struct CachedLimits {
    endpoint: String,
    credential: Option<[u8; 32]>,
    expires: Instant,
    limits: HashMap<String, u32>,
}

const METADATA_TIMEOUT: Duration = Duration::from_secs(4);
const METADATA_BYTES: usize = 2 * 1024 * 1024;

impl GatewayLimits {
    pub(super) fn invalidate(&self, provider_id: &str) {
        if let Ok(mut providers) = self.0.lock() {
            providers.remove(provider_id);
        }
    }

    pub(super) async fn input_limit(
        &self,
        client: &reqwest::Client,
        provider_id: &str,
        endpoint: &str,
        token: Option<&str>,
        model: &str,
    ) -> Option<u32> {
        let slot = self
            .0
            .lock()
            .ok()?
            .entry(provider_id.to_owned())
            .or_default()
            .clone();
        let credential = token.map(|token| Sha256::digest(token.as_bytes()).into());
        let mut cached = slot.lock().await;
        if let Some(cache) = cached.as_ref()
            && cache.expires > Instant::now()
            && cache.endpoint == endpoint
            && cache.credential == credential
        {
            return cache
                .limits
                .get(model)
                .copied()
                .or_else(|| named_model_limit(model));
        }

        let root = endpoint.strip_suffix("/v1").unwrap_or(endpoint);
        let (listing, deployments, groups) = tokio::join!(
            get_metadata(client, format!("{endpoint}/models"), token),
            get_metadata(client, format!("{root}/model/info"), token),
            get_metadata(client, format!("{root}/model_group/info"), token),
        );
        let limits = input_limits(listing.as_ref(), deployments.as_ref(), groups.as_ref());
        let limit = limits
            .get(model)
            .copied()
            .or_else(|| named_model_limit(model));
        let lifetime = if limits.is_empty() { 60 } else { 300 };
        *cached = Some(CachedLimits {
            endpoint: endpoint.to_owned(),
            credential,
            expires: Instant::now() + Duration::from_secs(lifetime),
            limits,
        });
        limit
    }
}

async fn get_metadata(client: &reqwest::Client, url: String, token: Option<&str>) -> Option<Value> {
    let mut req = client.get(url).timeout(METADATA_TIMEOUT);
    if let Some(token) = token {
        req = req.bearer_auth(token);
    }
    let response = req.send().await.ok()?.error_for_status().ok()?;
    bounded_json(response, METADATA_BYTES).await.ok()
}

fn entries(payload: &Value) -> Option<&Vec<Value>> {
    payload.as_array().or_else(|| payload["data"].as_array())
}

fn input_limits(
    listing: Option<&Value>,
    deployments: Option<&Value>,
    groups: Option<&Value>,
) -> HashMap<String, u32> {
    let visible: Option<HashSet<&str>> = listing.and_then(entries).map(|entries| {
        entries
            .iter()
            .filter_map(|entry| entry["id"].as_str())
            .collect()
    });
    let mut limits: HashMap<String, u32> = HashMap::new();
    for entry in [listing, deployments, groups]
        .into_iter()
        .flatten()
        .filter_map(entries)
        .flatten()
    {
        let Some(alias) = ["model_name", "model_group", "id"]
            .into_iter()
            .find_map(|field| entry[field].as_str().filter(|id| !id.is_empty()))
        else {
            continue;
        };
        if visible.as_ref().is_some_and(|ids| !ids.contains(alias)) {
            continue;
        }
        let limit = [entry, &entry["model_info"]]
            .into_iter()
            .filter_map(advertised_limit)
            .min()
            .or_else(|| {
                entry["litellm_params"]["model"]
                    .as_str()
                    .and_then(route_input_limit)
            });
        if let Some(limit) = limit {
            limits
                .entry(alias.to_owned())
                .and_modify(|previous| *previous = (*previous).min(limit))
                .or_insert(limit);
        }
    }
    limits
}

fn advertised_limit(metadata: &Value) -> Option<u32> {
    // In LiteLLM `max_tokens` may mean generation. A context window can
    // impose a second ceiling even if a separate input limit is present.
    [
        "max_input_tokens",
        "context_window",
        "context_size",
        "max_context_tokens",
    ]
    .into_iter()
    .filter_map(|field| {
        let value = &metadata[field];
        value
            .as_u64()
            .or_else(|| value.as_str()?.parse().ok())
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| *value > 0)
    })
    .min()
}

fn route_input_limit(route: &str) -> Option<u32> {
    let (provider, model) = route.split_once('/')?;
    let vendor = match provider {
        "bedrock" | "bedrock_converse" | "bedrock_mantle" => "aws_bedrock",
        "anthropic" | "xai" | "openai" => provider,
        _ => return None,
    };
    ModelFacts::default()
        .for_model(vendor, model)?
        .input_limit()
}

fn named_model_limit(model: &str) -> Option<u32> {
    // Restricted keys can hide deployment metadata. Only use a catalog
    // fallback for recognizable published Grok names, never arbitrary aliases.
    let facts = ModelFacts::default();
    if model.starts_with("grok-") {
        facts.for_model("xai", model)?.input_limit()
    } else {
        route_input_limit(model)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[test]
    fn gateway_uses_alias_limits_and_the_smallest_live_deployment() {
        let listing = json!({"data": [{"id":"thinking","max_tokens":900}, {"id":"other"}]});
        let deployments = json!({"data": [
            {"model_name":"thinking","model_info":{"max_input_tokens":"131072","max_output_tokens":4096}},
            {"model_name":"thinking","model_info":{"context_window":500000}},
            {"model_name":"other","litellm_params":{"model":"bedrock/global.xai.grok-4.6"}},
            {"model_name":"unlisted","model_info":{"max_input_tokens":123}},
        ]});
        let group = json!({"data":[{"model_group":"thinking","max_input_tokens":500000}]});
        let limits = input_limits(Some(&listing), Some(&deployments), Some(&group));
        assert_eq!(limits.get("thinking"), Some(&131072));
        assert_eq!(limits.get("other"), Some(&500000));
        assert!(!limits.contains_key("unlisted"));
        assert_eq!(named_model_limit("grok-4.6"), Some(500000));
        assert_eq!(named_model_limit("unknown-private-alias"), None);
        assert_eq!(
            advertised_limit(&json!({"max_tokens":8192,"max_output_tokens":2048})),
            None
        );
    }

    #[tokio::test]
    async fn a_limited_gateway_key_can_use_group_metadata_when_deployment_info_is_private() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/gateway/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = String::new();
                let mut reader = BufReader::new(&mut stream);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    request.push_str(&line);
                }
                assert!(
                    request
                        .to_ascii_lowercase()
                        .contains("authorization: bearer fixture-key")
                );
                let (status, body) = match request.split_whitespace().nth(1).unwrap() {
                    "/gateway/v1/models" => ("200 OK", r#"{"data":[{"id":"short-route"}]}"#),
                    "/gateway/model/info" => ("403 Forbidden", "{}"),
                    "/gateway/model_group/info" => (
                        "200 OK",
                        r#"{"data":[{"model_group":"short-route","max_input_tokens":131072}]}"#,
                    ),
                    path => panic!("unexpected test route {path}"),
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let cache = GatewayLimits::default();
        let client = reqwest::Client::new();
        assert_eq!(
            cache
                .input_limit(
                    &client,
                    "provider",
                    &endpoint,
                    Some("fixture-key"),
                    "short-route"
                )
                .await,
            Some(131072)
        );
        server.await.unwrap();
        assert_eq!(
            cache
                .input_limit(
                    &client,
                    "provider",
                    &endpoint,
                    Some("fixture-key"),
                    "short-route"
                )
                .await,
            Some(131072)
        );
    }
}
