mod browser_stream;
pub mod journal;
pub use browser_stream::{
    BrowserStream, BrowserStreamReceiver, BrowserStreamSender, MAX_BROWSER_FRAME,
};

use anyhow::{Context, Result, bail, ensure};
use reqwest::{Method, Response, StatusCode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use solar_relay_protocol::{
    Ack, Envelope, HEADER_DEVICE, HEADER_NONCE, HEADER_SIGNATURE, HEADER_TIME, Identity, Inbox,
    InboxBatch, MAX_ENVELOPE_BYTES, MAX_INBOX_WAIT_MS, Membership, PairingDiscovery,
    PairingRequest, PairingRequests, PairingResult, PublicDevice, Role, Roster,
};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};
use url::Url;

const RECORD_LIMIT: u64 = 1024 * 1024;
const ROSTER_LIMIT: u64 = 32 * 1024 * 1024;

#[derive(Debug)]
pub struct RelayStatus(pub StatusCode);

impl std::fmt::Display for RelayStatus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Relay returned HTTP {}", self.0.as_u16())
    }
}

impl std::error::Error for RelayStatus {}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Trust {
    pub audience: String,
    pub owner: PublicDevice,
}

pub fn canonical_url(value: &str, allow_http: bool) -> Result<String> {
    let url = Url::parse(value).context("Enter a valid Solar Relay URL")?;
    ensure!(
        (url.scheme() == "https" || (allow_http && url.scheme() == "http"))
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "Use an HTTPS Relay URL without credentials, query, or fragment (HTTP requires explicit opt-in)."
    );
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

pub fn claim_url(value: &str, allow_http: bool) -> Result<(String, String)> {
    let mut url = Url::parse(value).context("Enter a valid Relay setup link")?;
    let token = url
        .fragment()
        .and_then(|fragment| fragment.strip_prefix("claim="))
        .filter(|token| !token.is_empty())
        .context("The setup link is missing its claim token")?
        .to_owned();
    url.set_fragment(None);
    let base = url
        .path()
        .strip_suffix("/setup")
        .context("The setup link must end in /setup before the #claim fragment")?
        .to_owned();
    url.set_path(&base);
    Ok((canonical_url(url.as_str(), allow_http)?, token))
}

pub fn read_record<T: DeserializeOwned>(path: &Path) -> Result<T> {
    if path == Path::new("-") {
        return read_limited_record(io::stdin().lock(), RECORD_LIMIT);
    }
    read_limited_record(
        File::open(path).context("Cannot open the requested record")?,
        RECORD_LIMIT,
    )
}

pub fn read_local_record<T: DeserializeOwned>(path: &Path) -> Result<T> {
    read_limited_record(open_local_record(path)?, RECORD_LIMIT)
}

fn open_local_record(path: &Path) -> Result<File> {
    ensure!(
        fs::symlink_metadata(path)?.is_file(),
        "Solar pairing data must be stored in a regular file"
    );
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    ensure!(
        file.metadata()?.is_file(),
        "Solar pairing data must be stored in a regular file"
    );
    Ok(file)
}

fn read_limited_record<T: DeserializeOwned>(file: impl Read, limit: u64) -> Result<T> {
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "Record is too large");
    serde_json::from_slice(&bytes).context("Cannot read the Solar pairing record")
}

pub fn private_dir(path: &Path) -> Result<PathBuf> {
    fs::create_dir_all(path).context("Create the Solar Orbit data directory")?;
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_dir(),
        "Solar Orbit data must be in a real directory"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(path.canonicalize()?)
}

fn private_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

#[cfg(any(target_os = "android", all(test, unix)))]
fn rename_record_once(temporary: &Path, path: &Path, parent: &Path) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;

    // Android blocks hard links in app storage. Serialize first writes and
    // publish the complete record with a same-directory rename.
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(parent.join(".record-create.lock"))?;
    ensure!(
        lock.metadata()?.is_file(),
        "The Relay record lock must be a regular file"
    );
    lock.lock()?;

    match fs::symlink_metadata(path) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::rename(temporary, path)?;
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

