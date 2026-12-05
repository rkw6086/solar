use anyhow::{Context, Result, bail, ensure};
use reqwest::{Method, Response, StatusCode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use solar_relay_protocol::{
    Ack, Envelope, HEADER_DEVICE, HEADER_NONCE, HEADER_SIGNATURE, HEADER_TIME, Identity, Inbox,
    MAX_ENVELOPE_BYTES, PublicDevice, Role, Roster,
};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use url::Url;

const RECORD_LIMIT: u64 = 1024 * 1024;
const ROSTER_LIMIT: u64 = 32 * 1024 * 1024;

#[derive(Debug)]
pub(crate) struct RelayStatus(pub(crate) StatusCode);

impl std::fmt::Display for RelayStatus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Relay returned HTTP {}", self.0.as_u16())
    }
}

impl std::error::Error for RelayStatus {}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Trust {
    pub(crate) audience: String,
    pub(crate) owner: PublicDevice,
}

pub(crate) fn canonical_url(value: &str, allow_http: bool) -> Result<String> {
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

pub(crate) fn claim_url(value: &str, allow_http: bool) -> Result<(String, String)> {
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

pub(crate) fn read_record<T: DeserializeOwned>(path: &Path) -> Result<T> {
    read_limited_record(path, RECORD_LIMIT)
}

fn read_limited_record<T: DeserializeOwned>(path: &Path, limit: u64) -> Result<T> {
    let mut bytes = Vec::new();
    let file = if path == Path::new("-") {
        io::stdin().lock().take(limit + 1).read_to_end(&mut bytes)?;
        None
    } else {
        Some(File::open(path).context("Cannot open the requested record")?)
    };
    if let Some(file) = file {
        file.take(limit + 1).read_to_end(&mut bytes)?;
    }
    ensure!(bytes.len() as u64 <= limit, "Record is too large");
    serde_json::from_slice(&bytes).context("Cannot read the Solar pairing record")
}

pub(crate) fn private_dir(path: &Path) -> Result<PathBuf> {
    fs::create_dir_all(path).context("Create the Solar Sprite data directory")?;
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_dir(),
        "Solar Sprite data must be in a real directory"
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

pub(crate) fn load_identity(data: &Path) -> Result<Identity> {
    let identity: Identity = read_record(&data.join("identity.json"))?;
    identity.validate()?;
    Ok(identity)
}

pub(crate) fn identity(data: &Path, role: Role) -> Result<Identity> {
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

pub(crate) fn read_trust(data: &Path) -> Result<Trust> {
    read_record(&data.join("relay.json"))
}

pub(crate) fn pin_trust(data: &Path, trust: &Trust, allow_http: bool) -> Result<()> {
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

pub(crate) fn learn_trust(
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

pub(crate) struct Relay {
    pub(crate) identity: Identity,
    pub(crate) audience: String,
    transport: String,
    client: reqwest::Client,
}

impl Relay {
    pub(crate) fn new(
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
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(35))
            .build()?;
        Ok(Self {
            identity,
            audience,
            transport,
            client,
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
        let response = request.send().await.context("Cannot reach Solar Relay")?;
        if !response.status().is_success() {
            return Err(RelayStatus(response.status()).into());
        }
        Ok(response)
    }

    async fn get<T: DeserializeOwned>(&self, path: &str, limit: usize) -> Result<T> {
        let mut response = self.request(Method::GET, path, Vec::new(), true).await?;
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

    pub(crate) async fn post<T: Serialize>(&self, path: &str, value: &T) -> Result<()> {
        let body = serde_json::to_vec(value)?;
        self.request(Method::POST, path, body, true).await?;
        Ok(())
    }

    pub(crate) async fn claim(&self, token: String) -> Result<()> {
        let body = serde_json::to_vec(&self.identity.claim(token, &self.audience)?)?;
        self.request(Method::POST, "/v1/claim", body, false).await?;
        Ok(())
    }

    pub(crate) async fn roster(&self, data: &Path, trust: &Trust) -> Result<Roster> {
        ensure!(
            self.audience == trust.audience,
            "Relay URL differs from the pinned owner record"
        );
        let roster: Roster = self.get("/v1/members", ROSTER_LIMIT as usize).await?;
        roster.verify(&trust.owner, &trust.audience)?;
        let path = data.join("roster.json");
        let lock_path = data.join("roster.lock");
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(lock_path)?;
        lock.lock()?;
        let mut changed = true;
        if path.exists() {
            let cached: Roster = read_limited_record(&path, ROSTER_LIMIT)?;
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
                    .context("Relay omitted a known owner-signed membership record")?;
                ensure!(
                    current.revision > previous.revision || current == previous,
                    "Relay returned an older or conflicting membership record"
                );
            }
            changed = cached != roster;
        }
        if changed {
            save_record(&path, &roster, true)?;
        }
        ensure!(
            active_device(&roster, &self.identity.public().id) == Some(self.identity.public()),
            "The Relay owner has not enrolled this device, or has revoked it"
        );
        Ok(roster)
    }

    pub(crate) async fn inbox(&self) -> Result<Vec<Envelope>> {
        let inbox: Inbox = self
            .get(
                "/v1/inbox?limit=4",
                MAX_ENVELOPE_BYTES.saturating_add(RECORD_LIMIT as usize),
            )
            .await?;
        Ok(inbox.messages)
    }

    pub(crate) async fn ack(&self, id: &str) -> Result<()> {
        self.post(
            "/v1/ack",
            &Ack {
                ids: vec![id.to_owned()],
            },
        )
        .await
    }
}

pub(crate) fn active_device<'a>(roster: &'a Roster, id: &str) -> Option<&'a PublicDevice> {
    if roster.owner.id == id {
        return Some(&roster.owner);
    }
    roster
        .members
        .iter()
        .find(|entry| entry.active && entry.device.id == id)
        .map(|entry| &entry.device)
}

pub(crate) fn next_revision(roster: &Roster, device: &PublicDevice) -> Result<u64> {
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
