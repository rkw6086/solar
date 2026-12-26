//! Caller authentication for the MCP HTTP endpoints.
use anyhow::{Context, Result, bail, ensure};
use axum::http::{HeaderMap, header::AUTHORIZATION};
use sha2::{Digest, Sha256};
use std::{env, fs, net::SocketAddr};
use subtle::ConstantTimeEq;

const MIN_TOKEN_LEN: usize = 16;
const MAX_TOKEN_LEN: usize = 256;

#[derive(Clone, Debug, Default)]
pub struct Auth {
    token_digest: Option<[u8; 32]>,
}

impl Auth {
    pub fn from_token(token: Option<String>) -> Result<Self> {
        Ok(Self {
            token_digest: token
                .map(|value| validated_token(&value).map(|token| digest(&token)))
                .transpose()?,
        })
    }

    pub fn required(&self) -> bool {
        self.token_digest.is_some()
    }

    pub fn authorize(&self, headers: &HeaderMap) -> bool {
        let Some(expected) = self.token_digest.as_ref() else {
            return true;
        };
        bearer_token(headers).is_some_and(|supplied| bool::from(digest(supplied).ct_eq(expected)))
    }
}

pub fn load_auth() -> Result<Auth> {
    Auth::from_token(load_token()?)
}

pub fn load_token() -> Result<Option<String>> {
    let environment_token = env::var("SOLAR_RELAY_MCP_AUTH_TOKEN")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    let configured_path = env::var_os("SOLAR_RELAY_MCP_AUTH_TOKEN_FILE")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from);
    match (environment_token, configured_path) {
        (Some(_), Some(_)) => bail!("configure only one MCP auth token source"),
        (Some(token), None) => Ok(Some(validated_token(&token)?)),
        (None, Some(path)) => Ok(Some(validated_token(
            &fs::read_to_string(&path).context("read configured MCP auth token file")?,
        )?)),
        (None, None) => Ok(None),
    }
}

pub fn local_dev_enabled() -> bool {
    env::var("SOLAR_RELAY_MCP_LOCAL_DEV")
        .ok()
        .is_some_and(|value| matches!(value.trim(), "1" | "true" | "TRUE" | "yes" | "YES"))
}

pub fn enforce_auth_policy(
    listen: SocketAddr,
    auth: &Auth,
    oauth_enabled: bool,
    local_dev: bool,
) -> Result<()> {
    if auth.required() || oauth_enabled {
        return Ok(());
    }
    if local_dev && listen.ip().is_loopback() {
        return Ok(());
    }
    bail!(
        "Set SOLAR_RELAY_MCP_PUBLIC_URL for OAuth, or SOLAR_RELAY_MCP_AUTH_TOKEN / SOLAR_RELAY_MCP_AUTH_TOKEN_FILE. Unauthenticated /mcp is allowed only with SOLAR_RELAY_MCP_LOCAL_DEV=true on a loopback listen address."
    );
}

fn validated_token(raw: &str) -> Result<String> {
    let token = raw.trim();
    ensure!(
        (MIN_TOKEN_LEN..=MAX_TOKEN_LEN).contains(&token.len())
            && token.bytes().all(|byte| byte.is_ascii_graphic()),
        "MCP auth token must be {MIN_TOKEN_LEN} to {MAX_TOKEN_LEN} visible ASCII characters"
    );
    Ok(token.to_owned())
}

fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use std::net::{Ipv4Addr, Ipv6Addr};

    fn headers(value: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Some(value) = value {
            headers.insert(AUTHORIZATION, HeaderValue::from_str(value).unwrap());
        }
        headers
    }

    #[test]
    fn constant_time_bearer_match_accepts_only_the_configured_token() {
        let auth = Auth::from_token(Some("correct-horse-battery".into())).unwrap();
        assert!(auth.authorize(&headers(Some("Bearer correct-horse-battery"))));
        assert!(auth.authorize(&headers(Some("bearer correct-horse-battery"))));
        assert!(!auth.authorize(&headers(None)));
        assert!(!auth.authorize(&headers(Some("Bearer wrong-token-value"))));
        assert!(!auth.authorize(&headers(Some("Basic correct-horse-battery"))));
        assert!(!auth.authorize(&headers(Some("Bearer "))));
    }

    #[test]
    fn fail_closed_unless_token_or_explicit_loopback_dev() {
        let unauthenticated = Auth::from_token(None).unwrap();
        let authenticated = Auth::from_token(Some("correct-horse-battery".into())).unwrap();
        let public = SocketAddr::from((Ipv4Addr::UNSPECIFIED, 8081));
        let loopback = SocketAddr::from((Ipv4Addr::LOCALHOST, 8081));
        let loopback_v6 = SocketAddr::from((Ipv6Addr::LOCALHOST, 8081));

        assert!(enforce_auth_policy(public, &authenticated, false, false).is_ok());
        assert!(enforce_auth_policy(loopback, &authenticated, false, false).is_ok());
        assert!(enforce_auth_policy(public, &unauthenticated, false, false).is_err());
        assert!(enforce_auth_policy(loopback, &unauthenticated, false, false).is_err());
        assert!(enforce_auth_policy(public, &unauthenticated, false, true).is_err());
        assert!(enforce_auth_policy(loopback, &unauthenticated, false, true).is_ok());
        assert!(enforce_auth_policy(loopback_v6, &unauthenticated, false, true).is_ok());
        assert!(enforce_auth_policy(public, &unauthenticated, true, false).is_ok());
    }

    #[test]
    fn rejects_short_or_whitespace_tokens() {
        assert!(Auth::from_token(Some("too-short".into())).is_err());
        assert!(Auth::from_token(Some("has space token!!".into())).is_err());
        assert!(Auth::from_token(Some("correct-horse-battery".into())).is_ok());
    }
}
