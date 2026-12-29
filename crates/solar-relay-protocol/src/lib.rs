//! Solar Relay v1 wire types and endpoint cryptography.
//!
//! The Relay routes signed envelopes using the visible device IDs. Only the destination
//! device has the hybrid ML-KEM-768/X25519 age key that can decrypt the payload. Ed25519
//! authenticates devices, membership certificates, envelopes, and HTTP requests.
//!
//! Wire fields use camelCase JSON. Keys, digests, signatures and file contents use unpadded
//! Base64URL, except the age recipient and identity strings, which use age's native encoding.
//! Signatures cover a binary frame beginning with `solar-relay-v1\0`. The purpose, the
//! canonical advertised Relay URL, and each signed field follow as a big-endian u64 length
//! followed by the field bytes. Integers use big-endian encoding and signed timestamps use
//! Unix seconds. This framing is independent of JSON serialization and object key order.

#![forbid(unsafe_code)]

use std::collections::HashSet;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::{Uuid, Variant, Version};
use zeroize::Zeroizing;

pub use legacy_sprite::{canonical_orbit_signal, unsupported_by_sprite_host};
pub use pairing::{
    PAIRING_REQUEST_TTL_SECS, PairingDiscovery, PairingLink, PairingRequest, PairingRequests,
    PairingResult, PairingStatus, PendingPairing, claim_link, owner_link, pairing_code,
    valid_pairing_id,
};
pub use payload::{
    AgentGrant, Attachment, ContainerBusyMode, ContainerSettings, ContainerSettingsUpdate,
    DISCOVERY_TTL_SECS, HostedOrbit, HostedTeam, MAX_STAND_IN_REASON_BYTES, Payload,
    RelayAttention, ResourceKind, STAND_IN_TIMEOUT_SECS, SecretAction, SecretChange, SecretCode,
    SecretContent, SecretKind, StandInDecision, StandInPolicy, StandInUpdate, TaskAction,
    TerminalAction, TerminalDirectory, TunnelKeys,
};

/// Transitional Sprite wire compatibility. Remove after Sprite-era hosts are gone.
mod legacy_sprite;
mod pairing;
mod payload;
mod secrets;

pub const HEADER_DEVICE: &str = "x-solar-device";
pub const HEADER_TIME: &str = "x-solar-time";
pub const HEADER_NONCE: &str = "x-solar-nonce";
pub const HEADER_SIGNATURE: &str = "x-solar-signature";
pub const REQUEST_CLOCK_SKEW_SECS: u64 = 120;
/// Serialized envelope request limit, including the encoded ciphertext.
pub const MAX_ENVELOPE_BYTES: usize = 24 * 1024 * 1024;
/// Aggregate raw attachment limit. Split larger uploads across multiple envelopes.
pub const MAX_ATTACHMENT_BYTES: usize = 20 * 1024 * 1024;

const MAX_ENCODED_CIPHERTEXT_BYTES: usize = MAX_ENVELOPE_BYTES - 1024;
const MAX_RECIPIENT_KEY_BYTES: usize = 2048;

#[derive(Debug, Error)]
pub enum Error {
    #[error("Invalid Relay device identity")]
    InvalidIdentity,
    #[error("Invalid Relay device role")]
    InvalidRole,
    #[error("Could not verify the Relay signature")]
    InvalidSignature,
    #[error("Invalid Relay roster")]
    InvalidRoster,
    #[error("Invalid Relay request authentication")]
    InvalidRequest,
    #[error("Relay request timestamp is outside the allowed window")]
    StaleRequest,
    #[error("Invalid Relay envelope")]
    InvalidEnvelope,
    #[error("Relay envelope belongs to a different recipient")]
    WrongRecipient,
    #[error("Relay envelope exceeds the message size limit")]
    EnvelopeTooLarge,
    #[error("Could not encrypt Relay payload")]
    Encryption,
    #[error("Could not decrypt Relay payload")]
    Decryption,
    #[error("Invalid Relay payload")]
    InvalidPayload,
    #[error("Enter an HTTPS Relay URL or a valid Solar pairing link")]
    InvalidPairingLink,
    #[error("Invalid Relay pairing request")]
    InvalidPairingRequest,
    #[error("Relay pairing request has expired or has an invalid expiry")]
    StalePairingRequest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Role {
    Owner,
    Client,
    Orbit,
    /// Limited Relay device used by the MCP sidecar. Never a full user device.
    Agent,
}

impl Role {
    fn as_bytes(self) -> &'static [u8] {
        match self {
            Self::Owner => b"owner",
            Self::Client => b"client",
            Self::Orbit => b"orbit",
            Self::Agent => b"agent",
        }
    }