// Publish only complete records. Exclusive mode preserves the first identity
// or owner pin if a provisioning command races another process.
fn save_record<T: Serialize>(path: &Path, value: &T, replace: bool) -> Result<()> {
    let parent = path
        .parent()
        .context("Private data directory is unavailable")?;
    let temporary = parent.join(format!(".solar-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut file = private_options().open(&temporary)?;
        serde_json::to_writer(&mut file, value)?;
        file.flush()?;
        file.sync_all()?;
        if replace {
            fs::rename(&temporary, path)?;
        } else {
            #[cfg(target_os = "android")]
            rename_record_once(&temporary, path, parent)?;
            #[cfg(not(target_os = "android"))]
            match fs::hard_link(&temporary, path) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error.into()),
            }
        }
        #[cfg(unix)]
        File::open(parent)?.sync_all()?;
        Ok(())
    })();
    let _ = fs::remove_file(temporary);
    result
}

pub fn write_local_record<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    save_record(path, value, true)
}

pub fn load_identity(data: &Path) -> Result<Identity> {
    let file = open_local_record(&data.join("identity.json"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    let identity: Identity = read_limited_record(file, RECORD_LIMIT)?;
    identity.validate()?;
    Ok(identity)
}

pub fn store_identity(data: &Path, identity: &Identity) -> Result<()> {
    identity.validate()?;
    save_record(&data.join("identity.json"), identity, false)?;
    ensure!(
        load_identity(data)?.public() == identity.public(),
        "This data directory already contains a different Solar identity"
    );
    Ok(())
}

pub fn identity(data: &Path, role: Role) -> Result<Identity> {
    let path = data.join("identity.json");
    if !path.exists() {
        save_record(&path, &Identity::generate(role), false)?;
    }
    let identity = load_identity(data)?;
    ensure!(
        identity.public().role == role,
        "This data directory already belongs to a different Solar device role"
    );
    Ok(identity)
}

pub fn read_trust(data: &Path) -> Result<Trust> {
    read_local_record(&data.join("relay.json"))
}

pub fn pin_trust(data: &Path, trust: &Trust, allow_http: bool) -> Result<()> {
    ensure!(
        trust.owner.role == Role::Owner,
        "Pairing requires the Relay owner's public identity"
    );
    trust.owner.validate()?;
    ensure!(
        canonical_url(&trust.audience, allow_http)? == trust.audience,
        "The pairing record does not contain a canonical Relay URL"
    );
    save_record(&data.join("relay.json"), trust, false)?;
    let actual = read_trust(data)?;
    ensure!(
        actual.audience == trust.audience && actual.owner == trust.owner,
        "The existing owner pin or Relay URL differs from this pairing record"
    );
    Ok(())
}

pub fn learn_trust(
    data: &Path,
    configured: Option<&Path>,
    allow_http: bool,
) -> Result<Option<Trust>> {
    if let Some(path) = configured {
        let trust = read_record(path)?;
        pin_trust(data, &trust, allow_http)?;
    }
    if data.join("relay.json").exists() {
        Ok(Some(read_trust(data)?))
    } else {
        Ok(None)
    }
}

pub struct Relay {
    pub identity: Identity,
    pub audience: String,
    transport: String,
    client: reqwest::Client,
    missing_inbox: Mutex<Option<Instant>>,
    missing_members: Mutex<Option<Instant>>,
}

pub struct VerifiedInbox {
    pub messages: Vec<Envelope>,
    pub roster: Option<Roster>,
    pub supports_wait: bool,
}

pub const INBOX_PAGE_SIZE: usize = 16;

impl Relay {
    pub fn new(
        identity: Identity,
        audience: String,
        transport: Option<&str>,
        allow_http: bool,
    ) -> Result<Self> {
        let audience = canonical_url(&audience, allow_http)?;
        let transport = transport
            .map(|value| canonical_url(value, allow_http))
            .transpose()?
            .unwrap_or_else(|| audience.clone());
        let client = http_client()?;
        Ok(Self {
            identity,
            audience,
            transport,
            client,
            missing_inbox: Mutex::new(None),
            missing_members: Mutex::new(None),
        })
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Vec<u8>,
        signed: bool,
    ) -> Result<Response> {
        let mut request = self
            .client
            .request(method.clone(), format!("{}{path}", self.transport));
        if signed {
            let auth = self.identity.authorize(
                &self.audience,
                method.as_str(),
                path,
                &body,
                chrono::Utc::now().timestamp(),
            );
            request = request
                .header(HEADER_DEVICE, auth.device)
                .header(HEADER_TIME, auth.time)
                .header(HEADER_NONCE, auth.nonce)
                .header(HEADER_SIGNATURE, auth.signature);
        }
        if !body.is_empty() {
            request = request
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body);
        }
        checked_response(request).await
    }

    async fn get<T: DeserializeOwned>(&self, path: &str, limit: usize) -> Result<T> {
        decode_response(
            self.request(Method::GET, path, Vec::new(), true).await?,
            limit,
        )
        .await
    }

    // Older Relays lack one or both of these routes. Avoid an extra 404 for
    // every poll while still discovering an upgrade without restarting Solar.
    async fn optional_get<T: DeserializeOwned>(
        &self,
        path: &str,
        limit: usize,
        missing_since: &Mutex<Option<Instant>>,
    ) -> Result<Option<T>> {
        if missing_since
            .lock()
            .is_ok_and(|since| since.is_some_and(|time| time.elapsed() < Duration::from_secs(60)))
        {
            return Ok(None);
        }
        match self.get(path, limit).await {
            Ok(reply) => Ok(Some(reply)),
            Err(error) if unsupported_route(&error) => {
                if let Ok(mut since) = missing_since.lock() {
                    *since = Some(Instant::now());
                }
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub async fn post<T: Serialize>(&self, path: &str, value: &T) -> Result<()> {
        let body = serde_json::to_vec(value)?;
        self.request(Method::POST, path, body, true).await?;
        Ok(())
    }

    pub async fn claim(&self, token: String) -> Result<()> {
        let body = serde_json::to_vec(&self.identity.claim(token, &self.audience)?)?;
        self.request(Method::POST, "/v1/claim", body, false).await?;
        Ok(())
    }

    pub async fn discover(audience: &str) -> Result<PairingDiscovery> {
        Self::discover_with(audience, false).await
    }

    pub async fn discover_with(audience: &str, allow_http: bool) -> Result<PairingDiscovery> {
        let audience = canonical_url(audience, allow_http)?;
        let request = http_client()?.get(format!("{audience}/v1/pairing"));
        decode_response(checked_response(request).await?, RECORD_LIMIT as usize).await
    }

    pub async fn request_pairing(&self, request: &PairingRequest) -> Result<()> {
        match self.post("/v2/pairing/requests", request).await {
            Err(error) if unsupported_route(&error) => {
                self.post("/v1/pairing/requests", request).await
            }
            result => result,
        }
    }

    pub async fn pairing_requests(&self) -> Result<PairingRequests> {
        let path = if self.identity.public().role == Role::Owner {
            "/v1/pairing/requests"
        } else {
            "/v2/pairing/requests"
        };
        self.get(path, RECORD_LIMIT as usize).await
    }

    pub async fn pairing_result(&self, id: &str) -> Result<PairingResult> {
        match self
            .get(&pairing_path(id, true)?, ROSTER_LIMIT as usize)
            .await
        {
            Err(error) if unsupported_route(&error) => {
                self.get(&pairing_path(id, false)?, RECORD_LIMIT as usize)
                    .await
            }
            result => result,
        }
    }

    pub async fn decide_pairing(&self, id: &str, membership: Option<&Membership>) -> Result<()> {
        let path = pairing_path(id, self.identity.public().role != Role::Owner)?;
        if let Some(membership) = membership {
            self.post(&format!("{path}/approve"), membership).await
        } else {
            self.request(Method::POST, &format!("{path}/reject"), Vec::new(), true)
                .await?;
            Ok(())
        }
    }

    pub async fn roster(&self, data: &Path, trust: &Trust) -> Result<Roster> {
        self.roster_and_pairing_support(data, trust)
            .await
            .map(|(roster, _)| roster)
    }

    pub async fn roster_and_pairing_support(
        &self,
        data: &Path,
        trust: &Trust,
    ) -> Result<(Roster, bool)> {
        ensure!(
            self.audience == trust.audience,
            "Relay URL differs from the pinned owner record"
        );
        let (roster, delegated): (Roster, bool) = match self
            .optional_get("/v2/members", ROSTER_LIMIT as usize, &self.missing_members)
            .await?
        {
            Some(roster) => (roster, true),
            None => (self.get("/v1/members", ROSTER_LIMIT as usize).await?, false),
        };
        self.verify_roster(data, trust, &roster, delegated)?;
        Ok((roster, delegated))
    }

    fn verify_roster(
        &self,
        data: &Path,
        trust: &Trust,
        roster: &Roster,
        delegated: bool,
    ) -> Result<()> {
        ensure!(
            self.audience == trust.audience,
            "Relay URL differs from the pinned owner record"
        );
        roster.verify(&trust.owner, &trust.audience)?;
        let legacy = data.join("roster.json");
        let versioned = data.join("roster-v2.json");
        let path = if delegated { &versioned } else { &legacy };
        let lock_path = data.join("roster.lock");
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(lock_path)?;
        lock.lock()?;
        let mut changed = true;
        for previous_path in [&legacy, &versioned] {
            if !previous_path.exists() {
                continue;
            }
            let cached: Roster =
                read_limited_record(open_local_record(previous_path)?, ROSTER_LIMIT)?;
            // The full incoming roster was just verified. Compare *both* caches
            // even when one matches, so upgrading never bypasses rollback checks.
            if &cached == roster {
                if previous_path == path {
                    changed = false;
                }
                continue;
            }
            cached.verify(&trust.owner, &trust.audience)?;
            let current_by_device: std::collections::HashMap<_, _> = roster
                .members
                .iter()
                .map(|entry| (entry.device.id.as_str(), entry))
                .collect();
            for previous in &cached.members {
                let current = current_by_device
                    .get(previous.device.id.as_str())
                    .copied()
                    .context("Relay omitted a known signed membership record")?;
                ensure!(
                    current.revision > previous.revision || current == previous,
                    "Relay returned an older or conflicting membership record"
                );
            }
        }
        if changed {
            save_record(path, roster, true)?;
        }
        ensure!(
            active_device(roster, &self.identity.public().id) == Some(self.identity.public()),
            "The Relay owner has not enrolled this device, or has revoked it"
        );
        Ok(())
    }

    /// A nonempty batch must include fresh, verified membership before a
    /// caller can process any of its messages. Only a missing route may fall
    /// back to fetching membership separately, never an authentication error.
    pub async fn receive_inbox(
        &self,
        data: &Path,
        trust: &Trust,
        wait: Duration,
    ) -> Result<VerifiedInbox> {
        ensure!(
            self.audience == trust.audience,
            "Relay URL differs from the pinned owner record"
        );
        let ms = wait.as_millis().min(u128::from(MAX_INBOX_WAIT_MS));
        let path = format!("/v2/inbox?limit={INBOX_PAGE_SIZE}&waitMs={ms}");
        let max = MAX_ENVELOPE_BYTES.saturating_add(ROSTER_LIMIT as usize + RECORD_LIMIT as usize);
        if let Some(batch) = self.optional_get(&path, max, &self.missing_inbox).await? {
            return self.verify_batch(data, trust, batch);
        }
        let messages = self.inbox_page(INBOX_PAGE_SIZE).await?;
        let roster = if messages.is_empty() {
            None
        } else {
            Some(self.roster(data, trust).await?)
        };
        Ok(VerifiedInbox {
            messages,
            roster,
            supports_wait: false,
        })
    }

    fn verify_batch(&self, data: &Path, trust: &Trust, batch: InboxBatch) -> Result<VerifiedInbox> {
        ensure!(
            batch.messages.len() <= INBOX_PAGE_SIZE,
            "Relay returned too many messages"
        );
        ensure!(
            batch.messages.is_empty() || batch.roster.is_some(),
            "Relay omitted membership for queued mail"
        );
        if let Some(roster) = &batch.roster {
            self.verify_roster(data, trust, roster, true)?;
        }
        Ok(VerifiedInbox {
            messages: batch.messages,
            roster: batch.roster,
            supports_wait: true,
        })
    }

    pub async fn inbox(&self) -> Result<Vec<Envelope>> {
        self.inbox_page(4).await
    }

    async fn inbox_page(&self, limit: usize) -> Result<Vec<Envelope>> {
        let inbox: Inbox = self
            .get(
                &format!("/v1/inbox?limit={limit}"),
                MAX_ENVELOPE_BYTES.saturating_add(RECORD_LIMIT as usize),
            )
            .await?;
        ensure!(
            inbox.messages.len() <= limit,
            "Relay returned too many messages"
        );
        Ok(inbox.messages)
    }

    pub async fn ack(&self, id: &str) -> Result<()> {
        self.post(
            "/v1/ack",
            &Ack {
                ids: vec![id.to_owned()],
            },
        )
        .await
    }
}

fn http_client() -> Result<reqwest::Client> {
    Ok(http_client_builder()?.build()?)
}

fn http_client_builder() -> Result<reqwest::ClientBuilder> {
    let builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(35));
    // Reqwest's Android platform verifier requires a companion JNI bootstrap.
    // Use normal hostname and chain validation with the Mozilla public roots.
    #[cfg(target_os = "android")]
    let builder = builder.tls_certs_only(
        webpki_root_certs::TLS_SERVER_ROOT_CERTS
            .iter()
            .map(|cert| reqwest::Certificate::from_der(cert.as_ref()))
            .collect::<Result<Vec<_>, _>>()?,
    );
    Ok(builder)
}

async fn checked_response(request: reqwest::RequestBuilder) -> Result<Response> {
    let response = request.send().await.context("Cannot reach Solar Relay")?;
    if !response.status().is_success() {
        return Err(RelayStatus(response.status()).into());
    }
    Ok(response)
}

async fn decode_response<T: DeserializeOwned>(mut response: Response, limit: usize) -> Result<T> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len().saturating_add(chunk.len()) <= limit,
            "Relay response exceeded its size limit"
        );
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).context("Invalid Relay response")
}

