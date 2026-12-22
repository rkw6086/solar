//! SuperGrok device authorization. Only the verification link and short user
//! code leave Rust. Solar never reads the user's CLI or OpenCode credentials.
use super::*;
use reqwest::{Method, RequestBuilder, StatusCode};

// Public device client shared by Grok Build and OpenCode. Identify our own
// application to xAI rather than sending another client's referrer.
const CLIENT: &str = "b1a00492-073a-47ea-816f-4c329264a828";
const SCOPE: &str = "openid profile email offline_access grok-cli:access api:access";
const GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const EXPIRED: &str = "The SuperGrok sign-in code expired. Choose Sign in to get a new one.";
const CANCELLED: &str = "SuperGrok sign-in was cancelled or replaced.";
const MANUAL_MODELS: &str =
    "Edit the connection to enter a model ID your plan supports, such as grok-4.6.";

#[derive(Deserialize)]
struct Device {
    device_code: String,
    user_code: String,
    verification_uri: String,
    verification_uri_complete: Option<String>,
    expires_in: Option<u64>,
    interval: Option<u64>,
}

fn verification_link(value: &str) -> Result<String, String> {
    let url = Url::parse(value).map_err(|_| "Invalid xAI sign-in link.")?;
    if url.scheme() != "https"
        || !matches!(url.host_str(), Some("accounts.x.ai" | "auth.x.ai"))
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || value.len() > 4096
    {
        return Err("Unexpected xAI sign-in link. Try again.".into());
    }
    Ok(url.into())
}

impl Device {
    fn login_start(&self) -> Result<LoginStart, String> {
        if self.user_code.is_empty()
            || self.user_code.len() > 128
            || !self.user_code.bytes().all(|c| c.is_ascii_graphic())
            || self.device_code.is_empty()
            || self.device_code.len() > 32768
        {
            return Err("xAI did not return a valid sign-in code.".into());
        }
        let verification_url = verification_link(&self.verification_uri)?;
        let url = match &self.verification_uri_complete {
            Some(link) => verification_link(link)?,
            None => verification_url.clone(),
        };
        Ok(LoginStart {
            url,
            user_code: Some(self.user_code.clone()),
            verification_url: Some(verification_url),
            expires_in_seconds: self.expires_in.filter(|&s| s > 0).unwrap_or(300).min(3600),
        })
    }
}

impl ProviderService {
    fn xai_request(&self, method: Method, path: &str) -> RequestBuilder {
        let base = if path.starts_with("/oauth2/") {
            "https://auth.x.ai"
        } else {
            "https://api.x.ai"
        };
        #[cfg(test)]
        let base = self.supergrok_test_base.as_deref().unwrap_or(base);
        self.client
            .request(method, format!("{base}{path}"))
            .header(
                reqwest::header::USER_AGENT,
                concat!("Solar/", env!("CARGO_PKG_VERSION")),
            )
            .header(reqwest::header::ACCEPT, "application/json")
    }

    pub(super) async fn begin_supergrok_login(
        &self,
        profile: &ProviderProfile,
    ) -> Result<LoginStart, String> {
        let key = Self::key(profile)?;
        let slot = self.slot_replacing(profile)?;
        let generation = {
            let mut state = slot
                .state
                .lock()
                .map_err(|_| "Credential service is unavailable.")?;
            state.generation = state.generation.wrapping_add(1);
            state.pending = None;
            state.error = None;
            slot.cancel_login.notify_waiters();
            state.generation
        };
        let response = self
            .xai_request(Method::POST, "/oauth2/device/code")
            .form(&[
                ("client_id", CLIENT),
                ("scope", SCOPE),
                ("referrer", "solar"),
            ])
            .send()
            .await
            .map_err(|_| "Could not reach xAI for sign-in. Try again.")?;
        if !response.status().is_success() {
            return Err(format!(
                "xAI could not start device sign-in (HTTP {}). Try again later.",
                response.status().as_u16()
            ));
        }
        let device: Device = serde_json::from_value(bounded_json(response, 128 * 1024).await?)
            .map_err(|_| "xAI returned an incomplete sign-in request.")?;
        let start = device.login_start()?;
        let lifetime = Duration::from_secs(start.expires_in_seconds);
        {
            let mut state = slot
                .state
                .lock()
                .map_err(|_| "Credential service is unavailable.")?;
            if state.generation != generation || self.resetting.load(Ordering::SeqCst) {
                return Err(CANCELLED.into());
            }
            state.pending = Some(LoginFlow::Device {
                expires_at: now() + lifetime.as_secs(),
            });
        }
        let service = self.clone();
        tokio::spawn(async move {
            // Register cancellation before checking the generation to cover a
            // disconnect between returning the link and starting the task.
            let cancelled = slot.cancel_login.notified();
            if !slot.state.lock().is_ok_and(|s| s.generation == generation) {
                return;
            }
            let result = tokio::select! {
                _ = cancelled => return,
                result = tokio::time::timeout(lifetime, service.poll_supergrok(device)) =>
                    result.unwrap_or_else(|_| Err(EXPIRED.into())),
            };
            let _gate = slot.refresh.lock().await;
            if let Ok(mut state) = slot.state.lock()
                && state.generation == generation
                && let Some(LoginFlow::Device { expires_at }) = state.pending.take()
            {
                state.error = result
                    .and_then(|record| {
                        if now() >= expires_at {
                            return Err(EXPIRED.into());
                        }
                        publish_record(&mut state, generation, record, |r| {
                            service.save_secret(&key, r)
                        })
                    })
                    .err();
            }
        });
        Ok(start)
    }

