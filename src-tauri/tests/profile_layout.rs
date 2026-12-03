mod common;

use solar_lib::{
    engine::Engine,
    model::{BusyMessageMode, ChatDelivery, ChatSubmission, Memory, Orbit, Settings},
    store::Store,
};
use std::fs;

fn configured_orbit() -> Orbit {
    Orbit {
        id: "custom".into(),
        name: "My Assistant".into(),
        role: "Assistant".into(),
        tasks: String::new(),
        personality: "Thoughtful".into(),
        instructions: String::new(),
        color: "#ffffff".into(),
        avatar_seed: None,
        model: String::new(),
        provider_id: String::new(),
        autonomy: "ask".into(),
        tool_grants: vec![],
        project_ids: vec![],
        x: None,
        y: None,
        enabled: true,
    }
}

#[test]
fn preconfigured_profiles_are_used_without_adding_starter_orbits() {
    let temporary = tempfile::tempdir().unwrap();
    let store = Store::open_profile(temporary.path()).unwrap();
    let settings = Settings {
        sound_effects_volume: 0.08,
        ..Settings::default()
    };
    store.put("settings", "app", &settings).unwrap();
    store.put("orbits", "custom", &configured_orbit()).unwrap();
    let directory = store.orbit_dir("custom").unwrap();
    drop(store);

    let engine = Engine::open(temporary.path().into()).unwrap();
    let state = engine.bootstrap().unwrap();
    assert_eq!(state.orbits.len(), 1);
    assert_eq!(state.orbits[0].id, "custom");
    assert_eq!(state.settings.sound_effects_volume, 0.08);
    for child in [
        "config.toml",
        "orbit.sqlite",
        "workspace",
        "skills",
        "memory",
    ] {
        assert!(directory.join(child).exists(), "missing {child}");
    }
}

#[test]
fn manual_toml_edits_are_authoritative_after_restart() {
    let temporary = tempfile::tempdir().unwrap();
    let engine = Engine::open(temporary.path().into()).unwrap();
    common::add_assistant(&engine);
    drop(engine);
    let path = temporary.path().join("config.toml");
    let mut master: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    master["settings"]["maxConcurrent"] = toml::Value::Integer(3);
    master["settings"]["soundEffectsVolume"] = toml::Value::Float(0.07);
    fs::write(&path, toml::to_string_pretty(&master).unwrap()).unwrap();
    let path = temporary.path().join("orbits/sol/config.toml");
    let mut profile: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    profile["orbit"]["personality"] = toml::Value::String("Patient and precise".into());
    fs::write(&path, toml::to_string_pretty(&profile).unwrap()).unwrap();

    let engine = Engine::open(temporary.path().into()).unwrap();
    assert_eq!(engine.settings().unwrap().max_concurrent, 3);
    assert_eq!(engine.settings().unwrap().sound_effects_volume, 0.07);
    assert_eq!(
        engine.orbit("assistant").unwrap().personality,
        "Patient and precise"
    );
}

#[test]
fn unlimited_turns_is_opt_in_and_survives_profile_saves() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("config.toml");
    let engine = Engine::open(temporary.path().into()).unwrap();
    assert!(!engine.settings().unwrap().unlimited_model_turns);
    drop(engine);

    let mut master: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    master["settings"]
        .as_table_mut()
        .unwrap()
        .remove("unlimitedModelTurns");
    fs::write(&path, toml::to_string_pretty(&master).unwrap()).unwrap();
    let engine = Engine::open(temporary.path().into()).unwrap();
    let mut settings = engine.settings().unwrap();
    assert!(
        !settings.unlimited_model_turns,
        "older profiles keep their existing limits"
    );
    settings.unlimited_model_turns = true;
    engine.save_settings(settings).unwrap();
    drop(engine);

    assert_eq!(toml::from_str::<toml::Value>(&fs::read_to_string(&path).unwrap()).unwrap()["settings"]["unlimitedModelTurns"].as_bool(), Some(true));
    let engine = Engine::open(temporary.path().into()).unwrap();
    let mut settings = engine.settings().unwrap();
    assert!(settings.unlimited_model_turns);
    settings.unlimited_model_turns = false;
    engine.save_settings(settings).unwrap();
    drop(engine);
    assert!(
        !Engine::open(temporary.path().into())
            .unwrap()
            .settings()
            .unwrap()
            .unlimited_model_turns
    );
}