fn pairing_path(id: &str, delegated: bool) -> Result<String> {
    let id = uuid::Uuid::parse_str(id).context("Invalid Relay pairing request ID")?;
    let version = if delegated { "v2" } else { "v1" };
    Ok(format!("/{version}/pairing/requests/{id}"))
}

fn unsupported_route(error: &anyhow::Error) -> bool {
    error.downcast_ref::<RelayStatus>().is_some_and(|status| {
        matches!(
            status.0,
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
        )
    })
}

pub fn active_device<'a>(roster: &'a Roster, id: &str) -> Option<&'a PublicDevice> {
    roster.active_device(id)
}

pub fn next_revision(roster: &Roster, device: &PublicDevice) -> Result<u64> {
    let Some(previous) = roster
        .members
        .iter()
        .find(|entry| entry.device.id == device.id)
    else {
        return Ok(1);
    };
    if &previous.device != device {
        bail!("An existing membership record has different keys or role");
    }
    previous
        .revision
        .checked_add(1)
        .context("Membership revision exhausted")
}

#[cfg(test)]
mod inbox_tests {
    use super::*;

    #[test]
    fn queued_mail_requires_fresh_membership_even_when_one_cache_matches() {
        let data = tempfile::tempdir().unwrap();
        let owner = Identity::generate(Role::Owner);
        let trust = Trust {
            audience: "https://relay.example.test".into(),
            owner: owner.public().clone(),
        };
        let relay = Relay::new(owner, trust.audience.clone(), None, false).unwrap();
        let peer = Identity::generate(Role::Client);
        let grant = |active, revision| Roster {
            owner: trust.owner.clone(),
            members: vec![
                relay
                    .identity
                    .membership(peer.public().clone(), active, revision, &trust.audience)
                    .unwrap(),
            ],
        };
        let mail = peer
            .seal(
                &trust.owner,
                &trust.audience,
                &solar_relay_protocol::Payload::Ping,
            )
            .unwrap();
        let receive = |roster| {
            relay.verify_batch(
                data.path(),
                &trust,
                InboxBatch {
                    messages: vec![mail.clone()],
                    roster,
                },
            )
        };
        let original = grant(true, 1);
        assert!(receive(None).is_err());
        let mut invalid = original.clone();
        invalid.members[0].revision += 1;
        assert!(receive(Some(invalid)).is_err());
        assert!(receive(Some(original.clone())).is_ok());
        assert!(receive(Some(original.clone())).is_ok());
        let revoked = grant(false, 2);
        save_record(&data.path().join("roster.json"), &revoked, true).unwrap();
        assert!(receive(Some(original.clone())).is_err());
        let fresh = receive(Some(revoked.clone())).unwrap();
        assert!(
            fresh
                .roster
                .unwrap()
                .active_device(&peer.public().id)
                .is_none()
        );
        assert!(receive(Some(original)).is_err());
        assert!(
            receive(Some(Roster {
                owner: trust.owner.clone(),
                members: vec![]
            }))
            .is_err()
        );
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        os::unix::fs::{PermissionsExt, symlink},
        sync::Barrier,
        thread,
    };

