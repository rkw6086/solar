//! Keeps Relay grants alongside the workspace. A grant belongs to one pairing URL.
use crate::{
    engine::{Engine, validate_id},
    model::{Conversation, Orbit},
    relay_connections::RelayConnections,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use tauri::State;

const SHARING: &str = "relay_sharing";

#[derive(Default, Deserialize, Serialize)]
struct RelaySharing {
    sprites: BTreeSet<String>,
    teams: BTreeSet<String>,
    // A new pairing, even with the same Relay URL, needs fresh local consent.
    #[serde(default)]
    terminals: BTreeMap<String, String>,
    #[serde(default)]
    browsers: BTreeMap<String, String>,
    #[serde(default)]
    tunnels: BTreeMap<String, TunnelGrant>,
}

#[derive(Deserialize, Serialize)]
struct TunnelGrant {
    host: String,
    enabled: bool,
    policy: crate::tunnel::Policy,
}

pub(crate) struct RelayShareScope {
    grants: RelaySharing,
    enabled: BTreeSet<String>,
}

impl RelayShareScope {
    pub(crate) fn permits_sprite(&self, sprite_id: &str) -> bool {
        self.grants.sprites.contains(sprite_id) && self.enabled.contains(sprite_id)
    }

    pub(crate) fn permits_terminal(&self, sprite_id: &str, host_id: &str) -> bool {
        crate::relay_terminal::SUPPORTED
            && self.permits_sprite(sprite_id)
            && self
                .grants
                .terminals
                .get(sprite_id)
                .is_some_and(|id| id == host_id)
    }

    pub(crate) fn permits_browser(&self, sprite_id: &str, host_id: &str) -> bool {
        self.permits_sprite(sprite_id)
            && self
                .grants
                .browsers
                .get(sprite_id)
                .is_some_and(|id| id == host_id)
    }

    pub(crate) fn tunnel(&self, sprite: &str, host: &str) -> Option<&crate::tunnel::Policy> {
        self.grants
            .tunnels
            .get(sprite)
            .filter(|g| g.host == host && g.enabled && self.permits_sprite(sprite))
            .map(|g| &g.policy)
    }

    pub(crate) fn permits_team(&self, team: &Conversation) -> bool {
        team.is_team()
            && self.grants.teams.contains(&team.id)
            && team.sprite_ids.iter().any(|id| id == &team.lead_sprite_id)
            && team
                .sprite_ids
                .iter()
                .all(|id| self.grants.sprites.contains(id))
            && team.sprite_ids.iter().any(|id| self.enabled.contains(id))
    }

    fn missing(&self, team: &Conversation) -> BTreeSet<String> {
        team.sprite_ids
            .iter()
            .filter(|id| !self.grants.sprites.contains(*id))
            .cloned()
            .collect()
    }

    fn team_state(&self, team: &Conversation) -> TeamShareState {
        TeamShareState {
            shared: self.permits_team(team),
            unshared_sprite_ids: self.missing(team),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TeamShareState {
    shared: bool,
    unshared_sprite_ids: BTreeSet<String>,
}

fn enabled(engine: &Engine) -> Result<BTreeSet<String>, String> {
    Ok(engine
        .store
        .list::<Orbit>("orbits")?
        .into_iter()
        .filter(|sprite| sprite.enabled)
        .map(|sprite| sprite.id)
        .collect())
}

/// The caller holds `Engine::conversation_creation` across validation and the protected action.
pub(crate) fn read_locked(
    engine: &Engine,
    relay_id: &str,
    legacy: bool,
) -> Result<RelayShareScope, String> {
    let enabled = enabled(engine)?;
    let grants = if let Some(grants) = engine.store.get(SHARING, relay_id)? {
        grants
    } else if legacy {
        let grants = RelaySharing {
            sprites: enabled.clone(),
            ..RelaySharing::default()
        };
        engine.store.put(SHARING, relay_id, &grants)?;
        grants
    } else {
        RelaySharing::default()
    };
    Ok(RelayShareScope { grants, enabled })
}

pub(crate) fn sharing_scope(
    engine: &Engine,
    relay_id: &str,
    legacy: bool,
) -> Result<RelayShareScope, String> {
    let _lock = engine
        .conversation_creation
        .lock()
        .map_err(|_| "Relay sharing is unavailable")?;
    read_locked(engine, relay_id, legacy)
}

fn team_by_id(engine: &Engine, conversation_id: &str) -> Result<Conversation, String> {
    validate_id(conversation_id)?;
    engine
        .store
        .get::<Conversation>("conversations", conversation_id)?
        .filter(Conversation::is_team)
        .ok_or_else(|| "That Team is no longer available.".to_owned())
}

pub(super) fn set_team_sharing(
    engine: &Engine,
    relay_id: &str,
    legacy: bool,
    conversation_id: &str,
    shared: bool,
    approved: BTreeSet<String>,
) -> Result<TeamShareState, String> {
    engine.ensure_running()?;
    let _lock = engine
        .conversation_creation
        .lock()
        .map_err(|_| "Relay sharing is unavailable")?;
    let team = team_by_id(engine, conversation_id)?;
    let mut scope = read_locked(engine, relay_id, legacy)?;
    if shared {
        if team.sprite_ids.iter().any(|id| !scope.enabled.contains(id)) {
            return Err("Enable all the Sprites on this Team before sharing it.".into());
        }
        let missing = scope.missing(&team);
        if scope.permits_team(&team) {
            return Ok(scope.team_state(&team));
        }
        if approved != missing {
            return Err("The Team’s Relay permissions changed. Review the Sprites and approve sharing again.".into());
        }
        scope.grants.sprites.extend(missing);
        scope.grants.teams.insert(team.id.clone());
    } else {
        scope.grants.teams.remove(&team.id);
    }
    engine.store.put(SHARING, relay_id, &scope.grants)?;
    engine.changed();
    Ok(scope.team_state(&team))
}

pub(crate) fn forget_sprite(engine: &Engine, sprite_id: &str) -> Result<(), String> {
    let _lock = engine
        .conversation_creation
        .lock()
        .map_err(|_| "Relay sharing is unavailable")?;
    for id in engine.store.document_ids(SHARING)? {
        if let Some(mut grants) = engine.store.get::<RelaySharing>(SHARING, &id)? {
            grants.sprites.remove(sprite_id);
            grants.terminals.remove(sprite_id);
            grants.browsers.remove(sprite_id);
            grants.tunnels.remove(sprite_id);
            engine.tunnels.revoke(&id, sprite_id);
            engine.remote_browser.revoke(&id, sprite_id);
            engine.store.put(SHARING, &id, &grants)?;
        }
    }
    Ok(())
}

pub(super) fn set_sprite_sharing(
    engine: &Engine,
    relay_id: &str,
    legacy: bool,
    sprite_id: &str,
    shared: bool,
) -> Result<bool, String> {
    engine.ensure_running()?;
    let _lock = engine
        .conversation_creation
        .lock()
        .map_err(|_| "Relay sharing is unavailable")?;
    engine.orbit(sprite_id)?;
    let mut scope = read_locked(engine, relay_id, legacy)?;
    if shared {
        scope.grants.sprites.insert(sprite_id.to_owned());
    } else {
        scope.grants.sprites.remove(sprite_id);
        scope.grants.terminals.remove(sprite_id);
        scope.grants.browsers.remove(sprite_id);
        scope.grants.tunnels.remove(sprite_id);
        for team in engine.store.list::<Conversation>("conversations")? {
            if team.sprite_ids.iter().any(|id| id == sprite_id) {
                scope.grants.teams.remove(&team.id);
            }
        }
    }
    engine.store.put(SHARING, relay_id, &scope.grants)?;
    if !shared {
        engine.terminals.revoke(relay_id, sprite_id);
        engine.remote_browser.revoke(relay_id, sprite_id);
        engine.tunnels.revoke(relay_id, sprite_id);
    }
    engine.changed();
    Ok(shared)
}

#[tauri::command]
pub(crate) async fn relay_browser_access(
    window: tauri::WebviewWindow,
    engine: State<'_, Arc<Engine>>,
    connections: State<'_, RelayConnections>,
    sprite_id: String,
    relay_id: String,
) -> Result<serde_json::Value, String> {
    crate::relay_terminal::require_desktop(&window, &engine)?;
    let (legacy, host) = connections.verified_host(&relay_id).await?;
    let scope = sharing_scope(&engine, &relay_id, legacy)?;
    Ok(serde_json::json!({
        "supported":true,
        "enabled":scope.permits_browser(&sprite_id,&host),
    }))
}

#[tauri::command]
pub(crate) async fn relay_set_browser_access(
    window: tauri::WebviewWindow,
    engine: State<'_, Arc<Engine>>,
    connections: State<'_, RelayConnections>,
    sprite_id: String,
    relay_id: String,
    enabled: bool,
) -> Result<bool, String> {
    crate::relay_terminal::require_desktop(&window, &engine)?;
    let (legacy, host) = connections.verified_host(&relay_id).await?;
    set_browser_access(&engine, &relay_id, legacy, &host, &sprite_id, enabled)
}

pub(crate) fn set_browser_access(
    engine: &Engine,
    relay_id: &str,
    legacy: bool,
    host_id: &str,
    sprite_id: &str,
    enabled: bool,
) -> Result<bool, String> {
    engine.ensure_running()?;
    let _lock = engine
        .conversation_creation
        .lock()
        .map_err(|_| "Relay sharing is unavailable")?;
    let mut scope = read_locked(engine, relay_id, legacy)?;
    if enabled {
        if engine.headless || !scope.permits_sprite(sprite_id) {
            return Err("Share an enabled desktop Sprite on this Relay first.".into());
        }
        scope
            .grants
            .browsers
            .insert(sprite_id.to_owned(), host_id.to_owned());
    } else {
        scope.grants.browsers.remove(sprite_id);
    }
    engine.store.put(SHARING, relay_id, &scope.grants)?;
    engine.remote_browser.revoke(relay_id, sprite_id);
    engine.changed();
    Ok(enabled)
}

#[tauri::command]
pub(crate) async fn relay_tunnel_access(
    window: tauri::WebviewWindow,
    engine: State<'_, Arc<Engine>>,
    connections: State<'_, RelayConnections>,
    sprite_id: String,
    relay_id: String,
) -> Result<serde_json::Value, String> {
    crate::relay_terminal::require_desktop(&window, &engine)?;
    let (legacy, host) = connections.verified_host(&relay_id).await?;
    let scope = sharing_scope(&engine, &relay_id, legacy)?;
    let saved = scope
        .grants
        .tunnels
        .get(&sprite_id)
        .filter(|grant| grant.host == host);
    let policy = saved.map(|grant| grant.policy.clone()).unwrap_or_default();
    Ok(serde_json::json!({
        "supported": true,
        "enabled": scope.tunnel(&sprite_id, &host).is_some(),
        "allHosts": policy.all_hosts,
        "allowedHosts": policy.allowed_hosts,
    }))
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn relay_set_tunnel_access(
    window: tauri::WebviewWindow,
    engine: State<'_, Arc<Engine>>,
    connections: State<'_, RelayConnections>,
    sprite_id: String,
    relay_id: String,
    enabled: bool,
    all_hosts: bool,
    allowed_hosts: Vec<String>,
) -> Result<bool, String> {
    crate::relay_terminal::require_desktop(&window, &engine)?;
    let (legacy, host) = connections.verified_host(&relay_id).await?;
    let policy = crate::tunnel::Policy {
        all_hosts,
        allowed_hosts,
    };
    set_tunnel_access(
        &engine, &relay_id, legacy, &host, &sprite_id, enabled, policy,
    )
}

pub(crate) fn set_tunnel_access(
    engine: &Engine,
    relay_id: &str,
    legacy: bool,
    host_id: &str,
    sprite_id: &str,
    enabled: bool,
    policy: crate::tunnel::Policy,
) -> Result<bool, String> {
    engine.ensure_running()?;
    let _lock = engine
        .conversation_creation
        .lock()
        .map_err(|_| "Relay sharing is unavailable")?;
    let mut scope = read_locked(engine, relay_id, legacy)?;
    if enabled {
        if engine.headless || !scope.permits_sprite(sprite_id) {
            return Err("Share an enabled desktop Sprite on this Relay first.".into());
        }
        scope.grants.tunnels.insert(
            sprite_id.to_string(),
            TunnelGrant {
                host: host_id.to_string(),
                enabled,
                policy: policy.validated()?,
            },
        );
    } else if let Some(grant) = scope.grants.tunnels.get_mut(sprite_id) {
        // Disabling must always work, even with an unfinished list in the editor.
        grant.enabled = false;
    }
    engine.store.put(SHARING, relay_id, &scope.grants)?;
    engine.tunnels.revoke(relay_id, sprite_id);
    engine.changed();
    Ok(enabled)
}

#[tauri::command]
pub(crate) async fn relay_terminal_access(
    window: tauri::WebviewWindow,
    engine: State<'_, Arc<Engine>>,
    connections: State<'_, RelayConnections>,
    sprite_id: String,
    relay_id: String,
) -> Result<serde_json::Value, String> {
    crate::relay_terminal::require_desktop(&window, &engine)?;
    let (legacy, host) = connections.verified_host(&relay_id).await?;
    let scope = sharing_scope(&engine, &relay_id, legacy)?;
    Ok(serde_json::json!({
        "supported":crate::relay_terminal::SUPPORTED,
        "enabled":scope.permits_terminal(&sprite_id, &host),
    }))
}

#[tauri::command]
pub(crate) async fn relay_set_terminal_access(
    window: tauri::WebviewWindow,
    engine: State<'_, Arc<Engine>>,
    connections: State<'_, RelayConnections>,
    sprite_id: String,
    relay_id: String,
    enabled: bool,
) -> Result<bool, String> {
    crate::relay_terminal::require_desktop(&window, &engine)?;
    let (legacy, host) = connections.verified_host(&relay_id).await?;
    set_terminal_access(&engine, &relay_id, legacy, &host, &sprite_id, enabled)
}

pub(crate) fn set_terminal_access(
    engine: &Engine,
    relay_id: &str,
    legacy: bool,
    host_id: &str,
    sprite_id: &str,
    enabled: bool,
) -> Result<bool, String> {
    engine.ensure_running()?;
    let _lock = engine
        .conversation_creation
        .lock()
        .map_err(|_| "Relay sharing is unavailable")?;
    let mut scope = read_locked(engine, relay_id, legacy)?;
    if enabled {
        if engine.headless || !crate::relay_terminal::SUPPORTED || !scope.permits_sprite(sprite_id)
        {
            return Err("Share an enabled desktop Sprite on this Relay first.".into());
        }
        scope
            .grants
            .terminals
            .insert(sprite_id.to_owned(), host_id.to_owned());
    } else {
        scope.grants.terminals.remove(sprite_id);
    }
    engine.store.put(SHARING, relay_id, &scope.grants)?;
    engine.terminals.revoke(relay_id, sprite_id);
    engine.changed();
    Ok(enabled)
}

#[tauri::command]
pub(crate) async fn relay_sprite_sharing(
    engine: State<'_, Arc<Engine>>,
    connections: State<'_, RelayConnections>,
    sprite_id: String,
    relay_id: String,
) -> Result<bool, String> {
    let legacy = connections.verify_paired(&relay_id).await?;
    engine.orbit(&sprite_id)?;
    Ok(sharing_scope(&engine, &relay_id, legacy)?
        .grants
        .sprites
        .contains(&sprite_id))
}

#[tauri::command]
pub(crate) async fn relay_set_sprite_sharing(
    engine: State<'_, Arc<Engine>>,
    connections: State<'_, RelayConnections>,
    sprite_id: String,
    relay_id: String,
    shared: bool,
) -> Result<bool, String> {
    let legacy = connections.verify_paired(&relay_id).await?;
    set_sprite_sharing(&engine, &relay_id, legacy, &sprite_id, shared)
}

#[tauri::command]
pub(crate) async fn relay_team_sharing(
    engine: State<'_, Arc<Engine>>,
    connections: State<'_, RelayConnections>,
    conversation_id: String,
    relay_id: String,
) -> Result<TeamShareState, String> {
    let legacy = connections.verify_paired(&relay_id).await?;
    let _lock = engine
        .conversation_creation
        .lock()
        .map_err(|_| "Relay sharing is unavailable")?;
    let team = team_by_id(&engine, &conversation_id)?;
    Ok(read_locked(&engine, &relay_id, legacy)?.team_state(&team))
}

#[tauri::command]
pub(crate) async fn relay_set_team_sharing(
    engine: State<'_, Arc<Engine>>,
    connections: State<'_, RelayConnections>,
    conversation_id: String,
    relay_id: String,
    shared: bool,
    approve_sprite_ids: BTreeSet<String>,
) -> Result<TeamShareState, String> {
    let legacy = connections.verify_paired(&relay_id).await?;
    set_team_sharing(
        &engine,
        &relay_id,
        legacy,
        &conversation_id,
        shared,
        approve_sprite_ids,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sprite(id: &str) -> Orbit {
        Orbit {
            id: id.into(),
            name: id.into(),
            role: "Assistant".into(),
            personality: String::new(),
            instructions: String::new(),
            tasks: String::new(),
            color: "#7da9ce".into(),
            avatar_seed: None,
            model: String::new(),
            provider_id: String::new(),
            autonomy: "ask".into(),
            tool_grants: Vec::new(),
            project_ids: Vec::new(),
            x: None,
            y: None,
            enabled: true,
        }
    }

    #[test]
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn terminal_requires_local_consent_for_this_sprite_relay_and_pairing() {
        let directory = tempfile::tempdir().unwrap();
        let engine = Engine::open(directory.path().to_owned()).unwrap();
        engine.save_orbit(sprite("nova")).unwrap();
        engine.save_orbit(sprite("halo")).unwrap();
        let scope = || sharing_scope(&engine, "work", true).unwrap();
        let enable = || set_terminal_access(&engine, "work", true, "host", "nova", true).unwrap();
        assert!(!scope().permits_terminal("nova", "host"));
        assert!(set_terminal_access(&engine, "home", false, "host", "nova", true).is_err());
        enable();
        assert!(scope().permits_terminal("nova", "host"));
        assert!(!scope().permits_terminal("halo", "host"));
        assert!(!scope().permits_terminal("nova", "new-pairing"));
        assert!(
            !sharing_scope(&engine, "home", true)
                .unwrap()
                .permits_terminal("nova", "host")
        );
        for shared in [false, true] {
            set_sprite_sharing(&engine, "work", true, "nova", shared).unwrap();
        }
        assert!(!scope().permits_terminal("nova", "host"));
        enable();
        engine.delete_orbit("nova").unwrap();
        engine.save_orbit(sprite("nova")).unwrap();
        assert!(!scope().permits_sprite("nova"));
        assert!(!scope().permits_terminal("nova", "host"));
    }

    #[test]
    fn browser_consent_is_separate_and_scoped_to_a_shared_sprite_and_pairing() {
        let directory = tempfile::tempdir().unwrap();
        let engine = Engine::open(directory.path().to_owned()).unwrap();
        engine.save_orbit(sprite("nova")).unwrap();
        engine.save_orbit(sprite("halo")).unwrap();
        let scope = || sharing_scope(&engine, "work", true).unwrap();
        let enable = || set_browser_access(&engine, "work", true, "host", "nova", true).unwrap();
        assert!(!scope().permits_browser("nova", "host"));
        assert!(set_browser_access(&engine, "home", false, "host", "nova", true).is_err());
        enable();
        assert!(scope().permits_browser("nova", "host"));
        assert!(!scope().permits_terminal("nova", "host"));
        assert!(!scope().permits_browser("halo", "host"));
        assert!(!scope().permits_browser("nova", "other"));
        for shared in [false, true] {
            set_sprite_sharing(&engine, "work", true, "nova", shared).unwrap();
        }
        assert!(!scope().permits_browser("nova", "host"));
        enable();
        engine.delete_orbit("nova").unwrap();
        engine.save_orbit(sprite("nova")).unwrap();
        assert!(!scope().permits_browser("nova", "host"));
    }

    #[test]
    fn web_tunnel_requires_its_own_current_grant_even_when_browser_is_shared() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path().to_owned()).unwrap();
        engine.save_orbit(sprite("nova")).unwrap();
        let scope = || sharing_scope(&engine, "work", true).unwrap();
        let enable = |enabled| {
            set_tunnel_access(
                &engine,
                "work",
                true,
                "host",
                "nova",
                enabled,
                crate::tunnel::Policy {
                    all_hosts: false,
                    allowed_hosts: vec!["Code.Example".into()],
                },
            )
            .unwrap()
        };
        set_browser_access(&engine, "work", true, "host", "nova", true).unwrap();
        assert!(scope().tunnel("nova", "host").is_none());
        enable(true);
        let peer = crate::relay_browser::Peer {
            relay: "work".into(),
            host: "host".into(),
            device: "device".into(),
            sprite: "nova".into(),
        };
        let expires = chrono::Utc::now().timestamp() + 30;
        let (_, cancel) = engine
            .reserve_tunnel(&peer, true, uuid::Uuid::new_v4(), expires)
            .unwrap();
        let mut disabled = sprite("nova");
        disabled.enabled = false;
        engine.save_orbit(disabled).unwrap();
        assert!(cancel.is_cancelled());
        assert!(
            engine
                .reserve_tunnel(&peer, true, uuid::Uuid::new_v4(), expires)
                .is_err()
        );
        engine.save_orbit(sprite("nova")).unwrap();
        assert_eq!(
            scope().tunnel("nova", "host").unwrap().allowed_hosts,
            ["code.example"]
        );
        assert!(scope().tunnel("nova", "another").is_none());
        enable(false);
        assert!(scope().permits_browser("nova", "host"));
        assert!(scope().tunnel("nova", "host").is_none());
        enable(true);
        for shared in [false, true] {
            set_sprite_sharing(&engine, "work", true, "nova", shared).unwrap();
        }
        assert!(scope().tunnel("nova", "host").is_none());
        enable(true);
        engine.delete_orbit("nova").unwrap();
        engine.save_orbit(sprite("nova")).unwrap();
        assert!(scope().tunnel("nova", "host").is_none());
    }

    #[test]
    fn legacy_grants_are_migrated_once_and_new_relays_stay_private() {
        let directory = tempfile::tempdir().unwrap();
        let engine = Engine::open(directory.path().to_owned()).unwrap();
        engine.save_orbit(sprite("old")).unwrap();
        assert!(
            sharing_scope(&engine, "work", true)
                .unwrap()
                .permits_sprite("old")
        );
        assert!(
            !sharing_scope(&engine, "home", false)
                .unwrap()
                .permits_sprite("old")
        );
        engine.save_orbit(sprite("new")).unwrap();
        assert!(
            !sharing_scope(&engine, "work", true)
                .unwrap()
                .permits_sprite("new")
        );
    }

    #[test]
    fn team_sharing_grants_only_the_approved_sprites_and_revocation_closes_the_team() {
        let directory = tempfile::tempdir().unwrap();
        let engine = Engine::open(directory.path().to_owned()).unwrap();
        for id in ["nova", "halo", "atlas"] {
            engine.save_orbit(sprite(id)).unwrap();
        }
        let team = engine
            .create_team(
                vec!["nova".into(), "halo".into()],
                "nova".into(),
                "Launch",
                "Test the release",
                None,
            )
            .unwrap();
        set_sprite_sharing(&engine, "work", false, "nova", true).unwrap();
        assert!(
            set_team_sharing(
                &engine,
                "work",
                false,
                &team.id,
                true,
                BTreeSet::from(["atlas".into()])
            )
            .is_err()
        );
        let scope = sharing_scope(&engine, "work", false).unwrap();
        assert!(!scope.permits_team(&team));
        assert!(!scope.permits_sprite("halo"));
        assert!(!scope.permits_sprite("atlas"));
        assert!(
            set_team_sharing(
                &engine,
                "work",
                false,
                &team.id,
                true,
                BTreeSet::from(["halo".into()])
            )
            .unwrap()
            .shared
        );
        assert!(
            sharing_scope(&engine, "work", false)
                .unwrap()
                .permits_team(&team)
        );
        assert!(
            !sharing_scope(&engine, "home", false)
                .unwrap()
                .permits_team(&team)
        );
        let mut lead = engine.orbit("nova").unwrap();
        lead.enabled = false;
        engine.save_orbit(lead).unwrap();
        let scope = sharing_scope(&engine, "work", false).unwrap();
        assert!(scope.permits_team(&team));
        assert!(!scope.permits_sprite("nova"));
        set_sprite_sharing(&engine, "work", false, "halo", false).unwrap();
        assert!(
            !sharing_scope(&engine, "work", false)
                .unwrap()
                .permits_team(&team)
        );
        set_sprite_sharing(&engine, "work", false, "halo", true).unwrap();
        assert!(
            !sharing_scope(&engine, "work", false)
                .unwrap()
                .permits_team(&team)
        );
    }
}
