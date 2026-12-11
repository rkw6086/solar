//! A mailbox can view paired hosts without running a local agent engine.
use solar_relay_client::{Relay, journal::Journal};
use solar_relay_protocol::{DISCOVERY_TTL_SECS, Payload, PublicDevice, RelayAttention, Role};
#[cfg(feature = "desktop")]
use std::sync::Arc;

#[derive(Clone)]
pub(super) enum LocalHost {
    #[cfg(feature = "desktop")]
    Desktop(Arc<crate::relay_host::RelayHost>),
    #[cfg_attr(
        not(any(all(feature = "relay-mobile", not(feature = "desktop")), test)),
        allow(dead_code)
    )]
    Companion,
}

impl LocalHost {
    pub(super) fn for_connection(&self, relay_id: &str, legacy: bool) -> Self {
        match self {
            #[cfg(feature = "desktop")]
            Self::Desktop(host) => Self::Desktop(Arc::new(host.session_host(relay_id, legacy))),
            Self::Companion => {
                let _ = (relay_id, legacy);
                Self::Companion
            }
        }
    }

    pub(super) async fn handle(
        &self,
        relay: &Relay,
        sender: &PublicDevice,
        request_id: &str,
        payload: Payload,
        journal: &mut Journal,
    ) -> Result<Option<Payload>, String> {
        #[cfg(feature = "desktop")]
        if let Self::Desktop(host) = self {
            return host
                .handle(relay, sender, request_id, payload, journal)
                .await;
        }
        let _ = journal;
        let device = relay.identity.public();
        if device.role == Role::Sprite || sender.role == Role::Sprite || sender.id == device.id {
            return Ok(None);
        }
        companion_reply(request_id, payload)
    }

    pub(super) fn publish_attention(
        &self,
        publish: impl FnOnce(Vec<RelayAttention>, Vec<String>) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        #[cfg(feature = "desktop")]
        if let Self::Desktop(host) = self {
            return host.publish_attention(publish);
        }
        let _ = publish;
        Ok(())
    }

    pub(super) fn updates(&self) -> Result<Option<Payload>, String> {
        #[cfg(feature = "desktop")]
        if let Self::Desktop(host) = self {
            return host.updates();
        }
        Ok(None)
    }
}

fn companion_reply(request_id: &str, payload: Payload) -> Result<Option<Payload>, String> {
    match payload {
        Payload::Discover { expires_at } => {
            let now = chrono::Utc::now().timestamp();
            if expires_at <= now || expires_at > now + DISCOVERY_TTL_SECS + 10 {
                return Ok(None);
            }
            Ok(Some(Payload::HostInventory {
                request_id: request_id.to_owned(),
                host_name: "Solar Mobile".into(),
                version: env!("CARGO_PKG_VERSION").into(),
                sprites: Vec::new(),
            }))
        }
        Payload::DiscoverTeams { expires_at } => {
            let now = chrono::Utc::now().timestamp();
            if expires_at <= now || expires_at > now + DISCOVERY_TTL_SECS + 10 {
                return Ok(None);
            }
            Ok(Some(Payload::HostTeams {
                request_id: request_id.to_owned(),
                host_name: "Solar Mobile".into(),
                teams: Vec::new(),
            }))
        }
        Payload::ForSprite { .. } | Payload::ForTeam { .. } => {
            Err("This device is a chat companion and does not host Sprites.".into())
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn companion_inventory_is_empty_and_correlated() {
        let reply = companion_reply(
            "request",
            Payload::Discover {
                expires_at: chrono::Utc::now().timestamp() + DISCOVERY_TTL_SECS,
            },
        )
        .unwrap()
        .unwrap();
        let Payload::HostInventory {
            request_id,
            sprites,
            ..
        } = reply
        else {
            panic!("companion must return inventory");
        };
        assert_eq!(request_id, "request");
        assert!(sprites.is_empty());
    }

    #[test]
    fn companion_cannot_execute_and_ignores_expired_discovery() {
        assert!(
            companion_reply("expired", Payload::Discover { expires_at: 1 })
                .unwrap()
                .is_none()
        );
        let command = Payload::for_sprite("sprite".into(), Payload::Ping).unwrap();
        assert!(
            companion_reply("request", command)
                .unwrap_err()
                .contains("does not host")
        );
    }

    #[tokio::test]
    async fn companion_receives_authenticated_discovery_without_a_desktop_engine() {
        let root = tempfile::tempdir().unwrap();
        let audience = "https://relay.example.test";
        let owner = solar_relay_protocol::Identity::generate(Role::Owner);
        let relay = Relay::new(
            solar_relay_protocol::Identity::generate(Role::Client),
            audience.into(),
            None,
            false,
        )
        .unwrap();
        let request = owner
            .seal(
                relay.identity.public(),
                audience,
                &Payload::Discover {
                    expires_at: chrono::Utc::now().timestamp() + DISCOVERY_TTL_SECS,
                },
            )
            .unwrap();
        let payload = relay
            .identity
            .open(&request, owner.public(), audience)
            .unwrap();
        let mut journal = Journal::open(&root.path().join("mailbox.sqlite3")).unwrap();
        let host = LocalHost::Companion;
        let response = host
            .handle(&relay, owner.public(), &request.id, payload, &mut journal)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(response.response_to(), Some(request.id.as_str()));
        let sealed = relay
            .identity
            .seal(owner.public(), audience, &response)
            .unwrap();
        let Payload::HostInventory { sprites, .. } = owner
            .open(&sealed, relay.identity.public(), audience)
            .unwrap()
        else {
            panic!("companion must reply with empty inventory");
        };
        assert!(sprites.is_empty());
        assert!(host.updates().unwrap().is_none());
        host.publish_attention(|_, _| panic!("a companion cannot publish local agent events"))
            .unwrap();
    }
}
