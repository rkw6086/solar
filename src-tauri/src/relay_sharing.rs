//! Keeps Relay grants alongside the workspace. A grant belongs to one pairing URL.
use crate::{
    engine::{Engine, validate_id},
    model::{Conversation, Orbit},
    relay_connections::RelayConnections,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::Arc};
use tauri::State;

const SHARING: &str = "relay_sharing";

#[derive(Default, Deserialize, Serialize)]
struct RelaySharing {
    sprites: BTreeSet<String>,
    teams: BTreeSet<String>,
}

pub(crate) struct RelayShareScope {
    grants: RelaySharing,
    enabled: BTreeSet<String>,
}

impl RelayShareScope {
    pub(crate) fn permits_sprite(&self, sprite_id: &str) -> bool {
        self.grants.sprites.contains(sprite_id) && self.enabled.contains(sprite_id)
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
            teams: BTreeSet::new(),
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
        for team in engine.store.list::<Conversation>("conversations")? {
            if team.sprite_ids.iter().any(|id| id == sprite_id) {
                scope.grants.teams.remove(&team.id);
            }
        }
    }
    engine.store.put(SHARING, relay_id, &scope.grants)?;
    engine.changed();
    Ok(shared)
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
