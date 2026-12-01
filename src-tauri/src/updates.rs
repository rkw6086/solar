//! Solar-owned discovery and policy; Tauri owns native package installation.
use crate::{
    engine::Engine,
    update_manifest::{self as manifest, GithubRelease, Manifest, Package},
};
use base64::Engine as _;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    sync::{Arc, Mutex, atomic::Ordering},
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager, State};
use tauri_plugin_updater::{Update, Updater, UpdaterBuilder, UpdaterExt};

const PUBLIC_KEY: &str = include_str!("../../resources/solar-update.pub");
const MAX_MANIFEST: usize = 256 * 1024;
const MAX_SIGNATURE: usize = 4096;
const MAX_RELEASE: usize = 2 * 1024 * 1024;
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpdateState {
    status: String,
    channel: String,
    current_version: String,
    current_commit: Option<String>,
    version: Option<String>,
    commit: Option<String>,
    notes: Option<String>,
    release_url: Option<String>,
    progress: Option<f64>,
    message: Option<String>,
    update_id: Option<String>,
    restart_required: bool,
    manual_recovery: bool,
}

impl UpdateState {
    fn initial() -> Self {
        let channel = env!("SOLAR_BUILD_CHANNEL");
        let commit = option_env!("SOLAR_SOURCE_COMMIT").filter(|value| valid_commit(value));
        let official = ["release", "beta"].contains(&channel)
            && commit.is_some()
            && option_env!("SOLAR_SOURCE_MODIFIED") == Some("false");
        Self {
            status: if official { "idle" } else { "disabled" }.into(),
            channel: if official { channel } else { "development" }.into(),
            current_version: env!("CARGO_PKG_VERSION").into(),
            current_commit: commit.map(str::to_owned),
            version: None, commit: None, notes: None, release_url: None,
            progress: None, update_id: None, restart_required: false, manual_recovery: false,
            message: (!official).then(|| "Updates are available in installed release and beta builds. Source builds are updated with Git.".into()),
        }
    }

    fn offer(&mut self, candidate: &Candidate) {
        self.status = "available".into();
        self.version = Some(candidate.binding.version.clone());
        self.commit = Some(candidate.binding.commit.clone());
        self.notes = Some(candidate.notes.clone());
        self.release_url = Some(candidate.release_url.clone());
        self.update_id = Some(format!(
            "{}:{}:{}",
            self.channel, candidate.binding.version, candidate.binding.commit
        ));
        self.progress = None;
        self.message = None;
    }
}