    async fn poll_supergrok(&self, device: Device) -> Result<CredentialRecord, String> {
        // Allow a small margin over xAI's minimum poll interval, as OpenCode does.
        let mut delay = device
            .interval
            .filter(|&s| s > 0)
            .unwrap_or(5)
            .saturating_add(3);
        loop {
            tokio::time::sleep(Duration::from_secs(delay.min(3600))).await;
            let response = self
                .xai_request(Method::POST, "/oauth2/token")
                .form(&[
                    ("grant_type", GRANT),
                    ("client_id", CLIENT),
                    ("device_code", &device.device_code),
                ])
                .send()
                .await;
            let response = match response {
                Ok(r) => r,
                Err(e) if e.is_timeout() || e.is_connect() => {
                    delay = delay.saturating_mul(2);
                    continue;
                }
                Err(_) => return Err("Could not reach xAI to finish sign-in. Try again.".into()),
            };
            let status = response.status();
            if status.is_success() {
                return parse_token_response(response, None, ProviderKind::SuperGrok).await;
            }
            if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
                let retry = response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                delay = delay.saturating_add(5).max(retry);
                continue;
            }
            let body = bounded_json(response, 128 * 1024).await?;
            match body["error"].as_str() {
                Some("authorization_pending") => (),
                Some("slow_down") => delay = delay.saturating_add(5),
                Some("access_denied" | "authorization_denied") => {
                    return Err("SuperGrok sign-in was denied. Choose Sign in to try again.".into());
                }
                Some("expired_token") => return Err(EXPIRED.into()),
                _ => {
                    return Err(format!(
                        "xAI could not finish sign-in (HTTP {}). Try signing in again.",
                        status.as_u16()
                    ));
                }
            }
        }
    }

    pub(super) async fn refresh_supergrok(
        &self,
        refresh: &str,
    ) -> reqwest::Result<reqwest::Response> {
        self.xai_request(Method::POST, "/oauth2/token")
            .form(&[
                ("grant_type", "refresh_token"),
                ("client_id", CLIENT),
                ("refresh_token", refresh),
            ])
            .send()
            .await
    }

    // Always finish local logout, even offline or during app shutdown.
    pub(super) fn revoke_supergrok(&self, refresh: String) {
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let request = self
                .xai_request(Method::POST, "/oauth2/revoke")
                .timeout(Duration::from_secs(5))
                .form(&[
                    ("token", refresh.as_str()),
                    ("token_type_hint", "refresh_token"),
                    ("client_id", CLIENT),
                ]);
            runtime.spawn(async move {
                let _ = request.send().await;
            });
        }
    }

    pub(super) async fn supergrok_models(
        &self,
        profile: &ProviderProfile,
    ) -> Result<Vec<String>, String> {
        let token = self.credential(profile).await?.access_token;
        // Try the standard model list if the language catalog is API-key only.
        for path in ["/v1/language-models", "/v1/models"] {
            let response = self
                .xai_request(Method::GET, path)
                .bearer_auth(&token)
                .send()
                .await
                .map_err(|_| "Could not reach the xAI model catalog. Try again.")?;
            match response.status().as_u16() {
                401 | 403..=405 if path == "/v1/language-models" => continue,
                401 => {
                    return Err(format!(
                        "xAI declined to list models for this session. {MANUAL_MODELS} If chat also fails, disconnect and sign in again."
                    ));
                }
                429 => return Err("xAI model discovery is rate limited. Try again later.".into()),
                code if !response.status().is_success() => {
                    return Err(format!(
                        "xAI model discovery returned HTTP {code}. {MANUAL_MODELS}"
                    ));
                }
                _ => (),
            }
            let body = bounded_json(response, 2 * 1024 * 1024).await?;
            let models = model_ids(&body);
            if !models.is_empty() {
                return Ok(models);
            }
        }
        Err(format!(
            "xAI did not list any Grok chat models. {MANUAL_MODELS}"
        ))
    }
}

fn model_ids(body: &serde_json::Value) -> Vec<String> {
    let mut models: Vec<_> = body
        .get("models")
        .or_else(|| body.get("data"))
        .and_then(|list| list.as_array())
        .into_iter()
        .flatten()
        .filter(|item| {
            item["output_modalities"]
                .as_array()
                .is_none_or(|outputs| outputs.iter().any(|v| v == "text"))
        })
        .filter_map(|item| item["id"].as_str())
        .filter(|id| {
            id.starts_with("grok-")
                && id.len() <= 128
                && id.bytes().all(|b| b.is_ascii_graphic())
                && ![
                    "image",
                    "imagine",
                    "video",
                    "voice",
                    "audio",
                    "tts",
                    "stt",
                    "realtime",
                    "embedding",
                    "transcribe",
                ]
                .iter()
                .any(|s| id.contains(s))
        })
        .map(str::to_owned)
        .collect();
    models.sort();
    models.dedup();
    models
}

pub(super) fn subscription_record(
    mut data: serde_json::Value,
    previous: Option<&CredentialRecord>,
) -> Result<CredentialRecord, String> {
    // Some responses omit expires_in. Prefer the access token's expiry
    // hint and conservatively refresh after an hour for an opaque token.
    if let Some(token) = data["access_token"].as_str()
        && data["expires_in"].as_u64().unwrap_or(0) == 0
        && decode_claims(token)["exp"].as_u64().is_none()
    {
        data["expires_in"] = serde_json::json!(3600);
    }
    let record = credential_from_json(&data, previous)?;
    if record.refresh_token.is_none() {
        return Err("xAI did not grant offline access. Sign in again to connect SuperGrok.".into());
    }
    Ok(record)
}

#[cfg(test)]
#[path = "supergrok_auth_tests.rs"]
mod tests;
