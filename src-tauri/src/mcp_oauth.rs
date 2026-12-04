//! Browser authorization for remote MCP. OAuth credentials never enter the profile or renderer.
use crate::engine::McpCredentials;
#[cfg(feature = "desktop")]
use crate::engine::{Engine, validate_id};
#[cfg(feature = "desktop")]
use crate::model::McpServer;
use oauth2::{TokenResponse, basic::BasicTokenType};
use reqwest::{Client, Url};
use rmcp::transport::auth::{
    AuthorizationManager, AuthorizationMetadata, AuthorizationRequest, AuthorizationSession,
    CredentialStore, InMemoryCredentialStore, OAuthClientConfig, StoredCredentials,
};
use serde::{Deserialize, Serialize};
use solar_providers::ProviderService;
use solar_tools::McpAuthorization;
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Mutex,
};

const CALLBACK_PATH: &str = "/mcp/oauth/callback";
const LOGIN_LIMIT: Duration = Duration::from_secs(240);
const HTTP_LIMIT: Duration = Duration::from_secs(30);
const MAX_REGISTRATION_BYTES: usize = 64 * 1024;
const REAUTH: &str = "Open browser sign-in again to authorize this MCP server.";

#[derive(Serialize, Deserialize)]
pub(crate) struct SavedAuthorization {
    id: String,
    resource: String,
    audience: String,
    metadata: AuthorizationMetadata,
    redirect_uri: String,
    client_secret: Option<String>,
    token: StoredCredentials,
}

impl SavedAuthorization {
    pub(crate) fn belongs_to(&self, endpoint: &str) -> bool {
        endpoint_url(endpoint).is_ok_and(|url| url.as_str() == self.resource)
    }

    pub(crate) fn resolver(
        &self,
        server_id: String,
        providers: ProviderService,
        writes: Arc<Mutex<()>>,
    ) -> McpAuthorization {
        let identity = self.id.clone();
        let endpoint = self.resource.clone();
        Arc::new(move || {
            let (server_id, providers, writes, identity, endpoint) = (
                server_id.clone(),
                providers.clone(),
                writes.clone(),
                identity.clone(),
                endpoint.clone(),
            );
            Box::pin(async move {
                let _write = writes.lock().await;
                let mut credentials = load_credentials(&providers, &server_id)?;
                let grant = credentials
                    .oauth
                    .as_mut()
                    .filter(|grant| grant.id == identity && grant.resource == endpoint)
                    .ok_or(REAUTH)?;
                let token = grant.token.token_response.as_ref().ok_or(REAUTH)?;
                if token
                    .expires_in()
                    .zip(grant.token.token_received_at)
                    .is_none_or(|(lifetime, received)| {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs();
                        now.saturating_sub(received).saturating_add(60) < lifetime.as_secs()
                    })
                {
                    return bearer(token);
                }
                let bearer = grant.refresh().await?;
                save_credentials(&providers, &server_id, &credentials)?;
                Ok(bearer)
            })
        })
    }

    async fn refresh(&mut self) -> Result<String, String> {
        let client = oauth_client()?;
        let mut manager = manager(&self.audience, client).await?;
        manager.set_metadata(self.metadata.clone());
        let store = InMemoryCredentialStore::new();
        store.save(self.token.clone()).await.map_err(|_| REAUTH)?;
        manager.set_credential_store(store.clone());
        manager
            .configure_client(client_config(
                self.token.client_id.clone(),
                self.client_secret.clone(),
                self.redirect_uri.clone(),
                self.token.granted_scopes.clone(),
            ))
            .map_err(|_| REAUTH)?;
        let token = manager.refresh_token().await.map_err(|error| {
            if matches!(
                error,
                rmcp::transport::auth::AuthError::AuthorizationRequired
                    | rmcp::transport::auth::AuthError::TokenRefreshRejected(_)
            ) {
                REAUTH
            } else {
                "Could not refresh the MCP browser sign-in. Check the service and try again."
            }
        })?;
        let bearer = bearer(&token)?;
        self.token = store.load().await.map_err(|_| REAUTH)?.ok_or(REAUTH)?;
        Ok(bearer)
    }
}

fn bearer(token: &rmcp::transport::auth::OAuthTokenResponse) -> Result<String, String> {
    let secret = token.access_token().secret();
    if token.token_type() != &BasicTokenType::Bearer
        || secret.is_empty()
        || secret
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
    {
        return Err("The MCP service returned an unsupported access token.".into());
    }
    Ok(secret.clone())
}

