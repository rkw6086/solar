#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod attention;
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod chat_attachments;
mod chat_upload;
#[cfg(any(feature = "desktop", feature = "relay-mobile"))]
mod system_bars;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod team_memory;
pub use chat_upload::AttachmentUpload;
#[cfg_attr(feature = "desktop", allow(dead_code))]
#[cfg(any(
    all(feature = "relay-mobile", not(feature = "desktop")),
    all(feature = "desktop", test)
))]
mod android_notifications;
#[cfg(any(
    all(feature = "relay-mobile", target_os = "android"),
    all(test, feature = "desktop")
))]
mod android_vpn;
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod checklist;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod context_summary;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod engine;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod mcp_oauth;
#[cfg_attr(not(feature = "desktop"), allow(dead_code, unused_imports))]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod mcp_setup;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod memory_index;
pub mod model;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod model_ladder;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod onboarding;
#[cfg(any(feature = "desktop", test))]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod orbit_cli;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod orbit_prompt;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod orbit_reset;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod profile_config;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod project_access;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod project_location;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod project_observation;
#[cfg(any(feature = "desktop", feature = "relay-mobile"))]
mod relay_connections;
#[cfg(feature = "desktop")]
mod relay_host;
#[cfg(any(feature = "desktop", feature = "relay-mobile"))]
mod relay_mcp;
#[cfg(all(feature = "relay-mobile", not(feature = "desktop")))]
mod relay_mobile;
#[cfg(any(feature = "desktop", feature = "relay-mobile"))]
mod relay_remote;
#[cfg(feature = "desktop")]
mod relay_sharing;
#[cfg(feature = "desktop")]
mod relay_terminal;
#[cfg(feature = "desktop")]
mod shell_access;
#[cfg(any(
    feature = "desktop",
    all(target_os = "android", feature = "relay-mobile")
))]
mod tunnel;
#[cfg(feature = "desktop")]
mod tunnel_browser;
mod validation;
#[cfg(all(feature = "relay-mobile", not(feature = "desktop")))]
pub use relay_mobile::run;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod orbit_resources;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod otp;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod relay_vault;
#[cfg(any(feature = "desktop", feature = "relay-mobile"))]
mod remote_attention;
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod remote_logging;
#[cfg(any(feature = "desktop", test))]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod reset;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod routines;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod runs;
#[cfg(any(feature = "desktop", feature = "relay-mobile"))]
mod secret_download;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod secret_vault;
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod sharing;
#[cfg(feature = "desktop")]
mod skill_rewrite;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod skills;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod standin;
#[cfg(any(feature = "desktop", test))]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod storage_root;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod store;
#[cfg(any(feature = "desktop", feature = "relay-mobile"))]
mod thread_reads;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod tool_diffs;
#[cfg(any(feature = "desktop", test))]
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
mod update_lifecycle;
#[cfg(any(feature = "desktop", test))]
mod update_manifest;
#[cfg(all(test, feature = "desktop"))]
mod updater_install_tests;
#[cfg(feature = "desktop")]
mod updates;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod vault_use;

#[cfg(feature = "desktop")]
mod attention_geometry;
#[cfg(any(
    feature = "desktop",
    test,
    all(feature = "relay-mobile", target_os = "android")
))]
mod attention_sound;
#[cfg(feature = "desktop")]
mod desktop;
#[cfg(feature = "desktop")]
mod desktop_attention;
#[cfg(feature = "desktop")]
mod desktop_chat;
#[cfg(feature = "desktop")]
mod desktop_intro;
#[cfg(any(feature = "desktop", test))]
mod desktop_layout;
#[cfg(feature = "desktop")]
mod desktop_logging;
#[cfg(any(feature = "desktop", test))]
mod desktop_motion;
#[cfg(feature = "desktop")]
mod desktop_onboarding;
#[cfg(any(feature = "desktop", test))]
mod desktop_pointer;
#[cfg(feature = "desktop")]
mod desktop_popup;
#[cfg(feature = "desktop")]
mod desktop_viewer;
#[cfg(feature = "desktop")]
mod kubernetes;
#[cfg(any(feature = "desktop", test))]
mod sound_effects;
#[cfg(all(
    feature = "desktop",
    not(any(target_os = "android", target_os = "ios"))
))]
pub use desktop::run;

#[cfg(test)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod test_support;
