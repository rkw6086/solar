//! Manual control is a local desktop action. No Relay messages, tool history,
//! approval arguments or diagnostic payloads carry these pixels or keystrokes.
use crate::engine::Engine;
use solar_tools::{BrowserFrame, BrowserInput, BrowserTakeover};
use std::sync::Arc;
use tauri::{State, WebviewWindow};

type AppState<'a> = State<'a, Arc<Engine>>;

fn main_window(window: &WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Open the main Solar window to control a browser.".into());
    }
    Ok(())
}

fn visible(window: &WebviewWindow) -> Result<(), String> {
    main_window(window)?;
    if !window.is_visible().unwrap_or(false) || window.is_minimized().unwrap_or(true) {
        return Err("Open Solar before controlling the browser.".into());
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn browser_take_over(
    window: WebviewWindow,
    engine: AppState<'_>,
    sprite_id: String,
) -> Result<BrowserTakeover, String> {
    visible(&window)?;
    engine.take_over_browser(&sprite_id).await
}

#[tauri::command]
pub(crate) async fn browser_frame(
    window: WebviewWindow,
    engine: AppState<'_>,
    sprite_id: String,
    lease: String,
) -> Result<BrowserFrame, String> {
    visible(&window)?;
    let _operation = engine.reset_operations.read().await;
    engine.ensure_running()?;
    engine.tools.browser_frame(&sprite_id, &lease).await
}

#[tauri::command]
pub(crate) async fn browser_input(
    window: WebviewWindow,
    engine: AppState<'_>,
    sprite_id: String,
    lease: String,
    document_id: String,
    event: BrowserInput,
) -> Result<(), String> {
    visible(&window)?;
    let _operation = engine.reset_operations.read().await;
    engine.ensure_running()?;
    engine
        .tools
        .browser_input(&sprite_id, &lease, &document_id, event)
        .await
}

#[tauri::command]
pub(crate) async fn browser_release(
    window: WebviewWindow,
    engine: AppState<'_>,
    sprite_id: String,
    lease: String,
) -> Result<(), String> {
    main_window(&window)?;
    engine.tools.browser_release(&sprite_id, &lease).await;
    Ok(())
}
