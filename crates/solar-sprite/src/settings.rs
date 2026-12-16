//! A paired client edits exactly the worker to which it sent the encrypted request.
use super::{DEFAULT_PROVIDER_URL, PROVIDER_ID, Worker};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use solar_lib::{engine::ProviderDraft, model::BusyMessageMode};
use solar_providers::{ProviderKind, ProviderProfile};
use solar_relay_protocol::{
    ContainerBusyMode, ContainerSettings, ContainerSettingsUpdate, DISCOVERY_TTL_SECS, Payload,
};

const ALTERNATE_PROVIDER_ID: &str = "remote-provider-alternate";

pub(super) fn models(model: &str) -> Vec<String> {
    (!model.is_empty())
        .then(|| model.to_owned())
        .into_iter()
        .collect()
}

impl Worker {
    fn settings(&self) -> Result<ContainerSettings> {
        let sprite = &self.sprite;
        let state = self
            .bootstrap()
            .map_err(|_| anyhow::anyhow!("Cannot load Sprite settings."))?;
        let provider = state
            .providers
            .iter()
            .find(|p| p.profile.id == sprite.provider_id);
        ensure!(
            sprite.provider_id.is_empty() || provider.is_some(),
            "The Sprite provider is missing."
        );
        Ok(ContainerSettings {
            revision: self.revision.clone(),
            name: sprite.name.clone(),
            role: sprite.role.clone(),
            personality: sprite.personality.clone(),
            tasks: sprite.tasks.clone(),
            instructions: sprite.instructions.clone(),
            color: sprite.color.clone(),
            avatar_seed: sprite.avatar_seed.clone(),
            autonomy: sprite.autonomy.clone(),
            busy_message_mode: match state.settings.busy_message_mode {
                BusyMessageMode::Queue => ContainerBusyMode::Queue,
                BusyMessageMode::Steer => ContainerBusyMode::Steer,
            },
            provider_kind: match provider.map(|p| p.profile.kind) {
                None | Some(ProviderKind::OpenAi) => "openai",
                Some(ProviderKind::LiteLlm) => "litellm",
                _ => anyhow::bail!("This provider cannot be configured remotely."),
            }
            .into(),
            base_url: provider
                .map(|p| p.profile.base_url.as_str())
                .unwrap_or(DEFAULT_PROVIDER_URL)
                .into(),
            model: sprite.model.clone(),
            connected: provider.is_some_and(|p| p.connected),
        })
    }

    pub(super) fn handle_settings(
        &mut self,
        request_id: &str,
        sprite_id: &str,
        expires_at: i64,
        update: Option<Box<ContainerSettingsUpdate>>,
    ) -> Result<Payload> {
        let now = chrono::Utc::now().timestamp();
        ensure!(
            sprite_id == self.sprite.id,
            "That Sprite does not belong to this container."
        );
        ensure!(
            expires_at > now && expires_at <= now + DISCOVERY_TTL_SECS + 10,
            "This settings request expired. Reopen the Sprite settings."
        );
        if let Some(mut draft) = update {
            self.apply_settings(&mut draft)?;
        }
        Ok(self.state(
            Some(request_id.into()),
            json!({
                "kind": "containerSettings",
                "spriteId": self.sprite.id,
                "settings": self.settings()?,
            }),
        ))
    }

