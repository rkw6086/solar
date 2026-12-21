use super::{
    RelayConnections, RelayHost, Session,
    companion::LocalHost,
    mailbox::{ManualSyncProgress, Notify},
    sprite_call,
};
use crate::{
    engine::Engine,
    model::{Approval, AttentionItem, Project, Routine, Task, now},
    test_support::add_assistant,
};
use solar_relay_client::{Relay, Trust};
use solar_relay_protocol::{DISCOVERY_TTL_SECS, HostedSprite, Payload, ResourceKind};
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
    expected_sprite: &str,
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
        .set_project_sprite_access("review-fixtures", "assistant", true)
        .unwrap();
    viewer_engine
        .save_routine(Routine {
            id: "test-routine".into(),
            title: "Recap".into(),
            cron: "0 9 * * *".into(),
            sprite_id: "assistant".into(),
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
                viewer.target(&owner_id, expected_sprite).await,
                owner.target(&viewer_id, "assistant").await,
            ) {
                break (owner_peer, viewer_peer);
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        };
        assert!(viewer.sprites().iter().any(|sprite| {
            sprite.host_id == owner_id && sprite.sprite_id == expected_sprite && sprite.online
        }));
        assert!(owner.sprites().iter().any(|sprite| {
            sprite.host_id == viewer_id && sprite.sprite_id == "assistant" && sprite.online
        }));
        if std::env::var_os("SOLAR_BROWSER_EXECUTABLE").is_some() {
            stage.set("encrypted manual browser and lease revocation");
            verify_remote_browser(&viewer, &owner_peer, expected_sprite, engine).await;
        }
        if std::env::var_os("SOLAR_TEST_BROWSER_TUNNEL").is_some() {
            stage.set("encrypted browser tunnel and revocation");
            verify_browser_tunnel(&viewer, &owner_peer, expected_sprite, engine).await;
        }
        stage.set("encrypted Sprite vault changes and OTP");
        vault_writes.set(verify_secret_changes(&viewer, &owner_peer, expected_sprite).await);
        stage.set("correlated history and thread requests");
        let (status, threads) = tokio::try_join!(
            sprite_call(
                &viewer,
                &owner_peer,
                expected_sprite,
                Payload::Status {
                    conversation_id: None,
                    before: None,
                    limit: Some(4)
                }
            ),
            sprite_call(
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
        assert_eq!(status["spriteId"], expected_sprite);
        assert!(status["conversationId"].as_str().is_some());
        assert_eq!(threads["kind"], "threads");
        assert_eq!(threads["conversations"][0]["leadSpriteId"], "assistant");
        assert!({
            let announced = announced.lock().unwrap();
            announced.contains(&owner_id) && announced.contains(&viewer_id)
        });

        stage.set("shared routine, retained run, and checklist");
        let (resources, runs) = tokio::try_join!(
            sprite_call(
                &owner,
                &viewer_peer,
                "assistant",
                Payload::SpriteResources {
                    kind: ResourceKind::Routines,
                    before: None,
                }
            ),
            sprite_call(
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
        let run = sprite_call(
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
            sprite_call(
                &owner,
                &viewer_peer,
                "assistant",
                Payload::SpriteResources {
                    kind: ResourceKind::Projects,
                    before: None
                }
            ),
            sprite_call(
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
                "id": "review-fixtures", "spriteId": "assistant", "name": "Review fixtures", "source": "folder",
            }]))
        );
        assert!(
            matches!(diff, Payload::State { details, .. } if details["projectId"] == "review-fixtures" && details["diff"]["isGit"] == false)
        );

        stage.set("approval notification after local dismissal");
        let approval = Approval {
            id: "shared-approval".to_owned(),
            task_id: "shared-task".to_owned(),
            sprite_id: "assistant".to_owned(),
            tool: "fixture".to_owned(),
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
                    sprite_id: approval.sprite_id.clone(),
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
            sprite_id: approval.sprite_id.clone(),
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
                                && notice.sprite.id == item.sprite_id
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
        stage.set("resolved approval notification");
        viewer_engine.resolve_approval(&approval.id, false).unwrap();
        assert!(!response.await.unwrap());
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
            sprites: vec![HostedSprite {
                id: expected_sprite.into(),
                name: name.into(),
                role: "Assistant".into(),
                color: "#445566".into(),
                avatar_seed: expected_sprite.into(),
            }],
            expires_at: time + DISCOVERY_TTL_SECS,
        };
        let progress = Arc::new(Mutex::new(Vec::new()));
        let updates = progress.clone();
        let capture = Arc::new(move |event| updates.lock().unwrap().push(event));
        let publish = owner
            .request_sync(
                false,
                Some(snapshot("Published Sprite", sent_at)),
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
            .sprites()
            .iter()
            .any(|sprite| sprite.name == "Published Sprite")
        {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }

        stage.set("stale inventory replay");
        let publish = owner
            .request_sync(
                false,
                Some(snapshot("Older Sprite", sent_at - 1)),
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
                .sprites()
                .iter()
                .any(|sprite| sprite.name == "Published Sprite")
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
        assert!(viewer.sprites().iter().any(|sprite| {
            sprite.host_id == owner_id
                && sprite.sprite_id == expected_sprite
                && sprite.name != "Published Sprite"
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
    for (endpoint, expected) in [(&owner, vault_writes.get()), (&viewer, 0)] {
        let database =
            rusqlite::Connection::open(endpoint.connection.data.join("mailbox.sqlite3")).unwrap();
        let receipts: u32 = database
            .query_row("SELECT COUNT(*) FROM relay_receipts", [], |row| row.get(0))
            .unwrap();
        assert_eq!(
            receipts, expected,
            "only vault mutations should have replay receipts, never OTP or inventory reads"
        );
    }
    viewer_engine.shutdown_for_exit().await;
}

// Only run with the explicitly selected fixture browser. The receipt assertion
// above covers all of these exchanges on the actual authenticated mailbox.
async fn verify_remote_browser(
    viewer: &Session,
    host: &solar_relay_protocol::PublicDevice,
    sprite: &str,
    engine: &Arc<Engine>,
) {
    use crate::relay_sharing::set_browser_access;
    use serde_json::json;
    use solar_relay_protocol::BrowserAction;

    let relay = &viewer.connection.relay.audience;
    let permission =
        |enabled| set_browser_access(engine, relay, true, &host.id, sprite, enabled).unwrap();
    let send = |action| {
        sprite_call(
            viewer,
            host,
            sprite,
            Payload::Browser {
                action,
                expires_at: chrono::Utc::now().timestamp() + 30,
            },
        )
    };
    let open = BrowserAction::Open { approval_id: None };
    assert!(send(open.clone()).await.is_err());
    permission(true);
    let status = sprite_call(
        viewer,
        host,
        sprite,
        Payload::Status {
            conversation_id: None,
            before: None,
            limit: Some(1),
        },
    )
    .await
    .unwrap();
    let history = super::state_details::<super::RemoteHistory>(status, "status").unwrap();
    assert!(history.browser_enabled && !history.terminal_enabled);
    let Payload::BrowserResult { reply, .. } = send(open.clone()).await.unwrap() else {
        panic!("no browser frame")
    };
    let lease = reply.0["lease"].as_str().unwrap().to_owned();
    let document = reply.0["frame"]["documentId"].as_str().unwrap().to_owned();
    assert!(
        reply.0["frame"]["jpeg"]
            .as_str()
            .is_some_and(|jpeg| !jpeg.is_empty())
    );
    assert!(send(open.clone()).await.is_err());
    let input = |sequence, document_id: String| BrowserAction::Input {
        lease: lease.clone(),
        sequence,
        document_id,
        event: json!({"kind":"newTab"}),
    };
    assert!(send(input(2, document.clone())).await.is_err());
    let error = send(input(1, "outdated".into())).await.unwrap_err();
    assert_eq!(
        solar_tools::browser_failure_kind(&error),
        Some("document_changed")
    );
    let new_tab = input(2, document);
    send(new_tab.clone()).await.unwrap();
    assert!(send(new_tab).await.is_err());
    let frame = BrowserAction::Frame {
        previous: None,
        lease: lease.clone(),
    };
    let Payload::BrowserResult { reply, .. } = send(frame.clone()).await.unwrap() else {
        panic!("browser refresh failed")
    };
    assert_eq!(reply.0["tabs"].as_array().unwrap().len(), 2);
    assert_eq!(reply.0["streamEnabled"], true);
    assert_eq!(reply.0["resizable"], true);
    let unchanged = send(BrowserAction::Frame {
        lease: lease.clone(),
        previous: Some(reply.0["frameId"].as_str().unwrap().to_owned()),
    })
    .await
    .unwrap();
    assert!(matches!(unchanged,Payload::BrowserResult{reply,..} if reply.0.is_null()));
    let input = |sequence, event| BrowserAction::Input {
        lease: lease.clone(),
        sequence,
        event,
        document_id: reply.0["documentId"].as_str().unwrap().into(),
    };
    let refusal = send(input(
        3,
        json!({"kind":"navigate","url":"file:///private-fixture"}),
    ))
    .await
    .unwrap_err();
    assert_eq!(
        solar_tools::browser_failure_kind(&refusal),
        Some("invalid_url")
    );
    send(input(4, json!({"kind":"newProfile","name":"Review"})))
        .await
        .unwrap();
    let Payload::BrowserResult { reply, .. } = send(frame.clone()).await.unwrap() else {
        panic!("browser profile unavailable")
    };
    assert_eq!(reply.0["profiles"].as_array().unwrap().len(), 2);
    assert_eq!(reply.0["tabs"].as_array().unwrap().len(), 1);

    // Exercise cursor feedback and the two clipboard directions without ever
    // touching the test machine's actual clipboard or an external page.
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/", server.local_addr().unwrap());
    let serving = tokio::spawn(async move {
        while let Ok((mut socket, _)) = server.accept().await {
            tokio::spawn(async move {
                let mut data = [0u8; 2048];
                let _ = socket.read(&mut data).await;
                let _=socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<input style='width:400px;height:100px;cursor:text' oninput='this.select()'>").await;
            });
        }
    });
    send(BrowserAction::Input {
        sequence: 5,
        lease: lease.clone(),
        document_id: reply.0["documentId"].as_str().unwrap().to_owned(),
        event: json!({"kind":"navigate","url":address}),
    })
    .await
    .unwrap();
    let Payload::BrowserResult { reply, .. } = send(frame.clone()).await.unwrap() else {
        panic!("fixture page unavailable")
    };
    let input = |sequence, event| BrowserAction::Input {
        lease: lease.clone(),
        sequence,
        event,
        document_id: reply.0["documentId"].as_str().unwrap().to_owned(),
    };
    let Payload::BrowserResult { reply: cursor, .. } =
        send(input(6, json!({"kind":"hover","x":40,"y":30})))
            .await
            .unwrap()
    else {
        panic!("no hover response")
    };
    assert!(cursor.0["cursor"] == "text");
    send(input(7, json!({"kind":"click","x":40,"y":30})))
        .await
        .unwrap();
    let items = json!([{"name":"","mime":"text/plain","data":"dGVzdA=="}]);
    send(input(8, json!({"kind":"paste","items":items})))
        .await
        .unwrap();
    let result = send(input(9, json!({"kind":"copy"}))).await.unwrap();
    assert!(!format!("{result:?}").contains("dGVzdA=="));
    assert!(matches!(result,Payload::BrowserResult{reply,..} if reply.0["items"]==items));
    send(input(10, json!({"kind":"resize","width":412,"height":728})))
        .await
        .unwrap();
    let Payload::BrowserResult { reply: resized, .. } = send(frame.clone()).await.unwrap() else {
        panic!("missing phone-sized browser frame")
    };
    assert_eq!(resized.0["width"], 412);
    assert_eq!(resized.0["height"], 728);
    assert_eq!(resized.0["pageId"], reply.0["pageId"]);
    assert_ne!(resized.0["documentId"], reply.0["documentId"]);
    assert!(
        send(input(11, json!({"kind":"click","x":40,"y":30})))
            .await
            .is_err()
    );
    let presenting =
        resized.0["foreground"] == false && std::env::var_os("SOLAR_TEST_FOREGROUND").is_some();
    if presenting {
        send(BrowserAction::Input {
            lease: lease.clone(),
            document_id: resized.0["documentId"].as_str().unwrap().to_owned(),
            sequence: 12,
            event: json!({"kind":"setForeground","enabled":true}),
        })
        .await
        .unwrap();
        let Payload::BrowserResult { reply: visible, .. } = send(frame.clone()).await.unwrap()
        else {
            panic!("missing foreground browser frame")
        };
        assert_eq!(visible.0["foreground"], true);
        assert_eq!(visible.0["width"], 412);
    }
    serving.abort();
    send(BrowserAction::Release { lease }).await.unwrap();
    assert!(send(frame).await.is_err());

    // A handoff cannot be approved from a different peer, before release,
    // or by a device that never took over the pending request.
    let thread = engine.open_main_thread(sprite).unwrap();
    let task = engine
        .relay_thread_tasks(sprite, &thread.id)
        .unwrap()
        .pop()
        .unwrap();
    let approval = Approval {
        id: "browser-handoff".into(),
        sprite_id: sprite.into(),
        task_id: task.id,
        arguments: json!({}),
        tool: "browser_handoff".into(),
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    engine
        .approvals
        .lock()
        .unwrap()
        .insert(approval.id.clone(), (approval.clone(), tx));
    let peer = crate::relay_browser::Peer {
        relay: relay.clone(),
        host: host.id.clone(),
        device: viewer.connection.relay.identity.public().id.clone(),
        sprite: sprite.into(),
    };
    let other = crate::relay_browser::Peer {
        device: "other".into(),
        ..peer.clone()
    };
    let confirm = |device| engine.approve_remote_browser(device, true, &approval.id);
    let Payload::BrowserResult { reply, .. } = send(BrowserAction::Open {
        approval_id: Some(approval.id.clone()),
    })
    .await
    .unwrap() else {
        panic!("handoff unavailable")
    };
    let lease = reply.0["lease"].as_str().unwrap().to_owned();
    if presenting && reply.0["frame"]["engine"] == "chrome" {
        let frame = &reply.0["frame"];
        assert_eq!(frame["paused"], true);
        assert_eq!(frame["jpeg"], "");
        let document = frame["documentId"].as_str().unwrap();
        let action = |sequence, event| BrowserAction::Input {
            lease: lease.clone(),
            document_id: document.into(),
            event,
            sequence,
        };
        assert!(
            send(action(1, json!({"kind":"click","x":40,"y":30})))
                .await
                .is_err()
        );
        send(action(2, json!({"kind":"setForeground","enabled":true})))
            .await
            .unwrap();
        let Payload::BrowserResult { reply: resumed, .. } = send(BrowserAction::Frame {
            lease: lease.clone(),
            previous: None,
        })
        .await
        .unwrap() else {
            panic!("no frame after resuming");
        };
        assert_eq!(resumed.0["paused"], false);
        assert_eq!(resumed.0["pageId"], frame["pageId"]);
        assert_ne!(resumed.0["jpeg"], "");
    }
    let now = chrono::Utc::now().timestamp();
    let release = BrowserAction::Release { lease };
    assert!(
        engine
            .remote_browser_action(&other, true, "foreign", now + 10, release.clone())
            .await
            .is_err()
    );
    assert!(
        engine
            .remote_browser_action(&peer, true, "stale", now - 1, release.clone())
            .await
            .is_err()
    );
    assert!(confirm(&peer).is_err());
    send(release).await.unwrap();
    assert!(confirm(&other).is_err());
    confirm(&peer).unwrap();
    assert!(rx.await.unwrap());
    assert!(confirm(&peer).is_err());

    let Payload::BrowserResult { reply, .. } = send(open).await.unwrap() else {
        panic!("second lease unavailable")
    };
    permission(false);
    permission(true);
    assert!(
        send(BrowserAction::Frame {
            previous: None,
            lease: reply.0["lease"].as_str().unwrap().to_owned()
        })
        .await
        .is_err()
    );
    permission(false);
}

async fn verify_browser_tunnel(
    viewer: &Session,
    host: &solar_relay_protocol::PublicDevice,
    sprite: &str,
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
            sprite,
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
        sprite_call(
            viewer,
            host,
            sprite,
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
    sprite: &str,
) -> u32 {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use solar_relay_protocol::{SecretAction, SecretChange, SecretContent, SecretKind};
    let writes = Cell::new(0);
    let get = async || {
        let payload = sprite_call(
            viewer,
            host,
            sprite,
            Payload::SpriteResources {
                kind: ResourceKind::Secrets,
                before: None,
            },
        )
        .await
        .unwrap();
        let page: super::RemoteResources =
            super::state_details(payload, "spriteResources").unwrap();
        assert_eq!(page.can_manage_secrets, Some(true));
        page.items
    };
    let send = async |action| {
        if matches!(action, SecretAction::Change(_)) {
            writes.set(writes.get() + 1);
        }
        sprite_call(
            viewer,
            host,
            sprite,
            Payload::Secret {
                sprite_id: sprite.into(),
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
            for (id, time) in [("other", chrono::Utc::now().timestamp() + 30), (sprite, 0)] {
                writes.set(writes.get() + 1);
                assert!(
                    sprite_call(
                        viewer,
                        host,
                        sprite,
                        Payload::Secret {
                            sprite_id: id.into(),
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
                sprite_id,
                id: returned_id,
                revision,
                content,
                ..
            } = read.unwrap()
            else {
                panic!("Expected a private value response")
            };
            assert_eq!(sprite_id, sprite);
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
