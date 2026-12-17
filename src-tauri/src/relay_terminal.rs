//! Interactive user sessions. Never registered as a model tool or written to chat.
//! The paired caller is derived from the authenticated envelope, never from the payload.
use crate::engine::Engine;
use serde_json::Value;
use solar_relay_protocol::TerminalAction;
use std::sync::Arc;
use tauri::{State, WebviewWindow};

pub(crate) const SUPPORTED: bool = cfg!(any(target_os = "macos", target_os = "linux"));

pub(crate) fn require_desktop(window: &WebviewWindow, engine: &Engine) -> Result<(), String> {
    if window.label() != "main" || engine.headless {
        return Err("Open Solar’s main desktop window to use this feature.".into());
    }
    engine.ensure_running()
}

#[tauri::command]
pub(crate) async fn local_terminal(
    window: WebviewWindow,
    engine: State<'_, Arc<Engine>>,
    sprite_id: String,
    action: TerminalAction,
) -> Result<Value, String> {
    require_desktop(&window, &engine)?;
    engine
        .terminal_action(&sprite_id, Access::Local, action)
        .await
}

#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
pub(crate) enum Access<'a> {
    Local,
    Paired {
        relay: &'a str,
        legacy: bool,
        host: &'a str,
        device: &'a str,
        expires_at: i64,
    },
}