pub(crate) fn load_credentials(
    providers: &ProviderService,
    server_id: &str,
) -> Result<McpCredentials, String> {
    providers
        .integration_secret(server_id)?
        .map(|value| {
            serde_json::from_str(&value)
                .map_err(|_| "Stored MCP credentials are invalid. Save them again.".to_owned())
        })
        .transpose()
        .map(Option::unwrap_or_default)
}

pub(crate) fn save_credentials(
    providers: &ProviderService,
    server_id: &str,
    credentials: &McpCredentials,
) -> Result<(), String> {
    if credentials.env.is_empty() && credentials.headers.is_empty() && credentials.oauth.is_none() {
        providers.delete_integration_secret(server_id)
    } else {
        providers.set_integration_secret(
            server_id,
            &serde_json::to_string(credentials)
                .map_err(|_| "Could not encode private MCP credentials.")?,
        )
    }
}

#[cfg(feature = "desktop")]
impl Engine {
    pub(crate) async fn connect_mcp_oauth(
        &self,
        server_id: &str,
        open_browser: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<usize, String> {
        validate_id(server_id)?;
        self.ensure_running()?;
        let _attempt = self
            .mcp_oauth_attempt
            .try_lock()
            .map_err(|_| "Finish the MCP browser sign-in already in progress.")?;
        let (server, epoch) = {
            let _write = self.mcp_oauth_writes.lock().await;
            let server: McpServer = self
                .store
                .get("mcp", server_id)?
                .ok_or("MCP server not found")?;
            (
                server,
                self.mcp_oauth_epoch
                    .load(std::sync::atomic::Ordering::SeqCst),
            )
        };
        if !server.enabled || server.transport != "http" {
            return Err("Enable a remote HTTP MCP server to use browser sign-in.".into());
        }
        let url = server.url.as_deref().ok_or("An MCP URL is required.")?;
        let grant = sign_in(url, open_browser).await?;
        {
            let _operation = self.reset_operations.read().await;
            let _write = self.mcp_oauth_writes.lock().await;
            self.ensure_running()?;
            let current: McpServer = self
                .store
                .get("mcp", server_id)?
                .ok_or("The MCP server was removed during sign-in.")?;
            if self
                .mcp_oauth_epoch
                .load(std::sync::atomic::Ordering::SeqCst)
                != epoch
                || !current.enabled
                || current.transport != "http"
                || current.revision != server.revision
                || !current
                    .url
                    .as_deref()
                    .is_some_and(|endpoint| grant.belongs_to(endpoint))
            {
                return Err("MCP configuration changed during sign-in. Open browser sign-in again with the current settings.".into());
            }
            let mut credentials = load_credentials(&self.providers, server_id)?;
            credentials.oauth = Some(grant);
            save_credentials(&self.providers, server_id, &credentials)?;
        }
        self.changed();
        self.connect_mcp(server_id).await
    }
}

pub(crate) fn endpoint_url(value: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|_| "Invalid MCP browser sign-in URL.")?;
    valid_oauth_url(&url)?;
    Ok(url)
}

fn valid_oauth_url(url: &Url) -> Result<(), String> {
    let loopback_fixture =
        cfg!(test) && url.scheme() == "http" && url.host_str() == Some("127.0.0.1");
    if (url.scheme() != "https" && !loopback_fixture)
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "MCP browser sign-in requires a secure HTTPS URL without embedded credentials.".into(),
        );
    }
    Ok(())
}

fn oauth_client() -> Result<Client, String> {
    Client::builder()
        .https_only(!cfg!(test))
        .redirect(reqwest::redirect::Policy::none())
        .timeout(HTTP_LIMIT)
        .user_agent(concat!("Solar/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| "Could not create an MCP browser sign-in client.".into())
}

async fn manager(endpoint: &str, client: Client) -> Result<AuthorizationManager, String> {
    let endpoint = endpoint_url(endpoint)?;
    let mut manager = AuthorizationManager::new(endpoint)
        .await
        .map_err(|_| "Could not start MCP browser sign-in.")?;
    manager
        .with_client(client)
        .map_err(|_| "Could not configure the MCP browser sign-in client.")?;
    Ok(manager)
}

#[derive(Deserialize)]
struct Registration {
    client_id: String,
    client_secret: Option<String>,
    token_endpoint_auth_method: Option<String>,
}

fn client_config(
    client_id: String,
    secret: Option<String>,
    redirect_uri: String,
    scopes: Vec<String>,
) -> OAuthClientConfig {
    let mut config = OAuthClientConfig::new(client_id, redirect_uri);
    config.client_secret = secret;
    config.scopes = scopes;
    config
}

fn token_auth_method(metadata: &AuthorizationMetadata) -> Result<&'static str, String> {
    let Some(methods) = metadata
        .additional_fields
        .get("token_endpoint_auth_methods_supported")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok("none");
    };
    ["none", "client_secret_basic", "client_secret_post"]
        .into_iter()
        .find(|method| methods.iter().any(|value| value.as_str() == Some(method)))
        .ok_or_else(|| {
            "The MCP service requires an unsupported OAuth client authentication method.".into()
        })
}

