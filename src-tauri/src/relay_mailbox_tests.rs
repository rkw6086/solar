use super::{
    RelayConnections, RelayHost, Session,
    companion::LocalHost,
    mailbox::{ManualSyncProgress, Notify},
    orbit_call,
};
use crate::{
    engine::Engine,
    model::{Approval, AttentionItem, Project, Routine, Task, now},
    test_support::add_assistant,
};
use solar_relay_client::{Relay, Trust};
use solar_relay_protocol::{
    DISCOVERY_TTL_SECS, HostedOrbit, Identity, Payload, PublicDevice, ResourceKind, Role, Roster,
};
use std::{
    cell::Cell,
    collections::HashSet,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

#[test]
fn route_ids_isolate_the_same_peer_across_relays() {
    let peer = "shared-peer";
    let first = super::qualified_host("https://first.example", peer);
    let second = super::qualified_host("https://second.example", peer);
    assert_ne!(first, second);
    assert_eq!(first, super::qualified_host("https://first.example", peer));
    assert!(crate::validation::validate_id(&first).is_ok());
}

/// Exercise both directions through the production mailbox on the same fresh,
/// loopback TLS Relay used by the host integration test.
pub(crate) async fn verify_pairing_mailboxes(
    root: &Path,
    owner: Relay,
    client: Relay,
    trust: Trust,
    host: RelayHost,
    engine: &Arc<Engine>,
    expected_orbit: &str,
) {
    let viewer_engine = Engine::open_headless(root.join("viewer-engine")).unwrap();
    add_assistant(&viewer_engine);
    let viewer_thread = viewer_engine.open_main_thread("assistant").unwrap();
    let folder = root.join("Review fixtures");
    std::fs::create_dir(&folder).unwrap();
    viewer_engine
        .save_project(Project {
            id: "review-fixtures".into(),
            name: String::new(),
            directory: folder.to_str().unwrap().into(),
            description: "Host notes".into(),
            git_url: None,
            git_identity: None,
        })
        .unwrap();
    viewer_engine
        .set_project_orbit_access("review-fixtures", "assistant", true)
        .unwrap();
    viewer_engine
        .save_routine(Routine {
            id: "test-routine".into(),
            title: "Recap".into(),
            cron: "0 9 * * *".into(),
            orbit_id: "assistant".into(),
            prompt: "Prepare a recap".into(),
            interval_minutes: 0,
            enabled: false,
            project_id: None,
            trigger: "cron".into(),
            last_run_at: None,
            observed_signature: None,
        })
        .unwrap();
    let routine_thread = viewer_engine
        .create_conversation_with_routine(
            vec!["assistant".into()],
            "assistant".into(),
            "Recap run".into(),
            None,
            Some("test-routine".into()),
        )
        .unwrap();
    viewer_engine
        .execute_checklist(
            &routine_thread.id,
            "assistant",
            &serde_json::json!({
                "goal": {"title": "Prepare a report"},
                "steps": [{"title": "Review the recap"}],
            }),
        )
        .unwrap();
    let viewer_host = LocalHost::Desktop(Arc::new(
        RelayHost::new(viewer_engine.clone()).session_host(&client.audience, true),
    ));
    let host = LocalHost::Desktop(Arc::new(host));
    let owner_id = owner.identity.public().id.clone();
    let viewer_id = client.identity.public().id.clone();
    let owner_connection = RelayConnections::new(root.join("owner-pairing"))
        .fixture_connection(owner, trust.clone())
        .await;
    let viewer_connection = RelayConnections::new(root.join("viewer-pairing"))
        .fixture_connection(client, trust)
        .await;
    let (owner, mut owner_journal) = Session::open(owner_connection).unwrap();
    let (viewer, mut viewer_journal) = Session::open(viewer_connection).unwrap();
    let announced = Arc::new(Mutex::new(HashSet::<String>::new()));
    let observed = announced.clone();
    let notify: Notify = Arc::new(move |host_id, _| {
        observed.lock().unwrap().insert(host_id.to_owned());
    });
    let received = Arc::new(Mutex::new(Vec::new()));
    let capture = received.clone();
    owner.set_attention_notify(Arc::new(move |host, items, approvals| {
        capture
            .lock()
            .unwrap()
            .push((host.to_owned(), items, approvals));
    }));
    let stage = Cell::new("mutual discovery");
    let vault_writes = Cell::new(0);

    let verify = async {
        // Separate device identities must discover and control each other even
        // while each is receiving requests and returning its own host replies.
        let (owner_peer, viewer_peer) = loop {
            if let (Ok(owner_peer), Ok(viewer_peer)) = (
                viewer.target(&owner_id, expected_orbit).await,
                owner.target(&viewer_id, "assistant").await,
            ) {
                break (owner_peer, viewer_peer);
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        };
        assert!(viewer.orbits().iter().any(|orbit| {
            orbit.host_id == owner_id && orbit.orbit_id == expected_orbit && orbit.online
        }));
        assert!(owner.orbits().iter().any(|orbit| {
            orbit.host_id == viewer_id && orbit.orbit_id == "assistant" && orbit.online
        }));
        if std::env::var_os("SOLAR_TEST_BROWSER_TUNNEL").is_some() {
            stage.set("encrypted browser tunnel and revocation");
            verify_browser_tunnel(&viewer, &owner_peer, expected_orbit, engine).await;
        }
        stage.set("encrypted Orbit vault changes and OTP");
        vault_writes.set(verify_secret_changes(&viewer, &owner_peer, expected_orbit).await);
        stage.set("correlated history and thread requests");
        let (status, threads) = tokio::try_join!(
            orbit_call(
                &viewer,
                &owner_peer,
                expected_orbit,
                Payload::Status {
                    conversation_id: None,
                    before: None,
                    limit: Some(4)
                }
            ),
            orbit_call(
                &owner,
                &viewer_peer,
                "assistant",
                Payload::Threads {
                    before: None,
                    limit: Some(4)
                }
            ),
        )
        .unwrap();
        let Payload::State {
            details: status, ..
        } = status
        else {
            panic!("expected remote history")
        };
        let Payload::State {
            details: threads, ..
        } = threads
        else {
            panic!("expected remote threads")
        };
        assert_eq!(status["kind"], "status");
        assert_eq!(status["orbitId"], expected_orbit);
        assert!(status["conversationId"].as_str().is_some());
        assert_eq!(threads["kind"], "threads");
        assert_eq!(threads["conversations"][0]["leadOrbitId"], "assistant");
        assert!({
            let announced = announced.lock().unwrap();
            announced.contains(&owner_id) && announced.contains(&viewer_id)
        });

        stage.set("shared routine, retained run, and checklist");
        let (resources, runs) = tokio::try_join!(
            orbit_call(
                &owner,
                &viewer_peer,
                "assistant",
                Payload::OrbitResources {
                    kind: ResourceKind::Routines,
                    before: None,
                }
            ),
            orbit_call(
                &owner,
                &viewer_peer,
                "assistant",
                Payload::RoutineThreads {
                    routine_id: "test-routine".into(),
                    before: None,
                    limit: Some(1),
                }
            ),
        )
        .unwrap();
        assert!(matches!(resources, Payload::State { details, .. }
            if details["items"][0]["id"] == "test-routine"
                && details["items"][0]["title"] == "Recap"));
        assert!(matches!(runs, Payload::State { details, .. }
            if details["conversations"].as_array().unwrap().len() == 1
                && details["conversations"][0]["id"] == routine_thread.id
                && details["nextCursor"].is_null()));
        let run = orbit_call(
            &owner,
            &viewer_peer,
            "assistant",
            Payload::Status {
                conversation_id: Some(routine_thread.id.clone()),
                before: None,
                limit: Some(1),
            },
        )
        .await
        .unwrap();
        assert!(matches!(run, Payload::State { details, .. }
            if details["checklistItems"][0]["title"] == "Review the recap"
                && details["checklistItems"][0]["goal"]["title"] == "Prepare a report"
                && details["checklistItems"][0]["goal"]["conversationId"] == routine_thread.id
                && details["checklistItems"][0]["goal"]["current"] == true
                && details["checklistTruncated"] == false));

        stage.set("shared project catalog and scoped diff requests");
        let (projects, diff) = tokio::try_join!(
            orbit_call(
                &owner,
                &viewer_peer,
                "assistant",
                Payload::OrbitResources {
                    kind: ResourceKind::Projects,
                    before: None
                }
            ),
            orbit_call(
                &owner,
                &viewer_peer,
                "assistant",
                Payload::ProjectDiff {
                    project_id: "review-fixtures".into()
                }
            ),
        )
        .unwrap();
        assert!(
            matches!(projects, Payload::State { details, .. } if details["items"] == serde_json::json!([{
                "id": "review-fixtures", "orbitId": "assistant", "name": "Review fixtures", "source": "folder",
            }]))
        );
        assert!(
            matches!(diff, Payload::State { details, .. } if details["projectId"] == "review-fixtures" && details["diff"]["isGit"] == false)
        );

        stage.set("approval notification after local dismissal");
        let approval = Approval {
            id: "shared-approval".to_owned(),
            task_id: "shared-task".to_owned(),
            orbit_id: "assistant".to_owned(),
            tool: "browser_handoff".to_owned(),
            arguments: serde_json::json!({}),
        };
        viewer_engine
            .store
            .put(
                "tasks",
                &approval.task_id,
                &Task {
                    id: approval.task_id.clone(),
                    conversation_id: viewer_thread.id.clone(),
                    orbit_id: approval.orbit_id.clone(),
                    status: "waiting".into(),
                    summary: "Waiting for permission".into(),
                    created_at: now(),
                    error: None,
                    user_message_id: None,
                    can_resume: false,
                    resumed_from_task_id: None,
                    automatic_resume: false,
                },
            )
            .unwrap();
        let (decision, response) = tokio::sync::oneshot::channel();
        viewer_engine
            .approvals
            .lock()
            .unwrap()
            .insert(approval.id.clone(), (approval.clone(), decision));
        let item = AttentionItem {
            id: format!("approval:{}", approval.id),
            orbit_id: approval.orbit_id.clone(),
            task_id: approval.task_id.clone(),
            conversation_id: viewer_thread.id.clone(),
            kind: "approval".to_owned(),
            title: "Permission needed to continue".to_owned(),
            created_at: now(),
        };
        viewer_engine.request_attention(item.clone()).unwrap();
        viewer_engine.dismiss_attention(&item.id).unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if received.lock().unwrap().iter().any(|(host, items, ids)| {
                    host == &viewer_id
                        && ids.as_deref() == Some(std::slice::from_ref(&approval.id))
                        && items.iter().any(|notice| {
                            notice.id == item.id
                                && notice.orbit.id == item.orbit_id
                                && notice.conversation_id == item.conversation_id
                        })
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("paired owner received a scoped approval alert even after local dismissal");
        assert!(owner.authorized_hosts().unwrap().contains(&viewer_id));
        received.lock().unwrap().clear();
        stage.set("confirm host sign-in from a paired device");
        let reply = orbit_call(
            &owner,
            &viewer_peer,
            &approval.orbit_id,
            Payload::Approval {
                approval_id: approval.id.clone(),
                allow: true,
                reviewed_command: false,
                reason: None,
            },
        )
        .await
        .unwrap();
        assert!(matches!(reply, Payload::State { details, .. }
            if details["kind"] == "approvalResolved" && details["approvalId"] == approval.id));
        assert!(response.await.unwrap());
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if received.lock().unwrap().iter().any(|(host, items, ids)| {
                    host == &viewer_id
                        && items.is_empty()
                        && ids.as_ref().is_some_and(Vec::is_empty)
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("paired owner received the resolved approval state");

        // Wait for a new timestamp so the genuinely newer directed push is
        // distinguishable from the preceding discovery sample.
        stage.set("forced inventory publication");
        tokio::time::sleep(Duration::from_secs(1)).await;
        let sent_at = chrono::Utc::now().timestamp();
        let snapshot = |name: &str, time: i64| Payload::HostSnapshot {
            host_name: "Test owner".into(),
            version: "test".into(),
            orbits: vec![HostedOrbit {
                id: expected_orbit.into(),
                name: name.into(),
                role: "Assistant".into(),
                color: "#445566".into(),
                avatar_seed: expected_orbit.into(),
            }],
            expires_at: time + DISCOVERY_TTL_SECS,
        };
        let progress = Arc::new(Mutex::new(Vec::new()));
        let updates = progress.clone();
        let capture = Arc::new(move |event| updates.lock().unwrap().push(event));
        let publish = owner
            .request_sync(
                false,
                Some(snapshot("Published Orbit", sent_at)),
                capture.clone(),
            )
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                publish.peer_count,
                publish.pull_attempted,
                publish.publish_attempted,
                publish.published
            ),
            (1, 0, 1, 1)
        );
        assert!(progress.lock().unwrap().iter().any(|event| matches!(
            event,
            ManualSyncProgress::Publishing {
                completed: 1,
                total: 1
            }
        )));
        while !viewer
            .orbits()
            .iter()
            .any(|orbit| orbit.name == "Published Orbit")
        {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }

        stage.set("stale inventory replay");
        let publish = owner
            .request_sync(
                false,
                Some(snapshot("Older Orbit", sent_at - 1)),
                capture.clone(),
            )
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(publish.published, 1);
        while !viewer.connection.relay.inbox().await.unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        assert!(
            viewer
                .orbits()
                .iter()
                .any(|orbit| orbit.name == "Published Orbit")
        );

        stage.set("forced inventory pull");
        let pull = viewer
            .request_sync(true, None, capture)
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                pull.peer_count,
                pull.pull_attempted,
                pull.responded,
                pull.publish_attempted
            ),
            (1, 1, 1, 0)
        );
        assert!(progress.lock().unwrap().iter().any(|event| matches!(
            event,
            ManualSyncProgress::Pulling {
                completed: 1,
                total: 1
            }
        )));
        assert!(viewer.orbits().iter().any(|orbit| {
            orbit.host_id == owner_id
                && orbit.orbit_id == expected_orbit
                && orbit.name != "Published Orbit"
        }));
    };
    // Each device has an independent mailbox. Waiting for the slower device
    // between polls would artificially serialize a long poll with its reply.
    let owner_pump = async {
        loop {
            owner
                .sync(&notify, &host, &mut owner_journal)
                .await
                .expect("owner sync");
            owner.wait_for_work(super::POLL_INTERVAL).await;
        }
    };
    let viewer_pump = async {
        loop {
            viewer
                .sync(&notify, &viewer_host, &mut viewer_journal)
                .await
                .expect("viewer sync");
            viewer.wait_for_work(super::POLL_INTERVAL).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(90), async {
        tokio::select! {
            () = verify => (),
            _ = owner_pump => unreachable!(),
            _ = viewer_pump => unreachable!(),
        }
    })
    .await
    .unwrap_or_else(|error| {
        panic!(
            "paired desktop Relay timed out during {}: {error}",
            stage.get()
        )
    });
    for (endpoint, expected) in [(&owner, vault_writes.get()), (&viewer, 1)] {
        let database =
            rusqlite::Connection::open(endpoint.connection.data.join("mailbox.sqlite3")).unwrap();
        let receipts: u32 = database
            .query_row("SELECT COUNT(*) FROM relay_receipts", [], |row| row.get(0))
            .unwrap();
        assert_eq!(
            receipts, expected,
            "only vault mutations and the handoff decision should have replay receipts"
        );
    }
    viewer_engine.shutdown_for_exit().await;
}

async fn verify_browser_tunnel(
    viewer: &Session,
    host: &solar_relay_protocol::PublicDevice,
    orbit: &str,
    engine: &Arc<Engine>,
) {
    use crate::{relay_sharing::set_tunnel_access, tunnel::Policy};
    let relay = &viewer.connection.relay;
    let permission = |enabled| {
        set_tunnel_access(
            engine,
            &relay.audience,
            true,
            &host.id,
            orbit,
            enabled,
            Policy {
                all_hosts: false,
                allowed_hosts: vec!["permitted.invalid".into()],
            },
        )
        .unwrap()
    };
    let id = uuid::Uuid::new_v4();
    let open = || {
        orbit_call(
            viewer,
            host,
            orbit,
            Payload::OpenTunnel {
                expires_at: chrono::Utc::now().timestamp() + 30,
                session_id: id.to_string(),
            },
        )
    };
    assert!(open().await.is_err());
    permission(true);
    let Payload::TunnelReady { keys, .. } = open().await.unwrap() else {
        panic!("No host reply");
    };
    assert!(open().await.is_err(), "duplicate session opened");
    let stream = relay
        .connect_browser_stream(&host.id, &id.to_string())
        .await
        .unwrap();
    crate::tunnel::verify_paired_proxy(stream, id, &keys, || permission(false)).await;
}

async fn verify_secret_changes(
    viewer: &Session,
    host: &solar_relay_protocol::PublicDevice,
    orbit: &str,
) -> u32 {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use solar_relay_protocol::{SecretAction, SecretChange, SecretContent, SecretKind};
    let writes = Cell::new(0);
    let get = async || {
        let payload = orbit_call(
            viewer,
            host,
            orbit,
            Payload::OrbitResources {
                kind: ResourceKind::Secrets,
                before: None,
            },
        )
        .await
        .unwrap();
        let page: super::RemoteResources = super::state_details(payload, "orbitResources").unwrap();
        assert_eq!(page.can_manage_secrets, Some(true));
        page.items
    };
    let send = async |action| {
        if matches!(action, SecretAction::Change(_)) {
            writes.set(writes.get() + 1);
        }
        orbit_call(
            viewer,
            host,
            orbit,
            Payload::Secret {
                orbit_id: orbit.into(),
                expires_at: chrono::Utc::now().timestamp() + 30,
                action,
            },
        )
        .await
    };
    for (kind, initial, replacement) in [
        (SecretKind::Password, "fixture-login", "rotated-login"),
        (SecretKind::Text, "fixture-key", "rotated-key"),
        (SecretKind::File, "fixture-file\0", "rotated-file\0"),
        (
            SecretKind::Otp,
            "JBSWY3DPEHPK3PXP",
            "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ",
        ),
    ] {
        let file = kind == SecretKind::File;
        let save = |id, revision, name: &str, value: &str| {
            SecretAction::Change(Box::new(SecretChange::Save {
                id,
                revision,
                name: name.into(),
                kind,
                value: (!file).then(|| value.into()),
                data_base64: file.then(|| STANDARD.encode(value)),
                file_name: file.then(|| "example.fixture".to_owned()),
            }))
        };
        assert!(get().await.is_empty());
        let create = save(None, None, "GATE", initial);
        if kind == SecretKind::Otp {
            for (id, time) in [("other", chrono::Utc::now().timestamp() + 30), (orbit, 0)] {
                writes.set(writes.get() + 1);
                assert!(
                    orbit_call(
                        viewer,
                        host,
                        orbit,
                        Payload::Secret {
                            orbit_id: id.into(),
                            expires_at: time,
                            action: create.clone()
                        }
                    )
                    .await
                    .is_err()
                );
            }
        }
        assert!(matches!(
            send(create).await.unwrap(),
            Payload::SecretResult { code: None, .. }
        ));
        let saved = get().await;
        assert_eq!(saved.len(), 1);
        let inventory = serde_json::to_string(&saved).unwrap();
        assert!(!inventory.contains(initial) && !inventory.contains(&STANDARD.encode(initial)));
        assert_eq!(
            saved[0]["fileName"].as_str(),
            file.then_some("example.fixture")
        );
        assert_eq!(saved[0]["canReveal"], kind != SecretKind::Otp);
        assert_eq!(saved[0]["kind"], serde_json::to_value(kind).unwrap());
        let id = saved[0]["id"].as_str().unwrap().to_owned();
        let rev = saved[0]["revision"].as_str().unwrap().to_owned();
        let reveal = || SecretAction::Reveal {
            id: id.clone(),
            revision: rev.clone(),
            kind,
        };
        let read = send(reveal()).await;
        if kind == SecretKind::Otp {
            assert!(read.is_err());
        } else {
            let Payload::SecretValue {
                orbit_id,
                id: returned_id,
                revision,
                content,
                ..
            } = read.unwrap()
            else {
                panic!("Expected a private value response")
            };
            assert_eq!(orbit_id, orbit);
            assert_eq!(returned_id, id);
            assert_eq!(revision, rev);
            match (kind, &content) {
                (SecretKind::Text, SecretContent::Text { value })
                | (SecretKind::Password, SecretContent::Password { value }) => {
                    assert_eq!(value, initial)
                }
                (SecretKind::File, SecretContent::File { name, data }) => {
                    assert_eq!(name, "example.fixture");
                    assert_eq!(STANDARD.decode(data).unwrap(), initial.as_bytes());
                }
                _ => panic!("Reply did not match the card type"),
            }
        }
        let code = send(SecretAction::Code {
            id: id.clone(),
            revision: rev.clone(),
        })
        .await;
        if kind == SecretKind::Otp {
            assert!(
                matches!(code.unwrap(), Payload::SecretResult {code:Some(c), ..} if c.value.len() == 6 && c.value.bytes().all(|b| b.is_ascii_digit()))
            );
        } else {
            assert!(code.is_err());
        }
        send(save(
            Some(id.clone()),
            Some(rev.clone()),
            "REPLACED",
            replacement,
        ))
        .await
        .unwrap();
        let delete = |revision| {
            SecretAction::Change(Box::new(SecretChange::Delete {
                id: id.clone(),
                revision,
            }))
        };
        assert!(send(reveal()).await.is_err());
        assert!(send(delete(rev)).await.is_err());
        let changed = get().await;
        assert_eq!(changed[0]["name"], "REPLACED");
        send(delete(changed[0]["revision"].as_str().unwrap().to_owned()))
            .await
            .unwrap();
        assert!(get().await.is_empty());
    }
    writes.get()
}

#[tokio::test]
async fn session_calls_to_orbit_and_agent_peers_do_not_probe_or_recurse() {
    let root = tempfile::tempdir().unwrap();
    let audience = "https://127.0.0.1:9";
    let owner = Identity::generate(Role::Owner);
    let trust = Trust {
        audience: audience.into(),
        owner: owner.public().clone(),
    };
    let connection = RelayConnections::new(root.path().join("pairing"))
        .fixture_connection(
            Relay::new(owner, audience.into(), None, false).unwrap(),
            trust,
        )
        .await;
    let (session, _) = Session::open(connection).unwrap();

    let orbit = Identity::generate(Role::Orbit);
    let started = std::time::Instant::now();
    let orbit_call = tokio::time::timeout(
        Duration::from_secs(3),
        session.call(
            orbit.public(),
            Payload::Status {
                conversation_id: None,
                before: None,
                limit: Some(1),
            },
            Duration::from_millis(250),
        ),
    )
    .await;
    assert!(
        orbit_call.is_ok(),
        "Orbit-role Session::call recursed or hung in dialect probing"
    );
    assert!(orbit_call.unwrap().is_err());
    assert!(started.elapsed() < Duration::from_secs(3));

    let agent = Identity::generate(Role::Agent);
    let started = std::time::Instant::now();
    let agent_call = tokio::time::timeout(
        Duration::from_secs(3),
        session.call(
            agent.public(),
            Payload::McpOauthApprovals {
                expires_at: chrono::Utc::now().timestamp() + 30,
            },
            Duration::from_millis(250),
        ),
    )
    .await;
    assert!(
        agent_call.is_ok(),
        "Agent-role Session::call probed Discover and waited for a reply the sidecar ignores"
    );
    assert!(agent_call.unwrap().is_err());
    assert!(started.elapsed() < Duration::from_secs(3));

    // Ping is itself a dialect-neutral request and must not trigger a probe.
    let host = Identity::generate(Role::Owner);
    let first = tokio::time::timeout(
        Duration::from_secs(3),
        session.call(host.public(), Payload::Ping, Duration::from_millis(250)),
    )
    .await;
    assert!(first.is_ok());
    assert!(!session.dialect_known(&host.public().id));
}

async fn offline_session() -> (tempfile::TempDir, Arc<Session>, PublicDevice) {
    let root = tempfile::tempdir().unwrap();
    let audience = "https://127.0.0.1:9";
    let owner = Identity::generate(Role::Client);
    let host = Identity::generate(Role::Owner);
    let trust = Trust {
        audience: audience.into(),
        owner: host.public().clone(),
    };
    let connection = RelayConnections::new(root.path().join("pairing"))
        .fixture_connection(
            Relay::new(owner, audience.into(), None, false).unwrap(),
            trust,
        )
        .await;
    let (session, _) = Session::open(connection).unwrap();
    (root, session, host.public().clone())
}

#[tokio::test]
async fn discover_call_sends_exactly_one_request() {
    let (_root, session, host) = offline_session().await;
    let _ = tokio::time::timeout(
        Duration::from_secs(3),
        session.call(
            &host,
            Payload::Discover {
                expires_at: chrono::Utc::now().timestamp() + 30,
            },
            Duration::from_millis(250),
        ),
    )
    .await;
    assert_eq!(session.posted_count(), 1);
}

#[tokio::test]
async fn concurrent_calls_wait_for_the_in_flight_dialect_probe() {
    let (_root, session, host) = offline_session().await;
    session.hold_dialect_probe(500);
    let first = session.clone();
    let second = session.clone();
    let peer = host.clone();
    let peer_again = host.clone();
    let first_call = tokio::spawn(async move {
        first
            .call(
                &peer,
                Payload::Chat {
                    text: "one".into(),
                    conversation_id: None,
                    recipient_orbit_id: None,
                    attachments: vec![],
                    attachment_transfers: vec![],
                },
                Duration::from_secs(2),
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(150)).await;
    let second_call = tokio::spawn(async move {
        second
            .call(
                &peer_again,
                Payload::Chat {
                    text: "two".into(),
                    conversation_id: None,
                    recipient_orbit_id: None,
                    attachments: vec![],
                    attachment_transfers: vec![],
                },
                Duration::from_secs(2),
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        session.posted_count(),
        0,
        "a concurrent caller sent a request before the dialect probe finished"
    );
    first_call.abort();
    second_call.abort();
}

async fn offline_session_with_owner() -> (tempfile::TempDir, Arc<Session>, Identity) {
    let root = tempfile::tempdir().unwrap();
    let audience = "https://127.0.0.1:9";
    let client = Identity::generate(Role::Client);
    let host = Identity::generate(Role::Owner);
    let trust = Trust {
        audience: audience.into(),
        owner: host.public().clone(),
    };
    let connection = RelayConnections::new(root.path().join("pairing"))
        .fixture_connection(
            Relay::new(client, audience.into(), None, false).unwrap(),
            trust,
        )
        .await;
    let (session, _) = Session::open(connection).unwrap();
    (root, session, host)
}

async fn install_owner_roster(session: &Session, host: &Identity) {
    let audience = session.connection.trust.audience.clone();
    let member = session.connection.relay.identity.public().clone();
    let membership = host.membership(member, true, 1, &audience).unwrap();
    session
        .set_roster_for_test(Roster {
            owner: host.public().clone(),
            members: vec![membership],
        })
        .await;
}

#[tokio::test]
async fn cancelled_dialect_probe_does_not_hang_later_history_requests() {
    let (_root, session, host) = offline_session().await;
    session.hold_dialect_probe(5_000);
    let first = session.clone();
    let peer = host.clone();
    let probing = tokio::spawn(async move {
        first
            .call(
                &peer,
                Payload::Status {
                    conversation_id: None,
                    before: None,
                    limit: Some(1),
                },
                Duration::from_secs(2),
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(150)).await;
    probing.abort();
    session.hold_dialect_probe(0);
    let started = std::time::Instant::now();
    let later = tokio::time::timeout(
        Duration::from_secs(3),
        session.call(
            &host,
            Payload::Status {
                conversation_id: None,
                before: None,
                limit: Some(1),
            },
            Duration::from_millis(250),
        ),
    )
    .await;
    assert!(
        later.is_ok(),
        "a cancelled dialect probe left later history requests waiting forever"
    );
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn unknown_or_offline_devices_warn_instead_of_blocking_agent_approval() {
    let (_root, session, host) = offline_session_with_owner().await;
    install_owner_roster(&session, &host).await;
    assert_eq!(
        session.assess_prerename_hosts().await.unwrap(),
        super::mailbox::PrerenameGuard::Warn
    );
}

#[tokio::test]
async fn remembered_prerename_host_still_blocks_after_it_goes_offline() {
    let (_root, session, host) = offline_session_with_owner().await;
    install_owner_roster(&session, &host).await;
    session.note_dialect_for_test(&host.public().id, true);
    session.peer_dialect_clear_for_test();
    assert!(session.remembered_prerename_host_for_test(&host.public().id));
    assert_eq!(
        session.assess_prerename_hosts().await.unwrap(),
        super::mailbox::PrerenameGuard::Block
    );
    session.note_dialect_for_test(&host.public().id, false);
    assert!(!session.remembered_prerename_host_for_test(&host.public().id));
    assert_eq!(
        session.assess_prerename_hosts().await.unwrap(),
        super::mailbox::PrerenameGuard::Clear
    );
}

#[tokio::test]
async fn revoked_prerename_host_does_not_block_and_drops_stored_evidence() {
    let (_root, session, host) = offline_session_with_owner().await;
    let revoked = Identity::generate(Role::Client);
    let audience = session.connection.trust.audience.clone();
    let active = host
        .membership(
            session.connection.relay.identity.public().clone(),
            true,
            1,
            &audience,
        )
        .unwrap();
    let inactive = host
        .membership(revoked.public().clone(), false, 1, &audience)
        .unwrap();
    session
        .set_roster_for_test(Roster {
            owner: host.public().clone(),
            members: vec![active, inactive],
        })
        .await;
    session.note_dialect_for_test(&revoked.public().id, true);
    session.note_dialect_for_test(&host.public().id, false);
    assert!(session.remembered_prerename_host_for_test(&revoked.public().id));
    assert_eq!(
        session.assess_prerename_hosts().await.unwrap(),
        super::mailbox::PrerenameGuard::Clear
    );
    assert!(!session.remembered_prerename_host_for_test(&revoked.public().id));
}

#[tokio::test]
async fn sprite_traffic_records_prerename_evidence_before_approval() {
    let (_root, session, host) = offline_session_with_owner().await;
    install_owner_roster(&session, &host).await;
    session.note_dialect_for_test(&host.public().id, true);
    assert!(session.remembered_prerename_host_for_test(&host.public().id));
    assert_eq!(
        session.assess_prerename_hosts().await.unwrap(),
        super::mailbox::PrerenameGuard::Block
    );
}

#[tokio::test]
async fn updated_host_clears_sprite_dialect_after_orbit_reply_or_version_two() {
    let (_root, session, host) = offline_session_with_owner().await;
    install_owner_roster(&session, &host).await;
    session.note_dialect_for_test(&host.public().id, true);
    assert!(session.remembered_prerename_host_for_test(&host.public().id));
    assert!(session.speaks_sprite_for_test(&host.public().id));

    session.observe_reply_for_test(
        &host.public().id,
        &Payload::HostInventory {
            request_id: "discover".into(),
            host_name: "Studio".into(),
            version: "2.0.0".into(),
            orbits: vec![],
        },
        false,
    );
    assert!(!session.remembered_prerename_host_for_test(&host.public().id));
    assert!(!session.speaks_sprite_for_test(&host.public().id));
    assert_eq!(
        session.assess_prerename_hosts().await.unwrap(),
        super::mailbox::PrerenameGuard::Clear
    );

    session.note_dialect_for_test(&host.public().id, true);
    session.observe_reply_for_test(
        &host.public().id,
        &Payload::State {
            request_id: Some("status".into()),
            name: "Nova".into(),
            version: "2.0.0".into(),
            details: serde_json::json!({"kind":"status","orbitId":"nova"}),
        },
        true,
    );
    assert!(!session.remembered_prerename_host_for_test(&host.public().id));
    assert!(!session.speaks_sprite_for_test(&host.public().id));
}
