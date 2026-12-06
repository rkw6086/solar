use crate::relay_connections::{
    RelayConnections, relay_approve_pairing, relay_cancel_pairing, relay_confirm_pairing,
    relay_pair, relay_pairing_link, relay_pairing_qr, relay_pairing_requests, relay_pairing_status,
};
use tauri::Manager;

#[tauri::mobile_entry_point]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_barcode_scanner::init())
        .setup(|app| {
            let directory = app.path().app_data_dir()?.join("relay");
            app.manage(RelayConnections::new(directory));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            relay_pair,
            relay_pairing_status,
            relay_confirm_pairing,
            relay_pairing_requests,
            relay_approve_pairing,
            relay_cancel_pairing,
            relay_pairing_link,
            relay_pairing_qr,
        ])
        .run(tauri::generate_context!())
        .expect("run Solar Relay mobile companion");
}
