//! One authenticated mailbox shared by desktop hosts and mobile chat companions.
#[path = "relay_companion.rs"]
mod companion;
#[path = "relay_mailbox.rs"]
mod mailbox;
#[path = "relay_sync.rs"]
pub(crate) mod synchronization;
#[cfg(all(test, feature = "desktop"))]
#[path = "relay_mailbox_tests.rs"]
mod tests;
#[cfg(all(test, feature = "desktop"))]
pub(crate) use tests::verify_pairing_mailboxes;

#[cfg(feature = "desktop")]
use crate::relay_host::RelayHost;
use crate::{
    AttachmentUpload,
    chat_upload::MAX_ATTACHMENTS,
    model::{Approval, Conversation, Message, Task},
    relay_connections::RelayConnections,
    remote_attention::RemoteAttention,
    validation::{validate_id, validate_text},
};
use base64::{
    Engine as _,
    prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD},
};
use companion::LocalHost;
use mailbox::Session;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use solar_relay_client::{
    RelayStatus,
    journal::{CHUNK_MAX, FILE_MAX, TOTAL_MAX},
};
use solar_relay_protocol::{Payload, PublicDevice, Role, TaskAction};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use synchronization::{SyncPhase, Synchronization};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use tokio::sync::RwLock;

const REQUEST_WAIT: Duration = Duration::from_secs(32);
const POLL_INTERVAL: Duration = Duration::from_millis(1600);

#[derive(Clone, Default)]
pub(crate) struct RelayRemote(Arc<RemoteInner>);

#[derive(Default)]
struct RemoteInner {
    started: AtomicBool,
    session: RwLock<Option<Arc<Session>>>,
    synchronization: Synchronization,
}

impl RelayRemote {
    #[cfg(feature = "desktop")]
    pub(crate) fn start(
        &self,
        app: AppHandle,
        connections: RelayConnections,
        host: Arc<RelayHost>,
    ) {
        self.start_runtime(app, connections, LocalHost::Desktop(host));
    }

    #[cfg(all(feature = "relay-mobile", not(feature = "desktop")))]
    pub(crate) fn start_companion(&self, app: AppHandle, connections: RelayConnections) {
        self.start_runtime(app, connections, LocalHost::Companion);
    }

