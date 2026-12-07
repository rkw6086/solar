mod attention;
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
mod chat_attachments;
pub use chat_attachments::AttachmentUpload;
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
mod checklist;
mod context_summary;
pub mod engine;
mod mcp_oauth;
#[cfg_attr(not(feature = "desktop"), allow(dead_code, unused_imports))]
mod mcp_setup;
mod memory_index;
pub mod model;
mod onboarding;
#[cfg(any(feature = "desktop", test))]
mod orbit_cli;
mod orbit_prompt;
mod orbit_reset;
mod profile_config;
mod project_access;
mod project_location;
mod project_observation;
#[cfg(any(
    feature = "desktop",
    all(
        feature = "relay-mobile",
        any(target_os = "android", target_os = "ios")
    )
))]
mod relay_connections;
#[cfg(feature = "desktop")]
mod relay_host;
#[cfg(all(
    feature = "relay-mobile",
    any(target_os = "android", target_os = "ios")
))]
mod relay_mobile;
#[cfg(feature = "desktop")]
mod relay_remote;
#[cfg(all(
    feature = "relay-mobile",
    any(target_os = "android", target_os = "ios")
))]
pub use relay_mobile::run;
#[cfg(feature = "desktop")]
mod remote_attention;
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
mod remote_logging;
#[cfg(any(feature = "desktop", test))]
mod reset;
mod routines;
mod runs;
mod secret_vault;
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
mod sharing;
mod skills;
#[cfg(any(feature = "desktop", test))]
mod storage_root;
pub mod store;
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
mod vault_use;

#[cfg(feature = "desktop")]
mod attention_geometry;
#[cfg(any(feature = "desktop", test))]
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
#[cfg(any(feature = "desktop", test))]
mod sound_effects;
#[cfg(all(
    feature = "desktop",
    not(any(target_os = "android", target_os = "ios"))
))]
pub use desktop::run;

#[cfg(test)]
mod test_support;