async fn register(
    client: &Client,
    mut metadata: AuthorizationMetadata,
    redirect_uri: &str,
    scopes: &[String],
) -> Result<(AuthorizationMetadata, Registration), String> {
    if let Some(issuer) = &metadata.issuer {
        endpoint_url(issuer)?;
    }
    endpoint_url(&metadata.authorization_endpoint)?;
    endpoint_url(&metadata.token_endpoint)?;
    if !metadata
        .code_challenge_methods_supported
        .as_ref()
        .is_some_and(|methods| methods.iter().any(|method| method == "S256"))
    {
        return Err("The MCP authorization server does not advertise secure PKCE sign-in.".into());
    }
    let registration_url = metadata
        .registration_endpoint
        .as_deref()
        .ok_or("This MCP service requires a registered client. Solar does not have client credentials for it.")?;
    let url = endpoint_url(registration_url)?;
    let method = token_auth_method(&metadata)?;
    let mut registration = serde_json::json!({
        "client_name": "Solar",
        "application_type": "native",
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": method
    });
    if !scopes.is_empty() {
        registration["scope"] = scopes.join(" ").into();
    }
    let mut response = client
        .post(url)
        .json(&registration)
        .send()
        .await
        .map_err(|_| "Could not reach the MCP client registration endpoint.")?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "The MCP service refused to register Solar as a browser sign-in client (HTTP {}). The service may require Solar to be approved before connecting.",
            status.as_u16()
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read the MCP client registration response.")?
    {
        if chunk.len() > MAX_REGISTRATION_BYTES - bytes.len() {
            return Err("The MCP client registration response was too large.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let mut registration: Registration = serde_json::from_slice(&bytes)
        .map_err(|_| "The MCP client registration response was invalid.")?;
    registration.client_secret = registration
        .client_secret
        .filter(|secret| !secret.is_empty());
    let method = registration
        .token_endpoint_auth_method
        .as_deref()
        .unwrap_or(method);
    if registration.client_id.is_empty()
        || match method {
            "none" => registration.client_secret.is_some(),
            "client_secret_basic" | "client_secret_post" => registration.client_secret.is_none(),
            _ => true,
        }
    {
        return Err("The MCP service returned incompatible OAuth client credentials.".into());
    }
    // The SDK chooses the HTTP authentication method from metadata. A server
    // can advertise several methods, while the registered client only has one.
    metadata.additional_fields.insert(
        "token_endpoint_auth_methods_supported".into(),
        serde_json::json!([method]),
    );
    Ok((metadata, registration))
}

#[cfg_attr(not(any(feature = "desktop", test)), allow(dead_code))]
async fn sign_in(
    endpoint: &str,
    open_browser: impl FnOnce(&str) -> Result<(), String>,
) -> Result<SavedAuthorization, String> {
    let endpoint = endpoint_url(endpoint)?.to_string();
    let client = oauth_client()?;
    let mut manager = manager(&endpoint, client.clone()).await?;
    let resolution = tokio::time::timeout(HTTP_LIMIT, manager.resolve_metadata())
        .await
        .map_err(|_| "MCP browser sign-in discovery timed out.")?
        .map_err(|_| "Could not discover the MCP browser sign-in configuration.")?;
    if !resolution.source.is_discovered() {
        return Err("This MCP service does not advertise browser sign-in.".into());
    }
    manager.set_metadata(resolution.metadata.clone());
    let scopes = manager.select_scopes(None, &[]);
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|_| "Could not open the local MCP sign-in callback.")?;
    let port = listener
        .local_addr()
        .map_err(|_| "Could not identify the MCP sign-in callback port.")?
        .port();
    let redirect = Url::parse(&format!("http://127.0.0.1:{port}{CALLBACK_PATH}"))
        .map_err(|_| "Could not prepare the MCP sign-in callback.")?;
    let (metadata, registered) =
        register(&client, resolution.metadata, redirect.as_str(), &scopes).await?;
    manager.set_metadata(metadata.clone());
    let store = InMemoryCredentialStore::new();
    manager.set_credential_store(store.clone());
    let mut request = AuthorizationRequest::new(redirect.as_str())
        .with_scopes(scopes)
        .with_preregistered_client(registered.client_id);
    if let Some(secret) = &registered.client_secret {
        request = request.with_client_secret(secret);
    }
    let session = AuthorizationSession::new(manager, request)
        .await
        .map_err(|_| "Could not prepare the MCP authorization request.")?;
    let authorization_url = endpoint_url(session.get_authorization_url())?;
    let expected_state = authorization_url
        .query_pairs()
        .find_map(|(key, value)| (key == "state").then_some(value.into_owned()))
        .ok_or("Could not establish MCP sign-in state.")?;
    let audience = authorization_url
        .query_pairs()
        .find_map(|(key, value)| (key == "resource").then_some(value.into_owned()))
        .ok_or("Could not bind MCP sign-in to this server.")?;
    let audience_url = endpoint_url(&audience)?;
    if audience_url.origin() != endpoint_url(&endpoint)?.origin() {
        return Err("The authorization server supplied a different MCP resource.".into());
    }
    open_browser(authorization_url.as_str())?;

    let (mut stream, callback) = tokio::time::timeout(
        LOGIN_LIMIT,
        wait_for_callback(listener, &redirect, &expected_state),
    )
    .await
    .map_err(|_| "Browser sign-in expired. Try again from Solar.")??;
    if callback.query_pairs().any(|(key, _)| key == "error") {
        reply(
            &mut stream,
            "400 Bad Request",
            "MCP sign-in was declined. Return to Solar.",
        )
        .await;
        return Err("MCP browser sign-in was declined.".into());
    }
    if session
        .handle_callback_url(callback.as_str())
        .await
        .is_err()
    {
        reply(
            &mut stream,
            "400 Bad Request",
            "MCP sign-in could not finish. Return to Solar.",
        )
        .await;
        return Err("The MCP service did not accept this browser sign-in.".into());
    }
    let token = store
        .load()
        .await
        .map_err(|_| "Could not load the new MCP sign-in credentials.")?
        .filter(|grant| grant.token_response.is_some())
        .ok_or("The MCP service returned no access token.")?;
    if token
        .token_response
        .as_ref()
        .is_none_or(|token| bearer(token).is_err())
    {
        reply(
            &mut stream,
            "400 Bad Request",
            "The MCP service returned an unsupported token. Return to Solar.",
        )
        .await;
        return Err("The MCP service returned an unsupported access token.".into());
    }
    reply(
        &mut stream,
        "200 OK",
        "MCP sign-in complete. Return to Solar.",
    )
    .await;
    Ok(SavedAuthorization {
        id: crate::model::id(),
        resource: endpoint,
        audience,
        metadata,
        redirect_uri: redirect.to_string(),
        client_secret: registered.client_secret,
        token,
    })
}

async fn wait_for_callback(
    listener: TcpListener,
    redirect: &Url,
    state: &str,
) -> Result<(TcpStream, Url), String> {
    loop {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|_| "The local MCP sign-in callback closed.")?;
        let callback = tokio::time::timeout(Duration::from_secs(2), async {
            let mut data = Vec::new();
            let mut chunk = [0; 1024];
            loop {
                let count = stream.read(&mut chunk).await.ok()?;
                if count == 0 || data.len() + count > 8192 {
                    return None;
                }
                data.extend_from_slice(&chunk[..count]);
                if let Some(end) = data.windows(4).position(|window| window == b"\r\n\r\n") {
                    return parse_callback(
                        std::str::from_utf8(&data[..end]).ok()?,
                        redirect,
                        state,
                    );
                }
            }
        })
        .await
        .ok()
        .flatten();
        if let Some(callback) = callback {
            return Ok((stream, callback));
        }
        reply(
            &mut stream,
            "400 Bad Request",
            "This request is not an active Solar sign-in callback.",
        )
        .await;
    }
}

fn parse_callback(request: &str, redirect: &Url, expected_state: &str) -> Option<Url> {
    let mut lines = request.lines();
    let mut first = lines.next()?.split_ascii_whitespace();
    if first.next()? != "GET" {
        return None;
    }
    let target = first.next()?;
    if !target.starts_with(CALLBACK_PATH) || first.next()? != "HTTP/1.1" || first.next().is_some() {
        return None;
    }
    let port = redirect.port()?;
    let authority = format!("127.0.0.1:{port}");
    let mut hosts = lines.filter_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case("host").then_some(value.trim())
    });
    if hosts.next()? != authority || hosts.next().is_some() {
        return None;
    }
    let callback = redirect.join(target).ok()?;
    if callback.origin() != redirect.origin() || callback.path() != CALLBACK_PATH {
        return None;
    }
    let values = |name: &str| {
        callback
            .query_pairs()
            .filter_map(|(key, value)| (key == name).then_some(value.into_owned()))
            .collect::<Vec<_>>()
    };
    let states = values("state");
    let codes = values("code");
    let errors = values("error");
    if states.as_slice() != [expected_state]
        || !matches!((codes.len(), errors.len()), (1, 0) | (0, 1))
        || codes.iter().any(String::is_empty)
        || errors.iter().any(String::is_empty)
        || values("iss").len() > 1
    {
        return None;
    }
    Some(callback)
}