#[test]
fn busy_message_mode_defaults_to_queue_for_existing_profiles_and_persists() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("config.toml");
    let engine = Engine::open(temporary.path().into()).unwrap();
    assert_eq!(
        engine.settings().unwrap().busy_message_mode,
        BusyMessageMode::Queue
    );
    drop(engine);

    let mut master: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    master["settings"]
        .as_table_mut()
        .unwrap()
        .remove("busyMessageMode");
    fs::write(&path, toml::to_string_pretty(&master).unwrap()).unwrap();
    let engine = Engine::open(temporary.path().into()).unwrap();
    assert_eq!(
        engine.settings().unwrap().busy_message_mode,
        BusyMessageMode::Queue
    );
    for mode in [BusyMessageMode::Steer, BusyMessageMode::Queue] {
        let mut settings = engine.settings().unwrap();
        settings.busy_message_mode = mode;
        engine.save_settings(settings).unwrap();
        let reopened = Engine::open(temporary.path().into()).unwrap();
        assert_eq!(reopened.settings().unwrap().busy_message_mode, mode);
    }
}

#[test]
fn chat_receipt_names_match_the_desktop_api() {
    for (delivery, expected) in [
        (ChatDelivery::Started, "started"),
        (ChatDelivery::Steered, "steered"),
        (ChatDelivery::Queued, "queued"),
    ] {
        let receipt = ChatSubmission {
            task_id: "task-1".to_owned(),
            delivery,
        };
        assert_eq!(
            serde_json::to_value(receipt).unwrap(),
            serde_json::json!({"taskId":"task-1", "delivery":expected})
        );
    }
}

