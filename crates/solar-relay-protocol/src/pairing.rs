use std::fmt;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::{Host, Url};
use uuid::Uuid;

use crate::{
    Error, Identity, Membership, PublicDevice, REQUEST_CLOCK_SKEW_SECS, Role, decode_fixed,
    is_v4_id, signing_bytes, verify,
};

pub const PAIRING_REQUEST_TTL_SECS: i64 = 10 * 60;
const MAX_LINK_BYTES: usize = 2048;

/// The same HTTPS input can come from a camera scan, the clipboard, or a typed URL.
#[derive(Clone, PartialEq, Eq)]
pub enum PairingLink {
    Relay { audience: String },
    Claim { audience: String, token: String },
    Owner { audience: String, owner_id: String },
}

impl fmt::Debug for PairingLink {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Relay { audience } => formatter
                .debug_struct("Relay")
                .field("audience", audience)
                .finish(),
            Self::Claim { audience, .. } => formatter
                .debug_struct("Claim")
                .field("audience", audience)
                .finish_non_exhaustive(),
            Self::Owner { audience, owner_id } => formatter
                .debug_struct("Owner")
                .field("audience", audience)
                .field("owner_id", owner_id)
                .finish(),
        }
    }
}

impl PairingLink {
    /// HTTP may be enabled for loopback addresses during local development.
    pub fn parse(value: &str, allow_http_loopback: bool) -> Result<Self, Error> {
        let mut url = parse_url(value, allow_http_loopback)?;
        let fragment = url.fragment().map(str::to_owned);
        url.set_fragment(None);
        let trimmed = url.as_str().trim_end_matches('/');
        if let Some(fragment) = fragment {
            let audience = trimmed
                .strip_suffix("/setup")
                .ok_or(Error::InvalidPairingLink)?
                .trim_end_matches('/')
                .to_owned();
            if let Some(token) = fragment
                .strip_prefix("claim=")
                .filter(|token| valid_token(token))
            {
                return Ok(Self::Claim {
                    audience,
                    token: token.to_owned(),
                });
            }
            if let Some(owner_id) = fragment
                .strip_prefix("owner=")
                .filter(|id| valid_owner_id(id))
            {
                return Ok(Self::Owner {
                    audience,
                    owner_id: owner_id.to_owned(),
                });
            }
            return Err(Error::InvalidPairingLink);
        }
        let audience = trimmed
            .strip_suffix("/setup")
            .unwrap_or(trimmed)
            .trim_end_matches('/')
            .to_owned();
        Ok(Self::Relay { audience })
    }

    pub fn audience(&self) -> &str {
        match self {
            Self::Relay { audience }
            | Self::Claim { audience, .. }
            | Self::Owner { audience, .. } => audience,
        }
    }
}

pub fn claim_link(audience: &str, token: &str) -> Result<String, Error> {
    if !valid_token(token) {
        return Err(Error::InvalidPairingLink);
    }
    format_link(audience, "claim", token)
}

pub fn owner_link(audience: &str, owner_id: &str) -> Result<String, Error> {
    if !valid_owner_id(owner_id) {
        return Err(Error::InvalidPairingLink);
    }
    format_link(audience, "owner", owner_id)
}

fn format_link(audience: &str, kind: &str, value: &str) -> Result<String, Error> {
    let url = parse_url(audience, true)?;
    if url.fragment().is_some() {
        return Err(Error::InvalidPairingLink);
    }
    let link = format!(
        "{}/setup#{kind}={value}",
        url.as_str().trim_end_matches('/')
    );
    if link.len() > MAX_LINK_BYTES {
        return Err(Error::InvalidPairingLink);
    }
    Ok(link)
}

fn parse_url(value: &str, allow_http_loopback: bool) -> Result<Url, Error> {
    let value = value.trim();
    if value.len() > MAX_LINK_BYTES || value.contains('\\') || value.chars().any(char::is_control) {
        return Err(Error::InvalidPairingLink);
    }
    let url = Url::parse(value).map_err(|_| Error::InvalidPairingLink)?;
    let loopback = match url.host() {
        Some(Host::Domain(domain)) => domain == "localhost",
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    };
    if !(url.scheme() == "https" || (allow_http_loopback && url.scheme() == "http" && loopback))
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
    {
        return Err(Error::InvalidPairingLink);
    }
    Ok(url)
}

fn valid_token(token: &str) -> bool {
    token.len() <= 128
        && URL_SAFE_NO_PAD
            .decode(token)
            .is_ok_and(|bytes| bytes.len() >= 32)
}

fn valid_owner_id(owner_id: &str) -> bool {
    decode_fixed::<32>(owner_id).is_some()
}