async fn reply(stream: &mut TcpStream, status: &str, message: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{message}",
        message.len()
    );
    let _ = tokio::time::timeout(
        Duration::from_secs(1),
        stream.write_all(response.as_bytes()),
    )
    .await;
    let _ = stream.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use sha2::{Digest, Sha256};
    use tokio::io::{AsyncBufReadExt, BufReader};

    #[test]
    fn callback_checks_host_path_state_and_parameter_uniqueness() {
        let redirect = Url::parse("http://127.0.0.1:41999/mcp/oauth/callback").unwrap();
        let request = |path: &str, host: &str| format!("GET {path} HTTP/1.1\r\nHost: {host}");
        assert!(
            parse_callback(
                &request(
                    "/mcp/oauth/callback?state=expected&code=approved",
                    "127.0.0.1:41999"
                ),
                &redirect,
                "expected"
            )
            .is_some()
        );
        for (path, host) in [
            (
                "/mcp/oauth/callback?state=wrong&code=approved",
                "127.0.0.1:41999",
            ),
            (
                "/mcp/oauth/callback?state=expected&code=one&code=two",
                "127.0.0.1:41999",
            ),
            (
                "/mcp/oauth/callback?state=expected&code=approved",
                "other.example",
            ),
            (
                "/mcp/oauth/callback-new?state=expected&code=approved",
                "127.0.0.1:41999",
            ),
        ] {
            assert!(parse_callback(&request(path, host), &redirect, "expected").is_none());
        }
    }

    #[test]
    fn selects_one_supported_registration_authentication_method() {
        let mut metadata = AuthorizationMetadata::default();
        assert_eq!(token_auth_method(&metadata).unwrap(), "none");
        metadata.additional_fields.insert(
            "token_endpoint_auth_methods_supported".into(),
            serde_json::json!(["client_secret_basic", "client_secret_post"]),
        );
        assert_eq!(token_auth_method(&metadata).unwrap(), "client_secret_basic");
    }

    #[tokio::test]
    async fn remote_oauth_browser_exchange_and_private_refresh() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let resource = format!("{base}/mcp");
        let challenge = Arc::new(Mutex::new(String::new()));
        let fixture = tokio::spawn({
            let (base, resource, challenge) = (base.clone(), resource.clone(), challenge.clone());
            async move {
                loop {
                    let (socket, _) = listener.accept().await.unwrap();
                    let mut reader = BufReader::new(socket);
                    let mut line = String::new();
                    reader.read_line(&mut line).await.unwrap();
                    let path = line.split_whitespace().nth(1).unwrap().to_owned();
                    let mut length = 0;
                    loop {
                        line.clear();
                        reader.read_line(&mut line).await.unwrap();
                        if line == "\r\n" {
                            break;
                        }
                        if let Some((name, value)) = line.split_once(':')
                            && name.eq_ignore_ascii_case("content-length")
                        {
                            length = value.trim().parse().unwrap();
                        }
                    }
                    let mut body = vec![0; length];
                    reader.read_exact(&mut body).await.unwrap();
                    let (status, headers, data) = match path.as_str() {
                        "/mcp" => (
                            "401 Unauthorized",
                            format!(
                                "WWW-Authenticate: Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource/mcp\", scope=\"design\"\r\n"
                            ),
                            serde_json::json!({}),
                        ),
                        "/.well-known/oauth-protected-resource/mcp" => (
                            "200 OK",
                            String::new(),
                            serde_json::json!({"resource":resource,"authorization_servers":[format!("{base}/")],"scopes_supported":["design"]}),
                        ),
                        "/.well-known/oauth-authorization-server" => (
                            "200 OK",
                            String::new(),
                            serde_json::json!({
                                "issuer":format!("{base}/"),
                                "authorization_endpoint":format!("{base}/authorize"),
                                "token_endpoint":format!("{base}/token"),
                                "registration_endpoint":format!("{base}/register"),
                                "code_challenge_methods_supported":["S256"],
                                "authorization_response_iss_parameter_supported":true,
                                "token_endpoint_auth_methods_supported":["client_secret_post"]
                            }),
                        ),
                        "/register" => {
                            let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
                            assert_eq!(request["client_name"], "Solar");
                            assert_eq!(request["token_endpoint_auth_method"], "client_secret_post");
                            assert_eq!(request["scope"], "design");
                            (
                                "201 Created",
                                String::new(),
                                serde_json::json!({
                                    "client_id":"solar-fixture",
                                    "client_secret":"fixture-client-secret",
                                    "token_endpoint_auth_method":"client_secret_post"
                                }),
                            )
                        }
                        "/token" => {
                            let fields: std::collections::HashMap<_, _> =
                                url::form_urlencoded::parse(&body).into_owned().collect();
                            assert_eq!(fields["client_id"], "solar-fixture");
                            assert_eq!(fields["client_secret"], "fixture-client-secret");
                            assert_eq!(fields["resource"], resource);
                            let token = if fields["grant_type"] == "authorization_code" {
                                assert_eq!(fields["code"], "approved");
                                assert_eq!(
                                    URL_SAFE_NO_PAD
                                        .encode(Sha256::digest(fields["code_verifier"].as_bytes())),
                                    *challenge.lock().await
                                );
                                "fixture-access-token"
                            } else {
                                assert_eq!(fields["grant_type"], "refresh_token");
                                assert_eq!(fields["refresh_token"], "fixture-refresh-token");
                                "fixture-refreshed-token"
                            };
                            (
                                "200 OK",
                                String::new(),
                                serde_json::json!({
                                    "access_token":token, "token_type":"Bearer",
                                    "refresh_token":"fixture-refresh-token", "expires_in":3600
                                }),
                            )
                        }
                        _ => ("404 Not Found", String::new(), serde_json::json!({})),
                    };
                    let data = data.to_string();
                    reader.get_mut().write_all(format!(
                        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{data}",
                        data.len(),
                    ).as_bytes()).await.unwrap();
                }
            }
        });
        let mut grant = sign_in(&resource, |authorization_url| {
            let authorization = Url::parse(authorization_url).unwrap();
            let fields: std::collections::HashMap<_, _> =
                authorization.query_pairs().into_owned().collect();
            assert_eq!(fields["code_challenge_method"], "S256");
            assert_eq!(fields["scope"], "design");
            let mut callback = Url::parse(&fields["redirect_uri"]).unwrap();
            callback
                .query_pairs_mut()
                .append_pair("code", "approved")
                .append_pair("state", &fields["state"])
                .append_pair("iss", &format!("{base}/"));
            let challenge = challenge.clone();
            let pkce = fields["code_challenge"].clone();
            tokio::spawn(async move {
                *challenge.lock().await = pkce;
                assert!(reqwest::get(callback).await.unwrap().status().is_success());
            });
            Ok(())
        })
        .await
        .unwrap();
        assert!(grant.belongs_to(&resource));
        assert!(!grant.belongs_to(&format!("{base}/different")));
        grant.token.token_received_at = Some(0);
        let root = tempfile::tempdir().unwrap();
        let providers = ProviderService::new(root.path()).unwrap();
        let writes = Arc::new(Mutex::new(()));
        let resolve = grant.resolver("fixture".into(), providers.clone(), writes);
        save_credentials(
            &providers,
            "fixture",
            &McpCredentials {
                oauth: Some(grant),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(resolve().await.unwrap(), "fixture-refreshed-token");
        assert_eq!(resolve().await.unwrap(), "fixture-refreshed-token");
        providers.delete_integration_secret("fixture").unwrap();
        assert_eq!(resolve().await.unwrap_err(), REAUTH);
        fixture.abort();
    }
}
