#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
enum DeliveryAction {
    RequestNotifications,
    OpenNotificationSettings,
    EnableBackground,
    DisableBackground,
    OpenBatterySettings,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeliverySettings {
    notifications_enabled: bool,
    can_request_notifications: bool,
    background_enabled: bool,
    battery_unrestricted: bool,
}

#[tauri::command]
pub(crate) async fn android_delivery_settings(
    app: tauri::AppHandle,
) -> Result<Option<DeliverySettings>, String> {
    #[cfg(target_os = "android")]
    {
        return android::call(&app, "status", ()).await.map(Some);
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        Ok(None)
    }
}

#[tauri::command]
pub(crate) async fn take_android_widget_target(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
) -> Result<serde_json::Value, String> {
    if window.label() != "main" {
        return Err("Open Solar to view this widget.".into());
    }
    #[cfg(target_os = "android")]
    {
        android::take_target(&app, window).await
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        Ok(serde_json::json!({}))
    }
}

// Android replaces a notification with the same (tag, id) pair. A host is
// already Relay-qualified and a Team has its own ID in the paired directory.
#[cfg(any(target_os = "android", test))]
fn notification_tag(host: &str, sprite: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(host.as_bytes());
    hash.update([0]);
    hash.update(sprite.as_bytes());
    format!("{:x}", hash.finalize())
}

#[cfg(any(target_os = "android", test))]
fn notification_target(
    tag: &str,
    sprites: &[crate::relay_remote::RemoteSprite],
) -> Option<serde_json::Value> {
    let sprite = sprites
        .iter()
        .find(|s| notification_tag(&s.host_id, &s.sprite_id) == tag)?;
    // A notification always opens the Sprite's main chat or the Team.
    // Launcher widgets retain their separate thread-specific behavior.
    Some(serde_json::json!({
        "page": "chat",
        "hostId": sprite.host_id,
        "spriteId": sprite.sprite_id
    }))
}

#[tauri::command]
pub(crate) async fn configure_android_delivery(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    action: String,
) -> Result<Option<DeliverySettings>, String> {
    if window.label() != "main" {
        return Err("Open Solar’s settings to change notification delivery.".into());
    }
    let action = match action.as_str() {
        "requestNotifications" => DeliveryAction::RequestNotifications,
        "openNotificationSettings" => DeliveryAction::OpenNotificationSettings,
        "enableBackground" => DeliveryAction::EnableBackground,
        "disableBackground" => DeliveryAction::DisableBackground,
        "openBatterySettings" => DeliveryAction::OpenBatterySettings,
        _ => return Err("Unknown Android notification setting.".into()),
    };
    #[cfg(target_os = "android")]
    {
        return android::call(&app, "configure", serde_json::json!({ "action": action }))
            .await
            .map(Some);
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (app, action);
        Ok(None)
    }
}

#[cfg(target_os = "android")]
pub(crate) use android::{call, init, post};

#[cfg(target_os = "android")]
mod android {
    use crate::remote_attention::{PresentedAttention, RemoteAttention};
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde::{Serialize, de::DeserializeOwned};
    use sha2::{Digest, Sha256};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;
    use tauri::{AppHandle, Manager, Runtime, WebviewWindow, plugin};

    struct AndroidDelivery<R: Runtime> {
        plugin: plugin::PluginHandle<R>,
        outgoing: tokio::sync::Mutex<()>,
        taps: AtomicU64,
    }

    pub(crate) fn init<R: Runtime>() -> plugin::TauriPlugin<R> {
        plugin::Builder::new("android-delivery")
            .setup(|app, api| {
                let handle = api.register_android_plugin(
                    "net.solar.orbits.notifications",
                    "SolarDeliveryPlugin",
                )?;
                app.manage(AndroidDelivery {
                    plugin: handle,
                    outgoing: Default::default(),
                    taps: Default::default(),
                });
                Ok(())
            })
            .build()
    }

    pub(crate) async fn call<T: DeserializeOwned>(
        app: &AppHandle,
        command: &str,
        payload: impl Serialize,
    ) -> Result<T, String> {
        let handle = app
            .try_state::<AndroidDelivery<tauri::Wry>>()
            .ok_or("Android notification delivery is unavailable.")?;
        handle
            .plugin
            .run_mobile_plugin_async(command, payload)
            .await
            .map_err(|error| error.to_string())
    }

