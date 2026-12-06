use super::{
    RelayConnections, RelayHost, Session,
    mailbox::{ManualSyncProgress, Notify},
    sprite_call,
};
use crate::{engine::Engine, test_support::add_assistant};
use solar_relay_client::{Relay, Trust};
use solar_relay_protocol::{DISCOVERY_TTL_SECS, HostedSprite, Payload};
use std::{
    collections::HashSet,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

/// Exercise both directions through the production mailbox on the same fresh,
/// loopback TLS Relay used by the host integration test.
pub(crate) async fn verify_pairing_mailboxes(
    root: &Path,
    owner: Relay,
    client: Relay,
    trust: Trust,
    host: RelayHost,
    expected_sprite: &str,
) {
    let viewer_engine = Engine::open_headless(root.join("viewer-engine")).unwrap();
    add_assistant(&viewer_engine);
    viewer_engine.open_main_thread("assistant").unwrap();
    let viewer_host = RelayHost::new(viewer_engine.clone());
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

        // Wait for a new timestamp so the genuinely newer directed push is
        // distinguishable from the preceding discovery sample.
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
    let pump = async {
        loop {
            owner
                .sync(&notify, &host, &mut owner_journal)
                .await
                .unwrap();
            viewer
                .sync(&notify, &viewer_host, &mut viewer_journal)
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(15), async {
        tokio::select! {
            () = verify => (),
            _ = pump => unreachable!(),
        }
    })
    .await
    .expect("paired desktop discovery and correlated request timed out");
    for endpoint in [&owner, &viewer] {
        let database =
            rusqlite::Connection::open(endpoint.connection.data.join("mailbox.sqlite3")).unwrap();
        let receipts: u32 = database
            .query_row("SELECT COUNT(*) FROM relay_receipts", [], |row| row.get(0))
            .unwrap();
        assert_eq!(
            receipts, 0,
            "read-only requests must not accumulate receipts"
        );
    }
    viewer_engine.shutdown_for_exit().await;
}
