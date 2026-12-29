//! Native Relay pairing is independent of the desktop agent engine.
use qrcode::{Color, QrCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use solar_relay_client::{
    Relay, RelayStatus, Trust, identity, load_identity, next_revision, pin_trust, private_dir,
    read_local_record, store_identity, write_local_record,
};
use solar_relay_protocol::{
    Identity, Membership, PairingLink, PairingRequest, PairingStatus, PublicDevice, Role,
    owner_link, pairing_code,
};
use std::{
    collections::HashSet,
    fs::{self, File},
    future::Future,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tauri::{State, WebviewWindow};
use tokio::sync::{Mutex, OwnedMutexGuard};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
const STATE_FILE: &str = "connection.json";

#[derive(Clone)]
pub(crate) struct RelayConnections {
    data_dir: PathBuf,
    operation: Arc<Mutex<()>>,
}

pub(crate) struct ConnectedRelay {
    pub(crate) data: PathBuf,
    pub(crate) relay: Relay,
    pub(crate) trust: Trust,
    state_path: PathBuf,
}

impl ConnectedRelay {
    pub(crate) fn is_legacy(&self) -> bool {
        self.state_path
            .file_name()
            .is_some_and(|name| name == STATE_FILE)
    }

    pub(crate) fn is_current(&self) -> bool {
        matches!(read_local_record(&self.state_path), Ok(SavedPairing::Connected { trust, role, device_id })
            if trust.audience == self.trust.audience && trust.owner == self.trust.owner
                && role == self.relay.identity.public().role
                && device_id == self.relay.identity.public().id)
            && self.data.join("identity.json").is_file()
    }
}

impl RelayConnections {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            operation: Arc::new(Mutex::new(())),
        }
    }

    pub(crate) async fn open(&self) -> Result<PairingStorage, String> {
        let operation = self.operation.clone().lock_owned().await;
        let data = private_dir(&self.data_dir).map_err(local_error)?;
        let lock = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(data.join("connection.lock"))
            .map_err(local_error)?;
        lock.try_lock().map_err(|_| {
            "Solar is already checking Relay pairing. Try again in a moment.".to_owned()
        })?;
        Ok(PairingStorage {
            state_path: data.join(STATE_FILE),
            data,
            _lock: lock,
            _operation: operation,
        })
    }

    #[cfg(feature = "desktop")]
    pub(crate) async fn verify_paired(&self, relay_id: &str) -> Result<bool, String> {
        self.verified_host(relay_id).await.map(|(legacy, _)| legacy)
    }

    #[cfg(feature = "desktop")]
    pub(crate) async fn verified_host(&self, relay_id: &str) -> Result<(bool, String), String> {
        let mut storage = self.open().await?;
        storage.select(Some(relay_id))?;
        let legacy = storage
            .state_path
            .file_name()
            .is_some_and(|name| name == STATE_FILE);
        let (_, _, relay) = paired_connection(&storage)?;
        Ok((legacy, relay.identity.public().id.clone()))
    }

    pub(crate) async fn connected_relays(
        &self,
        active: &HashSet<String>,
    ) -> Result<Vec<ConnectedRelay>, String> {
        let mut storage = self.open().await?;
        let paths = storage.paths()?;
        let mut connections = Vec::new();
        let mut failure = None;
        for path in paths {
            storage.state_path = path;
            match storage.connection(active) {
                Ok(Some(connection)) => connections.push(connection),
                Ok(None) => {}
                Err(error) => failure = Some(error),
            }
        }
        if connections.is_empty()
            && let Some(failure) = failure
        {
            return Err(failure);
        }
        Ok(connections)
    }

    #[cfg(test)]
    pub(crate) async fn fixture_connection(&self, relay: Relay, trust: Trust) -> ConnectedRelay {
        let storage = self.open().await.unwrap();
        let device = relay.identity.public();
        let data = storage
            .device_path(&trust.audience, device.role, Some(&device.id))
            .unwrap();
        store_identity(&data, &relay.identity).unwrap();
        pin_trust(&data, &trust, false).unwrap();
        storage
            .save(&SavedPairing::Connected {
                trust: trust.clone(),
                role: device.role,
                device_id: device.id.clone(),
            })
            .unwrap();
        ConnectedRelay {
            data,
            relay,
            trust,
            state_path: storage.data.join(STATE_FILE),
        }
    }
}

pub(crate) struct PairingStorage {
    data: PathBuf,
    state_path: PathBuf,
    // Serialize changes across windows and multiple instances of Solar.
    _lock: File,
    _operation: OwnedMutexGuard<()>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "camelCase", deny_unknown_fields)]
enum SavedPairing {
    Claiming {
        url: String,
    },
    Joining {
        url: String,
        request: PairingRequest,
        owner: PublicDevice,
        pinned: bool,
    },
    Connected {
        trust: Trust,
        role: Role,
        device_id: String,
    },
}

impl SavedPairing {
    fn url(&self) -> &str {
        match self {
            Self::Claiming { url } | Self::Joining { url, .. } => url,
            Self::Connected { trust, .. } => &trust.audience,
        }
    }
}

impl PairingStorage {
    fn profile_path(&self, url: &str) -> PathBuf {
        self.data.join(format!(
            "connection-{:x}.json",
            Sha256::digest(url.as_bytes())
        ))
    }