#[test]
fn private_memory_is_in_the_orbit_database_and_survives_a_display_rename() {
    let temporary = tempfile::tempdir().unwrap();
    let engine = Engine::open(temporary.path().into()).unwrap();
    common::add_assistant(&engine);
    engine
        .save_memory(Memory {
            sprite_ids: Vec::new(),
            project_ids: Vec::new(),
            id: "private-note".into(),
            sprite_id: Some("assistant".into()),
            project_id: None,
            content: "The user prefers short updates".into(),
            created_at: String::new(),
        })
        .unwrap();
    let mut orbit = engine.orbit("assistant").unwrap();
    orbit.name = "Renamed Assistant".into();
    engine.save_orbit(orbit).unwrap();
    drop(engine);

    let main = rusqlite::Connection::open(temporary.path().join("solar.sqlite")).unwrap();
    let private =
        rusqlite::Connection::open(temporary.path().join("orbits/sol/orbit.sqlite")).unwrap();
    let count = |connection: &rusqlite::Connection| {
        connection
            .query_row(
                "SELECT count(*) FROM documents WHERE kind='memories' AND id='private-note'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
    };
    assert_eq!(count(&main), 0);
    assert_eq!(count(&private), 1);
    drop(private);
    drop(main);
    let engine = Engine::open(temporary.path().into()).unwrap();
    assert_eq!(engine.orbit("assistant").unwrap().name, "Renamed Assistant");
    assert_eq!(engine.memories(Some("assistant"), None).unwrap().len(), 1);
}

#[test]
fn fresh_profile_stays_empty_until_an_orbit_is_created() {
    let temporary = tempfile::tempdir().unwrap();
    let engine = Engine::open(temporary.path().into()).unwrap();
    let state = engine.bootstrap().unwrap();
    assert!(state.orbits.is_empty());
    assert!(state.conversations.is_empty());
    assert!(state.providers.is_empty());
    assert!(!state.settings.onboarding_complete);
    assert_eq!(
        fs::read_dir(temporary.path().join("orbits"))
            .unwrap()
            .count(),
        0
    );
    drop(engine);

    let engine = Engine::open(temporary.path().into()).unwrap();
    assert!(engine.bootstrap().unwrap().orbits.is_empty());
    assert!(engine.bootstrap().unwrap().conversations.is_empty());
    common::add_assistant(&engine);
    assert_eq!(engine.bootstrap().unwrap().orbits.len(), 1);
    let chats = engine.bootstrap().unwrap().conversations;
    assert_eq!(chats.len(), 1);
    assert!(chats[0].main_thread);
    assert_eq!(chats[0].title, engine.orbit("assistant").unwrap().name);
    drop(engine);

    let engine = Engine::open(temporary.path().into()).unwrap();
    assert_eq!(engine.bootstrap().unwrap().orbits.len(), 1);
    engine.delete_orbit("assistant").unwrap();
    drop(engine);
    let engine = Engine::open(temporary.path().into()).unwrap();
    assert!(engine.bootstrap().unwrap().orbits.is_empty());
    assert!(engine.bootstrap().unwrap().conversations.is_empty());
}

#[test]
fn main_thread_keeps_legacy_history_and_secondary_titles_across_reopens() {
    use serde_json::json;
    use solar_lib::model::Message;

    let root = tempfile::tempdir().unwrap();
    let engine = Engine::open(root.path().into()).unwrap();
    common::add_assistant(&engine);
    let initial = engine.open_main_thread("assistant").unwrap();
    let mut settings = engine.settings().unwrap();
    settings.routine_thread_retention_hours = 0;
    engine.save_settings(settings).unwrap();
    drop(engine);

    let store = Store::open_profile(root.path()).unwrap();
    store.remove("conversations", &initial.id).unwrap();
    for (id, date, project, routine) in [
        ("project", "2024-01-01", Some("project"), None),
        ("run", "2024-01-01", None, Some("routine")),
        ("z", "2025-01-01", None, None),
        ("a", "2025-01-01", None, None),
    ] {
        store
            .put(
                "conversations",
                id,
                &json!({"id":id,"title":id,"spriteIds":["assistant"],
            "leadSpriteId":"assistant","createdAt":date,"projectId":project,"routineId":routine}),
            )
            .unwrap();
    }
    let message: Message = serde_json::from_value(json!({"id":"message","conversationId":"a",
        "role":"user","content":"Remember this transcript","createdAt":"2025-01-01"}))
    .unwrap();
    store.save_message(&message).unwrap();
    drop(store);

    let engine = Engine::open(root.path().into()).unwrap();
    let main = engine.open_main_thread("assistant").unwrap();
    assert_eq!((main.id.as_str(), main.title.as_str()), ("a", "Sol"));
    assert_eq!(
        engine.messages(&main.id).unwrap()[0].content,
        message.content
    );
    assert!(engine.rename_thread("a", "Custom main").is_err());
    assert!(engine.rename_thread("z", "  ").is_err());
    assert!(engine.rename_thread("z", &"🌞".repeat(201)).is_err());
    for id in ["z", "project", "run"] {
        assert_eq!(
            engine.rename_thread(id, "  Investigation  ").unwrap().title,
            "Investigation"
        );
    }
    let mut sprite = engine.orbit("assistant").unwrap();
    sprite.name = "Gary".into();
    engine.save_orbit(sprite).unwrap();
    assert_eq!(
        engine
            .bootstrap()
            .unwrap()
            .conversations
            .iter()
            .filter(|c| c.main_thread)
            .count(),
        1
    );
    drop(engine);

    let engine = Engine::open(root.path().into()).unwrap();
    let reopened = engine
        .create_conversation(
            vec!["assistant".into()],
            "assistant".into(),
            "Ignored".into(),
            None,
        )
        .unwrap();
    assert_eq!(
        (reopened.id.as_str(), reopened.title.as_str()),
        ("a", "Gary")
    );
    let conversations = engine.bootstrap().unwrap().conversations;
    assert_eq!(conversations.len(), 4);
    assert!(
        conversations
            .iter()
            .filter(|c| !c.main_thread)
            .all(|c| c.title == "Investigation")
    );
}

#[test]
fn regenerated_avatar_round_trips_through_toml_and_profile_export() {
    let temporary = tempfile::tempdir().unwrap();
    let engine = Engine::open(temporary.path().into()).unwrap();
    common::add_assistant(&engine);
    engine
        .set_orbit_avatar("assistant", "my-fresh-avatar".into())
        .unwrap();
    let path = temporary.path().join("orbits/sol/config.toml");
    let profile: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        profile["orbit"]["avatarSeed"].as_str(),
        Some("my-fresh-avatar")
    );
    let export = engine.export_orbit("assistant").unwrap();
    let imported = engine.import_orbit(&export).unwrap();
    assert_ne!(imported.id, "assistant");
    assert_eq!(imported.avatar_seed.as_deref(), Some("my-fresh-avatar"));
    drop(engine);

    let reopened = Engine::open(temporary.path().into()).unwrap();
    assert_eq!(
        reopened.orbit("assistant").unwrap().avatar_seed.as_deref(),
        Some("my-fresh-avatar")
    );
    assert_eq!(
        reopened.orbit(&imported.id).unwrap().avatar_seed.as_deref(),
        Some("my-fresh-avatar")
    );
}