fn valid_commit(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

#[derive(Clone, PartialEq)]
struct Binding {
    release_id: u64,
    asset_id: u64,
    metadata_hash: String,
    commit: String,
    version: String,
    package: Package,
}

#[derive(Clone)]
struct Candidate {
    binding: Binding,
    // Preserve the authenticated bytes for native preparation at install time.
    // Checking availability must not depend on the current install location.
    metadata: Arc<[u8]>,
    metadata_url: String,
    target: &'static str,
    notes: String,
    release_url: String,
}

pub(crate) struct UpdateService {
    state: Mutex<UpdateState>,
    candidate: Mutex<Option<Candidate>>,
    operation: tokio::sync::Mutex<()>,
}

impl UpdateService {
    fn snapshot(&self) -> UpdateState {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn publish(&self, app: &tauri::AppHandle, edit: impl FnOnce(&mut UpdateState)) -> UpdateState {
        let state = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            edit(&mut state);
            state.clone()
        };
        let _ = app.emit_to("main", "solar-update", &state);
        state
    }

    async fn check(&self, app: &tauri::AppHandle) -> UpdateState {
        let Ok(_operation) = self.operation.try_lock() else {
            return self.snapshot();
        };
        if self.snapshot().channel == "development" || self.snapshot().restart_required {
            return self.snapshot();
        }
        self.publish(app, |state| {
            state.status = "checking".into();
            state.message = None;
        });
        match self.discover().await {
            Ok(Some(candidate)) => {
                update_event(
                    "info",
                    "update_check_finished",
                    "Update available",
                    serde_json::json!({
                        "status": "available", "channel": self.snapshot().channel,
                        "version": candidate.binding.version, "source_commit": candidate.binding.commit,
                    }),
                );
                *self
                    .candidate
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = Some(candidate.clone());
                self.publish(app, |state| state.offer(&candidate))
            }
            Ok(None) => {
                update_event(
                    "info",
                    "update_check_finished",
                    "Solar is up to date",
                    serde_json::json!({ "status": "up_to_date", "channel": self.snapshot().channel }),
                );
                *self
                    .candidate
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = None;
                self.publish(app, |state| {
                    state.status = "upToDate".into();
                    state.message = None;
                    state.version = None;
                    state.commit = None;
                    state.notes = None;
                    state.update_id = None;
                    state.progress = None;
                    state.release_url = None;
                })
            }
            Err(message) => {
                update_event(
                    "error",
                    "update_check_finished",
                    "Update check failed",
                    serde_json::json!({ "status": "failed", "channel": self.snapshot().channel }),
                );
                self.publish(app, |state| {
                    state.status = "error".into();
                    state.message = Some(message);
                    state.progress = None;
                    state.release_url = Some(
                        if state.channel == "beta" {
                            "https://github.com/rkw6086/solar/releases/tag/beta"
                        } else {
                            "https://github.com/rkw6086/solar/releases/latest"
                        }
                        .into(),
                    );
                })
            }
        }
    }

    async fn discover(&self) -> Result<Option<Candidate>, String> {
        let state = self.snapshot();
        let endpoint = if state.channel == "beta" {
            "tags/beta"
        } else {
            "latest"
        };
        let client = update_client()?;
        let raw = fetch(
            &client,
            &format!("https://api.github.com/repos/rkw6086/solar/releases/{endpoint}"),
            MAX_RELEASE,
        )
        .await?;
        let release: GithubRelease = serde_json::from_slice(&raw)
            .map_err(|_| "GitHub returned unreadable update information.")?;
        let (version, commit, identity) = manifest::validate_release(&release, &state.channel)?;
        // Legacy releases can still report up-to-date without signed metadata.
        if state.channel == "release"
            && !manifest::is_newer(
                "release",
                &state.current_version,
                state.current_commit.as_deref().unwrap_or(""),
                &version,
                &commit,
            )?
        {
            return Ok(None);
        }
        if state.channel == "beta" && state.current_commit.as_deref() == Some(commit.as_str()) {
            return Ok(None);
        }
        let (metadata_name, signature_name) = manifest::manifest_names(&identity);
        let metadata_asset = manifest::asset(&release, &metadata_name)
            .map_err(|_| "This release needs a manual download. Open Releases to install it.")?;
        let signature_asset = manifest::asset(&release, &signature_name)
            .map_err(|_| "This release needs a manual download. Open Releases to install it.")?;
        if metadata_asset.size > MAX_MANIFEST as u64 || signature_asset.size > MAX_SIGNATURE as u64
        {
            return Err("The update information is larger than expected.".into());
        }
        let metadata = fetch(&client, &metadata_asset.browser_download_url, MAX_MANIFEST).await?;
        let signature = fetch(
            &client,
            &signature_asset.browser_download_url,
            MAX_SIGNATURE,
        )
        .await?;
        if metadata.len() as u64 != metadata_asset.size
            || signature.len() as u64 != signature_asset.size
        {
            return Err("Update information changed during the check. Please check again.".into());
        }
        candidate_from_signed_metadata(
            &state,
            &release,
            metadata,
            &signature,
            PUBLIC_KEY,
            target()?,
        )
    }

    async fn install(
        &self,
        app: &tauri::AppHandle,
        engine: &Arc<Engine>,
        update_id: &str,
    ) -> UpdateState {
        let Ok(_operation) = self.operation.try_lock() else {
            return self.snapshot();
        };
        if self.snapshot().manual_recovery
            || self.snapshot().update_id.as_deref() != Some(update_id)
        {
            return self.snapshot();
        }
        let candidate = self
            .candidate
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let Some(candidate) = candidate else {
            return self.snapshot();
        };
        let result = self.install_candidate(app, engine, candidate).await;
        match result {
            Ok(()) => self.snapshot(),
            Err(message) => {
                update_event(
                    "error",
                    "update_install_finished",
                    "Update installation failed",
                    serde_json::json!({
                        "status": "failed", "restart_required": engine.updating.load(Ordering::SeqCst),
                        "manual_recovery": self.snapshot().manual_recovery,
                    }),
                );
                self.publish(app, |state| {
                    state.status = "error".into();
                    state.message = Some(message);
                    state.progress = None;
                    state.restart_required = engine.updating.load(Ordering::SeqCst);
                })
            }
        }
    }

    async fn install_candidate(
        &self,
        app: &tauri::AppHandle,
        engine: &Arc<Engine>,
        candidate: Candidate,
    ) -> Result<(), String> {
        let _maintenance = engine.maintenance.try_lock().map_err(|_| {
            "Solar is already preparing an update or reset. Please wait.".to_owned()
        })?;
        engine.ensure_running()?;
        // Task acceptance checks this same flag while holding the active-task lock.
        let updating = UpdatingGuard::acquire(engine)?;
        let _operations = engine.reset_operations.try_write().map_err(
            |_| "Finish the current setup or connection request, then try installing again.",
        )?;
        if !engine
            .active
            .lock()
            .map_err(|_| "Solar could not check active tasks.")?
            .is_empty()
        {
            return Err(
                "Let your Sprites finish their tasks, or stop them before installing the update."
                    .into(),
            );
        }
        if engine.resetting.load(Ordering::SeqCst) {
            return Err("Finish resetting Solar before installing an update.".into());
        }
        update_event(
            "info",
            "update_install_started",
            "Update installation started",
            serde_json::json!({
                "version": candidate.binding.version, "source_commit": candidate.binding.commit,
            }),
        );
        self.publish(app, |state| {
            state.status = "downloading".into();
            state.progress = Some(0.0);
            state.message = None;
            state.manual_recovery = false;
        });
        let current = self
            .discover()
            .await?
            .ok_or("The update is no longer available. Please check again.")?;
        if current.binding != candidate.binding {
            return Err("A newer update replaced this download. Check for updates again.".into());
        }
        // Native installation is prepared only after the user chooses Install.
        // A setup failure drops UpdatingGuard before any shutdown or mutation.
        let update = prepare_candidate_update(app.updater_builder(), &candidate)?;
        let client = update_client()?;
        let response = client
            .get(&candidate.binding.package.url)
            .timeout(Duration::from_secs(600))
            .send()
            .await
            .map_err(|_| "The update download was interrupted. Please try again.")?;
        if !response.status().is_success() {
            return Err("The update download is unavailable. Please check again.".into());
        }
        let expected = candidate.binding.package.size;
        if response
            .content_length()
            .is_some_and(|size| size != expected)
        {
            return Err("The update download changed. Please check again.".into());
        }
        let mut response = response;
        let mut bytes = Vec::with_capacity(expected.min(16 * 1024 * 1024) as usize);
        let mut last_progress = Instant::now();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "The update download was interrupted. Please try again.")?
        {
            if bytes.len() as u64 + chunk.len() as u64 > expected {
                return Err("The update download is larger than expected.".into());
            }
            bytes.extend_from_slice(&chunk);
            if last_progress.elapsed() > Duration::from_millis(150) {
                self.publish(app, |state| {
                    state.progress = Some(bytes.len() as f64 / expected as f64)
                });
                last_progress = Instant::now();
            }
        }
        verify_payload(&bytes, &candidate.binding.package)?;
        update
            .verify(&bytes)
            .map_err(|_| "The update signature could not be verified. Nothing was installed.")?;
        let latest = self
            .discover()
            .await?
            .ok_or("The update is no longer available. Check again before installing.")?;
        if latest.binding != candidate.binding {
            return Err(
                "The release changed while downloading. Check again before installing.".into(),
            );
        }
        let native_install = crate::update_lifecycle::try_begin_install()?;
        self.publish(app, |state| {
            state.status = "installing".into();
            state.progress = Some(1.0);
        });
        // After shutdown starts, errors require restarting rather than admitting
        // new work into partially closed tools.
        std::mem::forget(updating);
        tokio::time::timeout(Duration::from_secs(10), engine.shutdown()).await
            .map_err(|_| "Solar is still closing its tools. Please restart Solar and try the update again.")?;
        let (installed, _native_install) = tauri::async_runtime::spawn_blocking(move || {
            // This guard belongs to the actual installer, not its awaiting
            // frontend request. Cancelling that request must not enable Quit
            // while the application bundle is being replaced.
            let installed = update.install(&bytes);
            (installed, native_install)
        })
        .await
        .map_err(|_| "The installer stopped unexpectedly. Please restart Solar and try again.")?;
        if installed
            .as_ref()
            .err()
            .is_some_and(requires_manual_recovery)
        {
            self.publish(app, |state| state.manual_recovery = true);
        }
        installed.map_err(installation_error)?;
        update_event(
            "info",
            "update_install_finished",
            "Update installed; restarting Solar",
            serde_json::json!({
                "status": "installed", "version": candidate.binding.version, "source_commit": candidate.binding.commit,
            }),
        );
        // Windows' installer exits this process itself. Other platforms restart
        // through Tauri, preserving the restart code during the normal exit hook.
        crate::desktop::restart_after_reset(app);
        Ok(())
    }
}