    pub(super) async fn take_target(
        app: &AppHandle,
        window: WebviewWindow,
    ) -> Result<serde_json::Value, String> {
        let target: serde_json::Value = call(app, "takeWidgetTarget", ()).await?;
        if target["noticeTag"].is_null() && target["page"].is_null() {
            return Ok(target);
        }
        let delivery = app.state::<AndroidDelivery<tauri::Wry>>();
        let tap = delivery.taps.fetch_add(1, Ordering::Relaxed) + 1;
        let Some(tag) = target["noticeTag"].as_str() else {
            return Ok(target);
        };
        // An exported activity may receive outside intents. Resolve only the
        // opaque tag against authenticated local discovery, never intent extras.
        // On a cold launch the directory may still be warming up.
        let resolved = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let sprites =
                    crate::relay_remote::relay_remote_sprites(window.clone(), app.state()).await?;
                if let Some(route) = super::notification_target(tag, &sprites) {
                    return Ok::<_, String>(route);
                }
                if delivery.taps.load(Ordering::Relaxed) != tap {
                    return Ok(serde_json::json!({}));
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await;
        if delivery.taps.load(Ordering::Relaxed) != tap {
            return Ok(serde_json::json!({}));
        }
        let Ok(route) = resolved else {
            return Ok(serde_json::json!({ "page": "inbox" }));
        };
        let route = route?;
        // Opening the main chat may not consume a notice from another
        // thread. Dismiss the matching sender after verifying the route.
        let remote = app.state::<RemoteAttention>();
        if let Some(notice) = remote.unseen(app).into_iter().find(|notice| {
            notice.remote.as_ref().is_some_and(|sprite| {
                super::notification_tag(&sprite.host_id, &sprite.sprite_id) == tag
            })
        }) {
            remote.dismiss(app, &notice.item.id);
        }
        Ok(route)
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Notice {
        id: String,
        voice: String,
        sprite_name: String,
        title: String,
        chime: String,
    }

    pub(crate) fn post(app: &AppHandle, foreground: bool, notices: Vec<PresentedAttention>) {
        if notices.is_empty() {
            return;
        }
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            // Keep later announcements from being overwritten by a slower
            // earlier post for the same sender.
            let delivery = app.state::<AndroidDelivery<tauri::Wry>>();
            let _posting = delivery.outgoing.lock().await;
            // The OS permission and the user's separate background choice both apply.
            if !call::<super::DeliverySettings>(&app, "status", ())
                .await
                .is_ok_and(|status| {
                    status.notifications_enabled && (foreground || status.background_enabled)
                })
            {
                return;
            }
            for notice in notices {
                let Some(sprite) = notice.remote else {
                    continue;
                };
                if app
                    .state::<RemoteAttention>()
                    .item(&notice.item.id)
                    .is_none()
                {
                    continue;
                }
                let id = super::notification_tag(&sprite.host_id, &sprite.sprite_id);
                let voice = format!("{:x}", Sha256::digest(sprite.sprite_id.as_bytes()));
                let sound = crate::attention_sound::synthesize_chime(&sprite.sprite_id, 1.0);
                let _ = call::<()>(
                    &app,
                    "postNotice",
                    Notice {
                        id,
                        voice,
                        sprite_name: sprite.name,
                        title: notice.item.title,
                        chime: STANDARD.encode(sound),
                    },
                )
                .await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relay_remote::RemoteSprite;
    use solar_relay_protocol::HostedSprite;

    #[test]
    fn notifications_replace_by_host_and_sprite_and_open_only_main_chats() {
        let tag = notification_tag("host", "nova");
        assert_eq!(tag.len(), 64);
        assert!(tag.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_eq!(tag, notification_tag("host", "nova"));
        assert_ne!(tag, notification_tag("host", "other"));
        assert_ne!(tag, notification_tag("other", "nova"));
        assert_ne!(tag, notification_tag("hostn", "ova"));
        let sprite = |host| {
            RemoteSprite::from_attention(
                host,
                HostedSprite {
                    id: "nova".into(),
                    name: "Nova".into(),
                    role: "Assistant".into(),
                    color: "#86a5d7".into(),
                    avatar_seed: "nova".into(),
                },
            )
            .unwrap()
        };
        assert!(notification_target(&tag, &[sprite("other")]).is_none());
        assert_eq!(
            notification_target(&tag, &[sprite("other"), sprite("host")]),
            Some(serde_json::json!({"page": "chat", "hostId": "host", "spriteId": "nova"}))
        );
    }
}