pub(crate) use platform::Terminals;

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod platform {
    use super::*;
    #[derive(Default)]
    pub(crate) struct Terminals;
    impl Terminals {
        pub(crate) fn revoke(&self, _: &str, _: &str) {}
        pub(crate) fn retain_peers(&self, _: &str, _: &[String]) {}
        pub(crate) fn clear(&self) {}
    }
    impl Engine {
        pub(crate) async fn terminal_action(
            &self,
            _: &str,
            _: Access<'_>,
            _: TerminalAction,
        ) -> Result<Value, String> {
            Err("Terminal hosting requires a Mac or Linux desktop.".into())
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod platform {
    use super::*;
    use base64::{Engine as _, prelude::BASE64_STANDARD};
    use serde_json::json;
    use solar_relay_protocol::TerminalDirectory;
    use solar_tools::{LocalAccess, ToolContext, terminal::Terminal};
    use std::{
        collections::HashMap,
        sync::Mutex,
        time::{Duration, Instant},
    };
    use uuid::Uuid;

    const CLOSED: &str = "This terminal session is unavailable. Open a new session.";
    const DENIED: &str = "Terminal access is disabled on the host.";
    const MAX_INPUT: usize = 8192;
    const IDLE: Duration = Duration::from_secs(600);
    const DISCONNECTED: Duration = Duration::from_secs(90);

    #[derive(PartialEq, Eq)]
    struct Owner {
        sprite: String,
        paired: Option<Pairing>,
    }

    #[derive(PartialEq, Eq)]
    struct Pairing {
        relay: String,
        host: String,
        device: String,
    }

    struct Session {
        owner: Owner,
        process: Terminal,
        contact: Instant,
        last_input: Instant,
        sequence: u64,
        cursor: u64,
    }

    impl Session {
        fn live(&self) -> bool {
            lease_active(self.contact.elapsed(), self.last_input.elapsed())
        }
    }

    fn lease_active(disconnected: Duration, idle: Duration) -> bool {
        disconnected < DISCONNECTED && idle < IDLE
    }

    #[test]
    fn terminal_disconnection_and_idle_expiry_are_independent() {
        assert!(lease_active(
            Duration::from_secs(89),
            Duration::from_secs(599)
        ));
        assert!(!lease_active(
            Duration::from_secs(90),
            Duration::from_secs(90)
        ));
        assert!(!lease_active(Duration::ZERO, Duration::from_secs(600)));
    }

    #[derive(Default)]
    pub(crate) struct Terminals(Mutex<HashMap<String, Session>>);

    impl Terminals {
        pub(crate) fn clear(&self) {
            self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
        }
        pub(crate) fn revoke(&self, relay: &str, sprite: &str) {
            self.0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|_, s| {
                    s.owner.sprite != sprite
                        || s.owner.paired.as_ref().is_none_or(|p| p.relay != relay)
                });
        }
        pub(crate) fn retain_peers(&self, relay: &str, peers: &[String]) {
            self.0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|_, s| {
                    s.owner
                        .paired
                        .as_ref()
                        .is_none_or(|p| p.relay != relay || peers.contains(&p.device))
                });
        }
    }

    fn size(cols: u16, rows: u16) -> Result<(), String> {
        if !(20..=240).contains(&cols) || !(5..=100).contains(&rows) {
            return Err("Invalid terminal dimensions.".into());
        }
        Ok(())
    }

    fn reply(id: &str, output: &[u8], cursor: u64, exited: bool, truncated: bool) -> Value {
        json!({"kind":"terminal", "sessionId":id, "cursor":cursor,
               "exited":exited, "truncated":truncated, "output":BASE64_STANDARD.encode(output)})
    }

    impl Engine {
        fn terminal_context(
            &self,
            sprite: &str,
            directory: TerminalDirectory,
            remote: bool,
        ) -> Result<ToolContext, String> {
            let workspace = match directory {
                TerminalDirectory::Workspace => self.workspace(sprite)?,
                TerminalDirectory::Home => std::env::home_dir()
                    .filter(|path| path.is_absolute() && path.is_dir())
                    .ok_or("Your account home folder is unavailable.")?,
            };
            let mut denied = self.protected_roots_for(&[sprite.to_owned()])?;
            if remote {
                // Keep the host pairing keys and the local consent database out of
                // a remote shell, even on hosts with no vault entries yet.
                denied.extend(
                    [
                        "relay",
                        "solar.sqlite",
                        "solar.sqlite-wal",
                        "solar.sqlite-shm",
                        crate::secret_vault::VAULT_DIRECTORY,
                    ]
                    .map(|path| self.data_dir.join(path)),
                );
                denied.sort();
                denied.dedup();
            }
            Ok(ToolContext {
                local_access: if denied.is_empty() {
                    LocalAccess::UserAccount
                } else {
                    LocalAccess::GuardedAccount
                },
                sprite_id: sprite.to_owned(),
                allowed_roots: vec![workspace.clone()],
                workspace,
                data_directory: self.store.orbit_dir(sprite)?,
                mounts: Vec::new(),
                denied_roots: denied,
                allow_host_execution: true,
                screen_share_allowed: false,
                progress: None,
                cancellation: Default::default(),
            })
        }

        pub(crate) async fn terminal_action(
            self: &Arc<Self>,
            sprite: &str,
            access: Access<'_>,
            action: TerminalAction,
        ) -> Result<Value, String> {
            let _gate = self.vault.tool_gate.read().await;
            // Serialize startup with project changes and Relay revocation. Once open,
            // each session is removed synchronously when its policy is invalidated.
            let _write = if matches!(action, TerminalAction::Open { .. }) {
                Some(self.orbit_write.lock().map_err(|_| CLOSED)?)
            } else {
                None
            };
            let _sharing = self.conversation_creation.lock().map_err(|_| CLOSED)?;
            self.ensure_running()?;
            if self.headless {
                return Err(DENIED.into());
            }
            let paired = match access {
                Access::Paired {
                    relay,
                    legacy,
                    host,
                    device,
                    expires_at,
                } => {
                    let now = chrono::Utc::now().timestamp();
                    if expires_at <= now || expires_at > now + 60 {
                        return Err(
                            "This terminal request expired. Check the device clocks.".into()
                        );
                    }
                    if !crate::relay_sharing::read_locked(self, relay, legacy)?
                        .permits_terminal(sprite, host)
                    {
                        return Err(DENIED.into());
                    }
                    Some(Pairing {
                        relay: relay.into(),
                        host: host.into(),
                        device: device.into(),
                    })
                }
                Access::Local => None,
            };
            let owner = Owner {
                sprite: sprite.into(),
                paired,
            };
            let mut sessions = self.terminals.0.lock().map_err(|_| CLOSED)?;
            match action {
                TerminalAction::Open {
                    cols,
                    rows,
                    directory,
                } => {
                    size(cols, rows)?;
                    if !self.orbit(sprite)?.enabled {
                        return Err(DENIED.into());
                    }
                    sessions.retain(|_, s| s.live() && s.owner != owner);
                    if sessions.len() >= 8 {
                        return Err("Close another terminal before opening a new one.".into());
                    }
                    let ctx = self.terminal_context(sprite, directory, owner.paired.is_some())?;
                    let process = Terminal::start(&ctx, cols, rows)?;
                    let now = Instant::now();
                    let id = Uuid::new_v4().to_string();
                    sessions.insert(
                        id.clone(),
                        Session {
                            owner,
                            process,
                            contact: now,
                            last_input: now,
                            sequence: 0,
                            cursor: 0,
                        },
                    );
                    let weak = Arc::downgrade(self);
                    let lease = id.clone();
                    tokio::spawn(async move {
                        loop {
                            tokio::time::sleep(Duration::from_secs(5)).await;
                            let Some(engine) = weak.upgrade() else { break };
                            let Ok(mut sessions) = engine.terminals.0.lock() else {
                                break;
                            };
                            let Some(session) = sessions.get(&lease) else {
                                break;
                            };
                            if !session.live() {
                                sessions.remove(&lease);
                                break;
                            }
                        }
                    });
                    Ok(reply(&id, &[], 0, false, false))
                }
                TerminalAction::Close { session_id } => {
                    if sessions.get(&session_id).is_none_or(|s| s.owner != owner) {
                        return Err(CLOSED.into());
                    }
                    sessions.remove(&session_id);
                    Ok(reply(&session_id, &[], 0, true, false))
                }
                TerminalAction::Exchange {
                    session_id,
                    sequence,
                    cursor,
                    input,
                    cols,
                    rows,
                } => {
                    size(cols, rows)?;
                    let session = sessions
                        .get_mut(&session_id)
                        .filter(|s| s.owner == owner)
                        .ok_or(CLOSED)?;
                    if !session.live() {
                        sessions.remove(&session_id);
                        return Err(CLOSED.into());
                    }
                    if sequence != session.sequence + 1
                        || session.cursor != cursor
                        || input.len() > MAX_INPUT.div_ceil(3) * 4
                    {
                        return Err("Terminal input was out of order or too large.".into());
                    }
                    let input = BASE64_STANDARD
                        .decode(input)
                        .map_err(|_| "Invalid terminal input.")?;
                    if input.len() > MAX_INPUT {
                        return Err("Terminal input is too large.".into());
                    }
                    let chunk = match session.process.exchange(cursor, &input, cols, rows) {
                        Ok(chunk) => chunk,
                        Err(err) => {
                            sessions.remove(&session_id);
                            return Err(err);
                        }
                    };
                    session.contact = Instant::now();
                    if !input.is_empty() {
                        session.last_input = session.contact;
                    }
                    session.sequence = sequence;
                    session.cursor = chunk.cursor;
                    if chunk.exited {
                        sessions.remove(&session_id);
                    }
                    Ok(reply(
                        &session_id,
                        &chunk.output,
                        chunk.cursor,
                        chunk.exited,
                        chunk.truncated,
                    ))
                }
            }
        }
    }
}