// This pure boundary deliberately takes no app handle or native updater.
fn candidate_from_signed_metadata(
    state: &UpdateState,
    release: &GithubRelease,
    metadata: Vec<u8>,
    signature: &[u8],
    public_key: &str,
    target: &'static str,
) -> Result<Option<Candidate>, String> {
    let (_, _, identity) = manifest::validate_release(release, &state.channel)?;
    let (metadata_name, signature_name) = manifest::manifest_names(&identity);
    let metadata_asset = manifest::asset(release, &metadata_name)?;
    let signature_asset = manifest::asset(release, &signature_name)?;
    if metadata.is_empty()
        || metadata.len() > MAX_MANIFEST
        || signature.is_empty()
        || signature.len() > MAX_SIGNATURE
        || metadata.len() as u64 != metadata_asset.size
        || signature.len() as u64 != signature_asset.size
    {
        return Err("Update information changed during the check. Please check again.".into());
    }
    verify_signature(&metadata, signature, public_key)?;
    let document: Manifest = serde_json::from_slice(&metadata)
        .map_err(|_| "The signed update information is not valid.")?;
    let package = manifest::validate_manifest(&document, release, &state.channel, target)?;
    if !manifest::is_newer(
        &state.channel,
        &state.current_version,
        state.current_commit.as_deref().unwrap_or(""),
        &document.version,
        &document.source_commit,
    )? {
        return Ok(None);
    }
    let package_asset = manifest::asset(release, package.url.rsplit('/').next().unwrap_or(""))?;
    Ok(Some(Candidate {
        binding: Binding {
            release_id: release.id,
            asset_id: package_asset.id,
            metadata_hash: format!("{:x}", Sha256::digest(&metadata)),
            version: document.version,
            commit: document.source_commit,
            package,
        },
        metadata: metadata.into(),
        metadata_url: metadata_asset.browser_download_url.clone(),
        target,
        notes: document.notes,
        release_url: format!(
            "https://github.com/rkw6086/solar/releases/tag/{}",
            release.tag_name
        ),
    }))
}

