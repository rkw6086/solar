//! MCP OAuth 2.1 authorization server with PKCE, DCR, and hashed token storage.
use anyhow::{Context, Result, bail, ensure};
use axum::http::{HeaderMap, header::AUTHORIZATION};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use solar_relay_client::{read_local_record, write_local_record};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use tokio::sync::RwLock;
use url::Url;

const STORE_FILE: &str = "oauth.json";
const ACCESS_TTL_SECS: i64 = 15 * 60;
const REFRESH_TTL_SECS: i64 = 30 * 24 * 60 * 60;
const CODE_TTL_SECS: i64 = 5 * 60;
const SESSION_TTL_SECS: i64 = 10 * 60;
const CLIENT_TTL_SECS: i64 = 30 * 60;
const MAX_CLIENTS: usize = 256;
const MAX_REDIRECTS: usize = 8;
const MAX_NAME: usize = 80;
const DANGEROUS_REDIRECT_SCHEMES: &[&str] =
    &["javascript", "data", "vbscript", "file", "blob", "about"];

#[derive(Clone)]
pub struct Oauth {
    inner: Arc<RwLock<Inner>>,
}

struct Inner {
    public_url: String,
    data: PathBuf,
    store: Store,
    sessions: HashMap<String, Session>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Store {
    #[serde(default)]
    clients: Vec<Client>,
    #[serde(default)]
    codes: Vec<AuthCode>,
    #[serde(default)]
    tokens: Vec<TokenRecord>,
    #[serde(default)]
    grants: Vec<Grant>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Client {
    client_id: String,
    client_name: String,
    redirect_uris: Vec<String>,
    issued_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AuthCode {
    code_hash: String,
    client_id: String,
    redirect_uri: String,
    challenge: String,
    expires_at: i64,
    grant_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TokenRecord {
    token_hash: String,
    kind: TokenKind,
    client_id: String,
    grant_id: String,
    expires_at: i64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum TokenKind {
    Access,
    Refresh,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Grant {
    grant_id: String,
    client_id: String,
    client_name: String,
    created_at: i64,
}

#[derive(Clone, Debug)]
struct Session {
    token_hash: String,
    client_id: String,
    client_name: String,
    redirect_uri: String,
    state: String,
    challenge: String,
    confirmation_code: String,
    status: SessionStatus,
    expires_at: i64,
    auth_code: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionStatus {
    Pending,
    Approved,
    Denied,
    Redeemed,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingApproval {
    pub request_id: String,
    pub client_id: String,
    pub client_name: String,
    pub confirmation_code: String,
    pub expires_at: i64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientGrantView {
    pub client_id: String,
    pub client_name: String,
    pub created_at: i64,
}

#[derive(Clone, Debug)]
pub struct AuthorizeRequest {
    pub client_id: String,
    pub redirect_uri: String,
    pub state: String,
    pub challenge: String,
}

#[derive(Clone, Debug)]
pub struct StartedSession {
    pub session_token: String,
    pub client_name: String,
    pub confirmation_code: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redirect: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RegisterRequest {
    #[serde(default)]
    pub redirect_uris: Vec<String>,
    #[serde(default)]
    pub client_name: Option<String>,
    #[serde(default)]
    pub token_endpoint_auth_method: Option<String>,
    #[serde(default)]
    pub grant_types: Option<Vec<String>>,
    #[serde(default)]
    pub response_types: Option<Vec<String>>,
}

#[derive(Debug, Serialize)]
pub struct RegisterResponse {
    pub client_id: String,
    pub client_id_issued_at: i64,
    pub redirect_uris: Vec<String>,
    pub token_endpoint_auth_method: &'static str,
    pub grant_types: [&'static str; 2],
    pub response_types: [&'static str; 1],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct TokenRequest {
    pub grant_type: Option<String>,
    pub code: Option<String>,
    pub redirect_uri: Option<String>,
    pub client_id: Option<String>,
    pub code_verifier: Option<String>,
    pub refresh_token: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct TokenResponse {
    pub access_token: String,
    pub token_type: &'static str,
    pub expires_in: i64,
    pub refresh_token: String,
    pub scope: &'static str,
}

impl Oauth {
    pub fn open(data: PathBuf, public_url: String) -> Result<Self> {
        std::fs::create_dir_all(&data)?;
        let store = load_store(&data)?;
        Ok(Self {
            inner: Arc::new(RwLock::new(Inner {
                public_url,
                data,
                store,
                sessions: HashMap::new(),
            })),
        })
    }

    pub async fn public_url(&self) -> String {
        self.inner.read().await.public_url.clone()
    }

    pub fn metadata_resource(public_url: &str) -> serde_json::Value {
        serde_json::json!({
            "resource": format!("{public_url}/mcp"),
            "authorization_servers": [public_url],
            "bearer_methods_supported": ["header"],
            "resource_name": "Solar Relay MCP",
        })
    }

    pub fn metadata_server(public_url: &str) -> serde_json::Value {
        serde_json::json!({
            "issuer": public_url,
            "authorization_endpoint": format!("{public_url}/oauth/authorize"),
            "token_endpoint": format!("{public_url}/oauth/token"),
            "registration_endpoint": format!("{public_url}/oauth/register"),
            "response_types_supported": ["code"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "code_challenge_methods_supported": ["S256"],
            "token_endpoint_auth_methods_supported": ["none"],
            "scopes_supported": ["mcp"],
        })
    }

    pub async fn register(&self, request: RegisterRequest) -> Result<RegisterResponse> {
        ensure!(
            !request.redirect_uris.is_empty() && request.redirect_uris.len() <= MAX_REDIRECTS,
            "Register one to eight redirect URIs."
        );
        for uri in &request.redirect_uris {
            validate_redirect_uri(uri)?;
        }
        if let Some(method) = request.token_endpoint_auth_method.as_deref() {
            ensure!(method == "none", "Only public PKCE clients are supported.");
        }
        if let Some(grants) = &request.grant_types {
            ensure!(
                grants.iter().any(|grant| grant == "authorization_code"),
                "authorization_code is required."
            );
        }
        if let Some(types) = &request.response_types {
            ensure!(
                types.iter().any(|value| value == "code"),
                "response_type code is required."
            );
        }
        let name = sanitize_name(request.client_name.as_deref().unwrap_or("MCP client"))?;
        let mut inner = self.inner.write().await;
        inner.purge();
        inner.make_client_capacity()?;
        let client = Client {
            client_id: random_token()?,
            client_name: name.clone(),
            redirect_uris: request.redirect_uris.clone(),
            issued_at: now(),
        };
        let response = RegisterResponse {
            client_id: client.client_id.clone(),
            client_id_issued_at: client.issued_at,
            redirect_uris: client.redirect_uris.clone(),
            token_endpoint_auth_method: "none",
            grant_types: ["authorization_code", "refresh_token"],
            response_types: ["code"],
            client_name: Some(name),
        };
        inner.store.clients.push(client);
        inner.persist()?;
        Ok(response)
    }

    pub async fn start_session(&self, request: AuthorizeRequest) -> Result<StartedSession> {
        let mut inner = self.inner.write().await;
        inner.purge();
        let client = inner
            .store
            .clients
            .iter()
            .find(|client| client.client_id == request.client_id)
            .cloned()
            .context("Unknown OAuth client.")?;
        ensure!(
            client
                .redirect_uris
                .iter()
                .any(|uri| uri == &request.redirect_uri),
            "redirect_uri does not match the registered client."
        );
        validate_redirect_uri(&request.redirect_uri)?;
        ensure!(
            !request.state.is_empty() && request.state.len() <= 512,
            "state is required."
        );
        ensure!(
            valid_challenge(&request.challenge),
            "PKCE S256 code_challenge is required."
        );
        let session_token = random_token()?;
        let confirmation_code = confirmation_code()?;
        let session = Session {
            token_hash: hash_hex(&session_token),
            client_id: client.client_id,
            client_name: client.client_name.clone(),
            redirect_uri: request.redirect_uri,
            state: request.state,
            challenge: request.challenge,
            confirmation_code: confirmation_code.clone(),
            status: SessionStatus::Pending,
            expires_at: now() + SESSION_TTL_SECS,
            auth_code: None,
        };
        inner.sessions.insert(session.token_hash.clone(), session);
        Ok(StartedSession {
            session_token,
            client_name: client.client_name,
            confirmation_code,
        })
    }

    pub async fn session_view(&self, token: &str) -> SessionView {
        let mut inner = self.inner.write().await;
        inner.purge();
        let Some(session) = inner.session_mut(token) else {
            return SessionView {
                status: "expired".into(),
                redirect: None,
            };
        };
        match session.status {
            SessionStatus::Pending if session.expires_at <= now() => {
                let redirect = deny_redirect(session);
                session.status = SessionStatus::Denied;
                SessionView {
                    status: "expired".into(),
                    redirect: Some(redirect),
                }
            }
            SessionStatus::Pending => SessionView {
                status: "pending".into(),
                redirect: None,
            },
            SessionStatus::Approved => SessionView {
                status: "approved".into(),
                redirect: session.auth_code.as_ref().map(|code| {
                    append_query(
                        &session.redirect_uri,
                        &[("code", code), ("state", &session.state)],
                    )
                }),
            },
            SessionStatus::Denied => SessionView {
                status: "denied".into(),
                redirect: Some(deny_redirect(session)),
            },
            SessionStatus::Redeemed => SessionView {
                status: "expired".into(),
                redirect: None,
            },
        }
    }

    pub async fn pending_approvals(&self) -> Vec<PendingApproval> {
        let mut inner = self.inner.write().await;
        inner.purge();
        inner
            .sessions
            .values()
            .filter(|session| {
                session.status == SessionStatus::Pending && session.expires_at > now()
            })
            .map(|session| PendingApproval {
                request_id: session.token_hash.clone(),
                client_id: session.client_id.clone(),
                client_name: session.client_name.clone(),
                confirmation_code: session.confirmation_code.clone(),
                expires_at: session.expires_at,
            })
            .collect()
    }

    pub async fn decide(&self, request_id: &str, allow: bool, code: &str) -> Result<()> {
        let mut inner = self.inner.write().await;
        inner.purge();
        let session = inner
            .sessions
            .get(request_id)
            .cloned()
            .context("That OAuth approval is no longer pending.")?;
        ensure!(
            session.status == SessionStatus::Pending,
            "That OAuth approval is no longer pending."
        );
        ensure!(
            codes_equal(&session.confirmation_code, code),
            "The confirmation code does not match."
        );
        if allow {
            inner.approve_session(request_id)?;
        } else if let Some(session) = inner.sessions.get_mut(request_id) {
            session.status = SessionStatus::Denied;
        }
        inner.persist()?;
        Ok(())
    }

    pub async fn grants(&self) -> Vec<ClientGrantView> {
        let inner = self.inner.read().await;
        inner
            .store
            .grants
            .iter()
            .map(|grant| ClientGrantView {
                client_id: grant.client_id.clone(),
                client_name: grant.client_name.clone(),
                created_at: grant.created_at,
            })
            .collect()
    }

    pub async fn exchange(&self, request: TokenRequest) -> Result<TokenResponse> {
        match request.grant_type.as_deref() {
            Some("authorization_code") => self.exchange_code(request).await,
            Some("refresh_token") => self.exchange_refresh(request).await,
            _ => bail!("Unsupported grant_type."),
        }
    }

    async fn exchange_code(&self, request: TokenRequest) -> Result<TokenResponse> {
        let code = request.code.as_deref().context("code is required.")?;
        let verifier = request
            .code_verifier
            .as_deref()
            .context("code_verifier is required.")?;
        let client_id = request
            .client_id
            .as_deref()
            .context("client_id is required.")?;
        let redirect_uri = request
            .redirect_uri
            .as_deref()
            .context("redirect_uri is required.")?;
        ensure!(valid_verifier(verifier), "Invalid PKCE code_verifier.");
        let mut inner = self.inner.write().await;
        inner.purge();
        let code_hash = hash_hex(code);
        let index = inner
            .store
            .codes
            .iter()
            .position(|item| hashes_equal(&item.code_hash, &code_hash))
            .context("Invalid authorization code.")?;
        let stored = inner.store.codes.remove(index);
        inner.persist()?;
        ensure!(stored.expires_at > now(), "Authorization code expired.");
        ensure!(stored.client_id == client_id, "client_id mismatch.");
        ensure!(
            stored.redirect_uri == redirect_uri,
            "redirect_uri mismatch."
        );
        ensure!(
            pkce_matches(verifier, &stored.challenge),
            "PKCE verification failed."
        );
        inner.redeem_sessions_for_code(code);
        inner.purge();
        inner.issue_tokens(&stored.client_id, &stored.grant_id)
    }

    async fn exchange_refresh(&self, request: TokenRequest) -> Result<TokenResponse> {
        let refresh = request
            .refresh_token
            .as_deref()
            .context("refresh_token is required.")?;
        let client_id = request
            .client_id
            .as_deref()
            .context("client_id is required.")?;
        let mut inner = self.inner.write().await;
        inner.purge();
        let refresh_hash = hash_hex(refresh);
        let index = inner
            .store
            .tokens
            .iter()
            .position(|token| {
                token.kind == TokenKind::Refresh && hashes_equal(&token.token_hash, &refresh_hash)
            })
            .context("Invalid refresh token.")?;
        let stored = inner.store.tokens.remove(index);
        inner
            .store
            .tokens
            .retain(|token| token.grant_id != stored.grant_id || token.kind != TokenKind::Access);
        inner.persist()?;
        ensure!(stored.expires_at > now(), "Refresh token expired.");
        ensure!(stored.client_id == client_id, "client_id mismatch.");
        ensure!(
            inner
                .store
                .grants
                .iter()
                .any(|grant| grant.grant_id == stored.grant_id),
            "This OAuth grant was revoked."
        );
        inner.issue_tokens(&stored.client_id, &stored.grant_id)
    }

    pub async fn authorize_access(&self, headers: &HeaderMap) -> bool {
        let Some(token) = bearer_token(headers) else {
            return false;
        };
        let mut inner = self.inner.write().await;
        inner.purge();
        let digest = hash_hex(token);
        inner.store.tokens.iter().any(|record| {
            record.kind == TokenKind::Access
                && record.expires_at > now()
                && hashes_equal(&record.token_hash, &digest)
                && inner
                    .store
                    .grants
                    .iter()
                    .any(|grant| grant.grant_id == record.grant_id)
        })
    }

    pub async fn revoke_client(&self, client_id: &str) -> Result<()> {
        let mut inner = self.inner.write().await;
        inner.revoke_where(|grant| grant.client_id == client_id);
        inner.persist()
    }

    pub async fn revoke_all(&self) -> Result<()> {
        let mut inner = self.inner.write().await;
        inner.store.codes.clear();
        inner.store.tokens.clear();
        inner.store.grants.clear();
        for session in inner.sessions.values_mut() {
            if session.status == SessionStatus::Pending {
                session.status = SessionStatus::Denied;
            }
        }
        inner.persist()
    }

    #[cfg(test)]
    async fn has_client(&self, client_id: &str) -> bool {
        self.inner
            .read()
            .await
            .store
            .clients
            .iter()
            .any(|client| client.client_id == client_id)
    }

    #[cfg(test)]
    async fn client_count(&self) -> usize {
        self.inner.read().await.store.clients.len()
    }

    #[cfg(test)]
    async fn session_count(&self) -> usize {
        self.inner.read().await.sessions.len()
    }

    #[cfg(test)]
    async fn backdate_client(&self, client_id: &str, age_secs: i64) {
        let mut inner = self.inner.write().await;
        if let Some(client) = inner
            .store
            .clients
            .iter_mut()
            .find(|client| client.client_id == client_id)
        {
            client.issued_at -= age_secs;
        }
    }

    #[cfg(test)]
    async fn expire_sessions(&self) {
        let mut inner = self.inner.write().await;
        for session in inner.sessions.values_mut() {
            session.expires_at = now() - 1;
        }
        inner.purge();
    }
}

impl Inner {
    fn persist(&self) -> Result<()> {
        write_local_record(&self.data.join(STORE_FILE), &self.store)
    }

    fn purge(&mut self) {
        let now = now();
        self.store.codes.retain(|code| code.expires_at > now);
        self.store.tokens.retain(|token| token.expires_at > now);
        for session in self.sessions.values_mut() {
            if session.status == SessionStatus::Pending && session.expires_at <= now {
                session.status = SessionStatus::Denied;
            }
            if session.status == SessionStatus::Approved
                && session.auth_code.as_ref().is_some_and(|code| {
                    let digest = hash_hex(code);
                    !self
                        .store
                        .codes
                        .iter()
                        .any(|stored| hashes_equal(&stored.code_hash, &digest))
                })
            {
                session.status = SessionStatus::Redeemed;
                session.auth_code = None;
            }
        }
        self.sessions.retain(|_, session| {
            session.expires_at > now && session.status != SessionStatus::Redeemed
        });
        self.purge_unused_clients(now);
    }

    fn client_is_protected(&self, client_id: &str) -> bool {
        self.store
            .grants
            .iter()
            .any(|grant| grant.client_id == client_id)
            || self
                .store
                .tokens
                .iter()
                .any(|token| token.client_id == client_id && token.expires_at > now())
    }

    fn purge_unused_clients(&mut self, now: i64) {
        let expired: Vec<String> = self
            .store
            .clients
            .iter()
            .filter(|client| {
                !self.client_is_protected(&client.client_id)
                    && client.issued_at + CLIENT_TTL_SECS <= now
            })
            .map(|client| client.client_id.clone())
            .collect();
        self.remove_clients(&expired);
    }

    fn make_client_capacity(&mut self) -> Result<()> {
        self.purge_unused_clients(now());
        while self.store.clients.len() >= MAX_CLIENTS {
            let oldest = self
                .store
                .clients
                .iter()
                .filter(|client| !self.client_is_protected(&client.client_id))
                .min_by_key(|client| client.issued_at)
                .map(|client| client.client_id.clone());
            let Some(client_id) = oldest else {
                bail!("Too many registered MCP clients.");
            };
            self.remove_clients(&[client_id]);
        }
        Ok(())
    }

    fn remove_clients(&mut self, client_ids: &[String]) {
        if client_ids.is_empty() {
            return;
        }
        self.store
            .clients
            .retain(|client| !client_ids.iter().any(|id| id == &client.client_id));
        self.sessions
            .retain(|_, session| !client_ids.iter().any(|id| id == &session.client_id));
    }

    fn redeem_sessions_for_code(&mut self, code: &str) {
        let digest = hash_hex(code);
        for session in self.sessions.values_mut() {
            if session
                .auth_code
                .as_ref()
                .is_some_and(|stored| hashes_equal(&hash_hex(stored), &digest))
            {
                session.status = SessionStatus::Redeemed;
                session.auth_code = None;
            }
        }
    }

    fn session_mut(&mut self, token: &str) -> Option<&mut Session> {
        let digest = hash_hex(token);
        self.sessions
            .values_mut()
            .find(|session| hashes_equal(&session.token_hash, &digest))
    }

    fn approve_session(&mut self, key: &str) -> Result<()> {
        let session = self
            .sessions
            .get(key)
            .cloned()
            .context("That OAuth approval is no longer pending.")?;
        let grant_id = random_token()?;
        if !self
            .store
            .grants
            .iter()
            .any(|grant| grant.client_id == session.client_id)
        {
            self.store.grants.push(Grant {
                grant_id: grant_id.clone(),
                client_id: session.client_id.clone(),
                client_name: session.client_name.clone(),
                created_at: now(),
            });
        }
        let grant_id = self
            .store
            .grants
            .iter()
            .find(|grant| grant.client_id == session.client_id)
            .map(|grant| grant.grant_id.clone())
            .unwrap_or(grant_id);
        let code = random_token()?;
        self.store.codes.push(AuthCode {
            code_hash: hash_hex(&code),
            client_id: session.client_id.clone(),
            redirect_uri: session.redirect_uri.clone(),
            challenge: session.challenge.clone(),
            expires_at: now() + CODE_TTL_SECS,
            grant_id,
        });
        if let Some(live) = self.sessions.get_mut(key) {
            live.status = SessionStatus::Approved;
            live.auth_code = Some(code);
        }
        Ok(())
    }

    fn issue_tokens(&mut self, client_id: &str, grant_id: &str) -> Result<TokenResponse> {
        let access = random_token()?;
        let refresh = random_token()?;
        self.store.tokens.push(TokenRecord {
            token_hash: hash_hex(&access),
            kind: TokenKind::Access,
            client_id: client_id.to_owned(),
            grant_id: grant_id.to_owned(),
            expires_at: now() + ACCESS_TTL_SECS,
        });
        self.store.tokens.push(TokenRecord {
            token_hash: hash_hex(&refresh),
            kind: TokenKind::Refresh,
            client_id: client_id.to_owned(),
            grant_id: grant_id.to_owned(),
            expires_at: now() + REFRESH_TTL_SECS,
        });
        self.persist()?;
        Ok(TokenResponse {
            access_token: access,
            token_type: "Bearer",
            expires_in: ACCESS_TTL_SECS,
            refresh_token: refresh,
            scope: "mcp",
        })
    }

    fn revoke_where(&mut self, predicate: impl Fn(&Grant) -> bool) {
        let grant_ids: Vec<String> = self
            .store
            .grants
            .iter()
            .filter(|grant| predicate(grant))
            .map(|grant| grant.grant_id.clone())
            .collect();
        self.store
            .grants
            .retain(|grant| !grant_ids.iter().any(|id| id == &grant.grant_id));
        self.store
            .tokens
            .retain(|token| !grant_ids.iter().any(|id| id == &token.grant_id));
        self.store.codes.retain(|code| {
            self.store
                .grants
                .iter()
                .any(|grant| grant.grant_id == code.grant_id)
        });
    }
}

pub fn validate_redirect_uri(value: &str) -> Result<()> {
    ensure!(
        !value.is_empty() && value.len() <= 2048 && !value.chars().any(char::is_control),
        "redirect_uri must be an absolute URL."
    );
    let url = Url::parse(value).context("redirect_uri must be an absolute URL.")?;
    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "redirect_uri must not include credentials."
    );
    ensure!(
        url.fragment().is_none(),
        "redirect_uri must not include a fragment."
    );
    let scheme = url.scheme();
    ensure!(
        valid_uri_scheme(scheme),
        "redirect_uri must be an absolute URL."
    );
    if DANGEROUS_REDIRECT_SCHEMES
        .iter()
        .any(|blocked| scheme.eq_ignore_ascii_case(blocked))
    {
        bail!("redirect_uri uses a blocked scheme.");
    }
    match scheme {
        "https" => {
            ensure!(url.host_str().is_some(), "redirect_uri host is required.");
            Ok(())
        }
        "http" => {
            ensure!(
                is_loopback_http_host(url.host_str().unwrap_or_default()),
                "HTTP redirect URIs are limited to loopback."
            );
            Ok(())
        }
        _ => Ok(()),
    }
}

fn valid_uri_scheme(scheme: &str) -> bool {
    let mut chars = scheme.chars();
    matches!(chars.next(), Some(first) if first.is_ascii_alphabetic())
        && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.'))
}

fn is_loopback_http_host(host: &str) -> bool {
    host == "127.0.0.1"
        || host.eq_ignore_ascii_case("localhost")
        || host == "::1"
        || host == "[::1]"
}

pub fn pkce_matches(verifier: &str, challenge: &str) -> bool {
    hashes_equal(&challenge_s256(verifier), challenge)
}

pub fn public_url_from_env() -> Result<Option<String>> {
    let Some(raw) = std::env::var("SOLAR_RELAY_MCP_PUBLIC_URL")
        .ok()
        .map(|value| value.trim().trim_end_matches('/').to_owned())
        .filter(|value| !value.is_empty())
    else {
        return Ok(None);
    };
    let url = Url::parse(&raw).context("SOLAR_RELAY_MCP_PUBLIC_URL must be an absolute URL.")?;
    ensure!(
        matches!(url.scheme(), "https" | "http")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none(),
        "SOLAR_RELAY_MCP_PUBLIC_URL must be an origin such as https://example.com."
    );
    Ok(Some(raw))
}

pub fn unpaired_authorize_page() -> String {
    r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Solar Relay MCP is not paired</title>
<style>
body { font-family: ui-sans-serif, system-ui, sans-serif; background: #10141a; color: #e8eef4; margin: 0; }
main { max-width: 32rem; margin: 12vh auto; padding: 1.5rem; }
h1 { font-size: 1.35rem; margin: 0 0 .75rem; }
p { line-height: 1.5; color: #c5d0da; }
</style>
</head>
<body>
<main>
<h1>MCP server is not paired with Solar</h1>
<p>This MCP server is not yet paired with Solar and must be paired in Solar first. Open Solar, go to Connections, and approve the MCP agent pairing request. After pairing finishes, start this client sign-in again. Each OAuth client then receives its own confirmation code.</p>
</main>
</body>
</html>"#
        .into()
}

pub fn approval_page(client_name: &str, code: &str, session_token: &str) -> String {
    let name = html_escape(client_name);
    let code = html_escape(code);
    let token = html_escape(session_token);
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Approve Solar Relay MCP</title>
<style>
body {{ font-family: ui-sans-serif, system-ui, sans-serif; background: #10141a; color: #e8eef4; margin: 0; }}
main {{ max-width: 32rem; margin: 12vh auto; padding: 1.5rem; }}
h1 {{ font-size: 1.35rem; margin: 0 0 .75rem; }}
p {{ line-height: 1.5; color: #c5d0da; }}
code {{ display: block; font-size: 1.6rem; letter-spacing: .12em; margin: 1.25rem 0; padding: 1rem; background: #1b232c; border-radius: .6rem; text-align: center; }}
.status {{ color: #9fb0bf; }}
</style>
</head>
<body>
<main>
<h1>Approve {name}</h1>
<p>Open Solar on your desktop or phone, go to <strong>Connections</strong>, match this confirmation code, and approve the request.</p>
<code id="code">{code}</code>
<p>Match this code in Solar before approving. A new approval is required for every client.</p>
<p class="status" id="status">Waiting for approval in Solar…</p>
</main>
<script>
const token = "{token}";
async function poll() {{
  try {{
    const response = await fetch("/oauth/session?token=" + encodeURIComponent(token), {{ cache: "no-store" }});
    const body = await response.json();
    if (body.redirect) {{ location.replace(body.redirect); return; }}
    if (body.status === "expired" || body.status === "denied") {{
      document.getElementById("status").textContent = "This request was denied or expired.";
      return;
    }}
  }} catch (error) {{}}
  setTimeout(poll, 1500);
}}
poll();
</script>
</body>
</html>"#
    )
}

fn load_store(data: &Path) -> Result<Store> {
    let path = data.join(STORE_FILE);
    if !path.exists() {
        return Ok(Store::default());
    }
    read_local_record(&path)
}

fn sanitize_name(value: &str) -> Result<String> {
    let name = value.trim();
    ensure!(
        !name.is_empty() && name.len() <= MAX_NAME && !name.chars().any(char::is_control),
        "Enter a client name on one line."
    );
    Ok(name.to_owned())
}

fn valid_challenge(value: &str) -> bool {
    (43..=128).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~'))
}

fn valid_verifier(value: &str) -> bool {
    valid_challenge(value)
}

fn confirmation_code() -> Result<String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|error| anyhow::anyhow!("random: {error}"))?;
    Ok(bytes
        .chunks(2)
        .map(|pair| format!("{:02X}{:02X}", pair[0], pair[1]))
        .collect::<Vec<_>>()
        .join("-"))
}

fn random_token() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| anyhow::anyhow!("random: {error}"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn hash_hex(value: &str) -> String {
    Sha256::digest(value.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn hashes_equal(left: &str, right: &str) -> bool {
    left.len() == right.len() && bool::from(left.as_bytes().ct_eq(right.as_bytes()))
}

fn codes_equal(left: &str, right: &str) -> bool {
    hashes_equal(&hash_hex(left.trim()), &hash_hex(right.trim()))
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn deny_redirect(session: &Session) -> String {
    append_query(
        &session.redirect_uri,
        &[("error", "access_denied"), ("state", &session.state)],
    )
}

fn append_query(base: &str, pairs: &[(&str, &str)]) -> String {
    let mut url =
        Url::parse(base).unwrap_or_else(|_| Url::parse("https://invalid.invalid").unwrap());
    {
        let mut query = url.query_pairs_mut();
        for (key, value) in pairs {
            query.append_pair(key, value);
        }
    }
    url.to_string()
}

fn html_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("Bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then_some(token)
}

pub fn challenge_s256(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_uri_allows_https_loopback_http_and_native_schemes() {
        assert!(validate_redirect_uri("https://client.example/callback").is_ok());
        assert!(validate_redirect_uri("http://127.0.0.1:9876/callback").is_ok());
        assert!(validate_redirect_uri("http://localhost:9876/callback").is_ok());
        assert!(validate_redirect_uri("http://[::1]:9876/callback").is_ok());
        assert!(validate_redirect_uri("cursor://anysphere.cursor-mcp/oauth/callback").is_ok());
        assert!(
            validate_redirect_uri("vscode://vscode.github-authentication/did-authenticate").is_ok()
        );
        assert!(validate_redirect_uri("claude://oauth/callback").is_ok());
        assert!(validate_redirect_uri("com.example.app:/oauth2redirect/example-provider").is_ok());
        assert!(validate_redirect_uri("http://example.com/callback").is_err());
        assert!(validate_redirect_uri("https://user:pass@client.example/callback").is_err());
        assert!(validate_redirect_uri("javascript:alert(1)").is_err());
        assert!(validate_redirect_uri("data:text/html,hi").is_err());
        assert!(validate_redirect_uri("vbscript:msgbox(1)").is_err());
        assert!(validate_redirect_uri("file:///tmp/callback").is_err());
        assert!(validate_redirect_uri("blob:https://client.example/1").is_err());
        assert!(validate_redirect_uri("about:blank").is_err());
        assert!(validate_redirect_uri("https://client.example/callback#frag").is_err());
        assert!(validate_redirect_uri("not a uri").is_err());
        assert!(validate_redirect_uri("://missing-scheme").is_err());
    }

    #[test]
    fn pkce_s256_accepts_only_the_matching_verifier() {
        let verifier = "a".repeat(43);
        let challenge = challenge_s256(&verifier);
        assert!(pkce_matches(&verifier, &challenge));
        assert!(!pkce_matches(&"b".repeat(43), &challenge));
    }

    #[tokio::test]
    async fn stores_token_hashes_instead_of_plaintext() {
        let directory = tempfile::tempdir().unwrap();
        let oauth =
            Oauth::open(directory.path().to_path_buf(), "https://mcp.example".into()).unwrap();
        let registered = oauth
            .register(RegisterRequest {
                redirect_uris: vec!["https://client.example/callback".into()],
                client_name: Some("Grok Bot".into()),
                token_endpoint_auth_method: Some("none".into()),
                grant_types: None,
                response_types: None,
            })
            .await
            .unwrap();
        let verifier = "v".repeat(43);
        let started = oauth
            .start_session(AuthorizeRequest {
                client_id: registered.client_id.clone(),
                redirect_uri: "https://client.example/callback".into(),
                state: "xyz".into(),
                challenge: challenge_s256(&verifier),
            })
            .await
            .unwrap();
        let pending = oauth.pending_approvals().await;
        oauth
            .decide(&pending[0].request_id, true, &started.confirmation_code)
            .await
            .unwrap();
        let view = oauth.session_view(&started.session_token).await;
        let redirect = view.redirect.expect("redirect");
        let code = Url::parse(&redirect)
            .unwrap()
            .query_pairs()
            .find(|(key, _)| key == "code")
            .unwrap()
            .1
            .into_owned();
        let tokens = oauth
            .exchange(TokenRequest {
                grant_type: Some("authorization_code".into()),
                code: Some(code.clone()),
                redirect_uri: Some("https://client.example/callback".into()),
                client_id: Some(registered.client_id.clone()),
                code_verifier: Some(verifier.clone()),
                refresh_token: None,
            })
            .await
            .unwrap();
        let stored = std::fs::read_to_string(directory.path().join(STORE_FILE)).unwrap();
        assert!(!stored.contains(&tokens.access_token));
        assert!(!stored.contains(&tokens.refresh_token));
        assert!(!stored.contains(&code));
        assert!(
            oauth
                .exchange(TokenRequest {
                    grant_type: Some("authorization_code".into()),
                    code: Some(code),
                    redirect_uri: Some("https://client.example/callback".into()),
                    client_id: Some(registered.client_id.clone()),
                    code_verifier: Some(verifier),
                    refresh_token: None,
                })
                .await
                .is_err()
        );
        oauth.revoke_client(&registered.client_id).await.unwrap();
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            format!("Bearer {}", tokens.access_token).parse().unwrap(),
        );
        assert!(!oauth.authorize_access(&headers).await);
    }

    #[tokio::test]
    async fn denied_oauth_sessions_do_not_issue_codes() {
        let directory = tempfile::tempdir().unwrap();
        let oauth =
            Oauth::open(directory.path().to_path_buf(), "https://mcp.example".into()).unwrap();
        let registered = oauth
            .register(RegisterRequest {
                redirect_uris: vec!["https://client.example/callback".into()],
                client_name: Some("Grok Bot".into()),
                token_endpoint_auth_method: Some("none".into()),
                grant_types: None,
                response_types: None,
            })
            .await
            .unwrap();
        let started = oauth
            .start_session(AuthorizeRequest {
                client_id: registered.client_id,
                redirect_uri: "https://client.example/callback".into(),
                state: "xyz".into(),
                challenge: challenge_s256(&"v".repeat(43)),
            })
            .await
            .unwrap();
        let pending = oauth.pending_approvals().await;
        oauth
            .decide(&pending[0].request_id, false, &started.confirmation_code)
            .await
            .unwrap();
        let view = oauth.session_view(&started.session_token).await;
        assert_eq!(view.status, "denied");
        assert!(view.redirect.unwrap().contains("error=access_denied"));
    }

    async fn register_named(oauth: &Oauth, name: &str) -> RegisterResponse {
        oauth
            .register(RegisterRequest {
                redirect_uris: vec!["https://client.example/callback".into()],
                client_name: Some(name.into()),
                token_endpoint_auth_method: Some("none".into()),
                grant_types: None,
                response_types: None,
            })
            .await
            .unwrap()
    }

    async fn approve_client(oauth: &Oauth, client_id: &str) -> StartedSession {
        let started = oauth
            .start_session(AuthorizeRequest {
                client_id: client_id.to_owned(),
                redirect_uri: "https://client.example/callback".into(),
                state: "xyz".into(),
                challenge: challenge_s256(&"v".repeat(43)),
            })
            .await
            .unwrap();
        let pending = oauth.pending_approvals().await;
        let request = pending
            .iter()
            .find(|item| item.client_id == client_id)
            .expect("pending approval");
        oauth
            .decide(&request.request_id, true, &started.confirmation_code)
            .await
            .unwrap();
        started
    }

    #[tokio::test]
    async fn each_authorize_session_has_its_own_confirmation_code() {
        let directory = tempfile::tempdir().unwrap();
        let oauth =
            Oauth::open(directory.path().to_path_buf(), "https://mcp.example".into()).unwrap();
        let first = register_named(&oauth, "First").await;
        let second = register_named(&oauth, "Second").await;
        let started_first = oauth
            .start_session(AuthorizeRequest {
                client_id: first.client_id.clone(),
                redirect_uri: "https://client.example/callback".into(),
                state: "one".into(),
                challenge: challenge_s256(&"v".repeat(43)),
            })
            .await
            .unwrap();
        let started_second = oauth
            .start_session(AuthorizeRequest {
                client_id: second.client_id.clone(),
                redirect_uri: "https://client.example/callback".into(),
                state: "two".into(),
                challenge: challenge_s256(&"w".repeat(43)),
            })
            .await
            .unwrap();
        assert_ne!(
            started_first.confirmation_code,
            started_second.confirmation_code
        );
        let pending = oauth.pending_approvals().await;
        assert_eq!(pending.len(), 2);
        let first_request = pending
            .iter()
            .find(|item| item.client_id == first.client_id)
            .unwrap();
        oauth
            .decide(
                &first_request.request_id,
                true,
                &started_first.confirmation_code,
            )
            .await
            .unwrap();
        assert_eq!(
            oauth
                .session_view(&started_first.session_token)
                .await
                .status,
            "approved"
        );
        assert_eq!(
            oauth
                .session_view(&started_second.session_token)
                .await
                .status,
            "pending"
        );
        assert!(
            oauth
                .decide(
                    &pending
                        .iter()
                        .find(|item| item.client_id == second.client_id)
                        .unwrap()
                        .request_id,
                    true,
                    &started_first.confirmation_code,
                )
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn registration_flood_cannot_starve_or_evict_approved_clients() {
        let directory = tempfile::tempdir().unwrap();
        let oauth =
            Oauth::open(directory.path().to_path_buf(), "https://mcp.example".into()).unwrap();
        let approved = register_named(&oauth, "Approved").await;
        approve_client(&oauth, &approved.client_id).await;
        for index in 0..MAX_CLIENTS + 8 {
            register_named(&oauth, &format!("Flood {index}")).await;
        }
        let late = register_named(&oauth, "Late legitimate").await;
        assert!(oauth.has_client(&approved.client_id).await);
        assert!(oauth.has_client(&late.client_id).await);
        assert!(oauth.client_count().await <= MAX_CLIENTS);
        assert!(
            oauth
                .grants()
                .await
                .iter()
                .any(|grant| grant.client_id == approved.client_id)
        );
    }

    #[tokio::test]
    async fn expired_unapproved_clients_are_purged_before_capacity_eviction() {
        let directory = tempfile::tempdir().unwrap();
        let oauth =
            Oauth::open(directory.path().to_path_buf(), "https://mcp.example".into()).unwrap();
        let stale = register_named(&oauth, "Stale").await;
        oauth
            .backdate_client(&stale.client_id, CLIENT_TTL_SECS + 5)
            .await;
        let fresh = register_named(&oauth, "Fresh").await;
        assert!(!oauth.has_client(&stale.client_id).await);
        assert!(oauth.has_client(&fresh.client_id).await);
    }

    #[tokio::test]
    async fn finished_and_expired_oauth_sessions_are_pruned() {
        let directory = tempfile::tempdir().unwrap();
        let oauth =
            Oauth::open(directory.path().to_path_buf(), "https://mcp.example".into()).unwrap();
        let registered = register_named(&oauth, "Grok Bot").await;
        let started = approve_client(&oauth, &registered.client_id).await;
        assert_eq!(oauth.session_count().await, 1);
        let view = oauth.session_view(&started.session_token).await;
        let redirect = view.redirect.expect("redirect");
        let code = Url::parse(&redirect)
            .unwrap()
            .query_pairs()
            .find(|(key, _)| key == "code")
            .unwrap()
            .1
            .into_owned();
        oauth
            .exchange(TokenRequest {
                grant_type: Some("authorization_code".into()),
                code: Some(code),
                redirect_uri: Some("https://client.example/callback".into()),
                client_id: Some(registered.client_id.clone()),
                code_verifier: Some("v".repeat(43)),
                refresh_token: None,
            })
            .await
            .unwrap();
        assert_eq!(oauth.session_count().await, 0);

        let expired = oauth
            .start_session(AuthorizeRequest {
                client_id: registered.client_id.clone(),
                redirect_uri: "https://client.example/callback".into(),
                state: "expired".into(),
                challenge: challenge_s256(&"v".repeat(43)),
            })
            .await
            .unwrap();
        oauth.expire_sessions().await;
        assert_eq!(
            oauth.session_view(&expired.session_token).await.status,
            "expired"
        );
        assert_eq!(oauth.session_count().await, 0);
    }
}
