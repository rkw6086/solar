//! A desktop user can drive an existing Chrome tab without sending screenshots
//! or input through the tool transcript. No arbitrary CDP calls cross the IPC.
use super::{
    BrowserManager, BrowserReservation, BrowserSession, HEIGHT, IN_USE, NO_PAGE, WIDTH,
    browser_failure_kind, failure,
};
use crate::ToolBroker;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{sync::atomic::Ordering, time::Duration};
use tokio::time::{Instant, timeout};

const INACTIVE: Duration = Duration::from_secs(90);
const EXPIRED: &str = "Browser control ended. Reopen the browser to continue.";
const OFFLINE: &str = "The browser stopped responding. Reopen the page to continue.";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserFrame {
    jpeg: String,
    document_id: String,
    origin: String,
    url: String,
    engine: &'static str,
    ephemeral: bool,
    #[serde(flatten)]
    controls: super::navigation::Controls,
    width: u32,
    height: u32,
}

#[derive(Serialize)]
pub struct BrowserTakeover {
    lease: String,
    frame: BrowserFrame,
}

impl BrowserTakeover {
    pub fn into_parts(self) -> (String, BrowserFrame) {
        (self.lease, self.frame)
    }
}

fn preview_error(error: String) -> String {
    if browser_failure_kind(&error).is_some() {
        error
    } else {
        OFFLINE.into()
    }
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum BrowserInput {
    Navigate {
        url: String,
    },
    NewTab,
    NewProfile {
        name: String,
    },
    SelectProfile {
        id: String,
    },
    CloseProfile {
        id: String,
    },
    SelectTab {
        id: String,
    },
    CloseTab {
        id: String,
    },
    Reload,
    Back,
    Forward,
    Click {
        x: u32,
        y: u32,
    },
    Scroll {
        x: u32,
        y: u32,
        delta_x: f64,
        delta_y: f64,
    },
    Text {
        text: String,
    },
    Key {
        key: String,
        modifiers: u8,
    },
}

pub(super) struct Lease {
    sprite: String,
    token: String,
    last_active: Instant,
}

impl Lease {
    fn matches(&self, sprite: &str, token: &str) -> bool {
        self.sprite == sprite && self.token == token && self.last_active.elapsed() < INACTIVE
    }
}

impl BrowserManager {
    pub(super) async fn in_use(&self, sprite: Option<&str>) -> bool {
        self.manual.lock().await.as_ref().is_some_and(|lease| {
            sprite.is_none_or(|id| id == lease.sprite) && lease.last_active.elapsed() < INACTIVE
        })
    }

    async fn renew(&self, sprite: &str, token: &str) -> Result<(), String> {
        let mut current = self.manual.lock().await;
        let lease = current
            .as_mut()
            .filter(|l| l.matches(sprite, token))
            .ok_or(EXPIRED)?;
        lease.last_active = Instant::now();
        Ok(())
    }

    pub(super) fn check_session(&self, session: &BrowserSession) -> Result<(), String> {
        if self.generation.load(Ordering::SeqCst) != session.generation {
            Err(EXPIRED.into())
        } else {
            Ok(())
        }
    }
}

impl ToolBroker {
    pub async fn reserve_browser(&self, sprite_id: &str) -> Result<BrowserReservation, String> {
        self.browser.reserve(sprite_id).await
    }

    pub async fn browser_in_use(&self) -> bool {
        self.browser.in_use(None).await
    }

    /// A person can start from an empty tab even before the Sprite uses a
    /// browser tool. Existing handoffs must keep their current session.
    pub async fn open_browser_for_user(
        &self,
        context: &crate::ToolContext,
    ) -> Result<BrowserTakeover, String> {
        let sprite = &context.sprite_id;
        if !context.allow_host_execution || context.cancellation.is_cancelled() {
            return Err(NO_PAGE.into());
        }
        if self.browser.existing(sprite).await.is_err() {
            drop(self.browser.prepare(context, true).await?);
        }
        self.browser_take_over_scoped(sprite, super::protected_webkit(context))
            .await
    }

    pub async fn browser_take_over(&self, sprite: &str) -> Result<BrowserTakeover, String> {
        self.browser_take_over_scoped(sprite, false).await
    }

    pub async fn browser_take_over_scoped(
        &self,
        sprite: &str,
        protected: bool,
    ) -> Result<BrowserTakeover, String> {
        let mut slot = self.browser.existing(sprite).await?;
        let session = slot.session.as_mut().ok_or(NO_PAGE)?;
        if session.pending.is_some() {
            return Err(failure("mixed_pending"));
        }
        if cfg!(target_os = "macos") && protected && !session.session_id.is_empty() {
            return Err(
                "File access changed. Ask the Sprite to reopen this page in its protected browser."
                    .into(),
            );
        }
        let mut current = self.browser.manual.lock().await;
        if current
            .as_ref()
            .is_some_and(|l| l.last_active.elapsed() < INACTIVE)
        {
            return Err(IN_USE.into());
        }
        let frame = session.frame().await?;
        self.browser.check_session(session)?;
        let lease = uuid::Uuid::new_v4().to_string();
        *current = Some(Lease {
            sprite: sprite.to_owned(),
            token: lease.clone(),
            last_active: Instant::now(),
        });
        Ok(BrowserTakeover { lease, frame })
    }

    pub async fn browser_frame(&self, sprite: &str, lease: &str) -> Result<BrowserFrame, String> {
        let mut slot = self.browser.existing(sprite).await?;
        self.browser.renew(sprite, lease).await?;
        let session = slot.session.as_mut().ok_or(NO_PAGE)?;
        let frame = session.frame().await?;
        self.browser.check_session(session)?;
        Ok(frame)
    }

    pub async fn browser_input(
        &self,
        sprite: &str,
        lease: &str,
        document_id: &str,
        event: BrowserInput,
    ) -> Result<(), String> {
        let mut slot = self.browser.existing(sprite).await?;
        self.browser.renew(sprite, lease).await?;
        let session = slot.session.as_mut().ok_or(NO_PAGE)?;
        let control = matches!(
            &event,
            BrowserInput::Navigate { .. }
                | BrowserInput::Back
                | BrowserInput::Forward
                | BrowserInput::Reload
                | BrowserInput::SelectTab { .. }
                | BrowserInput::CloseTab { .. }
                | BrowserInput::NewTab
                | BrowserInput::NewProfile { .. }
                | BrowserInput::SelectProfile { .. }
                | BrowserInput::CloseProfile { .. }
        );
        timeout(Duration::from_secs(if control { 29 } else { 5 }), async {
            if session.document().await?.0 != document_id {
                return Err(failure("document_changed"));
            }
            self.browser.check_session(session)?;
            if control {
                return session.control(event).await;
            }
            for (method, mut params) in event.commands()? {
                if cfg!(target_os = "macos") && session.session_id.is_empty() {
                    // Check again in WebKit before delivering each input event.
                    params["documentId"] = json!(document_id);
                }
                session.call(method, params).await.map_err(preview_error)?;
            }
            Ok(())
        })
        .await
        .map_err(|_| {
            if control {
                failure("navigation_timeout")
            } else {
                OFFLINE.to_owned()
            }
        })?
    }

    pub async fn browser_release(&self, sprite: &str, lease: &str) {
        let mut current = self.browser.manual.lock().await;
        if current
            .as_ref()
            .is_some_and(|l| l.sprite == sprite && l.token == lease)
        {
            current.take();
        }
    }
}

impl BrowserSession {
    // Read the top-level URL from Chrome itself. A site can neither supply its
    // own origin label nor inject credentials or query strings into that label.
    pub(super) async fn document(&mut self) -> Result<(String, String, String), String> {
        let tree = self
            .call("Page.getFrameTree", json!({}))
            .await
            .map_err(preview_error)?;
        let frame = &tree["frameTree"]["frame"];
        let raw = frame["url"].as_str().ok_or(OFFLINE)?;
        let (origin, address) = if raw == "about:blank" {
            ("null".into(), raw.to_owned())
        } else {
            let mut url = crate::http_url(raw).map_err(|_| failure("blocked_url"))?;
            url.set_query(None);
            url.set_fragment(None);
            let origin = url.origin().ascii_serialization();
            let address = if url.as_str().len() <= 8192 {
                url.to_string()
            } else {
                origin.clone()
            };
            (origin, address)
        };
        let id = frame["loaderId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(OFFLINE)?;
        Ok((id.to_owned(), origin, address))
    }

    async fn frame(&mut self) -> Result<BrowserFrame, String> {
        timeout(Duration::from_secs(6), async {
            // Don't label an image with the wrong site's address during redirects.
            for _ in 0..3 {
                let before = self.document().await?;
                let controls = self.controls().await?;
                let mut result = self
                    .call(
                        "Page.captureScreenshot",
                        json!({
                            "format":"jpeg","quality":77,"captureBeyondViewport":false
                        }),
                    )
                    .await
                    .map_err(preview_error)?;
                if before != self.document().await? {
                    continue;
                }
                let Value::String(jpeg) = result["data"].take() else {
                    return Err(OFFLINE.into());
                };
                if jpeg.is_empty() || jpeg.len() > 4_194_304 {
                    return Err(OFFLINE.into());
                }
                return Ok(BrowserFrame {
                    jpeg,
                    document_id: before.0,
                    origin: before.1,
                    url: before.2,
                    engine: if self.session_id.is_empty() {
                        "webkit"
                    } else {
                        "chrome"
                    },
                    ephemeral: cfg!(target_os = "linux") || self.session_id.is_empty(),
                    controls,
                    width: WIDTH,
                    height: HEIGHT,
                });
            }
            Err(failure("document_changed"))
        })
        .await
        .map_err(|_| OFFLINE)?
    }
}

impl BrowserInput {
    fn commands(self) -> Result<Vec<(&'static str, Value)>, String> {
        let mouse = "Input.dispatchMouseEvent";
        let key_event = "Input.dispatchKeyEvent";
        let commands = match self {
            Self::Click { x, y } if x < WIDTH && y < HEIGHT => ["mousePressed", "mouseReleased"]
                .into_iter()
                .map(|kind| {
                    (
                        mouse,
                        json!({"type":kind, "x":x, "y":y, "button":"left", "clickCount":1}),
                    )
                })
                .collect(),
            Self::Scroll {
                x,
                y,
                delta_x,
                delta_y,
            } if x < WIDTH && y < HEIGHT && delta_x.is_finite() && delta_y.is_finite() => vec![(
                mouse,
                json!({"type":"mouseWheel", "x":x,"y":y,"deltaX":delta_x.clamp(-4000.,4000.),"deltaY":delta_y.clamp(-4000.,4000.)}),
            )],
            Self::Text { text } if !text.is_empty() && text.len() <= 32_768 => {
                vec![("Input.insertText", json!({"text":text}))]
            }
            Self::Key { key, modifiers } if modifiers <= 15 => {
                let code = match key.as_str() {
                    "Backspace" => 8,
                    "Tab" => 9,
                    "Enter" => 13,
                    "Escape" => 27,
                    "PageUp" => 33,
                    "PageDown" => 34,
                    "End" => 35,
                    "Home" => 36,
                    "ArrowLeft" => 37,
                    "ArrowUp" => 38,
                    "ArrowRight" => 39,
                    "ArrowDown" => 40,
                    "Delete" => 46,
                    "a" | "A" if matches!(modifiers, 2 | 4) => 65,
                    _ => return Err("Unsupported browser key.".into()),
                };
                let mut down = json!({"type":"rawKeyDown","key":key,"windowsVirtualKeyCode":code,"modifiers":modifiers});
                let mut up = down.clone();
                up["type"] = json!("keyUp");
                if code == 13 {
                    down["type"] = json!("keyDown");
                    down["text"] = json!("\r");
                } else if code == 65 {
                    down["commands"] = json!(["SelectAll"]);
                }
                vec![(key_event, down), (key_event, up)]
            }
            _ => return Err("Unsupported browser input.".into()),
        };
        Ok(commands)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LocalAccess, ToolContext};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    #[test]
    fn browser_input_is_a_small_typed_protocol() {
        for input in [
            json!({"kind":"click","x":1280,"y":17}),
            json!({"kind":"scroll","x":0,"y":800,"deltaX":0,"deltaY":1}),
            json!({"kind":"text","text":""}),
            json!({"kind":"text","text":"x".repeat(32_769)}),
            json!({"kind":"key","key":"F12","modifiers":0}),
            json!({"kind":"key","key":"a","modifiers":0}),
            json!({"kind":"click","x":25,"y":16,"method":"Runtime.evaluate"}),
            json!({"kind":"Runtime.evaluate","expression":"1"}),
        ] {
            if let Ok(event) = serde_json::from_value::<BrowserInput>(input) {
                assert!(event.commands().is_err());
            }
        }
        let wheel: BrowserInput =
            serde_json::from_value(json!({"kind":"scroll","x":0,"y":0,"deltaX":0,"deltaY":250}))
                .unwrap();
        let (method, params) = wheel.commands().unwrap().pop().unwrap();
        assert_eq!(method, "Input.dispatchMouseEvent");
        assert_eq!(params["deltaY"], 250.);
    }

    #[tokio::test(start_paused = true)]
    async fn abandoned_takeover_expires_and_cannot_be_renewed() {
        let manager = BrowserManager::new();
        manager.manual.lock().await.replace(Lease {
            sprite: "alpha".into(),
            token: "original".into(),
            last_active: Instant::now(),
        });
        assert!(!manager.in_use(Some("other")).await);
        assert!(manager.renew("other", "original").await.is_err());
        assert!(manager.renew("alpha", "wrong").await.is_err());
        assert!(manager.in_use(None).await);
        tokio::time::advance(INACTIVE).await;
        assert!(manager.renew("alpha", "original").await.is_err());
        assert!(!manager.in_use(None).await);
    }

    // Exercise the public tool path, including executable discovery, without a
    // provider, an external site, shared profile or desktop display.
    async fn control(
        broker: &ToolBroker,
        id: &str,
        lease: &str,
        frame: &BrowserFrame,
        event: BrowserInput,
    ) -> BrowserFrame {
        broker
            .browser_input(id, lease, &frame.document_id, event)
            .await
            .unwrap();
        broker.browser_frame(id, lease).await.unwrap()
    }

    async fn check_controls(broker: &ToolBroker, ctx: &ToolContext, origin: &str) {
        use BrowserInput::*;
        let id = &ctx.sprite_id;
        let (lease, blank) = broker
            .open_browser_for_user(ctx)
            .await
            .unwrap()
            .into_parts();
        let controls = serde_json::to_value(&blank).unwrap();
        assert_eq!(blank.url, "about:blank");
        assert_eq!(controls["tabs"].as_array().unwrap().len(), 1);
        assert_eq!(controls["profiles"][0]["id"], "default");
        let first = controls["tabs"][0]["id"].as_str().unwrap().to_owned();
        for event in [
            Navigate {
                url: "file:///tmp".into(),
            },
            Navigate {
                url: "https://user:secret@example.test".into(),
            },
            CloseTab { id: first.clone() },
            CloseProfile {
                id: "default".into(),
            },
            NewProfile {
                name: " DEFAULT ".into(),
            },
        ] {
            assert!(
                broker
                    .browser_input(id, &lease, &blank.document_id, event)
                    .await
                    .is_err()
            );
        }
        let a = control(
            broker,
            id,
            &lease,
            &blank,
            Navigate {
                url: format!("{origin}/remember?secret=private#private"),
            },
        )
        .await;
        assert_eq!(a.url, format!("{origin}/remember"));
        let b = control(broker, id, &lease, &a, NewTab).await;
        assert_eq!(b.url, "about:blank");
        assert!(
            broker
                .browser_input(
                    id,
                    &lease,
                    &a.document_id,
                    Text {
                        text: "stale".into()
                    }
                )
                .await
                .is_err()
        );
        let second = serde_json::to_value(&b).unwrap()["tabs"][1]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let b = control(
            broker,
            id,
            &lease,
            &b,
            Navigate {
                url: format!("{origin}/check"),
            },
        )
        .await;
        broker.browser_release(id, &lease).await;
        let inspected = broker
            .execute("browser_inspect", json!({}), ctx)
            .await
            .unwrap();
        assert!(inspected.content.contains("Recognized"));
        let (lease, again) = broker
            .open_browser_for_user(ctx)
            .await
            .unwrap()
            .into_parts();
        assert_eq!(again.url, b.url);
        let profile = control(
            broker,
            id,
            &lease,
            &again,
            NewProfile {
                name: "Work".into(),
            },
        )
        .await;
        let meta = serde_json::to_value(&profile).unwrap();
        assert_eq!(meta["tabs"].as_array().unwrap().len(), 1);
        assert_eq!(meta["profiles"][1]["active"], true);
        assert_eq!(meta["ephemeral"], controls["ephemeral"]);
        let work = meta["profiles"][1]["id"].as_str().unwrap().to_owned();
        assert!(
            broker
                .browser_input(
                    id,
                    &lease,
                    &again.document_id,
                    Text {
                        text: "stale".into()
                    }
                )
                .await
                .is_err()
        );
        let check = control(
            broker,
            id,
            &lease,
            &profile,
            Navigate {
                url: format!("{origin}/check"),
            },
        )
        .await;
        broker.browser_release(id, &lease).await;
        let inspected = broker
            .execute("browser_inspect", json!({}), ctx)
            .await
            .unwrap();
        assert!(inspected.content.contains("Guest"));
        let (lease, other) = broker
            .open_browser_for_user(ctx)
            .await
            .unwrap()
            .into_parts();
        assert_eq!(check.url, other.url);
        let original = control(
            broker,
            id,
            &lease,
            &other,
            SelectProfile {
                id: "default".into(),
            },
        )
        .await;
        assert_eq!(original.url, b.url);
        let restored = control(broker, id, &lease, &original, SelectTab { id: first }).await;
        assert_eq!(restored.url, a.url);
        let restored = control(broker, id, &lease, &restored, CloseTab { id: second }).await;
        let restored = control(
            broker,
            id,
            &lease,
            &restored,
            CloseProfile { id: work.clone() },
        )
        .await;
        assert!(
            broker
                .browser_input(
                    id,
                    &lease,
                    &restored.document_id,
                    SelectProfile { id: work }
                )
                .await
                .is_err()
        );
        let meta = serde_json::to_value(&restored).unwrap();
        assert_eq!(meta["profiles"].as_array().unwrap().len(), 1);
        assert_eq!(meta["tabs"].as_array().unwrap().len(), 1);
        let mut current = control(
            broker,
            id,
            &lease,
            &restored,
            Navigate {
                url: format!("{origin}/check"),
            },
        )
        .await;
        assert_eq!(serde_json::to_value(&current).unwrap()["canGoBack"], true);
        for (event, path) in [(Back, "remember"), (Forward, "check"), (Reload, "check")] {
            broker
                .browser_input(id, &lease, &current.document_id, event)
                .await
                .unwrap();
            current = timeout(Duration::from_secs(8), async {
                loop {
                    if let Ok(frame) = broker.browser_frame(id, &lease).await
                        && frame.url == format!("{origin}/{path}")
                        && frame.document_id != current.document_id
                    {
                        break frame;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .expect("Browser history did not reach the expected page");
        }
        broker.browser_release(id, &lease).await;
    }

    async fn exercise_chrome(access: LocalAccess) {
        let root = tempfile::tempdir().unwrap();
        let data_directory = root.path().join("sprite");
        let workspace = data_directory.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut ctx = ToolContext {
            local_access: access,
            sprite_id: "alpha".into(),
            data_directory,
            workspace,
            allow_host_execution: true,
            screen_share_allowed: false,
            allowed_roots: vec![],
            mounts: vec![],
            denied_roots: vec![],
            cancellation: Default::default(),
            progress: None,
        };
        let private = root.path().join("blocked");
        if access == LocalAccess::GuardedAccount {
            std::fs::create_dir(&private).unwrap();
            std::fs::write(private.join("private.txt"), "PRIVATE-FIXTURE").unwrap();
            ctx.denied_roots.push(private.clone());
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let html = r#"<!doctype html><title>Solar browser test</title>
                <script>
                  if(location.pathname==='/remember') document.cookie='solarFixture=yes; Path=/';
                  if(location.pathname==='/check') document.title=document.cookie.includes('solarFixture=yes')?'Recognized':'Guest';
                </script>
                <input readonly id="locked">
                <input id="public"><button onclick="document.title='Activated'">Check</button>
                <input type="password" autocomplete="off" style="position:absolute;left:30px;top:100px;width:180px;height:40px" id="private">
                <button style="position:absolute;left:30px;top:200px;width:180px;height:40px" onclick="if(document.querySelector('#private').value==='sample') document.title='Returned'">Finish</button>"#;
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                        html.len(),
                        html
                    );
                    if socket.read(&mut [0; 4096]).await.is_ok() {
                        let _ = socket.write_all(response.as_bytes()).await;
                    }
                });
            }
        });
        let broker = ToolBroker::new(root.path().into()).unwrap();
        let id = ctx.sprite_id.as_str();
        assert!(broker.browser_take_over(id).await.is_err());
        check_controls(&broker, &ctx, &origin).await;
        // Exercise the decision boundary against a real document without
        // installing trust roots or disabling HTTPS validation in the fixture.
        for allow in [true, false] {
            let review = {
                let mut slot = broker.browser.existing(id).await.unwrap();
                let session = slot.session.as_mut().unwrap();
                let (doc, origin, _) = session.document().await.unwrap();
                let review = super::super::MixedContentReview {
                    id: doc,
                    origin,
                    failed: false,
                };
                session.pending = Some(review.clone());
                review
            };
            let mut stale = review.clone();
            stale.id.push('x');
            assert_eq!(
                broker
                    .resolve_browser_review(id, stale, true)
                    .await
                    .unwrap_err(),
                failure("document_changed")
            );
            assert!(broker.browser_take_over(id).await.is_err());
            let blocked = broker
                .execute("browser_inspect", json!({}), &ctx)
                .await
                .unwrap_err();
            assert_eq!(blocked, failure("mixed_pending"));
            let result = broker.resolve_browser_review(id, review, allow).await;
            if allow {
                assert!(result.unwrap().content.contains("Recognized"));
            } else {
                assert_eq!(result.unwrap_err(), failure("mixed_declined"));
                assert_eq!(
                    broker
                        .execute("browser_screenshot", json!({}), &ctx)
                        .await
                        .unwrap_err(),
                    failure("mixed_declined")
                );
            }
        }
        let opened = broker
            .execute(
                "browser_open",
                json!({"url":format!("{origin}/?fixture=1")}),
                &ctx,
            )
            .await
            .unwrap();
        assert!(opened.content.contains("Solar browser test"));
        for (selector, reason) in [
            ("#missing", "element_missing"),
            ("[", "invalid_selector"),
            ("#locked", "field_readonly"),
        ] {
            let error = broker
                .execute(
                    "browser_type",
                    json!({"selector":selector,"text":"sensitive"}),
                    &ctx,
                )
                .await
                .unwrap_err();
            assert_eq!(error, failure(reason));
        }
        broker
            .execute(
                "browser_type",
                json!({"selector":"#public","text":"manual-field-value"}),
                &ctx,
            )
            .await
            .unwrap();
        broker
            .execute("browser_click", json!({"selector":"button"}), &ctx)
            .await
            .unwrap();
        let first = broker
            .execute("browser_inspect", json!({}), &ctx)
            .await
            .unwrap();
        assert!(
            first.content.contains("Activated") && !first.content.contains("manual-field-value")
        );
        let screenshot = broker
            .execute("browser_screenshot", json!({}), &ctx)
            .await
            .unwrap();
        assert_eq!(screenshot.images[0].mime_type, "image/png");
        let reservation = broker.reserve_browser(id).await.unwrap();
        assert!(
            broker
                .execute("browser_inspect", json!({}), &ctx)
                .await
                .is_err()
        );
        let BrowserTakeover { lease, frame } = broker.browser_take_over(id).await.unwrap();
        assert_eq!(frame.origin, origin);
        assert!(frame.jpeg.starts_with("/9j/"));
        assert_eq!((frame.width, frame.height), (1280, 800));
        assert!(broker.browser_take_over(id).await.is_err());
        assert!(broker.browser_frame("beta", &lease).await.is_err());
        assert!(broker.browser_frame(id, "wrong").await.is_err());
        assert!(
            broker
                .browser_input(
                    id,
                    &lease,
                    "stale",
                    BrowserInput::Text {
                        text: "not-delivered".into()
                    }
                )
                .await
                .is_err()
        );
        for event in [
            BrowserInput::Click { x: 80, y: 125 },
            BrowserInput::Text {
                text: "samplex".into(),
            },
            BrowserInput::Key {
                key: "Backspace".into(),
                modifiers: 0,
            },
            BrowserInput::Click { x: 80, y: 225 },
        ] {
            broker
                .browser_input(id, &lease, &frame.document_id, event)
                .await
                .unwrap();
        }
        let updated = broker.browser_frame(id, &lease).await.unwrap();
        assert_eq!(updated.document_id, frame.document_id);
        assert_ne!(updated.jpeg, frame.jpeg);
        drop(reservation);
        broker.browser_release(id, "wrong").await;
        assert!(broker.browser_in_use().await);
        assert!(
            broker
                .execute("browser_screenshot", json!({}), &ctx)
                .await
                .is_err()
        );
        broker.browser_release(id, &lease).await;
        assert!(!broker.browser_in_use().await);
        assert!(broker.browser_frame(id, &lease).await.is_err());
        broker
            .execute("browser_handoff", json!({"reason":"Check the form"}), &ctx)
            .await
            .unwrap();
        let result = broker
            .execute("browser_inspect", json!({}), &ctx)
            .await
            .unwrap();
        assert!(result.content.contains("Returned") && !result.content.contains("sample"));
        // Ensure a real navigation after the frame was displayed cannot
        // redirect pending typing or paste into the new page.
        let previous = broker.browser_take_over(id).await.unwrap();
        {
            let mut slot = broker.browser.existing(id).await.unwrap();
            let session = slot.session.as_mut().unwrap();
            let nav = session
                .call("Page.navigate", json!({"url":format!("{origin}/other")}))
                .await
                .unwrap();
            session
                .wait_for_document(nav["loaderId"].as_str())
                .await
                .unwrap();
        }
        let err = broker
            .browser_input(
                id,
                &previous.lease,
                &previous.frame.document_id,
                BrowserInput::Text {
                    text: "discard".into(),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err, failure("document_changed"));
        broker.browser_release(id, &previous.lease).await;
        if access == LocalAccess::GuardedAccount {
            let mut slot = broker.browser.existing(id).await.unwrap();
            let session = slot.session.as_mut().unwrap();
            let url = url::Url::from_file_path(private.join("private.txt")).unwrap();
            let nav = session
                .call("Page.navigate", json!({"url":url.as_str()}))
                .await;
            if cfg!(target_os = "macos") {
                assert!(nav.is_err());
            } else {
                session
                    .wait_for_document(nav.unwrap()["loaderId"].as_str())
                    .await
                    .unwrap();
            }
            assert!(
                !session
                    .evaluate("document.body?.innerText || ''")
                    .await
                    .unwrap()
                    .to_string()
                    .contains("PRIVATE-FIXTURE")
            );
        }
        broker.invalidate_workspace_sessions().await;
        assert!(broker.browser_take_over(id).await.is_err());
        broker.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    #[ignore = "Requires installed Chrome or SOLAR_BROWSER_EXECUTABLE"]
    async fn chrome_handoff_account() {
        exercise_chrome(LocalAccess::UserAccount).await;
    }

    #[tokio::test]
    #[ignore = "Requires installed Chrome and support for the host's nested sandbox"]
    async fn chrome_handoff_guarded() {
        exercise_chrome(LocalAccess::GuardedAccount).await;
    }
}