    /// Desktop, phone, and owner devices that Solar treats as human operators.
    pub fn is_user(self) -> bool {
        matches!(self, Self::Owner | Self::Client)
    }

    pub fn is_agent(self) -> bool {
        matches!(self, Self::Agent)
    }

    pub fn is_orbit(self) -> bool {
        matches!(self, Self::Orbit)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PublicDevice {
    pub id: String,
    pub verify_key: String,
    pub recipient: String,
    pub role: Role,
}

impl PublicDevice {
    pub fn validate(&self) -> Result<(), Error> {
        self.verifying_key()?;
        self.encryption_recipient()?;
        Ok(())
    }

    fn verifying_key(&self) -> Result<VerifyingKey, Error> {
        if self.recipient.len() > MAX_RECIPIENT_KEY_BYTES {
            return Err(Error::InvalidIdentity);
        }
        let bytes = decode_fixed(&self.verify_key).ok_or(Error::InvalidIdentity)?;
        let key = VerifyingKey::from_bytes(&bytes).map_err(|_| Error::InvalidIdentity)?;
        if key.is_weak() || self.id != device_id(&key, &self.recipient, self.role) {
            return Err(Error::InvalidIdentity);
        }
        Ok(key)
    }

    fn encryption_recipient(&self) -> Result<age::pq::Recipient, Error> {
        if self.recipient.len() > MAX_RECIPIENT_KEY_BYTES {
            return Err(Error::InvalidIdentity);
        }
        let recipient: age::pq::Recipient =
            self.recipient.parse().map_err(|_| Error::InvalidIdentity)?;
        if recipient.to_string() != self.recipient {
            return Err(Error::InvalidIdentity);
        }
        Ok(recipient)
    }

    fn signing_fields(&self) -> [&[u8]; 4] {
        [
            self.id.as_bytes(),
            self.verify_key.as_bytes(),
            self.recipient.as_bytes(),
            self.role.as_bytes(),
        ]
    }
}

/// An endpoint's private keys. Serialized copies must be kept in private local storage.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Identity {
    public: PublicDevice,
    #[serde(with = "secrets::signing")]
    signing_secret: SigningKey,
    #[serde(with = "secrets::encryption")]
    encryption_secret: age::pq::Identity,
}

impl Identity {
    pub fn generate(role: Role) -> Self {
        let signing_secret = SigningKey::generate(&mut rand::rngs::OsRng);
        let verify_key = signing_secret.verifying_key();
        let encryption_secret = age::pq::Identity::generate();
        let recipient = encryption_secret.to_public().to_string();
        let public = PublicDevice {
            id: device_id(&verify_key, &recipient, role),
            verify_key: URL_SAFE_NO_PAD.encode(verify_key.as_bytes()),
            recipient,
            role,
        };
        Self {
            public,
            signing_secret,
            encryption_secret,
        }
    }

    pub fn public(&self) -> &PublicDevice {
        &self.public
    }

    pub fn validate(&self) -> Result<(), Error> {
        if self.public.verifying_key()? != self.signing_secret.verifying_key()
            || self.public.encryption_recipient()? != self.encryption_secret.to_public()
        {
            return Err(Error::InvalidIdentity);
        }
        Ok(())
    }

    pub fn claim(&self, token: String, audience: &str) -> Result<Claim, Error> {
        if self.public.role != Role::Owner {
            return Err(Error::InvalidRole);
        }
        self.validate()?;
        let mut claim = Claim {
            token,
            device: self.public.clone(),
            proof: String::new(),
        };
        claim.proof = self.sign(&claim.signing_bytes(audience));
        Ok(claim)
    }

    pub fn membership(
        &self,
        device: PublicDevice,
        active: bool,
        revision: u64,
        audience: &str,
    ) -> Result<Membership, Error> {
        self.validate()?;
        let mut membership = Membership {
            device,
            active,
            revision,
            signature: String::new(),
            delegation: None,
        };
        membership.validate_devices(&self.public)?;
        membership.signature = self.sign(&membership.signing_bytes(&self.public.id, audience));
        Ok(membership)
    }

