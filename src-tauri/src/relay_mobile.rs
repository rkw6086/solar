use crate::relay_connections::RelayConnections;
use crate::{relay_remote::RelayRemote, remote_attention::RemoteAttention};
use tauri::Manager;
use tauri_plugin_opener::OpenerExt;

#[tauri::command]
fn open_external_url(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    url: String,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Open Solar to follow this link.".into());
    }
    let parsed = url::Url::parse(&url).map_err(|_| "Invalid link")?;
    if !["http", "https"].contains(&parsed.scheme()) || parsed.host_str().is_none() {
        return Err("Only web links can be opened externally".into());
    }
    app.opener()
        .open_url(parsed.as_str(), None::<String>)
        .map_err(|error| error.to_string())
}

#[cfg_attr(
    any(target_os = "android", target_os = "ios"),
    tauri::mobile_entry_point
)]
pub fn run() {
    let builder = tauri::Builder::default().plugin(tauri_plugin_opener::init());
    #[cfg(all(
        target_os = "android",
        any(feature = "desktop", feature = "relay-mobile")
    ))]
    let builder = builder.plugin(crate::system_bars::init());
    #[cfg(target_os = "android")]
    let builder = builder
        .plugin(crate::android_notifications::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_dialog::init());
    #[cfg(any(target_os = "android", target_os = "ios"))]
    let builder = builder.plugin(tauri_plugin_barcode_scanner::init());
    #[cfg(any(target_os = "android", target_os = "ios"))]
    let builder = builder.on_window_event(|window, event| {
        let foreground = match event {
            tauri::WindowEvent::Suspended => false,
            tauri::WindowEvent::Resumed => true,
            _ => return,
        };
        if let Some(attention) = window.app_handle().try_state::<RemoteAttention>() {
            attention.set_foreground(window.app_handle(), foreground);
        }
    });
    builder
        .setup(|app| {
            let directory = app.path().app_data_dir()?.join("relay");
            let connections = RelayConnections::new(directory);
            let remote = RelayRemote::default();
            app.manage(connections.clone());
            app.manage(RemoteAttention::default());
            app.manage(remote.clone());
            #[cfg(target_os = "android")]
            app.manage(crate::android_vpn::Vpn::default());
            #[cfg(any(target_os = "android", target_os = "ios"))]
            app.state::<RemoteAttention>()
                .set_foreground(app.handle(), true);
            remote.start_companion(app.handle().clone(), connections);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            crate::thread_reads::get_thread_reads,
            crate::thread_reads::mark_thread_read,
            crate::android_notifications::android_delivery_settings,
            crate::android_notifications::configure_android_delivery,
            crate::android_notifications::take_android_widget_target,
            #[cfg(target_os = "android")]
            crate::android_vpn::android_vpn_browsers,
            #[cfg(target_os = "android")]
            crate::android_vpn::android_vpn_status,
            #[cfg(target_os = "android")]
            crate::android_vpn::android_vpn_start,
            #[cfg(target_os = "android")]
            crate::android_vpn::android_vpn_stop,
            crate::relay_connections::relay_connections,
            crate::relay_connections::relay_pair,
            crate::relay_connections::relay_pairing_status,
            crate::relay_connections::relay_confirm_pairing,
            crate::relay_connections::relay_pairing_requests,
            crate::relay_connections::relay_approve_pairing,
            crate::relay_connections::relay_cancel_pairing,
            crate::relay_connections::relay_pairing_link,
            crate::relay_connections::relay_pairing_qr,
            crate::relay_mcp::standin_status,
            crate::relay_mcp::standin_update,
            crate::relay_mcp::standin_history,
            crate::relay_mcp::mcp_agents,
            crate::relay_mcp::mcp_save_agent,
            crate::relay_mcp::mcp_revoke_agent,
            crate::relay_mcp::mcp_oauth_requests,
            crate::relay_mcp::mcp_oauth_decide,
            crate::relay_mcp::mcp_oauth_clients,
            crate::relay_mcp::mcp_oauth_revoke_client,
            crate::relay_remote::synchronization::relay_sync_status,
            crate::relay_remote::synchronization::relay_sync,
            crate::relay_remote::relay_remote_orbits,
            crate::relay_remote::relay_remote_orbit_settings,
            crate::relay_remote::relay_remote_save_orbit_settings,
            crate::relay_remote::relay_remote_threads,
            crate::relay_remote::relay_remote_resources,
            crate::relay_remote::secrets::relay_remote_change_secret,
            crate::relay_remote::secrets::relay_remote_secret_code,
            crate::relay_remote::secrets::relay_remote_reveal_secret,
            crate::relay_remote::secrets::relay_remote_download_secret,
            crate::relay_remote::relay_remote_project_diff,
            crate::relay_remote::relay_remote_history,
            crate::relay_remote::relay_remote_send,
            crate::relay_remote::relay_remote_action,
            crate::relay_remote::relay_remote_terminal,
            crate::relay_remote::relay_remote_approval,
            crate::relay_remote::relay_remote_attachment_data,
            crate::remote_attention::get_remote_attention,
            crate::remote_attention::dismiss_remote_attention,
            crate::remote_attention::set_active_remote_chat,
            open_external_url,
            #[cfg(any(feature = "desktop", feature = "relay-mobile"))]
            crate::system_bars::set_system_bars,
        ])
        .run(tauri::generate_context!())
        .expect("run Solar Relay mobile companion");
}
