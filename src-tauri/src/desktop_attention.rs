use crate::{
    attention_geometry::{self, AttentionPlacement},
    engine::Engine,
    model::{AttentionItem, grouped_notifications},
    remote_attention::{PresentedAttention, RemoteAttention},
};
use serde::Serialize;
use std::collections::BTreeSet;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};

static READY: AtomicBool = AtomicBool::new(false);
static REVISION: AtomicU64 = AtomicU64::new(0);
static PRESENTED: Mutex<Option<String>> = Mutex::new(None);
static LAST_SOUND: Mutex<Option<Instant>> = Mutex::new(None);
static PANEL_HEIGHT: AtomicU64 = AtomicU64::new(0);

// Widgets see only the membership of the already-filtered attention queue.
// Keep titles and thread IDs out of widget events and window snapshots.
#[derive(Default)]
pub(crate) struct WidgetAttention(Mutex<BTreeSet<String>>);

fn widget_key(notice: &PresentedAttention) -> Option<String> {
    if notice.item.id.starts_with("preview:") {
        return None;
    }
    match &notice.remote {
        Some(sprite) if sprite.is_team() => None,
        Some(sprite) => Some(crate::desktop::remote_planet_id(
            &sprite.host_id,
            &sprite.sprite_id,
        )),
        None => Some(notice.item.sprite_id.clone()),
    }
}

impl WidgetAttention {
    fn update(&self, items: &[PresentedAttention]) -> bool {
        let next = items.iter().filter_map(widget_key).collect();
        let Ok(mut current) = self.0.lock() else {
            return false;
        };
        if *current == next {
            return false;
        }
        *current = next;
        true
    }

    pub(crate) fn needs_attention(&self, label: &str) -> bool {
        self.0.lock().is_ok_and(|current| match label {
            "sun" => !current.is_empty(),
            _ => label
                .strip_prefix("orbit-")
                .or_else(|| label.strip_prefix("chat-"))
                .is_some_and(|key| current.contains(key)),
        })
    }
}

fn widget_target(items: Vec<PresentedAttention>, key: &str) -> Option<AttentionItem> {
    items
        .into_iter()
        .find(|notice| {
            !notice.item.conversation_id.is_empty() && widget_key(notice).as_deref() == Some(key)
        })
        .map(|notice| notice.item)
}

pub(crate) fn widget_notice(
    app: &tauri::AppHandle,
    key: &str,
) -> Result<Option<AttentionItem>, String> {
    // A notice may have been seen or dismissed since the widget last rendered.
    // Resolve the target from the live queue in the same priority order as the panel.
    Ok(widget_target(pending_notices(app)?, key))
}