// An older installation may need both migrations on the same startup. Its only
// evidence for a deleted routine may be a tool receipt in a Sprite's private DB.
#[test]
fn installed_profile_reopens_an_archived_routine_thread_and_its_private_memory() {
    use rusqlite::{Connection, params};
    use serde_json::{Value, json};

    let profile = tempfile::tempdir().unwrap();
    let engine = Engine::open(profile.path().into()).unwrap();
    common::add_assistant(&engine);
    // This installation archives old routine runs indefinitely.
    let mut settings = engine.settings().unwrap();
    settings.routine_thread_retention_hours = 0;
    engine.save_settings(settings).unwrap();
    engine
        .save_memory(Memory {
            id: "memo".into(),
            sprite_ids: vec!["assistant".into()],
            project_ids: Vec::new(),
            sprite_id: None,
            project_id: None,
            content: "Keep the printed checklist.".into(),
            created_at: String::new(),
        })
        .unwrap();
    drop(engine);

    let config = profile.path().join("config.toml");
    let mut master: toml::Value = toml::from_str(&fs::read_to_string(&config).unwrap()).unwrap();
    master["version"] = toml::Value::Integer(1);
    fs::write(config, toml::to_string_pretty(&master).unwrap()).unwrap();
    let main = Connection::open(profile.path().join("solar.sqlite")).unwrap();
    let private = Connection::open(profile.path().join("orbits/sol/orbit.sqlite")).unwrap();
    for db in [&main, &private] {
        db.execute_batch("ALTER TABLE model_contexts RENAME COLUMN sprite_id TO orbit_id; PRAGMA user_version=1;").unwrap();
    }
    main.execute(
        "DELETE FROM documents WHERE kind='meta' AND id='routine_thread_ids_v1'",
        [],
    )
    .unwrap();
    let created_at = "2026-11-01T09:00:00Z";
    let conversation = json!({"id":"archived","title":"Routine · Old checklist","orbitIds":["assistant"],"leadOrbitId":"assistant","createdAt":created_at});
    main.execute(
        "INSERT INTO documents(kind,id,data,updated_at) VALUES('conversations','archived',?,?)",
        params![conversation.to_string(), created_at],
    )
    .unwrap();
    private.execute(
        "UPDATE documents SET data=json_remove(json_set(data,'$.orbitId','assistant','$.orbitIds',json_array('assistant')),'$.spriteId','$.spriteIds') WHERE kind='memories' AND id='memo'",
        [],
    ).unwrap();
    let prompt = "Review the checklist and retain literal text orbitId.";
    let receipt = json!({"id":"deleted-schedule","title":"Old checklist","orbitId":"assistant","prompt":prompt,"intervalMinutes":1440,"enabled":false,"trigger":"interval"});
    let archived_rows = [
        json!({"id":"first","conversationId":"archived","orbitId":null,"role":"user","content":prompt,"createdAt":created_at}),
        json!({"id":"receipt","conversationId":"archived","orbitId":"assistant","role":"tool","content":"routine_create","createdAt":created_at,
            "toolActivity":{"taskId":"task","callId":"call","name":"routine_create","status":"completed","arguments":{},"output":receipt.to_string(),"truncated":false}}),
    ];
    for row in archived_rows {
        private
            .execute(
                "INSERT INTO messages(id,conversation_id,data,created_at) VALUES(?,'archived',?,?)",
                params![row["id"].as_str().unwrap(), row.to_string(), created_at],
            )
            .unwrap();
    }
    drop(private);
    drop(main);

    for pass in 0..2 {
        let engine = Engine::open(profile.path().into()).unwrap();
        let state = engine.bootstrap().unwrap();
        assert_eq!(state.conversations.len(), 2);
        let chat = state
            .conversations
            .iter()
            .find(|c| c.id == "archived")
            .unwrap();
        assert!(!chat.main_thread);
        assert_eq!(chat.sprite_ids, ["assistant"]);
        assert_eq!(chat.lead_sprite_id, "assistant");
        assert_eq!(chat.routine_id.as_deref(), Some("deleted-schedule"));
        assert!(
            state.routines.is_empty(),
            "opening history must not restore a deleted schedule"
        );
        let archive = engine.messages(&chat.id).unwrap();
        assert_eq!(archive.len(), 2);
        assert_eq!(archive[0].content, prompt);
        assert_eq!(archive[1].sprite_id.as_deref(), Some("assistant"));
        let details: Value =
            serde_json::from_str(&archive[1].tool_activity.as_ref().unwrap().output).unwrap();
        assert_eq!(details["spriteId"], "assistant");
        assert!(details.get("orbitId").is_none());

        let mut memories = engine.memories(Some("assistant"), None).unwrap();
        assert_eq!(memories.len(), 1);
        let mut memory = memories.pop().unwrap();
        assert_eq!(memory.id, "memo");
        assert_eq!(memory.sprite_ids(), ["assistant"]);
        if pass == 0 {
            assert_eq!(memory.content, "Keep the printed checklist.");
            memory.content = "Use the updated checklist.".into();
            engine.save_memory(memory).unwrap();
        } else {
            assert_eq!(memory.content, "Use the updated checklist.");
        }
    }
}
