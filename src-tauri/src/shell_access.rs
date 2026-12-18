//! Host-only per-Sprite policy. Keep grants out of editable prompts,
//! exported Sprite configurations, and remote settings operations.
use crate::{
    engine::{Engine, SHELL_ACCESS_KIND},
    relay_terminal::require_desktop,
};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Arc};
use tauri::{State, WebviewWindow};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Mode {
    #[default]
    Auto,
    Sandbox,
    Account,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Access {
    pub terminal: Mode,
    pub commands: Mode,
}

impl Engine {
    fn read_shell_access(&self, sprite: &str) -> Result<Access, String> {
        Ok(self
            .store
            .get(SHELL_ACCESS_KIND, sprite)?
            .unwrap_or_default())
    }

    fn save_shell_access(
        &self,
        sprite: &str,
        access: Access,
        confirmed: bool,
    ) -> Result<Access, String> {
        let _write = self
            .orbit_write
            .lock()
            .map_err(|_| "Sprite storage unavailable")?;
        self.ensure_running()?;
        self.orbit(sprite)?;
        if self.headless || !crate::relay_terminal::SUPPORTED {
            return Err("Change shell access on a Mac or Linux desktop.".into());
        }
        let previous = self.read_shell_access(sprite)?;
        if !confirmed
            && ((access.terminal == Mode::Account && previous.terminal != Mode::Account)
                || (access.commands == Mode::Account && previous.commands != Mode::Account))
        {
            return Err("Confirm normal account access on this computer first.".into());
        }
        self.store.put(SHELL_ACCESS_KIND, sprite, &access)?;
        // An already running PTY cannot adopt a more restrictive policy.
        if previous.terminal != access.terminal {
            self.terminals.close_sprite(sprite);
        }
        Ok(access)
    }

    fn guard_solar_files(&self, denied: &mut Vec<PathBuf>) {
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

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn terminal_roots(
        &self,
        sprite: &str,
        remote: bool,
    ) -> Result<Vec<PathBuf>, String> {
        let mode = self.read_shell_access(sprite)?.terminal;
        if mode == Mode::Account {
            return Ok(Vec::new());
        }
        let mut denied = self.protected_roots_for(&[sprite.to_owned()])?;
        if remote || mode == Mode::Sandbox {
            self.guard_solar_files(&mut denied);
        }
        Ok(denied)
    }

    pub(crate) fn shell_roots(
        &self,
        ancestry: &[String],
        bound_secrets: bool,
    ) -> Result<Vec<PathBuf>, String> {
        let mut denied = self.protected_roots_for(ancestry)?;
        if self.headless || !crate::relay_terminal::SUPPORTED || ancestry.is_empty() {
            return Ok(denied);
        }
        // A delegated command cannot inherit broader permissions from a child
        // or use a parent's exception for a different Sprite. Bound vault
        // commands always use their dedicated protected path.
        let mut account = !bound_secrets;
        for sprite in ancestry {
            match self.read_shell_access(sprite)?.commands {
                Mode::Sandbox => {
                    self.guard_solar_files(&mut denied);
                    return Ok(denied);
                }
                Mode::Auto => account = false,
                Mode::Account => {}
            }
        }
        if account {
            denied.clear();
        }
        Ok(denied)
    }
}

#[tauri::command]
pub(crate) fn sprite_shell_access(
    window: WebviewWindow,
    engine: State<'_, Arc<Engine>>,
    sprite_id: String,
) -> Result<Access, String> {
    require_desktop(&window, &engine)?;
    engine.orbit(&sprite_id)?;
    engine.read_shell_access(&sprite_id)
}

#[tauri::command]
pub(crate) fn set_sprite_shell_access(
    window: WebviewWindow,
    engine: State<'_, Arc<Engine>>,
    sprite_id: String,
    access: Access,
    confirmed: bool,
) -> Result<Access, String> {
    require_desktop(&window, &engine)?;
    engine.save_shell_access(&sprite_id, access, confirmed)
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use crate::{relay_terminal::Access as Caller, test_support::add_assistant};
    use solar_relay_protocol::{TerminalAction, TerminalDirectory};

    #[tokio::test]
    async fn shell_modes_require_local_consent_and_never_grant_relay_access() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        add_assistant(&engine);
        let id = "assistant";
        let ancestry = vec![id.to_owned()];
        assert_eq!(engine.read_shell_access(id).unwrap(), Access::default());
        assert!(!engine.terminal_roots(id, true).unwrap().is_empty());
        let user = Access {
            terminal: Mode::Account,
            commands: Mode::Sandbox,
        };
        assert!(engine.save_shell_access(id, user, false).is_err());
        engine.save_shell_access(id, user, true).unwrap();
        assert!(engine.terminal_roots(id, true).unwrap().is_empty());
        assert!(engine.terminal_roots(id, false).unwrap().is_empty());
        assert!(!engine.shell_roots(&ancestry, false).unwrap().is_empty());
        let open = || TerminalAction::Open {
            directory: TerminalDirectory::Workspace,
            cols: 80,
            rows: 24,
        };
        let peer = || Caller::Paired {
            relay: "private",
            legacy: true,
            host: "host",
            device: "phone",
            expires_at: chrono::Utc::now().timestamp() + 30,
        };
        assert!(engine.terminal_action(id, peer(), open()).await.is_err());
        crate::relay_sharing::set_terminal_access(&engine, "private", true, "host", id, true)
            .unwrap();
        let remote = engine.terminal_action(id, peer(), open()).await.unwrap();
        let term = engine
            .terminal_action(id, Caller::Local, open())
            .await
            .unwrap();
        let reversed = Access {
            terminal: Mode::Sandbox,
            commands: Mode::Account,
        };
        assert!(engine.save_shell_access(id, reversed, false).is_err());
        engine.save_shell_access(id, reversed, true).unwrap();
        let exchange = |term: &serde_json::Value| TerminalAction::Exchange {
            session_id: term["sessionId"].as_str().unwrap().into(),
            cursor: 0,
            sequence: 1,
            input: String::new(),
            cols: 80,
            rows: 24,
        };
        assert!(
            engine
                .terminal_action(id, Caller::Local, exchange(&term))
                .await
                .is_err()
        );
        assert!(
            engine
                .terminal_action(id, peer(), exchange(&remote))
                .await
                .is_err()
        );
        assert!(!engine.terminal_roots(id, false).unwrap().is_empty());
        assert!(engine.shell_roots(&ancestry, false).unwrap().is_empty());
        let project = tempfile::tempdir().unwrap();
        engine
            .add_project_for_agent(
                &ancestry,
                id,
                Some(project.path().to_str().unwrap().into()),
                None,
                &Default::default(),
            )
            .unwrap();
        let mut sprite = engine.orbit(id).unwrap();
        sprite.project_ids.clear();
        engine.save_orbit(sprite.clone()).unwrap();
        // The exception only applies to this Sprite's regular shell commands.
        let protected = engine.protected_roots_for(&ancestry).unwrap();
        assert!(protected.contains(&project.path().canonicalize().unwrap()));
        assert!(engine.shell_roots(&ancestry, false).unwrap().is_empty());
        assert_eq!(engine.shell_roots(&ancestry, true).unwrap(), protected);
        sprite.id = "other".into();
        sprite.name = "Other".into();
        engine.save_orbit(sprite).unwrap();
        for chain in [[id, "other"], ["other", id]] {
            let chain = chain.map(str::to_owned);
            assert_eq!(engine.shell_roots(&chain, false).unwrap(), protected);
        }
        engine.shutdown().await;
        drop(engine);
        let engine = Engine::open(root.path().into()).unwrap();
        assert_eq!(engine.read_shell_access(id).unwrap(), reversed);
        engine.delete_orbit(id).unwrap();
        assert_eq!(engine.read_shell_access(id).unwrap(), Access::default());
        engine.shutdown().await;
    }
}