    fn apply_settings(&mut self, draft: &mut ContainerSettingsUpdate) -> Result<()> {
        // The worker handles mailbox commands serially. Rotate this token on
        // every edit and restart, even if only the write-only key changed.
        ensure!(
            draft.settings.revision == self.revision,
            "This Sprite changed on another device or restarted. Reopen its settings and try again."
        );
        draft.validate().map_err(anyhow::Error::msg)?;
        let saved = self.settings()?;
        let settings = &draft.settings;
        let endpoint = settings.base_url.trim().trim_end_matches('/');
        let changed = saved.provider_kind != settings.provider_kind
            || saved.base_url.trim().trim_end_matches('/') != endpoint;
        let new_key = draft.api_key.take().filter(|key| !key.trim().is_empty());
        ensure!(
            !changed || !saved.connected || new_key.is_some() || draft.clear_api_key,
            "The provider changed. Enter a new API key or explicitly remove the saved key."
        );
        let replace_auth = changed || new_key.is_some() || draft.clear_api_key;
        // Tools can change project memberships after startup. Preserve those
        // grants and other fields outside the editable settings contract.
        let mut sprite = self
            .engine
            .orbit(&self.sprite.id)
            .map_err(|_| anyhow::anyhow!("Cannot load this Sprite."))?;
        sprite.name = settings.name.trim().into();
        sprite.role = settings.role.trim().into();
        sprite.personality = settings.personality.clone();
        sprite.tasks = settings.tasks.clone();
        sprite.instructions = settings.instructions.clone();
        sprite.color = settings.color.clone();
        sprite.avatar_seed = settings.avatar_seed.clone();
        sprite.autonomy = settings.autonomy.clone();
        sprite.model = settings.model.trim().into();

        // Keep environment provisioning for untouched installations. From the
        // first edit, the volume is authoritative across restarts and upgrades.
        solar_relay_client::write_local_record(&self.managed_path, &sprite.id)
            .context("Cannot persist the settings preference on this worker.")?;

        // Stage credential changes under a different provider ID. A model
        // request that still holds the old endpoint can never use the new key.
        let rotate = replace_auth || self.sprite.provider_id.is_empty();
        if rotate {
            sprite.provider_id = if self.sprite.provider_id == PROVIDER_ID {
                ALTERNATE_PROVIDER_ID
            } else {
                PROVIDER_ID
            }
            .into();
        }
        if rotate || saved.model != sprite.model {
            let profile = ProviderProfile {
                id: sprite.provider_id.clone(),
                name: "Container provider".into(),
                kind: if settings.provider_kind == "litellm" {
                    ProviderKind::LiteLlm
                } else {
                    ProviderKind::OpenAi
                },
                base_url: endpoint.into(),
                models: models(&sprite.model),
                experimental: false,
            };
            let key_provided = new_key.is_some();
            let view = self
                .engine
                .save_provider(ProviderDraft {
                    profile,
                    api_key: new_key,
                })
                .map_err(|_| anyhow::anyhow!("The worker could not save the AI connection."))?;
            // A previous interrupted save may have left credentials on the spare slot.
            if rotate && view.connected && !key_provided {
                self.engine
                    .logout_provider(&sprite.provider_id)
                    .map_err(|_| anyhow::anyhow!("Cannot clear the previous credentials."))?;
            }
        }
        let previous_provider = self.sprite.provider_id.clone();
        let staged = sprite.provider_id.clone();
        self.sprite = self.engine.save_orbit(sprite).map_err(|_| {
            if rotate {
                let _ = self.engine.logout_provider(&staged);
            }
            anyhow::anyhow!(
                "The worker could not save this Sprite. Check its settings and try again."
            )
        })?;
        self.revision = uuid::Uuid::new_v4().to_string();
        self.dirty = true;
        if rotate && !previous_provider.is_empty() {
            self.engine.logout_provider(&previous_provider)
                .map_err(|_| anyhow::anyhow!("The connection changed, but the old credential could not be removed. Check worker storage."))?;
        }
        if saved.busy_message_mode != settings.busy_message_mode {
            let mut prefs = self
                .engine
                .settings()
                .map_err(|_| anyhow::anyhow!("Cannot read the worker’s preferences."))?;
            prefs.busy_message_mode = match settings.busy_message_mode {
                ContainerBusyMode::Queue => BusyMessageMode::Queue,
                ContainerBusyMode::Steer => BusyMessageMode::Steer,
            };
            self.engine.save_settings(prefs).map_err(|_| anyhow::anyhow!("Sprite profile saved, but its message preference could not be changed. Reopen settings."))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use solar_relay_protocol::{Identity, Role};

    const RELAY: &str = "https://relay.example.test";

    fn draft(settings: ContainerSettings) -> ContainerSettingsUpdate {
        ContainerSettingsUpdate {
            settings,
            api_key: None,
            clear_api_key: false,
        }
    }

    async fn request(
        worker: &mut Worker,
        target: &Identity,
        sender: &Identity,
        update: Option<ContainerSettingsUpdate>,
    ) -> Result<ContainerSettings> {
        let command = Payload::ContainerSettings {
            sprite_id: target.public().id.clone(),
            expires_at: chrono::Utc::now().timestamp() + DISCOVERY_TTL_SECS,
            update: update.map(Box::new),
        };
        let envelope = sender.seal(target.public(), RELAY, &command)?;
        let payload = target.open(&envelope, sender.public(), RELAY)?;
        let reply = worker.handle(&envelope, payload).await?.unwrap();
        let wire = target.seal(sender.public(), RELAY, &reply)?;
        let reply = sender.open(&wire, target.public(), RELAY)?;
        assert_eq!(reply.response_to(), Some(envelope.id.as_str()));
        let Payload::State { details, .. } = reply else {
            panic!("expected worker state")
        };
        assert_eq!(details["kind"], "containerSettings");
        assert_eq!(details["spriteId"], target.public().id);
        assert!(!details.to_string().contains("fake-key"));
        assert!(details["settings"].get("apiKey").is_none());
        Ok(serde_json::from_value(details["settings"].clone())?)
    }

    #[tokio::test]
    async fn paired_clients_provision_and_rotate_a_workers_own_connection_across_restarts() {
        let root = tempfile::tempdir().unwrap();
        let identity = Identity::generate(Role::Sprite);
        let client = Identity::generate(Role::Client);
        let owner = Identity::generate(Role::Owner);
        let id = &identity.public().id;
        let mut worker = Worker::open_with(
            root.path(),
            id,
            |_, sprite| {
                sprite.name = "Deployment name".into();
                Ok(())
            },
            None,
        )
        .await
        .unwrap();
        assert!(super::super::is_client(Role::Client));
        assert!(super::super::is_client(Role::Owner));
        assert!(!super::super::is_client(Role::Sprite));
        let initial = request(&mut worker, &identity, &owner, None).await.unwrap();
        assert_eq!(initial.name, "Deployment name");
        assert!(!initial.connected);
        assert!(initial.model.is_empty());
        assert_eq!(initial.busy_message_mode, ContainerBusyMode::Queue);
        let mut prefs = worker.engine.settings().unwrap();
        prefs.max_stalled_attempts = 7;
        worker.engine.save_settings(prefs).unwrap();
        let mut first = draft(initial.clone());
        first.settings.busy_message_mode = ContainerBusyMode::Steer;
        first.settings.name = "Nova".into();
        first.settings.role = "Build reviews".into();
        first.settings.tasks = "Review builds".into();
        first.settings.instructions = "Check release notes".into();
        first.settings.provider_kind = "litellm".into();
        first.settings.base_url = "https://gateway.example.test/v1".into();
        first.settings.model = "dev-model".into();
        first.api_key = Some("fake-key-a".into());
        let saved = request(&mut worker, &identity, &client, Some(first))
            .await
            .unwrap();
        assert!(saved.connected);
        assert_eq!(saved.busy_message_mode, ContainerBusyMode::Steer);
        assert_eq!(saved.provider_kind, "litellm");
        assert_eq!(saved.name, "Nova");
        assert_ne!(initial.revision, saved.revision);
        assert!(
            request(&mut worker, &identity, &owner, Some(draft(initial)))
                .await
                .is_err()
        );
        assert_eq!(
            request(&mut worker, &identity, &owner, None).await.unwrap(),
            saved
        );
        worker.engine.shutdown_for_exit().await;
        drop(worker);
        let mut worker = Worker::open_with(
            root.path(),
            id,
            |_, _| panic!("deployment values must not overwrite saved settings"),
            None,
        )
        .await
        .unwrap();
        let mut restored = request(&mut worker, &identity, &owner, None).await.unwrap();
        assert_ne!(restored.revision, saved.revision);
        restored.revision.clone_from(&saved.revision);
        assert_eq!(restored, saved);
        let prefs = worker.engine.settings().unwrap();
        assert_eq!(prefs.busy_message_mode, BusyMessageMode::Steer);
        assert_eq!(prefs.max_stalled_attempts, 7);
        let mut edit = draft(worker.settings().unwrap());
        edit.settings.busy_message_mode = ContainerBusyMode::Queue;
        edit.settings.personality = "Cheery".into();
        edit.settings.model = "alpha".into();
        let saved = request(&mut worker, &identity, &owner, Some(edit))
            .await
            .unwrap();
        assert_eq!(saved.busy_message_mode, ContainerBusyMode::Queue);
        assert_eq!(worker.engine.settings().unwrap().max_stalled_attempts, 7);
        assert!(saved.connected);
        let mut redirect = draft(saved.clone());
        redirect.settings.base_url = "https://another.example.test".into();
        redirect.settings.connected = false; // A forged client flag must not bypass the key safeguard.
        assert!(
            request(&mut worker, &identity, &client, Some(redirect.clone()))
                .await
                .is_err()
        );
        assert_eq!(worker.settings().unwrap(), saved);
        redirect.api_key = Some("fake-key-b".into());
        let changed = request(&mut worker, &identity, &owner, Some(redirect))
            .await
            .unwrap();
        assert!(changed.connected);
        let mut remove = draft(changed);
        remove.settings.base_url = "https://gateway.example.test/v1".into();
        remove.clear_api_key = true;
        let cleared = request(&mut worker, &identity, &client, Some(remove))
            .await
            .unwrap();
        assert!(!cleared.connected);
        let state = worker.bootstrap().unwrap();
        assert!(state.providers.iter().all(|p| !p.connected));
        worker.engine.shutdown_for_exit().await;
    }

    #[tokio::test]
    async fn expired_misrouted_and_invalid_changes_leave_deployment_defaults_intact() {
        let root = tempfile::tempdir().unwrap();
        let mut worker = Worker::open_with(root.path(), "worker", |_, _| Ok(()), None)
            .await
            .unwrap();
        let before = worker.settings().unwrap();
        let mut update = draft(before.clone());
        update.settings.name = "Edited".into();
        let now = chrono::Utc::now().timestamp();
        for (target, expires) in [
            ("other", now + 60),
            ("worker", now - 5),
            ("worker", now + 600),
        ] {
            assert!(
                worker
                    .handle_settings("request", target, expires, Some(Box::new(update.clone())))
                    .is_err()
            );
        }
        for invalid in [
            "file:///data",
            "https://user:fake-key@host/v1",
            "https://host/v1?key=fake-key",
        ] {
            update.settings.base_url = invalid.into();
            let err = worker.apply_settings(&mut update).unwrap_err();
            assert!(!err.to_string().contains("fake-key"));
        }
        assert_eq!(before, worker.settings().unwrap());
        assert!(!worker.managed_path.exists());
        worker.engine.shutdown_for_exit().await;
    }
}
