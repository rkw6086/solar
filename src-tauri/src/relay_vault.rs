//! Paired-user requests go through the signed, encrypted mailbox. Keep secret values
//! out of chat, inventory, discovery, activity broadcasts and error descriptions.
use crate::engine::Engine;
use solar_relay_protocol::{Payload, SecretAction, SecretCode};
use std::sync::{Arc, MutexGuard};

const UNAVAILABLE: &str = "This vault request expired or belongs to another Sprite.";

/// Route information comes from the authenticated host connection. Only a
/// standalone Sprite may receive a direct request without a desktop route.
pub(crate) struct VaultGrant {
    pub(crate) sprite_id: String,
    pub(crate) expires_at: i64,
    pub(crate) relay: Option<(String, bool)>,
}

impl VaultGrant {
    pub(crate) fn acquire<'a>(
        &self,
        engine: &'a Engine,
    ) -> Result<Option<MutexGuard<'a, ()>>, String> {
        let guard = match (&self.relay, engine.headless) {
            (None, true) => None,
            #[cfg(feature = "desktop")]
            (Some((audience, legacy)), false) => {
                let sharing = engine
                    .conversation_creation
                    .lock()
                    .map_err(|_| UNAVAILABLE)?;
                let scope = crate::relay_sharing::read_locked(engine, audience, *legacy)?;
                if !scope.permits_sprite(&self.sprite_id) {
                    return Err(UNAVAILABLE.into());
                }
                Some(sharing)
            }
            _ => return Err(UNAVAILABLE.into()),
        };
        let now = chrono::Utc::now().timestamp();
        if self.expires_at <= now || self.expires_at > now + 40 {
            return Err(UNAVAILABLE.into());
        }
        Ok(guard)
    }
}

impl Engine {
    /// The caller verifies the paired user's role and the current Relay grant.
    /// Containers receive direct requests, desktops receive a routed request.
    pub async fn relay_vault_request(
        self: &Arc<Self>,
        target: &str,
        request_id: &str,
        request: Payload,
        relay: Option<(String, bool)>,
    ) -> Result<Payload, String> {
        let Payload::Secret {
            sprite_id,
            expires_at,
            action,
        } = request
        else {
            return Err("Invalid vault request.".into());
        };
        let now = chrono::Utc::now().timestamp();
        if target != sprite_id || expires_at <= now || expires_at > now + 40 {
            return Err(UNAVAILABLE.into());
        }
        let grant = VaultGrant {
            sprite_id: sprite_id.clone(),
            expires_at,
            relay,
        };
        let code = match action {
            SecretAction::Change(change) => {
                self.relay_change_secret(grant, *change).await?;
                None
            }
            SecretAction::Reveal { id, revision, kind } => {
                let _sharing = grant.acquire(self)?;
                let content = self.relay_secret_content(&sprite_id, &id, &revision, kind)?;
                return Ok(Payload::SecretValue {
                    request_id: request_id.into(),
                    sprite_id,
                    id,
                    revision,
                    content,
                });
            }
            SecretAction::Code { id, revision } => {
                let _sharing = grant.acquire(self)?;
                let value = self.relay_secret_code(&sprite_id, &id, &revision)?;
                // Use the start of the operation so a rollover can only shorten the lifetime.
                Some(SecretCode {
                    value: value.to_string(),
                    expires_at: (now / 30 + 1) * 30,
                })
            }
        };
        Ok(Payload::SecretResult {
            request_id: request_id.into(),
            sprite_id,
            code,
        })
    }
}
