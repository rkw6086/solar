//! Authenticated, bounded waits for mail. SQLite remains the source of truth.
use super::*;
use solar_relay_protocol::{InboxBatch, MAX_INBOX_WAIT_MS};
use std::{collections::HashMap, sync::Mutex};
use tokio::sync::watch;

#[derive(Clone, Default)]
pub(super) struct InboxSignals {
    mail: Arc<Mutex<HashMap<String, watch::Sender<()>>>>,
    membership: watch::Sender<()>,
}

impl InboxSignals {
    #[cfg(test)]
    pub(super) fn waiting(&self, recipient: &str) -> usize {
        self.mail
            .lock()
            .unwrap()
            .get(recipient)
            .map_or(0, watch::Sender::receiver_count)
    }

    // Only called for an authenticated member, so the map is bounded by the
    // configured device limit. Allow an overlapping request during reconnect.
    fn subscribe(&self, recipient: String) -> Result<watch::Receiver<()>> {
        let mut signals = self.mail.lock().map_err(|_| RelayError::Internal)?;
        let signal = signals
            .entry(recipient)
            .or_insert_with(|| watch::channel(()).0);
        if signal.receiver_count() >= 2 {
            return Err(RelayError::RateLimited("Too many concurrent inbox waits."));
        }
        Ok(signal.subscribe())
    }

    pub(super) fn notify(&self, recipient: &str) {
        if let Ok(signals) = self.mail.lock()
            && let Some(signal) = signals.get(recipient)
        {
            let _ = signal.send(());
        }
    }

    pub(super) fn watch_membership(&self) -> watch::Receiver<()> {
        self.membership.subscribe()
    }

    pub(super) fn membership_changed(&self) {
        self.membership.send_replace(());
        // Revoking an issuer can affect grants down the whole approval chain.
        if let Ok(signals) = self.mail.lock() {
            for signal in signals.values() {
                let _ = signal.send(());
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct DeliveryQuery {
    limit: u32,
    wait_ms: u64,
}

fn batch(connection: &Connection, recipient: &str, limit: u32) -> Result<InboxBatch> {
    let Inbox { messages } = store::inbox(connection, recipient, limit, MAX_MESSAGE_BODY as u64)?;
    let roster = if messages.is_empty() {
        None
    } else {
        Some(store::roster(connection)?)
    };
    Ok(InboxBatch { messages, roster })
}

pub(super) async fn receive(
    State(state): State<AppState>,
    signed: SignedRequest,
    Query(query): Query<DeliveryQuery>,
) -> Result<Response> {
    if !(1..=MAX_INBOX_COUNT).contains(&query.limit) || query.wait_ms > MAX_INBOX_WAIT_MS {
        return Err(RelayError::Invalid("Invalid inbox limit or wait time."));
    }
    let config = state.config;
    let signals = state.signals;
    let (mut mail, pending) = state
        .store
        .transaction(move |connection| {
            let device = signed.authorize(connection, &config.public_url, &[])?;
            let mail = batch(connection, &device.id, query.limit)?;
            // Subscribe while still holding the transaction. A writer cannot commit
            // between the empty read and subscription, even if the task is suspended.
            let pending = if mail.messages.is_empty() && query.wait_ms > 0 {
                let receiver = signals.subscribe(device.id.clone())?;
                Some((device.id, receiver))
            } else {
                None
            };
            Ok((mail, pending))
        })
        .await?;

    // No transaction or upload permit is held across the wait. The original
    // signed nonce is consumed exactly once, even when the client disconnects.
    if let Some((id, mut receiver)) = pending
        && let Ok(Ok(())) =
            tokio::time::timeout(Duration::from_millis(query.wait_ms), receiver.changed()).await
    {
        mail = state
            .store
            .transaction(move |connection| {
                store::active_member(connection, &id)?.ok_or(RelayError::Unauthorized)?;
                let mut mail = batch(connection, &id, query.limit)?;
                // A membership change can also wake an empty mailbox. Tell the
                // app immediately so it can retire or discover paired devices.
                if mail.roster.is_none() {
                    mail.roster = Some(store::roster(connection)?);
                }
                Ok(mail)
            })
            .await?;
    }
    Ok(no_store(Json(mail).into_response()))
}