// Replacing a Sprite's text should not replay the entrance or its chime.
fn presentation_key(notice: &PresentedAttention) -> String {
    match &notice.remote {
        Some(sprite) => format!("relay:{}:{}", sprite.host_id, sprite.sprite_id),
        None if notice.item.id.starts_with("preview:") => notice.item.id.clone(),
        None => format!("local:{}", notice.item.sprite_id),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AttentionState {
    items: Vec<PresentedAttention>,
    #[serde(skip_serializing_if = "Option::is_none")]
    current: Option<PresentedAttention>,
    geometry: AttentionPlacement,
    reduced_motion: bool,
    sound_enabled: bool,
}

fn pending_notices(app: &tauri::AppHandle) -> Result<Vec<PresentedAttention>, String> {
    let engine = app.state::<Arc<Engine>>();
    let mut items: Vec<_> = unseen_items(engine.inner(), engine.thread_notices()?, |item| {
        crate::desktop::attention_is_visible(app, item)
    })?
    .into_iter()
    .map(PresentedAttention::from)
    .collect();
    if let Some(remote) = app.try_state::<RemoteAttention>() {
        items.extend(remote.unseen(app));
    }
    items.sort_by_key(|notice| {
        if notice.item.id.starts_with("preview:") {
            0
        } else if notice.item.kind == "approval" {
            1
        } else {
            2
        }
    });
    Ok(items)
}

fn state(app: &tauri::AppHandle) -> Result<AttentionState, String> {
    let items = pending_notices(app)?;
    let settings = app.state::<Arc<Engine>>().settings()?;
    Ok(AttentionState {
        current: items.first().cloned(),
        items,
        geometry: attention_geometry::placement(app)?,
        reduced_motion: settings.reduced_motion,
        sound_enabled: settings.sound_effects && settings.attention_sound,
    })
}

// An open chat already contains the update or approval controls. Consume only
// its notification, so closing that chat does not replay an already-seen alert.
// Approval records and task authorization remain owned by the engine.
fn unseen_items(
    engine: &Engine,
    items: Vec<AttentionItem>,
    mut chat_is_visible: impl FnMut(&AttentionItem) -> bool,
) -> Result<Vec<AttentionItem>, String> {
    let mut consumed = std::collections::HashSet::new();
    let mut pending = Vec::with_capacity(items.len());
    for item in items {
        if !item.id.starts_with("preview:") && chat_is_visible(&item) {
            consumed.insert(item.id);
        } else {
            pending.push(item);
        }
    }
    let grouped = grouped_notifications(&pending, |item| (None, item));
    // Retire replaced updates so they cannot reappear when the user opens
    // the latest thread directly. Never consume a newly arrived notice.
    for item in pending {
        if grouped.iter().any(|entry| entry.supersedes(&item)) {
            consumed.insert(item.id);
        }
    }
    engine.consume_notices(&consumed)?;
    Ok(grouped)
}

#[tauri::command]
pub(crate) fn get_attention_state(app: tauri::AppHandle) -> Result<AttentionState, String> {
    state(&app)
}

#[tauri::command]
pub(crate) fn attention_ready(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
) -> Result<(), String> {
    if window.label() != "attention" {
        return Err("This window is not an attention panel".into());
    }
    READY.store(true, Ordering::SeqCst);
    refresh(&app);
    Ok(())
}

#[tauri::command]
pub(crate) fn attention_bounds(window: tauri::WebviewWindow, height: f64) -> Result<(), String> {
    if window.label() != "attention" || !height.is_finite() || !(0.0..=1000.0).contains(&height) {
        return Err("Invalid attention panel bounds".into());
    }
    PANEL_HEIGHT.store(height.to_bits(), Ordering::SeqCst);
    Ok(())
}

pub(crate) fn update_hit_region(
    window: &tauri::WebviewWindow,
    point: Option<crate::desktop_pointer::PointerGeometry>,
) {
    if let Some(crate::desktop_pointer::PointerGeometry { x, y, width, .. }) = point {
        let height = f64::from_bits(PANEL_HEIGHT.load(Ordering::SeqCst));
        if height <= 0.0 {
            return;
        }
        let left = ((width - 430.0) / 2.0).max(12.0);
        let right = width - left;
        let mut inside = x >= left && x <= right && y >= 0.0 && y <= height;
        if inside && y > height - 32.0 {
            let center = if x < left + 32.0 {
                Some(left + 32.0)
            } else if x > right - 32.0 {
                Some(right - 32.0)
            } else {
                None
            };
            if let Some(cx) = center {
                inside = (x - cx).powi(2) + (y - (height - 32.0)).powi(2) <= 32.0_f64.powi(2);
            }
        }
        let _ = window.set_ignore_cursor_events(!inside);
    }
}

#[tauri::command]
pub(crate) fn dismiss_attention(
    app: tauri::AppHandle,
    engine: State<'_, Arc<Engine>>,
    id: String,
) -> Result<(), String> {
    if id.starts_with("relay:") {
        app.state::<RemoteAttention>().dismiss(&app, &id);
        return Ok(());
    }
    engine.dismiss_attention(&id)?;
    refresh(&app);
    Ok(())
}

#[tauri::command]
pub(crate) fn open_attention(
    app: tauri::AppHandle,
    engine: State<'_, Arc<Engine>>,
    id: String,
) -> Result<(), String> {
    if id.starts_with("relay:") {
        let remote = app.state::<RemoteAttention>();
        let notice = remote
            .item(&id)
            .ok_or("This update has already been dismissed")?;
        let sprite = notice.remote.ok_or("This Sprite is unavailable")?;
        crate::desktop::open_remote_chat(&app, &sprite)?;
        remote.dismiss(&app, &id);
        return Ok(());
    }
    let item = engine
        .attention_items()?
        .into_iter()
        .find(|item| item.id == id)
        .ok_or("This update has already been dismissed")?;
    if item.conversation_id.is_empty() {
        crate::desktop::open_main_orbit_chat(app.clone(), engine.clone(), item.sprite_id)?;
    } else {
        let main = engine.open_main_thread(&item.sprite_id)?;
        crate::desktop::open_full_chat(app.clone(), main.id)?;
    }
    // Permission requests stay in their own threads until explicitly answered.
    engine.dismiss_attention(&id)?;
    refresh(&app);
    Ok(())
}

#[tauri::command]
pub(crate) fn preview_attention(
    app: tauri::AppHandle,
    engine: State<'_, Arc<Engine>>,
    sprite_id: String,
) -> Result<(), String> {
    let orbit = engine.orbit(&sprite_id)?;
    if !orbit.enabled {
        return Err("Choose an enabled Sprite to preview".into());
    }
    engine.request_attention(AttentionItem {
        id: format!("preview:{}", crate::model::id()),
        sprite_id,
        task_id: String::new(),
        conversation_id: String::new(),
        kind: "message".into(),
        title: "Here's how I'll get your attention".into(),
        created_at: crate::model::now(),
    })?;
    refresh(&app);
    Ok(())
}

/// Window and AppKit operations stay on the application's main thread.
pub(crate) fn refresh(app: &tauri::AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Err(error) = present(&handle) {
            eprintln!("Could not present Sprite attention: {error}");
        }
    });
}