fn prepare_candidate_update(
    builder: UpdaterBuilder,
    candidate: &Candidate,
) -> Result<Update, String> {
    if format!("{:x}", Sha256::digest(&candidate.metadata)) != candidate.binding.metadata_hash {
        return Err("The update information changed. Check for updates again.".into());
    }
    let raw_json = serde_json::from_slice(&candidate.metadata)
        .map_err(|_| "The signed update information is not valid.")?;
    let update = prepare_updater(builder, &candidate.metadata_url, candidate.target)
        .map_err(|error| updater_setup_error("builder", &error))?
        .restore_update(raw_json)
        .map_err(|error| updater_setup_error("manifest", &error))?
        .ok_or("The update changed before installation. Check for updates again.")?;
    if update.version != candidate.binding.version
        || update.target != candidate.target
        || update.download_url.as_str() != candidate.binding.package.url
        || update.signature != candidate.binding.package.signature
    {
        return Err(
            "The update installer no longer matches the verified package. Check for updates again."
                .into(),
        );
    }
    update_event(
        "info",
        "updater_setup_finished",
        "Update installer prepared",
        serde_json::json!({
            "target": candidate.target, "version": candidate.binding.version,
        }),
    );
    Ok(update)
}

pub(crate) fn prepare_updater(
    builder: UpdaterBuilder,
    verified_metadata_url: &str,
    target: &str,
) -> tauri_plugin_updater::Result<Updater> {
    // Tauri requires an endpoint even when restore_update receives metadata
    // which Solar has already downloaded and authenticated. Restore does not
    // fetch it again; retain the exact URL validated against this release.
    builder
        .target(target)
        .endpoints(vec![verified_metadata_url.parse()?])?
        .version_comparator(|_, _| true)
        .build()
}

fn updater_error_kind(error: &tauri_plugin_updater::Error) -> &'static str {
    use tauri_plugin_updater::Error;
    match error {
        Error::EmptyEndpoints => "missing_endpoint",
        Error::UnsupportedArch => "unsupported_architecture",
        Error::UnsupportedOs => "unsupported_platform",
        Error::FailedToDetermineExtractPath => "installation_path",
        Error::UrlParse(_) | Error::InsecureTransportProtocol => "invalid_endpoint",
        Error::Serialization(_) => "invalid_manifest",
        Error::TargetNotFound(_) | Error::TargetsNotFound(_) => "missing_platform_package",
        Error::Io(_) => "filesystem",
        _ => "updater_error",
    }
}

fn updater_setup_error(stage: &'static str, error: &tauri_plugin_updater::Error) -> String {
    let cause = updater_error_kind(error);
    let io_kind = match error {
        tauri_plugin_updater::Error::Io(error) => Some(format!("{:?}", error.kind())),
        _ => None,
    };
    update_event(
        "error",
        "updater_setup_failed",
        "Update installer preparation failed",
        serde_json::json!({ "stage": stage, "cause": cause, "io_kind": io_kind }),
    );
    if stage == "manifest" {
        return "Solar could not read the signed installer information. Check for updates again."
            .into();
    }
    match cause {
        "filesystem" | "installation_path" => {
            let location = if cfg!(target_os = "macos") { "directly from Applications" } else { "from its installed location" };
            format!("Solar could not locate its installed app. Quit Solar completely, open it {location}, and try again. Your data has not changed.")
        }
        "unsupported_architecture" | "unsupported_platform" => "Automatic installation is not available for this computer. Open Releases to get the matching installer.".into(),
        "invalid_endpoint" | "missing_endpoint" => "Solar could not configure the update installer. Check for updates again; if it persists, use the download on Releases. Your current app and data have not changed.".into(),
        _ => "Solar could not start the update installer. Quit and reopen Solar, then try again. Your current app and data have not changed.".into(),
    }
}