    /// Sign an applicant approval using an already verified client membership.
    pub fn delegated_membership(
        &self,
        owner: &PublicDevice,
        issuer: &Membership,
        applicant: &PairingRequest,
        audience: &str,
        now: i64,
    ) -> Result<Membership, Error> {
        self.validate()?;
        applicant.verify(owner, audience, now)?;
        if !issuer.active || &issuer.device != self.public() || self.public.role != Role::Client {
            return Err(Error::InvalidRole);
        }
        let mut membership = Membership {
            device: applicant.device.clone(),
            active: true,
            revision: 1,
            signature: String::new(),
            delegation: Some(Delegation {
                issuer_id: issuer.device.id.clone(),
                issuer_revision: issuer.revision,
                pairing_id: applicant.id.clone(),
            }),
        };
        let delegation = membership.delegation.as_ref().ok_or(Error::InvalidRoster)?;
        membership.validate_delegation(owner, &issuer.device, delegation)?;
        membership.signature =
            self.sign(&membership.delegated_signing_bytes(owner, delegation, audience));
        Ok(membership)
    }

    pub fn authorize(
        &self,
        audience: &str,
        method: &str,
        path: &str,
        body: &[u8],
        time: i64,
    ) -> RequestAuth {
        let mut auth = RequestAuth {
            device: self.public.id.clone(),
            time,
            nonce: Uuid::new_v4().to_string(),
            signature: String::new(),
        };
        auth.signature = self.sign(&auth.signing_bytes(audience, method, path, body));
        auth
    }

    /// Encrypts to a recipient from the verified roster.
    pub fn seal(
        &self,
        to: &PublicDevice,
        audience: &str,
        payload: &Payload,
    ) -> Result<Envelope, Error> {
        self.seal_dialect(to, audience, payload, false)
    }

    /// Encrypts a payload for a peer that still speaks the pre-rename Sprite dialect.
    /// Signatures and encryption are the same as [`Self::seal`].
    pub fn seal_sprite(
        &self,
        to: &PublicDevice,
        audience: &str,
        payload: &Payload,
    ) -> Result<Envelope, Error> {
        self.seal_dialect(to, audience, payload, true)
    }

    fn seal_dialect(
        &self,
        to: &PublicDevice,
        audience: &str,
        payload: &Payload,
        sprite_dialect: bool,
    ) -> Result<Envelope, Error> {
        to.verifying_key()?;
        let recipient = to.encryption_recipient()?;
        let plaintext = Zeroizing::new(legacy_sprite::encode_payload(payload, sprite_dialect)?);
        if plaintext.len() > MAX_ENCODED_CIPHERTEXT_BYTES * 3 / 4 {
            return Err(Error::EnvelopeTooLarge);
        }
        let encrypted = age::encrypt(&recipient, &plaintext).map_err(|_| Error::Encryption)?;
        let mut envelope = Envelope {
            id: Uuid::new_v4().to_string(),
            from: self.public.id.clone(),
            to: to.id.clone(),
            ciphertext: URL_SAFE_NO_PAD.encode(encrypted),
            signature: String::new(),
        };
        envelope.validate_size()?;
        envelope.signature = self.sign(&envelope.signing_bytes(audience));
        Ok(envelope)
    }

    /// Verifies the envelope against the sender's certificate before decrypting it.
    pub fn open(
        &self,
        envelope: &Envelope,
        from: &PublicDevice,
        audience: &str,
    ) -> Result<Payload, Error> {
        self.open_dialect(envelope, from, audience)
            .map(|(payload, _)| payload)
    }

    /// Opens an envelope and reports whether the sender used the transitional
    /// Sprite dialect. Verification and decryption are unchanged.
    pub fn open_dialect(
        &self,
        envelope: &Envelope,
        from: &PublicDevice,
        audience: &str,
    ) -> Result<(Payload, bool), Error> {
        if self.public.id != envelope.to {
            return Err(Error::WrongRecipient);
        }
        envelope.verify(from, audience)?;
        let ciphertext = URL_SAFE_NO_PAD
            .decode(&envelope.ciphertext)
            .map_err(|_| Error::InvalidEnvelope)?;
        let plaintext = Zeroizing::new(
            age::decrypt(&self.encryption_secret, &ciphertext).map_err(|_| Error::Decryption)?,
        );
        legacy_sprite::decode_payload(&plaintext)
    }