fn present(app: &tauri::AppHandle) -> Result<(), String> {
    let previously_presented = PRESENTED
        .lock()
        .map_err(|_| "Attention state unavailable")?
        .clone();
    let snapshot = state(app)?;
    if app.state::<WidgetAttention>().update(&snapshot.items) {
        let _ = app.emit("solar://desktop-widget-view", ());
    }
    let current_was_removed = previously_presented.as_ref().is_some_and(|id| {
        snapshot
            .items
            .iter()
            .all(|notice| presentation_key(notice) != *id)
    });
    if current_was_removed {
        let _ = crate::attention_sound::stop();
    }
    let revision = REVISION.fetch_add(1, Ordering::SeqCst) + 1;
    let engine = app.state::<Arc<Engine>>();
    let settings = engine.settings()?;
    let preview = snapshot
        .current
        .as_ref()
        .is_some_and(|notice| notice.item.id.starts_with("preview:"));
    if snapshot.current.is_none()
        || ((!settings.desktop_enabled || !settings.onboarding_complete) && !preview)
    {
        *PRESENTED
            .lock()
            .map_err(|_| "Attention state unavailable")? = None;
        if let Some(window) = app.get_webview_window("attention") {
            window
                .emit("solar://attention", &snapshot)
                .map_err(|e| e.to_string())?;
            if current_was_removed {
                window.hide().map_err(|error| error.to_string())?;
                return Ok(());
            }
            let app = app.clone();
            let delay = if snapshot.reduced_motion { 0 } else { 190 };
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(delay)).await;
                if REVISION.load(Ordering::SeqCst) == revision {
                    let _ = app.run_on_main_thread({
                        let app = app.clone();
                        move || {
                            if REVISION.load(Ordering::SeqCst) != revision {
                                return;
                            }
                            if let Some(window) = app.get_webview_window("attention") {
                                let _ = window.hide();
                            }
                        }
                    });
                }
            });
        }
        return Ok(());
    }

    let geometry = &snapshot.geometry;
    let window = if let Some(window) = app.get_webview_window("attention") {
        window
    } else {
        READY.store(false, Ordering::SeqCst);
        let window = WebviewWindowBuilder::new(
            app,
            "attention",
            WebviewUrl::App("index.html#attention".into()),
        )
        .title("Solar · Sprite attention")
        .incognito(true)
        .inner_size(geometry.width, geometry.height)
        .position(geometry.x, geometry.y)
        .transparent(true)
        .background_color(tauri::webview::Color(0, 0, 0, 0))
        .visible(false)
        .decorations(false)
        .shadow(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .build()
        .map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        {
            use objc2_app_kit::NSWindowCollectionBehavior as Behavior;
            // A transient alert can join fullscreen Spaces without stealing focus.
            attention_window(&window)?.setCollectionBehavior(
                Behavior::CanJoinAllSpaces
                    | Behavior::Stationary
                    | Behavior::IgnoresCycle
                    | Behavior::FullScreenAuxiliary,
            );
        }
        window.on_window_event(|event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                READY.store(false, Ordering::SeqCst);
            }
        });
        window
    };
    window
        .set_size(tauri::LogicalSize::new(geometry.width, geometry.height))
        .map_err(|e| e.to_string())?;
    window
        .set_position(tauri::LogicalPosition::new(geometry.x, geometry.y))
        .map_err(|e| e.to_string())?;
    window
        .emit("solar://attention", &snapshot)
        .map_err(|e| e.to_string())?;
    if !READY.load(Ordering::SeqCst) {
        return Ok(());
    }
    show_without_focus(&window)?;
    let current = snapshot.current.as_ref().expect("checked above");
    let key = presentation_key(current);
    let mut presented = PRESENTED
        .lock()
        .map_err(|_| "Attention state unavailable")?;
    if presented.as_ref() != Some(&key) {
        *presented = Some(key);
        let collapsed = !engine.desktop_expanded.load(Ordering::SeqCst);
        if settings.sound_effects && settings.attention_sound && (collapsed || preview) {
            let mut last = LAST_SOUND.lock().map_err(|_| "Sound state unavailable")?;
            if last.is_none_or(|time| time.elapsed() >= Duration::from_millis(1000)) {
                *last = Some(Instant::now());
                if let Err(error) =
                    crate::attention_sound::play(&current.item.sprite_id, settings.attention_volume)
                {
                    eprintln!("Could not play Sprite attention sound: {error}");
                }
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn attention_window(
    window: &tauri::WebviewWindow,
) -> Result<objc2::rc::Retained<objc2_app_kit::NSWindow>, String> {
    let _main = objc2::MainThreadMarker::new().ok_or("AppKit main thread is unavailable")?;
    let handle = window.ns_window().map_err(|error| error.to_string())?;
    // SAFETY: Tauri supplies the live window's NSWindow pointer. Retain it for
    // the duration of the main-thread UI operation.
    unsafe { objc2::rc::Retained::retain(handle.cast::<objc2_app_kit::NSWindow>()) }
        .ok_or_else(|| "The attention window is unavailable".into())
}

fn show_without_focus(window: &tauri::WebviewWindow) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let ns = attention_window(window)?;
        // Place the borderless capsule above the menu bar and its status
        // items each time it appears, including after a display or Space change.
        ns.setLevel(objc2_app_kit::NSStatusWindowLevel + 1);
        // Standard show() may make the NSWindow key. Attention should reveal
        // itself without interrupting typing in the user's current app.
        ns.orderFrontRegardless();
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    window.show().map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Approval, now};

    fn item(id: &str, conversation: &str, kind: &str) -> AttentionItem {
        AttentionItem {
            id: id.into(),
            sprite_id: "assistant".into(),
            task_id: "task".into(),
            conversation_id: conversation.into(),
            kind: kind.into(),
            title: "Update".into(),
            created_at: now(),
        }
    }

    fn remote_item(host: &str) -> PresentedAttention {
        let sprite = crate::relay_remote::RemoteSprite::from_attention(
            host,
            solar_relay_protocol::HostedSprite {
                id: "assistant".into(),
                name: "Example".into(),
                role: "Assistant".into(),
                color: "#86a5d7".into(),
                avatar_seed: "example".into(),
            },
        )
        .unwrap();
        PresentedAttention {
            item: item(
                &format!("relay:{host}:task:update"),
                &format!("{host}-thread"),
                "message",
            ),
            remote: Some(sprite),
        }
    }

    #[test]
    fn widgets_distinguish_local_and_relay_sprites_with_the_same_id() {
        let badges = WidgetAttention::default();
        let first = crate::desktop::remote_planet_id("host-one", "assistant");
        let second = crate::desktop::remote_planet_id("host-two", "assistant");
        let first_label = format!("orbit-{first}");
        let second_label = format!("orbit-{second}");
        let mut pending = vec![remote_item("host-one")];
        assert!(badges.update(&pending));
        assert!(badges.needs_attention("sun"));
        assert!(badges.needs_attention(&first_label));
        assert!(!badges.needs_attention(&second_label));
        assert!(!badges.needs_attention("orbit-assistant"));
        assert!(widget_target(pending.clone(), "assistant").is_none());

        pending.push(remote_item("host-two"));
        pending.push(item("task:update", "local-thread", "message").into());
        assert!(badges.update(&pending));
        assert!(badges.needs_attention(&second_label));
        assert!(badges.needs_attention("orbit-assistant"));
        for (key, thread) in [
            (first.as_str(), "host-one-thread"),
            (second.as_str(), "host-two-thread"),
            ("assistant", "local-thread"),
        ] {
            assert_eq!(
                widget_target(pending.clone(), key).unwrap().conversation_id,
                thread
            );
        }
        assert!(badges.update(&pending[1..]));
        assert!(!badges.needs_attention(&first_label));
        assert!(badges.needs_attention(&second_label));
        assert!(badges.update(&[]));
        assert!(!badges.needs_attention("sun"));
    }

    #[test]
    fn widget_taps_follow_panel_order_while_badges_only_change_on_membership() {
        let badges = WidgetAttention::default();
        let pending = vec![
            item("preview:sample", "", "message").into(),
            item("approval:request", "approval-thread", "approval").into(),
            item("task:update", "routine-thread", "message").into(),
        ];
        assert!(!badges.update(&pending[..1]));
        assert!(!badges.needs_attention("sun"));
        assert!(badges.update(&pending));
        assert!(!badges.update(&pending));
        assert_eq!(
            widget_target(pending.clone(), "assistant")
                .unwrap()
                .conversation_id,
            "approval-thread"
        );
        assert!(!badges.update(&pending[2..]));
        assert_eq!(
            widget_target(pending[2..].to_vec(), "assistant")
                .unwrap()
                .conversation_id,
            "routine-thread"
        );
        assert!(badges.update(&pending[..1]));
        assert!(widget_target(pending[..1].to_vec(), "assistant").is_none());
        assert!(!badges.needs_attention("orbit-assistant"));
    }

    #[test]
    fn same_sprite_keeps_one_presentation_across_threads() {
        let first = PresentedAttention::from(item("task:one", "first", "message"));
        let second = PresentedAttention::from(item("task:two", "other", "failed"));
        let preview = PresentedAttention::from(item("preview:test", "", "message"));
        assert_eq!(presentation_key(&first), presentation_key(&second));
        assert_ne!(presentation_key(&first), presentation_key(&preview));
    }

    #[test]
    fn visible_chat_consumes_its_alert_without_answering_an_approval() {
        let directory = tempfile::tempdir().unwrap();
        let engine = Engine::open(directory.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        let (sender, mut receiver) = tokio::sync::oneshot::channel();
        engine.approvals.lock().unwrap().insert(
            "approval".into(),
            (
                Approval {
                    id: "approval".into(),
                    task_id: "task".into(),
                    sprite_id: "assistant".into(),
                    tool: "shell_run".into(),
                    arguments: serde_json::json!({}),
                },
                sender,
            ),
        );
        engine
            .request_attention(item("approval:approval", "open-chat", "approval"))
            .unwrap();

        let badges = WidgetAttention::default();
        let visible_notices = |visible| {
            unseen_items(&engine, engine.thread_notices().unwrap(), |_| visible)
                .unwrap()
                .into_iter()
                .map(PresentedAttention::from)
                .collect::<Vec<_>>()
        };
        assert!(badges.update(&visible_notices(false)));
        assert!(badges.needs_attention("orbit-assistant"));
        assert!(badges.update(&visible_notices(true)));
        assert!(!badges.needs_attention("orbit-assistant"));
        assert!(!badges.needs_attention("sun"));
        assert_eq!(engine.approvals.lock().unwrap().len(), 1);
        assert!(matches!(
            receiver.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        // Hiding the chat cannot resurrect a notification that was seen there.
        assert!(
            unseen_items(&engine, engine.thread_notices().unwrap(), |_| false)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn reading_the_latest_update_does_not_replay_other_threads() {
        let directory = tempfile::tempdir().unwrap();
        let engine = Engine::open(directory.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        for thread in ["older", "newer"] {
            engine
                .request_attention(item(thread, thread, "message"))
                .unwrap();
        }
        let first = unseen_items(&engine, engine.thread_notices().unwrap(), |_| false).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].id, "newer");
        let next = unseen_items(&engine, engine.thread_notices().unwrap(), |i| {
            i.id == "newer"
        })
        .unwrap();
        assert!(next.is_empty());
    }

    #[test]
    fn another_chat_and_explicit_previews_keep_their_notifications() {
        let directory = tempfile::tempdir().unwrap();
        let engine = Engine::open(directory.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        for item in [
            item("visible", "open-chat", "message"),
            item("unrelated", "another-chat", "message"),
            item("preview:sample", "", "message"),
        ] {
            engine.request_attention(item).unwrap();
        }
        let pending = unseen_items(&engine, engine.thread_notices().unwrap(), |item| {
            assert!(!item.id.starts_with("preview:"));
            item.conversation_id == "open-chat"
        })
        .unwrap();
        assert_eq!(
            pending
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["preview:sample", "unrelated"]
        );
        assert_eq!(engine.attention_items().unwrap().len(), 2);
    }
}