fn installation_error(error: tauri_plugin_updater::Error) -> String {
    use tauri_plugin_updater::Error;
    let cause = match &error {
        Error::PreviousAppNotRestored(_) => "rollback_failed",
        Error::TempDirNotOnSameMountPoint | Error::TempDirNotFound => "temporary_storage",
        Error::BinaryNotFoundInArchive | Error::InvalidUpdaterFormat => "invalid_package",
        Error::AuthenticationFailed => "authorization",
        other => updater_error_kind(other),
    };
    update_event(
        "error",
        "updater_install_failed",
        "Native update installation failed",
        serde_json::json!({
            "stage": "native_install", "cause": cause,
        }),
    );
    if cause == "rollback_failed" {
        "Solar could not restore its previous app after the update failed. Reinstall Solar from Releases before trying to restart. Your data folder has not been changed.".into()
    } else {
        "Solar could not replace this installation. Restart Solar and try again, or use the download on Releases. Your data folder has not been changed.".into()
    }
}

fn requires_manual_recovery(error: &tauri_plugin_updater::Error) -> bool {
    matches!(
        error,
        tauri_plugin_updater::Error::PreviousAppNotRestored(_)
    )
}

fn update_event(level: &str, event: &str, message: &str, details: serde_json::Value) {
    crate::remote_logging::event(level, event, message, details);
}

struct UpdatingGuard<'a>(&'a Engine);
impl<'a> UpdatingGuard<'a> {
    fn acquire(engine: &'a Engine) -> Result<Self, String> {
        engine
            .updating
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| "Solar is already preparing an update.".to_owned())?;
        Ok(Self(engine))
    }
}
impl Drop for UpdatingGuard<'_> {
    fn drop(&mut self) {
        self.0.updating.store(false, Ordering::SeqCst);
    }
}

fn target() -> Result<&'static str, String> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok("darwin-aarch64"),
        ("windows", "x86_64") => Ok("windows-x86_64"),
        ("linux", "x86_64") => {
            if tauri::utils::platform::bundle_type() == Some(tauri::utils::config::BundleType::Deb)
            {
                Ok("linux-x86_64-deb")
            } else {
                Ok("linux-x86_64")
            }
        }
        _ => Err("Updates are not available for this platform yet.".into()),
    }
}

fn update_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(concat!("Solar/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let host = attempt.url().host_str().unwrap_or("");
            if attempt.previous().len() >= 5
                || attempt.url().scheme() != "https"
                || ![
                    "github.com",
                    "api.github.com",
                    "release-assets.githubusercontent.com",
                    "objects.githubusercontent.com",
                ]
                .contains(&host)
                || !attempt.url().username().is_empty()
                || attempt.url().password().is_some()
            {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|_| "Solar could not start its update connection.".into())
}

async fn fetch(client: &reqwest::Client, url: &str, limit: usize) -> Result<Vec<u8>, String> {
    // Initial URLs come only from fixed endpoints or exact validated asset URLs.
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|_| "Couldn’t reach GitHub. Check your connection and try again.")?;
    if !response.status().is_success() {
        return Err(
            "GitHub could not provide the update right now. Please try again later.".into(),
        );
    }
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        return Err("The update information is larger than expected.".into());
    }
    let mut result = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "The update check was interrupted. Please try again.")?
    {
        if result.len() + chunk.len() > limit {
            return Err("The update information is larger than expected.".into());
        }
        result.extend_from_slice(&chunk);
    }
    Ok(result)
}

fn verify_signature(bytes: &[u8], signature: &[u8], public_key: &str) -> Result<(), String> {
    let decode = |value: &[u8]| -> Result<String, String> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(value.trim_ascii())
            .map_err(|_| "The update signature is not valid.".to_owned())?;
        String::from_utf8(bytes).map_err(|_| "The update signature is not valid.".into())
    };
    let key = minisign_verify::PublicKey::decode(&decode(public_key.as_bytes())?)
        .map_err(|_| "Solar’s update verification key is not valid.")?;
    let signature = minisign_verify::Signature::decode(&decode(signature)?)
        .map_err(|_| "The update signature is not valid.")?;
    key.verify(bytes, &signature, false)
        .map_err(|_| "The update signature could not be verified. Nothing was installed.".into())
}

fn verify_payload(bytes: &[u8], package: &Package) -> Result<(), String> {
    if bytes.len() as u64 != package.size
        || format!("{:x}", Sha256::digest(bytes)) != package.sha256
    {
        return Err(
            "The update download failed its integrity check. Nothing was installed.".into(),
        );
    }
    Ok(())
}

fn require_main(window: &tauri::WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Open Solar to manage application updates.".into());
    }
    Ok(())
}