    #[test]
    fn rename_record_once_preserves_a_complete_first_record_under_contention() {
        const WRITERS: usize = 8;
        let directory = tempfile::tempdir().unwrap();
        let parent = directory.path();
        let record = parent.join("identity.json");
        let barrier = Barrier::new(WRITERS);
        let candidates: Vec<_> = (0..WRITERS)
            .map(|index| {
                let path = parent.join(format!("pending-{index}"));
                let mut file = private_options().open(&path).unwrap();
                serde_json::to_writer(&mut file, &index).unwrap();
                path
            })
            .collect();

        thread::scope(|scope| {
            let barrier = &barrier;
            let record = &record;
            let reads: Vec<_> = candidates
                .iter()
                .map(|candidate| {
                    scope.spawn(move || {
                        barrier.wait();
                        rename_record_once(candidate, record, parent).unwrap();
                        read_local_record::<usize>(record).unwrap()
                    })
                })
                .collect();
            let values: Vec<_> = reads.into_iter().map(|read| read.join().unwrap()).collect();
            let actual = read_local_record::<usize>(record).unwrap();
            assert!(values.into_iter().all(|value| value == actual));
        });

        let actual = read_local_record::<usize>(&record).unwrap();
        assert!(
            candidates
                .iter()
                .enumerate()
                .all(|(index, candidate)| candidate.exists() == (index != actual))
        );
        assert_eq!(
            fs::metadata(&record).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(parent.join(".record-create.lock"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    #[test]
    fn rename_record_once_does_not_follow_or_replace_symlinks() {
        let directory = tempfile::tempdir().unwrap();
        let parent = directory.path();
        let temporary = parent.join("pending");
        let record = parent.join("identity.json");
        let destination = parent.join("missing");
        fs::write(&temporary, b"1").unwrap();
        symlink(&destination, &record).unwrap();

        rename_record_once(&temporary, &record, parent).unwrap();
        assert_eq!(fs::read_link(&record).unwrap(), destination);
        assert!(read_local_record::<usize>(&record).is_err());
        assert!(!destination.exists());

        let lock = parent.join(".record-create.lock");
        fs::remove_file(&lock).unwrap();
        symlink(&destination, &lock).unwrap();
        assert!(rename_record_once(&temporary, &record, parent).is_err());
        assert!(!destination.exists());
    }
}