pub fn valid_pairing_id(id: &str) -> bool {
    is_v4_id(id)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairingDiscovery {
    pub public_url: String,
    pub owner: Option<PublicDevice>,
}

impl PairingDiscovery {
    /// Validate the advertised URL and pin, when a trusted QR or link supplied one.
    pub fn verified_owner(
        &self,
        audience: &str,
        pinned_owner_id: Option<&str>,
    ) -> Result<Option<&PublicDevice>, Error> {
        if self.public_url != audience {
            return Err(Error::InvalidPairingLink);
        }
        if let Some(owner) = &self.owner {
            owner.validate()?;
            if owner.role != Role::Owner || pinned_owner_id.is_some_and(|id| id != owner.id) {
                return Err(Error::InvalidIdentity);
            }
        } else if pinned_owner_id.is_some() {
            return Err(Error::InvalidIdentity);
        }
        Ok(self.owner.as_ref())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairingRequest {
    pub id: String,
    pub owner_id: String,
    pub device: PublicDevice,
    pub expires_at: i64,
    pub proof: String,
}

impl Identity {
    pub fn pairing_request(
        &self,
        owner_id: &str,
        audience: &str,
        now: i64,
    ) -> Result<PairingRequest, Error> {
        if !matches!(self.public().role, Role::Client | Role::Agent) {
            return Err(Error::InvalidRole);
        }
        if !valid_owner_id(owner_id) {
            return Err(Error::InvalidPairingRequest);
        }
        self.validate()?;
        let mut request = PairingRequest {
            id: Uuid::new_v4().to_string(),
            owner_id: owner_id.to_owned(),
            device: self.public().clone(),
            expires_at: now.saturating_add(PAIRING_REQUEST_TTL_SECS),
            proof: String::new(),
        };
        request.proof = self.sign(&request.signing_bytes(audience));
        Ok(request)
    }
}

impl PairingRequest {
    /// Checks the applicant's persistent proof, independent of HTTP authentication.
    pub fn verify(&self, owner: &PublicDevice, audience: &str, now: i64) -> Result<(), Error> {
        if owner.role != Role::Owner || !matches!(self.device.role, Role::Client | Role::Agent) {
            return Err(Error::InvalidRole);
        }
        if !valid_pairing_id(&self.id) || self.owner_id != owner.id || self.device.id == owner.id {
            return Err(Error::InvalidPairingRequest);
        }
        let latest_expiry =
            now.saturating_add(PAIRING_REQUEST_TTL_SECS + REQUEST_CLOCK_SKEW_SECS as i64);
        if self.expires_at <= now || self.expires_at > latest_expiry {
            return Err(Error::StalePairingRequest);
        }
        owner.validate()?;
        self.device.validate()?;
        verify(&self.device, &self.signing_bytes(audience), &self.proof)
    }

    /// Display on both devices. A user must compare the full code before trusting an owner
    /// whose fingerprint was learned from discovery instead of a trusted QR or link.
    pub fn short_code(&self, audience: &str) -> String {
        code(audience, &self.id, &self.owner_id, &self.device.id)
    }

    fn signing_bytes(&self, audience: &str) -> Vec<u8> {
        let [id, verify_key, recipient, role] = self.device.signing_fields();
        signing_bytes(
            b"pairing-request",
            audience,
            &[
                self.id.as_bytes(),
                self.owner_id.as_bytes(),
                id,
                verify_key,
                recipient,
                role,
                &self.expires_at.to_be_bytes(),
            ],
        )
    }
}

/// Derive the display code independently using the owner's locally pinned public record.
pub fn pairing_code(audience: &str, owner: &PublicDevice, request: &PairingRequest) -> String {
    code(audience, &request.id, &owner.id, &request.device.id)
}

fn code(audience: &str, id: &str, owner_id: &str, client_id: &str) -> String {
    let digest = Sha256::digest(signing_bytes(
        b"pairing-code",
        audience,
        &[id.as_bytes(), owner_id.as_bytes(), client_id.as_bytes()],
    ));
    let (pairs, _) = digest[..8].as_chunks::<2>();
    pairs
        .iter()
        .map(|pair| format!("{:02X}{:02X}", pair[0], pair[1]))
        .collect::<Vec<_>>()
        .join("-")
}

pub type PendingPairing = PairingRequest;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairingRequests {
    pub requests: Vec<PendingPairing>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PairingStatus {
    Pending,
    Approved,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairingResult {
    pub owner: PublicDevice,
    pub expires_at: i64,
    pub status: PairingStatus,
    pub membership: Option<Membership>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issuer_chain: Vec<Membership>,
}

impl PairingResult {
    /// Validate the approval against the exact applicant and owner independently confirmed
    /// by the endpoint. A discovery response alone does not establish an owner pin.
    pub fn verify(
        &self,
        request: &PairingRequest,
        owner: &PublicDevice,
        audience: &str,
        now: i64,
    ) -> Result<Option<&Membership>, Error> {
        if &self.owner != owner || self.expires_at != request.expires_at {
            return Err(Error::InvalidPairingRequest);
        }
        request.verify(owner, audience, now)?;
        match (self.status, &self.membership) {
            (PairingStatus::Approved, Some(membership))
                if membership.active && membership.device == request.device =>
            {
                if let Some(delegation) = &membership.delegation {
                    if delegation.pairing_id != request.id {
                        return Err(Error::InvalidPairingRequest);
                    }
                    let roster = crate::Roster {
                        owner: owner.clone(),
                        members: std::iter::once(membership.clone())
                            .chain(self.issuer_chain.iter().cloned())
                            .collect(),
                    };
                    roster.verify(owner, audience)?;
                    if roster.active_issuer_chain(membership).as_deref()
                        != Some(self.issuer_chain.as_slice())
                    {
                        return Err(Error::InvalidPairingRequest);
                    }
                } else {
                    if !self.issuer_chain.is_empty() {
                        return Err(Error::InvalidPairingRequest);
                    }
                    membership.verify(owner, audience)?;
                }
                Ok(Some(membership))
            }
            (PairingStatus::Pending | PairingStatus::Rejected, None)
                if self.issuer_chain.is_empty() =>
            {
                Ok(None)
            }
            _ => Err(Error::InvalidPairingRequest),
        }
    }
}
