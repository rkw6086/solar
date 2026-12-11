use super::{
    RelayRemote, RunningRelay,
    mailbox::{ManualSyncProgress, ManualSyncReport},
    require_main,
};
#[cfg(feature = "desktop")]
use crate::relay_host::{RelayHost, host_name};
use serde::{Deserialize, Serialize};
#[cfg(feature = "desktop")]
use solar_relay_protocol::DISCOVERY_TTL_SECS;
use solar_relay_protocol::Payload;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, State, WebviewWindow};

const SYNC_EVENT: &str = "solar://relay-sync-status";

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum SyncPhase {
    Unpaired,
    Connecting,
    Ready,
    Checking,
    Publishing,
    Pulling,
    Complete,
    Partial,
    Unavailable,
}

impl SyncPhase {
    fn running(self) -> bool {
        matches!(self, Self::Checking | Self::Publishing | Self::Pulling)
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RelaySyncStatus {
    revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    relay_id: Option<String>,
    phase: SyncPhase,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    completed: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_synced_at: Option<String>,
}

impl Default for RelaySyncStatus {
    fn default() -> Self {
        Self {
            revision: 0,
            relay_id: None,
            phase: SyncPhase::Unpaired,
            message: "Pair this computer to sync Sprites.".into(),
            completed: None,
            total: None,
            last_synced_at: None,
        }
    }
}

#[derive(Default)]
pub(super) struct Synchronization(Mutex<RelaySyncStatus>);

impl Synchronization {
    pub(super) fn new(relay_id: String) -> Self {
        Self(Mutex::new(RelaySyncStatus {
            relay_id: Some(relay_id),
            ..RelaySyncStatus::default()
        }))
    }

    fn status(&self) -> Result<RelaySyncStatus, String> {
        self.0
            .lock()
            .map(|status| status.clone())
            .map_err(|_| "Solar Relay sync status is unavailable.".into())
    }

    pub(super) fn background(&self, app: &AppHandle, phase: SyncPhase, message: &str) {
        if let Ok(mut status) = self.0.lock()
            && !status.phase.running()
            && status.phase != phase
        {
            Self::set(app, &mut status, phase, message.to_owned(), None);
        }
    }

    pub(super) fn initial_discovery(&self, app: &AppHandle, count: Option<(usize, usize)>) {
        let Ok(mut status) = self.0.lock() else {
            return;
        };
        if status.phase != SyncPhase::Connecting {
            return;
        }
        match count {
            Some((completed, total))
                if status.completed != Some(completed) || status.total != Some(total) =>
            {
                Self::set(
                    app,
                    &mut status,
                    SyncPhase::Connecting,
                    format!("Looking for remote Sprites. {completed} of {total} devices checked."),
                    count,
                );
            }
            Some(_) => {}
            None => Self::set(
                app,
                &mut status,
                SyncPhase::Ready,
                "Relay is connected. Updates arrive automatically.".into(),
                None,
            ),
        }
    }

    fn begin(&self, app: &AppHandle) -> Result<(), String> {
        let mut status = self
            .0
            .lock()
            .map_err(|_| "Solar Relay sync status is unavailable.")?;
        if status.phase.running() {
            return Err("A Relay sync is already running.".into());
        }
        Self::set(
            app,
            &mut status,
            SyncPhase::Checking,
            "Connecting to Relay and checking paired devices…".into(),
            None,
        );
        Ok(())
    }

    fn progress(&self, app: &AppHandle, progress: ManualSyncProgress) {
        let Ok(mut status) = self.0.lock() else {
            return;
        };
        if !status.phase.running() {
            return;
        }
        let (phase, message, count) = match progress {
            ManualSyncProgress::Checking => return,
            ManualSyncProgress::Publishing { completed, total } => (
                SyncPhase::Publishing,
                format!(
                    "Sending Sprite updates through Relay. {completed} of {total} devices checked."
                ),
                Some((completed, total)),
            ),
            ManualSyncProgress::Pulling { completed, total } => (
                SyncPhase::Pulling,
                format!("Checking for remote Sprites. {completed} of {total} devices checked."),
                Some((completed, total)),
            ),
        };
        Self::set(app, &mut status, phase, message, count);
    }

    fn finish(&self, app: &AppHandle, result: Result<ManualSyncReport, String>) {
        let Ok(mut status) = self.0.lock() else {
            return;
        };
        let (phase, message) = match result {
            Ok(report) => {
                let (phase, message) = outcome(&report);
                if phase == SyncPhase::Complete || report.published > 0 || report.responded > 0 {
                    status.last_synced_at = Some(chrono::Utc::now().to_rfc3339());
                }
                (phase, message)
            }
            Err(error) => (SyncPhase::Unavailable, error),
        };
        Self::set(app, &mut status, phase, message, None);
    }

    fn set(
        app: &AppHandle,
        status: &mut RelaySyncStatus,
        phase: SyncPhase,
        message: String,
        count: Option<(usize, usize)>,
    ) {
        status.revision += 1;
        status.phase = phase;
        status.message = message;
        status.completed = count.map(|(completed, _)| completed);
        status.total = count.map(|(_, total)| total);
        if phase == SyncPhase::Unpaired {
            status.last_synced_at = None;
        }
        let _ = app.emit_to("main", SYNC_EVENT, &*status);
    }
}

fn outcome(report: &ManualSyncReport) -> (SyncPhase, String) {
    let mut summary = Vec::new();
    if report.publish_attempted > 0 {
        summary.push(format!(
            "Relay accepted updates for {} of {} paired desktops.",
            report.published, report.publish_attempted
        ));
    }
    if report.pull_attempted > 0 {
        summary.push(format!(
            "{} of {} devices responded.",
            report.responded, report.pull_attempted
        ));
    }
    if summary.is_empty() {
        return (
            SyncPhase::Complete,
            if report.peer_count == 0 {
                "Relay is connected. Pair another device to sync Sprites."
            } else {
                "There are no paired desktops to receive updates."
            }
            .into(),
        );
    }
    let incomplete =
        report.publish_attempted != report.published || report.pull_attempted != report.responded;
    (
        if incomplete {
            SyncPhase::Partial
        } else {
            SyncPhase::Complete
        },
        summary.join(" "),
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ResyncDirection {
    Send,
    Receive,
    Both,
}

#[tauri::command]
pub(crate) async fn relay_sync_status(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    relay_id: Option<String>,
) -> Result<RelaySyncStatus, String> {
    require_main(&window)?;
    remote
        .selected_session(relay_id.as_deref())
        .await
        .map_or_else(
            || {
                Ok(RelaySyncStatus {
                    relay_id,
                    ..RelaySyncStatus::default()
                })
            },
            |running| running.synchronization.status(),
        )
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn relay_sync(
    window: WebviewWindow,
    app: AppHandle,
    remote: State<'_, RelayRemote>,
    host: State<'_, Arc<RelayHost>>,
    direction: Option<ResyncDirection>,
    relay_id: Option<String>,
) -> Result<(), String> {
    require_main(&window)?;
    let running = remote
        .selected_session(relay_id.as_deref())
        .await
        .ok_or("Solar is still connecting to this Relay. Check your pairing in Connections.")?;
    let session = &running.session;
    let pull = !matches!(direction, Some(ResyncDirection::Send));
    let publish = match direction {
        Some(ResyncDirection::Receive) => None,
        Some(ResyncDirection::Send | ResyncDirection::Both) => Some(Payload::HostSnapshot {
            host_name: host_name(&session.connection.relay.identity.public().id),
            version: env!("CARGO_PKG_VERSION").into(),
            sprites: host.inventory_for_relay(
                &session.connection.trust.audience,
                session.connection.is_legacy(),
            )?,
            expires_at: chrono::Utc::now().timestamp() + DISCOVERY_TTL_SECS,
        }),
        None => Some(Payload::HostActivity {
            sprite_ids: Vec::new(),
        }),
    };
    start_sync(&app, running, pull, publish)
}

#[cfg(not(feature = "desktop"))]
#[tauri::command]
pub(crate) async fn relay_sync(
    window: WebviewWindow,
    app: AppHandle,
    remote: State<'_, RelayRemote>,
    direction: Option<ResyncDirection>,
    relay_id: Option<String>,
) -> Result<(), String> {
    require_main(&window)?;
    if matches!(direction, Some(ResyncDirection::Send)) {
        return Err("This companion can receive Sprite updates; it does not host Sprites.".into());
    }
    let running = remote
        .selected_session(relay_id.as_deref())
        .await
        .ok_or("Solar is still connecting to this Relay. Check your pairing in Connections.")?;
    start_sync(&app, running, true, None)
}

fn start_sync(
    app: &AppHandle,
    running: Arc<RunningRelay>,
    pull: bool,
    publish: Option<Payload>,
) -> Result<(), String> {
    running.synchronization.begin(app)?;
    let progress = {
        let running = running.clone();
        let app = app.clone();
        Arc::new(move |state| running.synchronization.progress(&app, state))
    };
    let receiver = match running.session.request_sync(pull, publish, progress) {
        Ok(receiver) => receiver,
        Err(error) => {
            running.synchronization.finish(app, Err(error.clone()));
            return Err(error);
        }
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let result = receiver.await.unwrap_or_else(|_| {
            Err("The Relay connection ended during sync. Try again when it reconnects.".into())
        });
        running.synchronization.finish(&app, result);
    });
    Ok(())
}
