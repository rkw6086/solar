//! Two authenticated devices rendezvous on an opaque, single-use session ID.
//! The Relay has no browser keys, upstream address or outbound socket here.
use super::*;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use std::{collections::HashMap, sync::Mutex};
use tokio::{
    sync::{oneshot, watch},
    time::timeout,
};
use uuid::Uuid;

const MAX_SESSIONS: usize = 32;
const MAX_PER_DEVICE: usize = 4;
const MAX_FRAME: usize = 256 * 1024;
const RENDEZVOUS: Duration = Duration::from_secs(30);
const LIFETIME: Duration = Duration::from_secs(8 * 60 * 60);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Destination {
    session: String,
    peer: String,
}

#[derive(Clone, Default)]
pub(super) struct Streams(Arc<Mutex<HashMap<Uuid, Slot>>>);

struct Slot {
    first: String,
    peer: String,
    waiting: Option<oneshot::Sender<WebSocket>>,
}

// This guard also runs if the HTTP upgrade never completes.
struct Session {
    streams: Streams,
    id: Uuid,
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Ok(mut slots) = self.streams.0.lock() {
            slots.remove(&self.id);
        }
    }
}

enum Join {
    First(Session, oneshot::Receiver<WebSocket>),
    Second(oneshot::Sender<WebSocket>),
}

impl Streams {
    fn reserve(&self, db: &Connection, id: Uuid, device: String, peer: String) -> Result<Join> {
        let mut slots = self.0.lock().map_err(|_| RelayError::Internal)?;
        // Only count an invited device when it has actually connected.
        if slots
            .values()
            .filter(|slot| slot.first == device || (slot.peer == device && slot.waiting.is_none()))
            .count()
            >= MAX_PER_DEVICE
        {
            return Err(RelayError::RateLimited(
                "Too many browser streams for this device.",
            ));
        }
        if let Some(slot) = slots.get_mut(&id) {
            if slot.first != peer || slot.peer != device {
                return Err(RelayError::Forbidden);
            }
            return slot
                .waiting
                .take()
                .map(Join::Second)
                .ok_or(RelayError::Conflict("Browser stream already joined."));
        }
        if slots.len() >= MAX_SESSIONS {
            return Err(RelayError::RateLimited("Too many browser streams."));
        }
        // A replay cannot resurrect a closed session, including after a
        // restart. Retain only a digest in the existing expiring nonce store.
        let now = unix_time()?;
        store::use_nonce(
            db,
            "browser-stream",
            &format!("{:x}", Sha256::digest(id.as_bytes())),
            now + LIFETIME.as_secs() as i64,
            now,
        )?;
        let (tx, rx) = oneshot::channel();
        slots.insert(
            id,
            Slot {
                first: device,
                peer,
                waiting: Some(tx),
            },
        );
        Ok(Join::First(
            Session {
                streams: self.clone(),
                id,
            },
            rx,
        ))
    }
}

// Preserve the membership revision too. A revoke followed immediately by a
// fresh approval must not revive a socket from the previous grant.
fn revision(db: &Connection, id: &str) -> Result<u64> {
    let device = store::active_member(db, id)?.ok_or(RelayError::Forbidden)?;
    match device.role {
        Role::Orbit | Role::Agent => Err(RelayError::Forbidden),
        Role::Owner => Ok(0),
        Role::Client => Ok(store::member_certificate(db, id)?
            .ok_or(RelayError::Forbidden)?
            .revision),
    }
}

pub(super) async fn connect(
    State(state): State<AppState>,
    signed: SignedRequest,
    Query(destination): Query<Destination>,
    ws: WebSocketUpgrade,
) -> Result<Response> {
    let id = Uuid::parse_str(&destination.session)
        .ok()
        .filter(|id| {
            id.get_version_num() == 4
                && id.get_variant() == uuid::Variant::RFC4122
                && id.to_string() == destination.session
        })
        .ok_or(RelayError::Invalid("Invalid browser session."))?;
    let peer = destination.peer;
    if peer.len() != 43 || peer == signed.credentials.device {
        return Err(RelayError::Invalid("Invalid browser peer."));
    }
    // Subscribe before the transaction so no committed revocation can race
    // registration, even if this task is suspended during the upgrade.
    let changes = state.signals.watch_membership();
    let (join, members) = state
        .store
        .transaction(move |db| {
            let me = signed.authorize(db, &state.config.public_url, &[])?.id;
            let members = [
                (me.clone(), revision(db, &me)?),
                (peer.clone(), revision(db, &peer)?),
            ];
            Ok((state.streams.reserve(db, id, me, peer)?, members))
        })
        .await?;
    Ok(no_store(
        ws.read_buffer_size(16 * 1024)
            .write_buffer_size(0)
            .max_write_buffer_size(MAX_FRAME + 4096)
            .max_frame_size(MAX_FRAME)
            .max_message_size(MAX_FRAME)
            .on_upgrade(move |socket| async move {
                match join {
                    Join::Second(tx) => {
                        let _ = tx.send(socket);
                    }
                    Join::First(_session, rx) => {
                        let _ =
                            timeout(LIFETIME, run(socket, rx, state.store, members, changes)).await;
                    }
                }
            }),
    ))
}