    fn paths(&self) -> Result<Vec<PathBuf>, String> {
        let mut profiles = Vec::new();
        for entry in fs::read_dir(&self.data).map_err(local_error)? {
            let entry = entry.map_err(local_error)?;
            if entry.file_name().to_str().is_some_and(|name| {
                name.strip_prefix("connection-")
                    .and_then(|suffix| suffix.strip_suffix(".json"))
                    .is_some_and(|key| {
                        key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit())
                    })
            }) {
                profiles.push(entry.path());
            }
        }
        profiles.sort();
        profiles.insert(0, self.data.join(STATE_FILE));
        Ok(profiles)
    }

    pub(crate) fn select(&mut self, url: Option<&str>) -> Result<(), String> {
        if let Some(url) = url {
            if !matches!(PairingLink::parse(url, false), Ok(PairingLink::Relay { audience }) if audience == url)
            {
                return Err("Select a saved Solar Relay.".into());
            }
            self.state_path = self.data.join(STATE_FILE);
            if self
                .load()
                .ok()
                .flatten()
                .is_none_or(|saved| saved.url() != url)
            {
                self.state_path = self.profile_path(url);
            }
        } else {
            for path in self.paths()? {
                self.state_path = path;
                if self.load().ok().flatten().is_some() {
                    return Ok(());
                }
            }
            self.state_path = self.data.join(STATE_FILE);
        }
        Ok(())
    }

    fn connection(&self, active: &HashSet<String>) -> Result<Option<ConnectedRelay>, String> {
        let Some(SavedPairing::Connected {
            trust,
            role,
            device_id,
        }) = self.load()?
        else {
            return Ok(None);
        };
        if active.contains(&trust.audience) {
            return Ok(None);
        }
        let (data, relay) = load_paired_device(self, &trust, role, &device_id)?;
        Ok(Some(ConnectedRelay {
            data,
            relay,
            trust,
            state_path: self.state_path.clone(),
        }))
    }

    fn load(&self) -> Result<Option<SavedPairing>, String> {
        match fs::symlink_metadata(&self.state_path) {
            Ok(_) => read_local_record(&self.state_path)
                .map(Some)
                .map_err(local_error),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(local_error(error)),
        }
    }

    fn save(&self, state: &SavedPairing) -> Result<(), String> {
        write_local_record(&self.state_path, state).map_err(local_error)
    }

    fn clear_attempt(&self) -> Result<(), String> {
        match self.load()? {
            Some(SavedPairing::Connected { .. }) => {
                Err("This device already has a verified Relay pairing.".into())
            }
            Some(_) => fs::remove_file(&self.state_path).map_err(local_error),
            None => Ok(()),
        }
    }

    fn device_path(
        &self,
        audience: &str,
        role: Role,
        device_id: Option<&str>,
    ) -> Result<PathBuf, String> {
        let audience_key = format!("{:x}", Sha256::digest(audience.as_bytes()));
        let directory = private_dir(&self.data.join(audience_key)).map_err(local_error)?;
        let role = match role {
            Role::Owner => "owner".to_owned(),
            Role::Client => format!(
                "client-{:x}",
                Sha256::digest(
                    device_id
                        .ok_or("Solar could not identify this Relay client.")?
                        .as_bytes()
                )
            ),
            Role::Orbit | Role::Agent => {
                return Err("Desktop Relay pairing needs a user device.".into());
            }
        };
        private_dir(&directory.join(role)).map_err(local_error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum ConnectionState {
    Unpaired,
    ClaimRequired,
    AwaitingApproval,
    ConfirmRequired,
    Connected,
    Unreachable,
    Rejected,
    Expired,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConnectionStatus {
    state: ConnectionState,
    paired: bool,
    can_approve_pairing: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    device_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    role: Option<Role>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl ConnectionStatus {
    fn unpaired() -> Self {
        Self {
            state: ConnectionState::Unpaired,
            paired: false,
            can_approve_pairing: false,
            url: None,
            device_id: None,
            role: None,
            code: None,
            error: None,
        }
    }

    fn for_url(state: ConnectionState, url: &str) -> Self {
        Self {
            state,
            paired: matches!(state, ConnectionState::Connected),
            url: Some(url.to_owned()),
            ..Self::unpaired()
        }
    }

    fn device(mut self, device: &PublicDevice) -> Self {
        self.device_id = Some(device.id.clone());
        self.role = Some(device.role);
        self
    }

    fn joining(state: ConnectionState, url: &str, request: &PairingRequest) -> Self {
        Self {
            code: Some(request.short_code(url)),
            ..Self::for_url(state, url).device(&request.device)
        }
    }

    fn unavailable(mut self, error: String) -> Self {
        self.state = ConnectionState::Unreachable;
        self.error = Some(error);
        self
    }

    fn connected(relay: &Relay, delegated: bool) -> Self {
        let device = relay.identity.public();
        let mut status = Self::for_url(ConnectionState::Connected, &relay.audience).device(device);
        status.can_approve_pairing =
            device.role == Role::Owner || (device.role == Role::Client && delegated);
        status
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ApprovalRequest {
    id: String,
    device_id: String,
    code: String,
    expires_at: i64,
    role: Role,
}

#[derive(Serialize)]
pub(crate) struct RelayProfile {
    id: String,
    url: String,
    name: String,
    paired: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    role: Option<Role>,
    state: ConnectionState,
}

pub(crate) fn relay_name(url: &str) -> String {
    url.strip_prefix("https://").unwrap_or(url).to_owned()
}

#[derive(Serialize)]
pub(crate) struct ApprovalRequests {
    requests: Vec<ApprovalRequest>,
}

#[derive(Serialize)]
pub(crate) struct PairingQr {
    link: String,
    width: usize,
    modules: Vec<bool>,
}

fn require_main(window: &WebviewWindow) -> Result<(), String> {
    if window.label() == "main" {
        Ok(())
    } else {
        Err("Open Solar’s main window to manage Relay pairing.".into())
    }
}

fn local_error(_: impl std::fmt::Display) -> String {
    "Solar could not read or save private Relay pairing data.".into()
}

fn network_error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

async fn request<T>(
    operation: impl Future<Output = anyhow::Result<T>>,
) -> Result<T, anyhow::Error> {
    tokio::time::timeout(REQUEST_TIMEOUT, operation)
        .await
        .map_err(|_| anyhow::anyhow!("Relay did not respond in time."))?
}

fn http_status(error: &anyhow::Error, statuses: &[reqwest::StatusCode]) -> bool {
    error
        .downcast_ref::<RelayStatus>()
        .is_some_and(|response| statuses.contains(&response.0))
}

fn correct_code(input: &str, expected: &str) -> bool {
    if input.len() > 64 {
        return false;
    }
    let clean = |value: &str| {
        value
            .chars()
            .filter(|c| *c != '-' && !c.is_ascii_whitespace())
            .map(|c| c.to_ascii_uppercase())
            .collect::<String>()
    };
    clean(input) == clean(expected)
}

async fn connect(
    storage: &PairingStorage,
    path: &Path,
    relay: &Relay,
    trust: Trust,
    membership: Option<&Membership>,
) -> Result<ConnectionStatus, String> {
    let (roster, delegated) = request(relay.roster_and_pairing_support(path, &trust))
        .await
        .map_err(network_error)?;
    if let Some(approved) = membership
        && !roster.members.iter().any(|member| {
            member.active
                && member.device == approved.device
                && (member.revision > approved.revision || member == approved)
        })
    {
        return Err(
            "Relay did not return the verified pairing approval in its device list.".into(),
        );
    }
    commit_connection(storage, path, relay, trust, delegated)
}

fn commit_connection(
    storage: &PairingStorage,
    path: &Path,
    relay: &Relay,
    trust: Trust,
    delegated: bool,
) -> Result<ConnectionStatus, String> {
    pin_trust(path, &trust, false).map_err(local_error)?;
    storage.save(&SavedPairing::Connected {
        trust,
        role: relay.identity.public().role,
        device_id: relay.identity.public().id.clone(),
    })?;
    Ok(ConnectionStatus::connected(relay, delegated))
}

async fn finish_join(
    storage: &PairingStorage,
    url: &str,
    pending: &PairingRequest,
    owner: &PublicDevice,
    pinned: bool,
    code: Option<&str>,
) -> Result<ConnectionStatus, String> {
    let now = chrono::Utc::now().timestamp();
    if pending.expires_at <= now {
        return Ok(ConnectionStatus::joining(
            ConnectionState::Expired,
            url,
            pending,
        ));
    }
    pending
        .verify(owner, url, now)
        .map_err(|_| "The saved pairing request could not be verified.".to_owned())?;
    let path = storage.device_path(url, Role::Client, Some(&pending.device.id))?;
    let identity = load_identity(&path).map_err(local_error)?;
    if identity.public() != &pending.device {
        return Err("The saved pairing request belongs to a different Solar device.".into());
    }
    let relay = Relay::new(identity, url.to_owned(), None, false).map_err(network_error)?;
    let result = match request(relay.pairing_result(&pending.id)).await {
        Ok(result) => result,
        Err(error) if http_status(&error, &[reqwest::StatusCode::NOT_FOUND]) => {
            // Recover a request that persisted before a failed upload.
            request(relay.request_pairing(pending))
                .await
                .map_err(network_error)?;
            return Ok(ConnectionStatus::joining(
                ConnectionState::AwaitingApproval,
                url,
                pending,
            ));
        }
        Err(error) if http_status(&error, &[reqwest::StatusCode::GONE]) => {
            return Ok(ConnectionStatus::joining(
                ConnectionState::Expired,
                url,
                pending,
            ));
        }
        Err(error) => {
            return Ok(
                ConnectionStatus::joining(ConnectionState::AwaitingApproval, url, pending)
                    .unavailable(network_error(error)),
            );
        }
    };
    let proof = result
        .verify(pending, owner, url, chrono::Utc::now().timestamp())
        .map_err(|_| "Relay returned a pairing response that could not be verified.".to_owned())?;
    match result.status {
        PairingStatus::Rejected => {
            return Ok(ConnectionStatus::joining(
                ConnectionState::Rejected,
                url,
                pending,
            ));
        }
        PairingStatus::Pending => {
            return Ok(ConnectionStatus::joining(
                ConnectionState::AwaitingApproval,
                url,
                pending,
            ));
        }
        PairingStatus::Approved => {}
    }
    if !pinned {
        let Some(code) = code else {
            return Ok(ConnectionStatus::joining(
                ConnectionState::ConfirmRequired,
                url,
                pending,
            ));
        };
        if !correct_code(code, &pending.short_code(url)) {
            return Err("The codes differ. Enter the full code shown on the paired device.".into());
        }
    }
    connect(
        storage,
        &path,
        &relay,
        Trust {
            audience: url.into(),
            owner: owner.clone(),
        },
        proof,
    )
    .await
}

async fn status(
    storage: &PairingStorage,
    saved: Option<SavedPairing>,
) -> Result<ConnectionStatus, String> {
    match saved {
        None => Ok(ConnectionStatus::unpaired()),
        Some(SavedPairing::Connected {
            trust,
            role,
            device_id,
        }) => {
            let (path, relay) = load_paired_device(storage, &trust, role, &device_id)?;
            Ok(
                match request(relay.roster_and_pairing_support(&path, &trust)).await {
                    Ok((_, delegated)) => ConnectionStatus::connected(&relay, delegated),
                    Err(error) => {
                        let mut status = ConnectionStatus::connected(&relay, false)
                            .unavailable(network_error(&error));
                        status.can_approve_pairing = false;
                        if http_status(&error, &[reqwest::StatusCode::UNAUTHORIZED]) {
                            status.paired = false;
                        }
                        status
                    }
                },
            )
        }
        Some(SavedPairing::Claiming { url }) => {
            let path = storage.device_path(&url, Role::Owner, None)?;
            let identity = load_identity(&path).map_err(local_error)?;
            let trust = Trust {
                audience: url.clone(),
                owner: identity.public().clone(),
            };
            let view = ConnectionStatus::for_url(ConnectionState::ClaimRequired, &url)
                .device(identity.public());
            let relay = Relay::new(identity, url, None, false).map_err(network_error)?;
            match request(relay.roster_and_pairing_support(&path, &trust)).await {
                Ok((_, delegated)) => commit_connection(storage, &path, &relay, trust, delegated),
                Err(error)
                    if http_status(
                        &error,
                        &[
                            reqwest::StatusCode::UNAUTHORIZED,
                            reqwest::StatusCode::NOT_FOUND,
                        ],
                    ) =>
                {
                    Ok(view)
                }
                Err(error) => Ok(view.unavailable(network_error(error))),
            }
        }
        Some(SavedPairing::Joining {
            url,
            request,
            owner,
            pinned,
        }) => finish_join(storage, &url, &request, &owner, pinned, None).await,
    }
}

async fn claim_owner(
    storage: &PairingStorage,
    url: String,
    token: String,
) -> Result<ConnectionStatus, String> {
    let path = storage.device_path(&url, Role::Owner, None)?;
    // Persist the key and its audience before consuming the one-time token.
    // A process interruption can recover the same owner with a signed roster read.
    let identity = identity(&path, Role::Owner).map_err(local_error)?;
    storage.save(&SavedPairing::Claiming { url: url.clone() })?;
    let trust = Trust {
        audience: url.clone(),
        owner: identity.public().clone(),
    };
    let relay = Relay::new(identity, url, None, false).map_err(network_error)?;
    if request(relay.roster(&path, &trust)).await.is_err()
        && let Err(error) = request(relay.claim(token)).await
    {
        // If the POST response was lost, the signature still proves ownership.
        if request(relay.roster(&path, &trust)).await.is_err() {
            if http_status(
                &error,
                &[
                    reqwest::StatusCode::UNAUTHORIZED,
                    reqwest::StatusCode::CONFLICT,
                ],
            ) {
                return Err("Relay declined this setup link. Check that it is current and that the Relay is unclaimed.".into());
            }
            return Err(network_error(error));
        }
    }
    connect(storage, &path, &relay, trust, None).await
}

async fn join_owner(
    storage: &PairingStorage,
    url: String,
    expected_owner: Option<String>,
) -> Result<ConnectionStatus, String> {
    let discovery = request(Relay::discover(&url))
        .await
        .map_err(network_error)?;
    let Some(owner) = discovery
        .verified_owner(&url, expected_owner.as_deref())
        .map_err(|_| {
            "The Relay did not match the URL or owner fingerprint in your pairing link.".to_owned()
        })?
        .cloned()
    else {
        return Ok(ConnectionStatus::for_url(
            ConnectionState::ClaimRequired,
            &url,
        ));
    };

    // Recover an initial claim if Solar was closed after the Relay accepted it
    // and before the local pairing state was committed.
    let owner_path = storage.device_path(&url, Role::Owner, None)?;
    if owner_path.join("identity.json").exists() {
        let owner_identity = load_identity(&owner_path).map_err(local_error)?;
        if owner_identity.public() == &owner {
            let trust = Trust {
                audience: url.clone(),
                owner,
            };
            let relay = Relay::new(owner_identity, url, None, false).map_err(network_error)?;
            return connect(storage, &owner_path, &relay, trust, None).await;
        }
    }

    let identity = Identity::generate(Role::Client);
    let path = storage.device_path(&url, Role::Client, Some(&identity.public().id))?;
    store_identity(&path, &identity).map_err(local_error)?;
    let pending = identity
        .pairing_request(&owner.id, &url, chrono::Utc::now().timestamp())
        .map_err(|_| "Solar could not create a signed pairing request.".to_owned())?;
    storage.save(&SavedPairing::Joining {
        url: url.clone(),
        request: pending.clone(),
        owner,
        pinned: expected_owner.is_some(),
    })?;
    let relay = Relay::new(identity, url.clone(), None, false).map_err(network_error)?;
    request(relay.request_pairing(&pending))
        .await
        .map_err(network_error)?;
    Ok(ConnectionStatus::joining(
        ConnectionState::AwaitingApproval,
        &url,
        &pending,
    ))
}

#[tauri::command]
pub(crate) async fn relay_connections(
    window: WebviewWindow,
    connections: State<'_, RelayConnections>,
) -> Result<Vec<RelayProfile>, String> {
    require_main(&window)?;
    let mut storage = connections.open().await?;
    let mut profiles = Vec::new();
    for path in storage.paths()? {
        storage.state_path = path;
        let Some(saved) = storage.load().ok().flatten() else {
            continue;
        };
        let url = saved.url().to_owned();
        if profiles
            .iter()
            .any(|profile: &RelayProfile| profile.id == url)
        {
            continue;
        }
        let (state, role) = match saved {
            SavedPairing::Claiming { .. } => (ConnectionState::ClaimRequired, None),
            SavedPairing::Joining { .. } => (ConnectionState::AwaitingApproval, None),
            SavedPairing::Connected { role, .. } => (ConnectionState::Connected, Some(role)),
        };
        profiles.push(RelayProfile {
            id: url.clone(),
            name: relay_name(&url),
            url,
            paired: state == ConnectionState::Connected,
            role,
            state,
        });
    }
    Ok(profiles)
}

#[tauri::command]
pub(crate) async fn relay_pair(
    window: WebviewWindow,
    connections: State<'_, RelayConnections>,
    url: String,
) -> Result<ConnectionStatus, String> {
    require_main(&window)?;
    let parsed = PairingLink::parse(&url, false)
        .map_err(|_| "Enter an HTTPS Solar Relay URL or a valid Solar pairing link.".to_owned())?;
    let mut storage = connections.open().await?;
    storage.select(Some(parsed.audience()))?;
    pair_input(&storage, &url).await
}

async fn pair_input(storage: &PairingStorage, input: &str) -> Result<ConnectionStatus, String> {
    let link = PairingLink::parse(input, false)
        .map_err(|_| "Enter an HTTPS Solar Relay URL or a valid Solar pairing link.".to_owned())?;
    let existing = storage.load()?;
    if let Some(saved) = &existing {
        if saved.url() != link.audience() {
            return Err(match saved {
                SavedPairing::Connected { .. } => {
                    "This Solar workspace is already paired to a different Relay."
                }
                _ => "Cancel the current pairing request before using another Relay URL.",
            }
            .into());
        }
        if matches!(saved, SavedPairing::Connected { .. }) {
            if let (PairingLink::Owner { owner_id, .. }, SavedPairing::Connected { trust, .. }) =
                (&link, saved)
                && owner_id != &trust.owner.id
            {
                return Err("That pairing link names a different Relay owner.".into());
            }
            return status(storage, existing).await;
        }
        if let SavedPairing::Joining { request, owner, .. } = saved
            && request.expires_at > chrono::Utc::now().timestamp()
        {
            if let PairingLink::Owner { owner_id, .. } = &link
                && owner_id != &owner.id
            {
                return Err("That pairing link names a different Relay owner.".into());
            }
            return status(storage, existing).await;
        }
    }
    match link {
        PairingLink::Claim { audience, token } => claim_owner(storage, audience, token).await,
        PairingLink::Relay { audience } => join_owner(storage, audience, None).await,
        PairingLink::Owner { audience, owner_id } => {
            join_owner(storage, audience, Some(owner_id)).await
        }
    }
}

#[tauri::command]
pub(crate) async fn relay_pairing_status(
    window: WebviewWindow,
    connections: State<'_, RelayConnections>,
    relay_id: Option<String>,
) -> Result<ConnectionStatus, String> {
    require_main(&window)?;
    if relay_id.as_deref() == Some("") {
        return Ok(ConnectionStatus::unpaired());
    }
    let mut storage = connections.open().await?;
    storage.select(relay_id.as_deref())?;
    status(&storage, storage.load()?).await
}

#[tauri::command]
pub(crate) async fn relay_confirm_pairing(
    window: WebviewWindow,
    connections: State<'_, RelayConnections>,
    code: String,
    relay_id: Option<String>,
) -> Result<ConnectionStatus, String> {
    require_main(&window)?;
    let mut storage = connections.open().await?;
    storage.select(relay_id.as_deref())?;
    let Some(SavedPairing::Joining {
        url,
        request,
        owner,
        pinned,
    }) = storage.load()?
    else {
        return Err("There is no active Relay pairing request to confirm.".into());
    };
    finish_join(&storage, &url, &request, &owner, pinned, Some(&code)).await
}

#[tauri::command]
pub(crate) async fn relay_cancel_pairing(
    window: WebviewWindow,
    connections: State<'_, RelayConnections>,
    relay_id: Option<String>,
) -> Result<ConnectionStatus, String> {
    require_main(&window)?;
    let mut storage = connections.open().await?;
    storage.select(relay_id.as_deref())?;
    storage.clear_attempt()?;
    Ok(ConnectionStatus::unpaired())
}

fn load_paired_device(
    storage: &PairingStorage,
    trust: &Trust,
    role: Role,
    device_id: &str,
) -> Result<(PathBuf, Relay), String> {
    let path = storage.device_path(&trust.audience, role, Some(device_id))?;
    let identity = load_identity(&path).map_err(local_error)?;
    if identity.public().id != device_id || identity.public().role != role {
        return Err("Solar’s saved Relay pairing belongs to a different device.".into());
    }
    if role == Role::Owner && identity.public() != &trust.owner {
        return Err("Solar’s saved Relay owner identity did not match.".into());
    }
    let pin = solar_relay_client::read_trust(&path).map_err(local_error)?;
    if pin.audience != trust.audience || pin.owner != trust.owner {
        return Err("Solar’s saved Relay owner differs from its private owner pin.".into());
    }
    let relay = Relay::new(identity, trust.audience.clone(), None, false).map_err(network_error)?;
    Ok((path, relay))
}

pub(crate) fn paired_connection_for_mcp(
    storage: &PairingStorage,
) -> Result<(PathBuf, Trust, Relay), String> {
    paired_connection(storage)
}

fn paired_connection(storage: &PairingStorage) -> Result<(PathBuf, Trust, Relay), String> {
    let Some(SavedPairing::Connected {
        trust,
        role,
        device_id,
    }) = storage.load()?
    else {
        return Err("Pair this device with the Relay before managing pairing.".into());
    };
    let (path, relay) = load_paired_device(storage, &trust, role, &device_id)?;
    Ok((path, trust, relay))
}

async fn pending_requests(relay: &Relay) -> Result<Vec<PairingRequest>, String> {
    request(relay.pairing_requests())
        .await
        .map(|result| result.requests)
        .map_err(|error| {
            if relay.identity.public().role == Role::Client
                && http_status(
                    &error,
                    &[
                        reqwest::StatusCode::NOT_FOUND,
                        reqwest::StatusCode::METHOD_NOT_ALLOWED,
                    ],
                )
            {
                "Update the Relay to approve requests from this device.".into()
            } else {
                network_error(error)
            }
        })
}

#[tauri::command]
pub(crate) async fn relay_pairing_requests(
    window: WebviewWindow,
    connections: State<'_, RelayConnections>,
    relay_id: Option<String>,
) -> Result<ApprovalRequests, String> {
    require_main(&window)?;
    let mut storage = connections.open().await?;
    storage.select(relay_id.as_deref())?;
    let (_, trust, relay) = paired_connection(&storage)?;
    let now = chrono::Utc::now().timestamp();
    let requests = pending_requests(&relay)
        .await?
        .into_iter()
        .filter(|entry| entry.verify(&trust.owner, &trust.audience, now).is_ok())
        .map(|entry| ApprovalRequest {
            code: pairing_code(&trust.audience, &trust.owner, &entry),
            id: entry.id,
            device_id: entry.device.id,
            expires_at: entry.expires_at,
            role: entry.device.role,
        })
        .collect();
    Ok(ApprovalRequests { requests })
}

#[tauri::command]
pub(crate) async fn relay_approve_pairing(
    window: WebviewWindow,
    connections: State<'_, RelayConnections>,
    remote: State<'_, crate::relay_remote::RelayRemote>,
    id: String,
    allow: bool,
    code: String,
    relay_id: Option<String>,
    continue_unknown: Option<bool>,
) -> Result<(), String> {
    require_main(&window)?;
    let mut storage = connections.open().await?;
    storage.select(relay_id.as_deref())?;
    if allow {
        let (_, trust, relay) = paired_connection(&storage)?;
        if let Some(pending) = pending_requests(&relay)
            .await?
            .into_iter()
            .find(|item| item.id == id)
        {
            remote
                .refuse_prerename_membership(
                    &trust.audience,
                    pending.device.role,
                    continue_unknown.unwrap_or(false),
                )
                .await?;
        }
    }
    decide_pairing(&storage, &id, allow, &code).await
}

async fn decide_pairing(
    storage: &PairingStorage,
    id: &str,
    allow: bool,
    code: &str,
) -> Result<(), String> {
    let (path, trust, relay) = paired_connection(storage)?;
    let pending = pending_requests(&relay)
        .await?
        .into_iter()
        .find(|item| item.id == id)
        .ok_or_else(|| "That Relay pairing request is no longer pending.".to_owned())?;
    pending
        .verify(
            &trust.owner,
            &trust.audience,
            chrono::Utc::now().timestamp(),
        )
        .map_err(|_| {
            "That Relay pairing request could not be verified or has expired.".to_owned()
        })?;
    if !correct_code(code, &pairing_code(&trust.audience, &trust.owner, &pending)) {
        return Err(
            "The pairing request changed. Refresh the requests and compare the new code.".into(),
        );
    }
    let membership = if allow {
        let (roster, delegated) = request(relay.roster_and_pairing_support(&path, &trust))
            .await
            .map_err(network_error)?;
        let device = relay.identity.public();
        let approval = if device.role == Role::Owner {
            let revision = next_revision(&roster, &pending.device).map_err(network_error)?;
            relay
                .identity
                .membership(pending.device, true, revision, &trust.audience)
        } else {
            if !delegated {
                return Err("Update the Relay to approve requests from this device.".into());
            }
            let issuer = roster
                .members
                .iter()
                .find(|entry| &entry.device == device)
                .ok_or("Solar could not verify this device’s pairing membership.")?;
            relay.identity.delegated_membership(
                &trust.owner,
                issuer,
                &pending,
                &trust.audience,
                chrono::Utc::now().timestamp(),
            )
        };
        Some(approval.map_err(|_| "Solar could not sign this pairing approval.".to_owned())?)
    } else {
        None
    };
    request(relay.decide_pairing(id, membership.as_ref()))
        .await
        .map_err(network_error)
}

#[tauri::command]
pub(crate) async fn relay_pairing_link(
    window: WebviewWindow,
    connections: State<'_, RelayConnections>,
    relay_id: Option<String>,
) -> Result<String, String> {
    require_main(&window)?;
    let mut storage = connections.open().await?;
    storage.select(relay_id.as_deref())?;
    pairing_link(&storage)
}

fn pairing_link(storage: &PairingStorage) -> Result<String, String> {
    let (_, trust, _) = paired_connection(storage)?;
    owner_link(&trust.audience, &trust.owner.id)
        .map_err(|_| "Solar could not build a trusted pairing link.".to_owned())
}

#[tauri::command]
pub(crate) async fn relay_pairing_qr(
    window: WebviewWindow,
    connections: State<'_, RelayConnections>,
    relay_id: Option<String>,
) -> Result<PairingQr, String> {
    let link = relay_pairing_link(window, connections, relay_id).await?;
    let qr = QrCode::new(link.as_bytes())
        .map_err(|_| "Solar could not encode the Relay pairing QR code.".to_owned())?;
    Ok(PairingQr {
        link,
        width: qr.width(),
        modules: qr
            .to_colors()
            .into_iter()
            .map(|color| color == Color::Dark)
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pairing_profiles_keep_separate_device_keys_and_preserve_legacy_pairing() {
        let root = tempfile::tempdir().unwrap();
        let connections = RelayConnections::new(root.path().join("relay"));
        let first = "https://first.example";
        let second = "https://second.example";
        let owner = Identity::generate(Role::Owner);
        let trust = Trust {
            audience: first.into(),
            owner: owner.public().clone(),
        };
        let legacy = connections
            .fixture_connection(Relay::new(owner, first.into(), None, false).unwrap(), trust)
            .await;
        let mut storage = connections.open().await.unwrap();
        storage.select(Some(second)).unwrap();
        assert!(storage.load().unwrap().is_none());
        let owner = Identity::generate(Role::Owner);
        let trust = Trust {
            audience: second.into(),
            owner: owner.public().clone(),
        };
        let id = owner.public().id.clone();
        let data = storage.device_path(second, Role::Owner, Some(&id)).unwrap();
        store_identity(&data, &owner).unwrap();
        pin_trust(&data, &trust, false).unwrap();
        storage
            .save(&SavedPairing::Connected {
                trust,
                role: Role::Owner,
                device_id: id,
            })
            .unwrap();
        drop(storage);
        let profiles = connections.connected_relays(&HashSet::new()).await.unwrap();
        assert_eq!(profiles.len(), 2);
        assert!(profiles[0].is_legacy());
        assert!(!profiles[1].is_legacy());
        assert_eq!(profiles[1].trust.audience, second);
        assert_ne!(profiles[0].data, profiles[1].data);
        assert!(legacy.is_current());
        let remaining = connections
            .connected_relays(&HashSet::from([first.into()]))
            .await
            .unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].trust.audience, second);
    }

    #[test]
    fn confirmation_requires_every_group_of_the_trusted_code() {
        let code = "1A2B-3C4D-5E6F-7890";
        assert!(correct_code("1a2b 3c4d 5e6f 7890", code));
        assert!(!correct_code("1A2B-3C4D-5E6F", code));
        assert!(!correct_code("1A2B-3C4D-5E6F-7980", code));
    }

    #[tokio::test]
    async fn abandoning_an_attempt_preserves_recoverable_and_verified_owner_keys() {
        let root = tempfile::tempdir().unwrap();
        let connections = RelayConnections::new(root.path().join("relay"));
        let storage = connections.open().await.unwrap();
        let audience = "https://relay.example";
        let directory = storage.device_path(audience, Role::Owner, None).unwrap();
        let owner = identity(&directory, Role::Owner).unwrap().public().clone();
        storage
            .save(&SavedPairing::Claiming {
                url: audience.into(),
            })
            .unwrap();
        storage.clear_attempt().unwrap();
        assert!(storage.load().unwrap().is_none());
        assert_eq!(load_identity(&directory).unwrap().public(), &owner);
        storage
            .save(&SavedPairing::Connected {
                trust: Trust {
                    audience: audience.into(),
                    owner: owner.clone(),
                },
                role: Role::Owner,
                device_id: owner.id.clone(),
            })
            .unwrap();
        assert!(storage.clear_attempt().is_err());
        assert!(matches!(
            storage.load().unwrap(),
            Some(SavedPairing::Connected { .. })
        ));
        assert_eq!(load_identity(&directory).unwrap().public(), &owner);
    }

    #[tokio::test]
    #[ignore = "requires a fresh loopback Relay with a trusted TLS certificate"]
    async fn native_pairing_verifies_recovery_comparison_codes_and_trusted_qr() {
        let audience = std::env::var("SOLAR_NATIVE_PAIRING_TEST_URL").unwrap();
        let fixture = url::Url::parse(&audience).unwrap();
        assert_eq!(fixture.scheme(), "https");
        assert!(matches!(
            fixture.host_str(),
            Some("localhost" | "127.0.0.1")
        ));
        let token_path = std::env::var_os("SOLAR_NATIVE_PAIRING_TEST_TOKEN_FILE").unwrap();
        let token = std::fs::read_to_string(token_path).unwrap();
        let root = tempfile::tempdir().unwrap();
        let owner_device = RelayConnections::new(root.path().join("owner"));
        let bare_device = RelayConnections::new(root.path().join("bare"));
        let qr_device = RelayConnections::new(root.path().join("qr"));
        let owner = owner_device.open().await.unwrap();
        let bare = bare_device.open().await.unwrap();
        let qr = qr_device.open().await.unwrap();

        let discovered = pair_input(&owner, &audience).await.unwrap();
        assert_eq!(discovered.state, ConnectionState::ClaimRequired);
        assert!(owner.load().unwrap().is_none());

        // Simulate closing the app after the server accepted the initial claim.
        let owner_root = owner.device_path(&audience, Role::Owner, None).unwrap();
        let private_owner = identity(&owner_root, Role::Owner).unwrap();
        let owner_id = private_owner.public().id.clone();
        owner
            .save(&SavedPairing::Claiming {
                url: audience.clone(),
            })
            .unwrap();
        let owner_relay = Relay::new(private_owner, audience.clone(), None, false).unwrap();
        owner_relay.claim(token.trim().into()).await.unwrap();
        let recovered = status(&owner, owner.load().unwrap()).await.unwrap();
        assert_eq!(recovered.state, ConnectionState::Connected);
        assert!(recovered.paired && owner.clear_attempt().is_err());
        assert!(recovered.can_approve_pairing);

        let other_owner = Identity::generate(Role::Owner);
        let wrong_link = owner_link(&audience, &other_owner.public().id).unwrap();
        assert!(pair_input(&qr, &wrong_link).await.is_err());
        assert!(qr.load().unwrap().is_none());

        let initiated = pair_input(&bare, &audience).await.unwrap();
        assert_eq!(initiated.state, ConnectionState::AwaitingApproval);
        let Some(SavedPairing::Joining {
            request,
            owner: trusted_candidate,
            pinned,
            ..
        }) = bare.load().unwrap()
        else {
            panic!("the new device must remember its unconfirmed request");
        };
        let code = initiated.code.unwrap();
        assert!(!pinned);
        assert!(decide_pairing(&owner, &request.id, true, "").await.is_err());
        decide_pairing(&owner, &request.id, true, &code)
            .await
            .unwrap();
        let awaiting_confirmation = status(&bare, bare.load().unwrap()).await.unwrap();
        assert_eq!(
            awaiting_confirmation.state,
            ConnectionState::ConfirmRequired
        );
        assert!(!awaiting_confirmation.paired);
        assert!(
            finish_join(
                &bare,
                &audience,
                &request,
                &trusted_candidate,
                false,
                Some("")
            )
            .await
            .is_err()
        );
        let confirmed = finish_join(
            &bare,
            &audience,
            &request,
            &trusted_candidate,
            false,
            Some(&code),
        )
        .await
        .unwrap();
        assert!(confirmed.paired && confirmed.can_approve_pairing);

        let trusted_qr = pairing_link(&bare).unwrap();
        assert_eq!(trusted_qr, owner_link(&audience, &owner_id).unwrap());
        let initiated = pair_input(&qr, &trusted_qr).await.unwrap();
        let Some(SavedPairing::Joining {
            request, pinned, ..
        }) = qr.load().unwrap()
        else {
            panic!("the QR device should remember the owner fingerprint");
        };
        assert!(pinned);
        decide_pairing(&bare, &request.id, true, &initiated.code.unwrap())
            .await
            .unwrap();
        let permitted = status(&qr, qr.load().unwrap()).await.unwrap();
        assert_eq!(permitted.state, ConnectionState::Connected);
        assert!(permitted.paired && permitted.can_approve_pairing);

        let (_, _, bare_relay) = paired_connection(&bare).unwrap();
        let membership = owner_relay
            .identity
            .membership(bare_relay.identity.public().clone(), false, 2, &audience)
            .unwrap();
        owner_relay.post("/v1/members", &membership).await.unwrap();
        let revoked = status(&qr, qr.load().unwrap()).await.unwrap();
        assert_eq!(revoked.state, ConnectionState::Unreachable);
        assert!(!revoked.paired && !revoked.can_approve_pairing);
    }
}