    fn start_runtime(&self, app: AppHandle, connections: RelayConnections, host: LocalHost) {
        if self.0.started.swap(true, Ordering::AcqRel) {
            return;
        }
        let remote = self.clone();
        let notify: mailbox::Notify = {
            let app = app.clone();
            Arc::new(move |host_id, sprite_id| announce(&app, host_id, sprite_id))
        };
        let notify_attention: mailbox::AttentionNotify = {
            let app = app.clone();
            Arc::new(move |host_id, notices, approvals| {
                app.state::<RemoteAttention>()
                    .receive(&app, host_id, notices, approvals);
            })
        };
        tauri::async_runtime::spawn(async move {
            let mut open_failure = None;
            loop {
                let opened = match connections.connected_relay().await {
                    Ok(Some(connection)) => Session::open(connection)
                        .map(Some)
                        .map_err(|_| "open_mailbox"),
                    Ok(None) => Ok(None),
                    Err(_) => Err("load_connection"),
                };
                let (session, mut journal) = match opened {
                    Ok(Some(session)) => {
                        open_failure = None;
                        session
                    }
                    Ok(None) => {
                        open_failure = None;
                        remote.0.synchronization.background(
                            &app,
                            SyncPhase::Unpaired,
                            "Pair this computer to sync Sprites.",
                        );
                        tokio::time::sleep(POLL_INTERVAL).await;
                        continue;
                    }
                    Err(phase) => {
                        if open_failure != Some(phase) {
                            report_mailbox(false, phase);
                            remote.0.synchronization.background(&app, SyncPhase::Unavailable, "Solar could not open the Relay connection. It will retry automatically.");
                            open_failure = Some(phase);
                        }
                        tokio::time::sleep(POLL_INTERVAL).await;
                        continue;
                    }
                };
                session.set_attention_notify(notify_attention.clone());
                *remote.0.session.write().await = Some(session.clone());
                remote.0.synchronization.background(
                    &app,
                    SyncPhase::Connecting,
                    "Connecting to Relay and checking paired devices…",
                );
                let mut delay = POLL_INTERVAL;
                let mut previous = None;
                while session.connection.is_current() {
                    let result = session.sync(&notify, &host, &mut journal).await;
                    let ok = result.is_ok();
                    if previous != Some(ok) {
                        if ok {
                            if previous.is_some() {
                                remote.0.synchronization.background(
                                    &app,
                                    SyncPhase::Connecting,
                                    "Relay reconnected. Checking for remote Sprites…",
                                );
                            }
                        } else {
                            remote.0.synchronization.background(
                                &app,
                                SyncPhase::Unavailable,
                                "Solar can’t reach Relay. It will retry automatically.",
                            );
                        }
                        report_mailbox(
                            ok,
                            if previous.is_none() {
                                "initial_sync"
                            } else {
                                "sync"
                            },
                        );
                        previous = Some(ok);
                    }
                    if ok {
                        if let Some(hosts) = session.authorized_hosts() {
                            app.state::<RemoteAttention>().retain_hosts(&app, &hosts);
                        }
                        remote
                            .0
                            .synchronization
                            .initial_discovery(&app, session.initial_discovery_progress());
                    }
                    if let Err(error) = result {
                        session.set_reachable(&notify, false);
                        if error.downcast_ref::<RelayStatus>().is_some_and(|status| {
                            matches!(
                                status.0,
                                reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN
                            )
                        }) {
                            session.clear_cached_peers(&notify).await;
                            app.state::<RemoteAttention>().retain_hosts(&app, &[]);
                        }
                        delay = (delay * 2).min(Duration::from_secs(20));
                    } else {
                        delay = POLL_INTERVAL;
                    }
                    session.wait_for_work(delay).await;
                }
                *remote.0.session.write().await = None;
                session.retire(&notify);
                app.state::<RemoteAttention>().retain_hosts(&app, &[]);
                notify("", None);
                remote.0.synchronization.background(
                    &app,
                    SyncPhase::Unpaired,
                    "Pair this computer to sync Sprites.",
                );
                tokio::time::sleep(POLL_INTERVAL).await;
            }
        });
    }

    async fn target(
        &self,
        host_id: &str,
        sprite_id: &str,
    ) -> Result<(Arc<Session>, PublicDevice), String> {
        validate_id(host_id)?;
        validate_id(sprite_id)?;
        let session = self
            .0
            .session
            .read()
            .await
            .clone()
            .ok_or("Pair Solar with a Relay to reach remote Sprites.")?;
        let peer = session.target(host_id, sprite_id).await?;
        Ok((session, peer))
    }

    async fn request(
        &self,
        host_id: &str,
        sprite_id: &str,
        payload: Payload,
    ) -> Result<Payload, String> {
        let (session, peer) = self.target(host_id, sprite_id).await?;
        sprite_call(&session, &peer, sprite_id, payload).await
    }
}

