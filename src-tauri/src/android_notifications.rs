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
        android::call(&app, "takeWidgetTarget", ()).await
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        Ok(serde_json::json!({}))
    }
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
    use crate::remote_attention::PresentedAttention;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde::{Serialize, de::DeserializeOwned};
    use sha2::{Digest, Sha256};
    use tauri::{AppHandle, Manager, Runtime, plugin};

    struct AndroidDelivery<R: Runtime>(plugin::PluginHandle<R>);

    pub(crate) fn init<R: Runtime>() -> plugin::TauriPlugin<R> {
        plugin::Builder::new("android-delivery")
            .setup(|app, api| {
                let handle = api.register_android_plugin(
                    "net.solar.orbits.notifications",
                    "SolarDeliveryPlugin",
                )?;
                app.manage(AndroidDelivery(handle));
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
            .0
            .run_mobile_plugin_async(command, payload)
            .await
            .map_err(|error| error.to_string())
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
                let id = format!("{:x}", Sha256::digest(notice.item.id.as_bytes()));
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