#[tauri::command]
pub(crate) fn get_update_state(
    window: tauri::WebviewWindow,
    updates: State<'_, Arc<UpdateService>>,
) -> Result<UpdateState, String> {
    require_main(&window)?;
    Ok(updates.snapshot())
}

#[tauri::command]
pub(crate) async fn check_for_updates(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    updates: State<'_, Arc<UpdateService>>,
) -> Result<UpdateState, String> {
    require_main(&window)?;
    Ok(updates.check(&app).await)
}

#[tauri::command]
pub(crate) async fn install_update(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    engine: State<'_, Arc<Engine>>,
    updates: State<'_, Arc<UpdateService>>,
    update_id: String,
) -> Result<UpdateState, String> {
    require_main(&window)?;
    Ok(updates.install(&app, &engine, &update_id).await)
}

#[tauri::command]
pub(crate) fn restart_after_update(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    updates: State<'_, Arc<UpdateService>>,
) -> Result<(), String> {
    require_main(&window)?;
    if updates.snapshot().manual_recovery {
        return Err("Reinstall Solar from Releases before restarting. Your data folder has not been changed.".into());
    }
    if !updates.snapshot().restart_required {
        return Err("Solar does not need to restart for an update.".into());
    }
    crate::desktop::restart_after_reset(&app);
    Ok(())
}

