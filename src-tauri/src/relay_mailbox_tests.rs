use super::{RelayConnections, RelayHost, Session, mailbox::Notify, sprite_call};
use crate::{engine::Engine, test_support::add_assistant};
use solar_relay_client::{Relay, Trust};
use solar_relay_protocol::Payload;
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
        let announced = announced.lock().unwrap();
        assert!(announced.contains(&owner_id) && announced.contains(&viewer_id));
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