fn report_mailbox(ready: bool, phase: &'static str) {
    let (level, event, message) = if ready {
        (
            "info",
            "relay_mailbox_ready",
            "Solar Relay mailbox is reachable",
        )
    } else {
        (
            "warn",
            "relay_mailbox_unavailable",
            "Solar Relay mailbox is unavailable",
        )
    };
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    crate::remote_logging::event(level, event, message, serde_json::json!({ "phase": phase }));
    #[cfg(any(target_os = "android", target_os = "ios"))]
    let _ = (level, event, message, phase);
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteSprite {
    pub(crate) host_id: String,
    pub(crate) sprite_id: String,
    name: String,
    role: String,
    color: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    avatar_seed: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    host_name: Option<String>,
    online: bool,
}

impl RemoteSprite {
    pub(crate) fn from_attention(
        host_id: &str,
        sprite: solar_relay_protocol::HostedSprite,
    ) -> Option<Self> {
        mailbox::display_sprite(host_id, None, sprite)
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RemoteUpdate<'a> {
    host_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    sprite_id: Option<&'a str>,
}

fn announce(app: &AppHandle, host_id: &str, sprite_id: Option<&str>) {
    let _ = app.emit_to(
        "main",
        "solar://relay-remote-updated",
        RemoteUpdate { host_id, sprite_id },
    );
}

fn require_main(window: &WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Open Solar’s main window to use remote Sprites.".into());
    }
    Ok(())
}

fn route(peer: &PublicDevice, sprite_id: &str, payload: Payload) -> Result<Payload, String> {
    if peer.role == Role::Sprite {
        Ok(payload)
    } else {
        Payload::for_sprite(sprite_id.to_owned(), payload).map_err(|error| error.to_string())
    }
}

async fn sprite_call(
    session: &Session,
    peer: &PublicDevice,
    sprite_id: &str,
    request: Payload,
) -> Result<Payload, String> {
    session.target(&peer.id, sprite_id).await?;
    let reply = session
        .call(peer, route(peer, sprite_id, request)?, REQUEST_WAIT)
        .await?;
    if let Payload::ChatResult {
        error: Some(error), ..
    } = &reply
    {
        return Err(error.chars().take(1_024).collect());
    }
    Ok(reply)
}

fn state_details<T: DeserializeOwned>(payload: Payload, expected_kind: &str) -> Result<T, String> {
    match payload {
        Payload::State { details, .. } if details["kind"] == expected_kind => {
            serde_json::from_value(details)
                .map_err(|_| "The remote Sprite returned invalid state.".to_owned())
        }
        _ => Err("The remote Sprite returned an unexpected response.".into()),
    }
}

#[tauri::command]
pub(crate) async fn relay_remote_sprites(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
) -> Result<Vec<RemoteSprite>, String> {
    require_main(&window)?;
    Ok(remote
        .0
        .session
        .read()
        .await
        .as_ref()
        .map_or_else(Vec::new, |session| session.sprites()))
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteThreads {
    conversations: Vec<Conversation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
}

#[tauri::command]
pub(crate) async fn relay_remote_threads(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    sprite_id: String,
    before: Option<String>,
    limit: Option<u16>,
) -> Result<RemoteThreads, String> {
    require_main(&window)?;
    check_id(before.as_deref())?;
    let reply = remote
        .request(&host_id, &sprite_id, Payload::Threads { before, limit })
        .await?;
    state_details(reply, "threads")
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteHistory {
    conversation_id: String,
    messages: Vec<Message>,
    tasks: Vec<Task>,
    approvals: Vec<Approval>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_before: Option<String>,
    #[serde(default = "default_provider_connected")]
    provider_connected: bool,
}

fn default_provider_connected() -> bool {
    true
}

#[tauri::command]
pub(crate) async fn relay_remote_history(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    sprite_id: String,
    conversation_id: Option<String>,
    before: Option<String>,
    limit: Option<u16>,
) -> Result<RemoteHistory, String> {
    require_main(&window)?;
    check_id(conversation_id.as_deref())?;
    check_id(before.as_deref())?;
    let (session, peer) = remote.target(&host_id, &sprite_id).await?;
    let (reply, page_size) = tokio::time::timeout(REQUEST_WAIT, async {
        let mut page_size = limit.unwrap_or(24).clamp(1, 100);
        loop {
            let payload = Payload::Status {
                conversation_id: conversation_id.clone(),
                before: before.clone(),
                limit: Some(page_size),
            };
            match sprite_call(&session, &peer, &sprite_id, payload).await {
                Ok(reply) => break Ok((reply, page_size)),
                Err(error)
                    if matches!(
                        error.as_str(),
                        "The reply is too large. Request a smaller history page."
                            | "The response is too large to relay. Request a smaller history page."
                    ) =>
                {
                    if page_size == 1 {
                        break Err("A remote history message is too large to display.".into());
                    }
                    page_size /= 2;
                }
                Err(error) => break Err(error),
            }
        }
    })
    .await
    .map_err(|_| "The remote Sprite did not return its history in time.")??;
    let mut history: RemoteHistory = state_details(reply, "status")?;
    if conversation_id
        .as_ref()
        .is_some_and(|id| id != &history.conversation_id)
    {
        return Err("The remote Sprite returned the wrong conversation.".into());
    }
    history.next_before =
        (history.messages.len() == usize::from(page_size)).then(|| history.messages[0].id.clone());
    Ok(history)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteChat {
    conversation_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    submission: Option<Value>,
}

#[tauri::command]
pub(crate) async fn relay_remote_send(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    sprite_id: String,
    conversation_id: Option<String>,
    text: String,
    files: Option<Vec<AttachmentUpload>>,
) -> Result<RemoteChat, String> {
    require_main(&window)?;
    check_id(conversation_id.as_deref())?;
    let files = prepare_uploads(files.unwrap_or_default())?;
    if files.is_empty() || !text.trim().is_empty() {
        validate_text(&text, "Message", 64_000)?;
    } else if text.len() > 64_000 {
        return Err("Message must contain at most 64000 bytes.".into());
    }
    let (session, peer) = remote.target(&host_id, &sprite_id).await?;
    let mut attachment_transfers = Vec::with_capacity(files.len());
    for (name, bytes) in files {
        let transfer_id = uuid::Uuid::new_v4().to_string();
        let total = bytes.len().div_ceil(CHUNK_MAX) as u16;
        for (index, chunk) in bytes.chunks(CHUNK_MAX).enumerate() {
            session.target(&peer.id, &sprite_id).await?;
            let part = Payload::FilePart {
                transfer_id: transfer_id.clone(),
                index: index as u16,
                total,
                name: name.clone(),
                data: BASE64_URL_SAFE_NO_PAD.encode(chunk),
            };
            session.send(&peer, route(&peer, &sprite_id, part)?).await?;
        }
        attachment_transfers.push(transfer_id);
    }
    let reply = sprite_call(
        &session,
        &peer,
        &sprite_id,
        Payload::Chat {
            text,
            conversation_id: conversation_id.clone(),
            attachments: Vec::new(),
            attachment_transfers,
        },
    )
    .await?;
    let result: RemoteChat = match reply {
        Payload::ChatResult {
            conversation_id: Some(conversation_id),
            error: None,
            ..
        } => RemoteChat {
            conversation_id,
            submission: None,
        },
        reply => state_details(reply, "chatAccepted")?,
    };
    if conversation_id
        .as_ref()
        .is_some_and(|id| id != &result.conversation_id)
    {
        return Err("The remote Sprite accepted the message on a different conversation.".into());
    }
    Ok(result)
}

#[tauri::command]
pub(crate) async fn relay_remote_action(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    sprite_id: String,
    task_id: String,
    action: TaskAction,
) -> Result<(), String> {
    require_main(&window)?;
    validate_id(&task_id)?;
    let expected = match action {
        TaskAction::Stop => "stopRequested",
        TaskAction::Resume => "taskResumed",
    };
    let reply = remote
        .request(&host_id, &sprite_id, Payload::Action { task_id, action })
        .await?;
    state_details::<Value>(reply, expected)?;
    Ok(())
}

#[tauri::command]
pub(crate) async fn relay_remote_approval(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    sprite_id: String,
    approval_id: String,
    allow: bool,
) -> Result<(), String> {
    require_main(&window)?;
    validate_id(&approval_id)?;
    let reply = remote
        .request(
            &host_id,
            &sprite_id,
            Payload::Approval { approval_id, allow },
        )
        .await?;
    state_details::<Value>(reply, "approvalResolved")?;
    Ok(())
}

#[cfg(any(all(feature = "relay-mobile", not(feature = "desktop")), test))]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteAttachmentData {
    name: String,
    data_base64: String,
    mime_type: &'static str,
}

/// Mobile viewers receive only the explicitly requested, authenticated file.
/// A second user gesture in the viewer opens the platform share/save action.
#[cfg(all(feature = "relay-mobile", not(feature = "desktop")))]
#[tauri::command]
pub(crate) async fn relay_remote_attachment_data(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    sprite_id: String,
    conversation_id: String,
    attachment_id: String,
) -> Result<RemoteAttachmentData, String> {
    require_main(&window)?;
    validate_id(&conversation_id)?;
    validate_id(&attachment_id)?;
    let reply = remote
        .request(
            &host_id,
            &sprite_id,
            Payload::AttachmentRequest {
                conversation_id,
                attachment_id,
            },
        )
        .await?;
    attachment_data(reply)
}

#[cfg(any(all(feature = "relay-mobile", not(feature = "desktop")), test))]
fn attachment_data(reply: Payload) -> Result<RemoteAttachmentData, String> {
    let Payload::File { name, data, .. } = reply else {
        return Err("The remote Sprite did not return a file.".into());
    };
    if !valid_filename(&name) {
        return Err("The remote Sprite returned an invalid file name.".into());
    }
    let bytes = decode_file(&data, &BASE64_URL_SAFE_NO_PAD)?;
    // Treat executable documents as downloads, never as web content. Image
    // previews use a verified header instead of a remotely supplied MIME type.
    let mime_type = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else {
        "application/octet-stream"
    };
    Ok(RemoteAttachmentData {
        name,
        data_base64: BASE64_STANDARD.encode(bytes),
        mime_type,
    })
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn relay_remote_attachment(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    sprite_id: String,
    conversation_id: String,
    attachment_id: String,
) -> Result<(), String> {
    use std::io::Write;
    use tauri_plugin_dialog::DialogExt;

    require_main(&window)?;
    validate_id(&conversation_id)?;
    validate_id(&attachment_id)?;
    let reply = remote
        .request(
            &host_id,
            &sprite_id,
            Payload::AttachmentRequest {
                conversation_id,
                attachment_id,
            },
        )
        .await?;
    let Payload::File { name, data, .. } = reply else {
        return Err("The remote Sprite did not return a file.".into());
    };
    if !valid_filename(&name) {
        return Err("The remote Sprite returned an invalid file name.".into());
    }
    let bytes = decode_file(&data, &BASE64_URL_SAFE_NO_PAD)?;
    let (selected, selection) = tokio::sync::oneshot::channel();
    window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Save attachment")
        .set_file_name(name)
        .save_file(move |path| {
            let _ = selected.send(path);
        });
    let Some(path) = selection
        .await
        .map_err(|_| "The save dialog closed unexpectedly.")?
    else {
        return Ok(());
    };
    let path = path
        .into_path()
        .map_err(|_| "Choose a local file to save the attachment.")?;
    tauri::async_runtime::spawn_blocking(move || {
        let mut file = std::fs::File::create_new(&path).map_err(|error| match error.kind() {
            std::io::ErrorKind::AlreadyExists => {
                "That file already exists. Choose a new name to save the attachment."
            }
            _ => "Solar could not create the selected file.",
        })?;
        if file.write_all(&bytes).is_err() {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err("Solar could not write the attachment.");
        }
        Ok(())
    })
    .await
    .map_err(|_| "Saving the attachment was interrupted.")??;
    Ok(())
}

fn check_id(value: Option<&str>) -> Result<(), String> {
    if let Some(id) = value {
        validate_id(id)?;
    }
    Ok(())
}

fn valid_filename(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= 255
        && !name.chars().any(char::is_control)
        && !name.contains(['/', '\\'])
        && !matches!(name, "." | "..")
}

fn decode_file(data: &str, encoding: &impl base64::Engine) -> Result<Vec<u8>, String> {
    if data.len() > FILE_MAX.div_ceil(3) * 4 {
        return Err("A Relay attachment exceeds 10 MiB.".into());
    }
    let bytes = encoding
        .decode(data)
        .map_err(|_| "Relay attachment encoding is invalid.")?;
    if bytes.is_empty() || bytes.len() > FILE_MAX {
        return Err("A Relay attachment must contain between one byte and 10 MiB.".into());
    }
    Ok(bytes)
}

fn prepare_uploads(files: Vec<AttachmentUpload>) -> Result<Vec<(String, Vec<u8>)>, String> {
    if files.len() > MAX_ATTACHMENTS {
        return Err("Attach at most eight files per message.".into());
    }
    let mut budget = TOTAL_MAX;
    let mut uploads = Vec::with_capacity(files.len());
    for file in files {
        if !valid_filename(&file.name) {
            return Err("An attachment name is invalid.".into());
        }
        let bytes = decode_file(&file.data_base64, &BASE64_STANDARD)?;
        budget = budget
            .checked_sub(bytes.len())
            .ok_or("Attachments total more than 20 MiB.")?;
        uploads.push((file.name, bytes));
    }
    Ok(uploads)
}

#[cfg(test)]
mod companion_contract_tests {
    use super::*;

    fn file(name: &str, bytes: &[u8]) -> Payload {
        Payload::File {
            request_id: Some("request".into()),
            name: name.into(),
            data: BASE64_URL_SAFE_NO_PAD.encode(bytes),
        }
    }

    #[test]
    fn companion_attachment_converts_only_the_requested_file_to_standard_base64() {
        let png = b"\x89PNG\r\n\x1a\nfixture";
        let result = attachment_data(file("photo.png", png)).unwrap();
        assert_eq!(result.name, "photo.png");
        assert_eq!(result.mime_type, "image/png");
        assert_eq!(BASE64_STANDARD.decode(&result.data_base64).unwrap(), png);
        let html = attachment_data(file("page.html", b"<script>unsafe()</script>")).unwrap();
        assert_eq!(html.mime_type, "application/octet-stream");
    }

    #[test]
    fn companion_attachment_rejects_paths_empty_files_and_unexpected_responses() {
        assert!(attachment_data(file("../escape", b"text")).is_err());
        assert!(attachment_data(file("empty.txt", b"")).is_err());
        assert!(attachment_data(Payload::Ping).is_err());
        assert!(
            decode_file(
                &"a".repeat(FILE_MAX.div_ceil(3) * 4 + 1),
                &BASE64_URL_SAFE_NO_PAD
            )
            .is_err()
        );
    }

    #[test]
    fn companion_uploads_preserve_bytes_and_reject_unsafe_names_and_total_limit() {
        let upload = |name: &str, bytes: &[u8]| AttachmentUpload {
            name: name.into(),
            data_base64: BASE64_STANDARD.encode(bytes),
        };
        let result = prepare_uploads(vec![upload("note.txt", b"hello")]).unwrap();
        assert_eq!(result, vec![("note.txt".into(), b"hello".to_vec())]);
        assert!(prepare_uploads(vec![upload("folder/note.txt", b"hello")]).is_err());
        assert!(prepare_uploads((0..9).map(|_| upload("note.txt", b"x")).collect()).is_err());
        let bytes = vec![0; FILE_MAX];
        assert!(
            prepare_uploads(vec![
                upload("a", &bytes),
                upload("b", &bytes),
                upload("c", b"x")
            ])
            .is_err()
        );
    }
}