pub(crate) fn setup(app: &tauri::AppHandle, engine: &Arc<Engine>) {
    let updates = Arc::new(UpdateService {
        state: Mutex::new(UpdateState::initial()),
        candidate: Mutex::new(None),
        operation: tokio::sync::Mutex::new(()),
    });
    app.manage(updates.clone());
    let app = app.clone();
    let engine = engine.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(20)).await;
        loop {
            if engine
                .settings()
                .is_ok_and(|settings| settings.onboarding_complete)
                && !engine.resetting.load(Ordering::SeqCst)
            {
                updates.check(&app).await;
                tokio::time::sleep(CHECK_INTERVAL).await;
            } else {
                tokio::time::sleep(Duration::from_secs(20)).await;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone)]
    struct SignedFixture {
        state: UpdateState,
        release: GithubRelease,
        metadata: Vec<u8>,
        signature: Vec<u8>,
        public_key: String,
    }

    fn signed_fixture() -> SignedFixture {
        static FIXTURE: std::sync::OnceLock<SignedFixture> = std::sync::OnceLock::new();
        FIXTURE.get_or_init(|| {
            let commit = "a".repeat(40);
            let identity = format!("beta_{commit}");
            let package_bytes = include_bytes!("../test-data/update-fixture.json");
            let package_signature = include_str!("../test-data/update-fixture.sig").trim();
            let platforms = [
                ("darwin-aarch64", "aarch64.app.tar.gz"),
                ("windows-x86_64", "x64-setup.exe"),
                ("linux-x86_64", "x86_64.AppImage"),
                ("linux-x86_64-deb", "amd64.deb"),
            ].map(|(target, suffix)| (target.into(), serde_json::json!({
                "url": format!("https://github.com/rkw6086/solar/releases/download/beta/Solar_{identity}_{suffix}"),
                "signature": package_signature,
                "size": package_bytes.len(),
                "sha256": format!("{:x}", Sha256::digest(package_bytes)),
            }))).into_iter().collect::<serde_json::Map<String, serde_json::Value>>();
            let metadata = serde_json::to_vec(&serde_json::json!({
                "schema": 1, "channel": "beta", "version": "1.0.0",
                "source_commit": commit, "artifact_identity": identity,
                "pub_date": "2026-12-01T12:00:00Z", "notes": "New verified beta.",
                "platforms": platforms,
            })).unwrap();
            let (public_key, signature) = crate::updater_install_tests::sign_fixture(&metadata, "1.0.0");
            let (metadata_name, signature_name) = manifest::manifest_names(&identity);
            let mut names = ["aarch64.dmg", "x64-setup.exe", "amd64.deb", "x86_64.AppImage", "aarch64.app.tar.gz"]
                .map(|suffix| format!("Solar_{identity}_{suffix}")).to_vec();
            names.extend(["SHA256SUMS".into(), metadata_name.clone(), signature_name.clone()]);
            let assets = names.into_iter().enumerate().map(|(index, name)| {
                let size = if name == metadata_name { metadata.len() } else if name == signature_name { signature.len() } else { package_bytes.len() };
                crate::update_manifest::ReleaseAsset {
                    id: index as u64 + 1, size: size as u64, state: "uploaded".into(),
                    browser_download_url: format!("https://github.com/rkw6086/solar/releases/download/beta/{name}"),
                    name, digest: None,
                }
            }).collect();
            let release = GithubRelease {
                id: 42, tag_name: "beta".into(), target_commitish: commit.clone(),
                body: Some(format!("<!-- solar-beta:v1 commit={commit} -->\n<!-- solar-update:v1 manifest={metadata_name} signature={signature_name} -->")),
                draft: false, prerelease: true, assets,
            };
            let mut state = UpdateState::initial();
            state.channel = "beta".into();
            state.current_version = "0.9.0".into();
            state.current_commit = Some("b".repeat(40));
            SignedFixture { state, release, metadata, signature: signature.into_bytes(), public_key }
        }).clone()
    }

    fn mock_app(public_key: &str) -> tauri::App<tauri::test::MockRuntime> {
        use tauri::test::{mock_builder, mock_context, noop_assets};
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let mut context = mock_context(noop_assets());
        context
            .config_mut()
            .plugins
            .0
            .insert("updater".into(), config["plugins"]["updater"].clone());
        mock_builder()
            .plugin(
                tauri_plugin_updater::Builder::new()
                    .pubkey(public_key)
                    .build(),
            )
            .build(context)
            .unwrap()
    }

    #[test]
    fn verified_update_is_available_without_preparing_a_native_installer() {
        let fixture = signed_fixture();
        let app = mock_app(&fixture.public_key);
        assert!(matches!(
            app.updater_builder().build(),
            Err(tauri_plugin_updater::Error::EmptyEndpoints)
        ));
        let candidate = candidate_from_signed_metadata(
            &fixture.state,
            &fixture.release,
            fixture.metadata.clone(),
            &fixture.signature,
            &fixture.public_key,
            "darwin-aarch64",
        )
        .unwrap()
        .unwrap();
        let mut state = fixture.state;
        state.offer(&candidate);
        assert_eq!(state.status, "available");
        assert_eq!(state.version.as_deref(), Some("1.0.0"));
        assert_eq!(state.commit.as_deref(), Some("a".repeat(40).as_str()));
        assert!(state.update_id.is_some());

        // The same candidate prepares lazily when installation is requested.
        let update = prepare_candidate_update(app.updater_builder(), &candidate).unwrap();
        assert_eq!(update.target, "darwin-aarch64");
        assert_eq!(update.download_url.as_str(), candidate.binding.package.url);
        // Its package signature uses a different disposable key: successfully
        // preparing signed metadata must not bypass package verification.
        assert!(
            update
                .verify(include_bytes!("../test-data/update-fixture.json"))
                .is_err()
        );
    }

    #[test]
    fn availability_still_requires_authentic_unchanged_metadata() {
        let fixture = signed_fixture();
        let mut altered = fixture.metadata.clone();
        altered[1] ^= 1;
        assert!(
            candidate_from_signed_metadata(
                &fixture.state,
                &fixture.release,
                altered,
                &fixture.signature,
                &fixture.public_key,
                "darwin-aarch64"
            )
            .is_err()
        );
        assert!(
            candidate_from_signed_metadata(
                &fixture.state,
                &fixture.release,
                fixture.metadata,
                &fixture.signature,
                PUBLIC_KEY,
                "darwin-aarch64"
            )
            .is_err()
        );
    }

    #[test]
    fn installer_preparation_failure_leaves_current_engine_and_data_available() {
        let fixture = signed_fixture();
        let app = mock_app(&fixture.public_key);
        let mut candidate = candidate_from_signed_metadata(
            &fixture.state,
            &fixture.release,
            fixture.metadata,
            &fixture.signature,
            &fixture.public_key,
            "darwin-aarch64",
        )
        .unwrap()
        .unwrap();
        // Force a native setup error without network, shutdown, or replacement.
        candidate.metadata_url = "https://".into();
        let directory = tempfile::tempdir().unwrap();
        let canary = directory.path().join("user-content.txt");
        std::fs::write(&canary, "keep my data").unwrap();
        let engine = Engine::open(directory.path().into()).unwrap();
        let result = (|| {
            let _updating = UpdatingGuard::acquire(&engine)?;
            assert!(engine.ensure_running().is_err());
            prepare_candidate_update(app.updater_builder(), &candidate)
        })();
        assert!(result.is_err());
        assert!(engine.ensure_running().is_ok());
        assert!(!engine.updating.load(Ordering::SeqCst));
        assert_eq!(std::fs::read_to_string(canary).unwrap(), "keep my data");
    }

    #[test]
    fn a_tampered_or_truncated_package_cannot_be_installed() {
        let bytes = b"downloaded updater fixture";
        let package = Package {
            url: String::new(),
            signature: String::new(),
            size: bytes.len() as u64,
            sha256: format!("{:x}", Sha256::digest(bytes)),
        };
        assert!(verify_payload(bytes, &package).is_ok());
        assert!(verify_payload(&bytes[1..], &package).is_err());
        assert!(verify_payload(&vec![0; bytes.len()], &package).is_err());
    }
    #[test]
    fn metadata_requires_a_valid_signature_from_the_committed_key() {
        assert!(verify_signature(b"{}", b"", PUBLIC_KEY).is_err());
        assert!(verify_signature(b"{}", b"c2lnbmF0dXJl", PUBLIC_KEY).is_err());
    }

    #[test]
    fn updater_startup_configuration_and_manifest_key_agree() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let plugin = config["plugins"]["updater"].clone();
        let _: tauri_plugin_updater::Config = serde_json::from_value(plugin.clone()).unwrap();
        assert_eq!(plugin["pubkey"].as_str(), Some(PUBLIC_KEY.trim()));
        assert_eq!(plugin["requireSignedVersion"].as_bool(), Some(true));
    }

    #[test]
    fn an_authenticated_manifest_can_prepare_and_restore_the_real_updater_headlessly() {
        use tauri::test::{mock_builder, mock_context, noop_assets};

        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let mut context = mock_context(noop_assets());
        context
            .config_mut()
            .plugins
            .0
            .insert("updater".into(), config["plugins"]["updater"].clone());
        let app = mock_builder()
            .plugin(
                tauri_plugin_updater::Builder::new()
                    .pubkey(include_str!("../test-data/update-fixture.pub").trim())
                    .build(),
            )
            .build(context)
            .unwrap();
        let temporary = tempfile::tempdir().unwrap();
        let executable = temporary.path().join("Solar.app/Contents/MacOS/solar");
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
        std::fs::write(&executable, b"not executed").unwrap();

        // This was the production failure: configuration deserializes, but
        // constructing the updater still rejects its empty endpoint list.
        assert!(matches!(
            app.updater_builder().executable_path(&executable).build(),
            Err(tauri_plugin_updater::Error::EmptyEndpoints)
        ));

        let metadata_url = "https://github.com/rkw6086/solar/releases/download/beta/Solar_Update_beta_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.json";
        for target in [
            "darwin-aarch64",
            "windows-x86_64",
            "linux-x86_64",
            "linux-x86_64-deb",
        ] {
            let raw_json = serde_json::json!({
                "version": "1.0.0",
                "notes": "Verified manifest fixture",
                "platforms": {
                    (target): {
                        "url": "https://github.com/rkw6086/solar/releases/download/beta/fixture",
                        "signature": include_str!("../test-data/update-fixture.sig").trim()
                    }
                }
            });
            let updater = prepare_updater(
                app.updater_builder().executable_path(&executable),
                metadata_url,
                target,
            )
            .unwrap();
            // Restoration is synchronous and makes no request to the endpoint.
            // It preserves Tauri's target selection and signature-verification
            // requirements rather than bypassing native update construction.
            let update = updater.restore_update(raw_json.clone()).unwrap().unwrap();
            assert_eq!(update.version, "1.0.0");
            assert_eq!(update.target, target);
            assert_eq!(update.raw_json, raw_json);
            assert!(
                update
                    .verify(include_bytes!("../test-data/update-fixture.json"))
                    .is_ok()
            );
            assert!(update.verify(b"unsigned package").is_err());
        }
    }

    #[test]
    fn updater_setup_diagnostics_classify_errors_without_their_payloads() {
        use tauri_plugin_updater::Error;
        assert_eq!(
            updater_error_kind(&Error::EmptyEndpoints),
            "missing_endpoint"
        );
        assert_eq!(
            updater_error_kind(&Error::FailedToDetermineExtractPath),
            "installation_path"
        );
        assert_eq!(
            updater_error_kind(&Error::TargetNotFound("private diagnostic text".into())),
            "missing_platform_package"
        );
        assert_eq!(
            updater_error_kind(&Error::Network("private diagnostic text".into())),
            "updater_error"
        );
        let message = updater_setup_error(
            "builder",
            &Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "private installation path and credential",
            )),
        );
        assert!(message.contains("installed app"));
        assert!(!message.contains("private installation"));
        let message =
            installation_error(Error::PreviousAppNotRestored("private-backup-path".into()));
        assert!(message.contains("Reinstall Solar"));
        assert!(!message.contains("private-backup-path"));
        assert!(requires_manual_recovery(&Error::PreviousAppNotRestored(
            "private-backup-path".into()
        )));
        assert!(!requires_manual_recovery(&Error::TempDirNotFound));
    }

    #[test]
    fn tauri_signed_metadata_verifies_and_tampering_is_rejected() {
        // Public-only fixture signed by a discarded, disposable test key.
        let data = include_bytes!("../test-data/update-fixture.json");
        let signature = include_bytes!("../test-data/update-fixture.sig");
        let key = include_str!("../test-data/update-fixture.pub");
        assert!(verify_signature(data, signature, key).is_ok());
        assert!(verify_signature(b"modified metadata", signature, key).is_err());
        assert!(verify_signature(data, signature, PUBLIC_KEY).is_err());
    }
}