async fn run(
    first: WebSocket,
    rx: oneshot::Receiver<WebSocket>,
    store: Store,
    members: [(String, u64); 2],
    mut changes: watch::Receiver<()>,
) {
    let forwarding = bridge(first, rx);
    tokio::pin!(forwarding);
    loop {
        tokio::select! {
            biased;
            changed = changes.changed() => {
                if changed.is_err() { return }
                let check = members.clone();
                // Suspend forwarding while revalidating the approval chain.
                if store.transaction(move |db| {
                    for (id, grant) in check {
                        if revision(db, &id)? != grant { return Err(RelayError::Forbidden) }
                    }
                    Ok(())
                }).await.is_err() { return }
            }
            _ = &mut forwarding => return,
        }
    }
}

async fn bridge(mut first: WebSocket, mut peer: oneshot::Receiver<WebSocket>) {
    // Each endpoint sends one handshake and waits for its peer. Keep reading
    // after that frame so a disconnect releases the reservation immediately.
    let mut early = None;
    let second = timeout(RENDEZVOUS, async {
        loop {
            tokio::select! {
                biased;
                socket = &mut peer => return socket.ok(),
                message = first.recv() => match message {
                    Some(Ok(Message::Binary(bytes))) if early.is_none() && !bytes.is_empty() => early = Some(bytes),
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => (),
                    _ => return None,
                },
            }
        }
    })
    .await;
    let Ok(Some(second)) = second else { return };
    let (a_tx, a_rx) = first.split();
    let (b_tx, b_rx) = second.split();
    // Stop both directions on the first closure, malformed message or stalled
    // write. No application queue, persistence, text or control forwarding.
    tokio::select! {
        _ = forward(a_rx, b_tx, early) => (),
        _ = forward(b_rx, a_tx, None) => (),
    }
}

async fn forward(
    mut source: SplitStream<WebSocket>,
    mut destination: SplitSink<WebSocket, Message>,
    mut early: Option<Bytes>,
) {
    loop {
        let frame = if let Some(bytes) = early.take() {
            bytes
        } else {
            match source.next().await {
                Some(Ok(Message::Binary(bytes))) if !bytes.is_empty() => bytes,
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                _ => return,
            }
        };
        if !matches!(
            timeout(
                Duration::from_secs(15),
                destination.send(Message::Binary(frame))
            )
            .await,
            Ok(Ok(()))
        ) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn browser_slots_are_bounded_and_spent_ids_survive_registry_restart() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let spent = Uuid::new_v4();
        store
            .transaction(move |db| {
                let streams = Streams::default();
                let reserve = |id| streams.reserve(db, id, "a".into(), "b".into());
                let mut pending = vec![reserve(spent)?];
                while pending.len() < MAX_PER_DEVICE {
                    pending.push(reserve(Uuid::new_v4())?);
                }
                assert!(matches!(
                    reserve(Uuid::new_v4()),
                    Err(RelayError::RateLimited(_))
                ));
                // Being invited by someone else cannot consume B's own slots.
                let _independent = streams.reserve(db, Uuid::new_v4(), "b".into(), "c".into())?;
                drop(pending);
                let _replacement = reserve(Uuid::new_v4())?;
                Ok(())
            })
            .await
            .unwrap();
        drop(store);
        Store::open(directory.path())
            .unwrap()
            .transaction(move |db| {
                assert!(matches!(
                    Streams::default().reserve(db, spent, "b".into(), "a".into()),
                    Err(RelayError::Conflict(_))
                ));
                Ok(())
            })
            .await
            .unwrap();
    }
}
