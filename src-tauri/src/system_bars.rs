#![cfg(any(feature = "desktop", feature = "relay-mobile"))]

#[tauri::command]
pub fn set_system_bars(
    window: tauri::WebviewWindow,
    background: String,
    mode: String,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Open Solar to change the system bars.".into());
    }
    if !background.starts_with('#')
        || background.len() != 7
        || !matches!(mode.as_str(), "light" | "dark")
    {
        return Err("Use a theme background and light or dark mode.".into());
    }
    #[cfg(target_os = "android")]
    {
        return android::set_bars(&window, background, mode);
    }
    #[cfg(target_os = "ios")]
    {
        return ios::set_bars(&window, background, mode);
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let _ = (window, background, mode);
        Ok(())
    }
}

#[cfg(target_os = "android")]
pub fn init<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    android::init()
}

#[cfg(target_os = "android")]
mod android {
    use tauri::{Manager, Runtime, plugin};

    struct ThemeBars<R: Runtime> {
        plugin: plugin::PluginHandle<R>,
    }

    pub fn init<R: Runtime>() -> plugin::TauriPlugin<R> {
        plugin::Builder::new("solar-theme")
            .setup(|app, api| {
                let handle =
                    api.register_android_plugin("net.solar.orbits.theme", "SolarThemePlugin")?;
                app.manage(ThemeBars { plugin: handle });
                Ok(())
            })
            .build()
    }

    pub fn set_bars(
        window: &tauri::WebviewWindow,
        background: String,
        mode: String,
    ) -> Result<(), String> {
        let state = window
            .app_handle()
            .try_state::<ThemeBars<tauri::Wry>>()
            .ok_or("Android theme bars are unavailable.")?;
        state
            .plugin
            .run_mobile_plugin::<()>(
                "setBars",
                serde_json::json!({ "background": background, "mode": mode }),
            )
            .map_err(|error| error.to_string())
    }
}

#[cfg(target_os = "ios")]
mod ios {
    use std::ffi::{CString, c_void};

    unsafe extern "C" {
        fn solar_set_system_bars(
            controller: *mut c_void,
            mode: *const std::ffi::c_char,
            background: *const std::ffi::c_char,
        );
    }

    pub fn set_bars(
        window: &tauri::WebviewWindow,
        background: String,
        mode: String,
    ) -> Result<(), String> {
        let mode = CString::new(mode).map_err(|_| "Invalid theme mode")?;
        let background = CString::new(background).map_err(|_| "Invalid theme background")?;
        window
            .with_webview(move |view| unsafe {
                solar_set_system_bars(view.view_controller(), mode.as_ptr(), background.as_ptr());
            })
            .map_err(|error| error.to_string())
    }
}