    fn sign(&self, input: &[u8]) -> String {
        URL_SAFE_NO_PAD.encode(self.signing_secret.sign(input).to_bytes())
    }
}

/// Bootstrap request. Keep the single-use token out of logs.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Claim {
    pub token: String,
    pub device: PublicDevice,
    pub proof: String,
}

impl Claim {
    pub fn verify(&self, audience: &str) -> Result<(), Error> {
        if self.device.role != Role::Owner {
            return Err(Error::InvalidRole);
        }
        self.device.encryption_recipient()?;
        verify(&self.device, &self.signing_bytes(audience), &self.proof)
    }

    fn signing_bytes(&self, audience: &str) -> Vec<u8> {
        let token_hash = Sha256::digest(self.token.as_bytes());
        let [id, verify_key, recipient, role] = self.device.signing_fields();
        signing_bytes(
            b"claim",
            audience,
            &[&token_hash, id, verify_key, recipient, role],
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Membership {
    pub device: PublicDevice,
    pub active: bool,
    pub revision: u64,
    pub signature: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegation: Option<Delegation>,
}

/// A client approval is tied to both its signed request and its exact issuer grant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Delegation {
    pub issuer_id: String,
    pub issuer_revision: u64,
    pub pairing_id: String,
}

impl Membership {
    pub fn verify(&self, owner: &PublicDevice, audience: &str) -> Result<(), Error> {
        if self.delegation.is_some() {
            return Err(Error::InvalidRole);
        }
        self.validate_devices(owner)?;
        verify(
            owner,
            &self.signing_bytes(&owner.id, audience),
            &self.signature,
        )
    }

    pub fn verify_delegated(
        &self,
        owner: &PublicDevice,
        issuer: &PublicDevice,
        audience: &str,
    ) -> Result<(), Error> {
        let delegation = self.delegation.as_ref().ok_or(Error::InvalidRoster)?;
        self.validate_delegation(owner, issuer, delegation)?;
        verify(
            issuer,
            &self.delegated_signing_bytes(owner, delegation, audience),
            &self.signature,
        )
    }

    fn validate_delegation(
        &self,
        owner: &PublicDevice,
        issuer: &PublicDevice,
        delegation: &Delegation,
    ) -> Result<(), Error> {
        self.validate_devices(owner)?;
        if !self.active || self.device.role != Role::Client || issuer.role != Role::Client {
            return Err(Error::InvalidRole);
        }
        if issuer.id != delegation.issuer_id
            || self.device.id == issuer.id
            || delegation.issuer_revision == 0
            || self.revision != 1
            || !valid_pairing_id(&delegation.pairing_id)
        {
            return Err(Error::InvalidRoster);
        }
        Ok(())
    }

    fn delegated_signing_bytes(
        &self,
        owner: &PublicDevice,
        delegation: &Delegation,
        audience: &str,
    ) -> Vec<u8> {
        signing_bytes(
            b"delegated-membership",
            audience,
            &[
                &self.signing_bytes(&owner.id, audience),
                delegation.issuer_id.as_bytes(),
                &delegation.issuer_revision.to_be_bytes(),
                delegation.pairing_id.as_bytes(),
            ],
        )
    }

    fn validate_devices(&self, owner: &PublicDevice) -> Result<(), Error> {
        if owner.role != Role::Owner || self.device.role == Role::Owner {
            return Err(Error::InvalidRole);
        }
        if self.device.id == owner.id || self.revision == 0 {
            return Err(Error::InvalidRoster);
        }
        self.device.validate()
    }

    fn signing_bytes(&self, owner_id: &str, audience: &str) -> Vec<u8> {
        let [id, verify_key, recipient, role] = self.device.signing_fields();
        signing_bytes(
            b"membership",
            audience,
            &[
                owner_id.as_bytes(),
                id,
                verify_key,
                recipient,
                role,
                &[u8::from(self.active)],
                &self.revision.to_be_bytes(),
            ],
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Roster {
    pub owner: PublicDevice,
    pub members: Vec<Membership>,
}

impl Roster {
    /// Validates the presented certificates against an independently pinned owner key.
    /// The caller manages freshness and must use only active members when admitting traffic.
    pub fn verify(&self, owner: &PublicDevice, audience: &str) -> Result<(), Error> {
        if &self.owner != owner || owner.role != Role::Owner {
            return Err(Error::InvalidRoster);
        }
        owner.validate()?;
        let members = self.membership_by_id();
        if members.len() != self.members.len() {
            return Err(Error::InvalidRoster);
        }
        for member in &self.members {
            if let Some(delegation) = &member.delegation {
                let issuer = members
                    .get(delegation.issuer_id.as_str())
                    .ok_or(Error::InvalidRoster)?;
                if delegation.issuer_revision > issuer.revision {
                    return Err(Error::InvalidRoster);
                }
                member.verify_delegated(owner, &issuer.device, audience)?;
            } else {
                member.verify(owner, audience)?;
            }
        }
        let mut rooted = HashSet::new();
        for member in &self.members {
            let mut chain = HashSet::new();
            let mut current = member;
            loop {
                if rooted.contains(current.device.id.as_str()) {
                    break;
                }
                if !chain.insert(current.device.id.as_str()) {
                    return Err(Error::InvalidRoster);
                }
                let Some(delegation) = &current.delegation else {
                    break;
                };
                current = members[delegation.issuer_id.as_str()];
            }
            rooted.extend(chain);
        }
        Ok(())
    }

    pub fn active_device(&self, id: &str) -> Option<&PublicDevice> {
        if self.owner.id == id {
            return Some(&self.owner);
        }
        let member = self.members.iter().find(|member| member.device.id == id)?;
        self.walk_active_issuers(member, |_| {})
            .map(|_| &member.device)
    }

    pub fn active_members(&self) -> impl Iterator<Item = &Membership> {
        let members = self.membership_by_id();
        let mut known = std::collections::HashMap::new();
        let mut visited = HashSet::new();
        self.members.iter().filter(move |member| {
            let mut current = *member;
            let active = loop {
                let id = current.device.id.as_str();
                if let Some(active) = known.get(id) {
                    break *active;
                }
                if !visited.insert(id) || !current.active {
                    break false;
                }
                let Some(delegation) = &current.delegation else {
                    break true;
                };
                let Some(issuer) = linked_issuer(&members, delegation) else {
                    break false;
                };
                current = issuer;
            };
            known.extend(visited.drain().map(|id| (id, active)));
            active
        })
    }

    pub fn active_issuer_chain(&self, member: &Membership) -> Option<Vec<Membership>> {
        let mut chain = Vec::new();
        self.walk_active_issuers(member, |issuer| chain.push(issuer.clone()))?;
        Some(chain)
    }

    fn walk_active_issuers(
        &self,
        member: &Membership,
        mut visit: impl FnMut(&Membership),
    ) -> Option<()> {
        if member.delegation.is_none() {
            return member.active.then_some(());
        }
        let members = self.membership_by_id();
        let mut current = member;
        for _ in 0..=self.members.len() {
            if !current.active {
                return None;
            }
            let Some(delegation) = &current.delegation else {
                return Some(());
            };
            current = linked_issuer(&members, delegation)?;
            visit(current);
        }
        None
    }

    fn membership_by_id(&self) -> std::collections::HashMap<&str, &Membership> {
        self.members
            .iter()
            .map(|member| (member.device.id.as_str(), member))
            .collect()
    }
}

fn linked_issuer<'a>(
    members: &std::collections::HashMap<&str, &'a Membership>,
    delegation: &Delegation,
) -> Option<&'a Membership> {
    members
        .get(delegation.issuer_id.as_str())
        .copied()
        .filter(|issuer| {
            issuer.device.role == Role::Client && issuer.revision == delegation.issuer_revision
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestAuth {
    pub device: String,
    pub time: i64,
    pub nonce: String,
    pub signature: String,
}

impl RequestAuth {
    /// Authenticates a request. The server must reject reuse of the nonce for this device
    /// within the clock skew window, including requests dated ahead of server time.
    pub fn verify(
        &self,
        device: &PublicDevice,
        audience: &str,
        method: &str,
        path: &str,
        body: &[u8],
        now: i64,
    ) -> Result<(), Error> {
        if self.device != device.id || !is_v4_id(&self.nonce) {
            return Err(Error::InvalidRequest);
        }
        if self.time.abs_diff(now) > REQUEST_CLOCK_SKEW_SECS {
            return Err(Error::StaleRequest);
        }
        verify(
            device,
            &self.signing_bytes(audience, method, path, body),
            &self.signature,
        )
    }

    fn signing_bytes(&self, audience: &str, method: &str, path: &str, body: &[u8]) -> Vec<u8> {
        let body_hash = Sha256::digest(body);
        signing_bytes(
            b"request",
            audience,
            &[
                self.device.as_bytes(),
                &self.time.to_be_bytes(),
                self.nonce.as_bytes(),
                method.as_bytes(),
                path.as_bytes(),
                &body_hash,
            ],
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Envelope {
    pub id: String,
    pub from: String,
    pub to: String,
    pub ciphertext: String,
    pub signature: String,
}

impl Envelope {
    pub fn verify(&self, from: &PublicDevice, audience: &str) -> Result<(), Error> {
        self.validate_size()?;
        if self.from != from.id
            || !is_v4_id(&self.id)
            || decode_fixed::<32>(&self.to).is_none()
            || !valid_ciphertext(&self.ciphertext)
        {
            return Err(Error::InvalidEnvelope);
        }
        verify(from, &self.signing_bytes(audience), &self.signature)
    }

    fn validate_size(&self) -> Result<(), Error> {
        if self.ciphertext.len() > MAX_ENCODED_CIPHERTEXT_BYTES {
            return Err(Error::EnvelopeTooLarge);
        }
        Ok(())
    }

    fn signing_bytes(&self, audience: &str) -> Vec<u8> {
        let ciphertext_hash = Sha256::digest(self.ciphertext.as_bytes());
        signing_bytes(
            b"envelope",
            audience,
            &[
                self.id.as_bytes(),
                self.from.as_bytes(),
                self.to.as_bytes(),
                &ciphertext_hash,
            ],
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Inbox {
    pub messages: Vec<Envelope>,
}

/// The v2 inbox supplies membership certificates from the same transaction as
/// the mail. Empty polls omit them. Callers must verify them against their pin.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InboxBatch {
    pub messages: Vec<Envelope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roster: Option<Roster>,
}

pub const MAX_INBOX_WAIT_MS: u64 = 5_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Ack {
    pub ids: Vec<String>,
}

fn device_id(key: &VerifyingKey, recipient: &str, role: Role) -> String {
    let data = signing_bytes(
        b"device-id",
        "",
        &[key.as_bytes(), recipient.as_bytes(), role.as_bytes()],
    );
    URL_SAFE_NO_PAD.encode(Sha256::digest(data))
}

fn decode_fixed<const N: usize>(input: &str) -> Option<[u8; N]> {
    if input.len() != (N * 4).div_ceil(3) {
        return None;
    }
    let mut bytes = [0; N];
    let len = URL_SAFE_NO_PAD.decode_slice(input, &mut bytes).ok()?;
    (len == N).then_some(bytes)
}

fn is_v4_id(input: &str) -> bool {
    if input.len() != 36 {
        return false;
    }
    Uuid::parse_str(input).is_ok_and(|id| {
        id.get_variant() == Variant::RFC4122
            && id.get_version() == Some(Version::Random)
            && id.hyphenated().encode_lower(&mut Uuid::encode_buffer()) == input
    })
}

fn valid_ciphertext(input: &str) -> bool {
    let input = input.as_bytes();
    let Some(prefix) = input.get(..32) else {
        return false;
    };
    let mut decoded = [0; 24];
    let (_, suffix) = input.as_chunks::<4>();
    URL_SAFE_NO_PAD.decode_slice(prefix, &mut decoded).is_ok()
        && decoded.starts_with(b"age-encryption.org/v1\n")
        && URL_SAFE_NO_PAD.decode_slice(suffix, &mut [0; 3]).is_ok()
        && input
            .iter()
            .all(|&byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn verify(device: &PublicDevice, input: &[u8], signature: &str) -> Result<(), Error> {
    let signature = decode_fixed(signature).ok_or(Error::InvalidSignature)?;
    device
        .verifying_key()?
        .verify_strict(input, &Signature::from_bytes(&signature))
        .map_err(|_| Error::InvalidSignature)
}

// Stable across JSON implementations. Each field is length-prefixed by a big-endian u64.
fn signing_bytes(purpose: &[u8], audience: &str, fields: &[&[u8]]) -> Vec<u8> {
    let mut bytes = b"solar-relay-v1\0".to_vec();
    for field in [purpose, audience.as_bytes()]
        .into_iter()
        .chain(fields.iter().copied())
    {
        bytes.extend_from_slice(&(field.len() as u64).to_be_bytes());
        bytes.extend_from_slice(field);
    }
    bytes
}

#[cfg(test)]
mod tests;
