//! Live Chrome on an isolated loopback fixture. No sign-in or external site.
use crate::{LocalAccess, ToolBroker, ToolContext};
use serde_json::json;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::{Duration, Instant, sleep, timeout},
};

const PAGE: &str = r#"<!doctype html><title>Protected fixture</title>
<input id="field" autocomplete="off">
<button id="verify" onclick="if (document.getElementById('field').value==='fixture-entry') document.title='Form accepted'">Check</button>
<input id="upload" type="file"><a id="popup" href="/redirect" target="_blank">Open sign-in tab</a>"#;

async fn serve(listener: TcpListener, private_url: url::Url) {
    while let Ok((socket, _)) = listener.accept().await {
        let private_url = private_url.clone();
        tokio::spawn(async move {
            let mut client = BufReader::new(socket);
            let mut line = String::new();
            if client.read_line(&mut line).await.is_err() {
                return;
            }
            let (headers, body) = match line.split_whitespace().nth(1) {
                Some("/redirect") => ("302 Found\r\nLocation: /signed-in".into(), ""),
                Some("/signed-in") => ("200 OK\r\nContent-Type: text/html".into(), "<title>Sign in finished</title>"),
                Some("/private") => (format!("302 Found\r\nLocation: {private_url}"), ""),
                Some("/attachment") => (
                    "200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=fixture.bin".into(),
                    "fixture-download",
                ),
                Some("/") => ("200 OK\r\nContent-Type: text/html; charset=utf-8".into(), PAGE),
                _ => ("404 Not Found".into(), ""),
            };
            loop {
                line.clear();
                match client.read_line(&mut line).await {
                    Ok(0) | Err(_) => return,
                    Ok(_) if line.trim().is_empty() => break,
                    _ => {}
                }
            }
            let response = format!(
                "HTTP/1.1 {headers}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{body}",
                body.len()
            );
            let _ = client.get_mut().write_all(response.as_bytes()).await;
        });
    }
}

async fn exercise_chrome(access: LocalAccess, protected: bool) {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().canonicalize().unwrap();
    let data_directory = base.join("sprite");
    let workspace = data_directory.join("workspace");
    let denied = base.join("blocked");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir(&denied).unwrap();
    let file = denied.join("private.txt");
    std::fs::write(&file, "fixture-private-file").unwrap();
    let private_url = url::Url::from_file_path(&file).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(serve(listener, private_url.clone()));
    let broker = ToolBroker::new(base).unwrap();
    let ctx = ToolContext {
        local_access: access,
        sprite_id: "protected".into(),
        data_directory,
        allowed_roots: vec![workspace.clone()],
        workspace,
        mounts: vec![],
        denied_roots: if protected { vec![denied] } else { vec![] },
        allow_host_execution: true,
        screen_share_allowed: false,
        cancellation: Default::default(),
        progress: None,
    };
    let id = &ctx.sprite_id;
    let opened = broker
        .execute("browser_open", json!({"url":origin}), &ctx)
        .await
        .unwrap();
    assert!(opened.content.contains("Protected fixture"));
    assert!(
        ctx.data_directory
            .join("browser/Default/Preferences")
            .is_file()
    );
    broker
        .execute(
            "browser_type",
            json!({"selector":"#field","text":"fixture-entry"}),
            &ctx,
        )
        .await
        .unwrap();
    broker
        .execute("browser_click", json!({"selector":"#verify"}), &ctx)
        .await
        .unwrap();
    let page = broker
        .execute("browser_inspect", json!({}), &ctx)
        .await
        .unwrap();
    assert!(page.content.contains("Form accepted") && !page.content.contains("fixture-entry"));
    let shot = broker
        .execute("browser_screenshot", json!({}), &ctx)
        .await
        .unwrap();
    assert_eq!(shot.images[0].mime_type, "image/png");
    assert!(shot.images[0].data.starts_with(b"\x89PNG\r\n\x1a\n"));

    for name in ["browser_click", "browser_type"] {
        assert!(
            broker
                .execute(name, json!({"selector":"#upload","text":"ignored"}), &ctx)
                .await
                .is_err()
        );
    }
    if protected {
        for blocked in [
            private_url.to_string(),
            format!("{origin}/private"),
            format!("{origin}/attachment"),
        ] {
            assert!(
                broker
                    .execute("browser_open", json!({"url":blocked}), &ctx)
                    .await
                    .is_err()
            );
            assert!(!ctx.workspace.join("fixture.bin").exists());
            let opened = broker
                .execute("browser_open", json!({"url":origin}), &ctx)
                .await
                .unwrap();
            assert!(opened.content.contains("Protected fixture"));
        }
    }
    let reservation = broker.reserve_browser(id).await.unwrap();
    assert!(broker.browser_in_use().await);
    for name in ["browser_inspect", "browser_screenshot", "browser_open"] {
        assert_eq!(
            broker
                .execute(name, json!({"url":origin}), &ctx)
                .await
                .unwrap_err(),
            super::IN_USE
        );
    }
    {
        let mut slot = broker.browser.existing(id).await.unwrap();
        let session = slot.session.as_mut().unwrap();
        assert_eq!(
            session.evaluate("document.visibilityState").await.unwrap(),
            "visible"
        );
        sleep(Duration::from_millis(1100)).await;
        session.last_activity = Instant::now() - super::activity::IDLE;
        // Simulate a real input through Chrome. Nothing about the keystroke is
        // sent to the activity binding, even on a private sign-in page.
        session
            .call(
                "Input.dispatchKeyEvent",
                json!({"type":"keyDown","key":"Shift","code":"ShiftLeft"}),
            )
            .await
            .unwrap();
        sleep(Duration::from_millis(100)).await;
        assert!(!session.close_if_idle().await);
        session
            .call(
                "Runtime.evaluate",
                json!({"expression":"document.querySelector('#popup').click()","userGesture":true}),
            )
            .await
            .unwrap();
    }
    drop(reservation);
    assert!(!broker.browser_in_use().await);
    broker
        .execute("browser_handoff", json!({"reason":"Fixture"}), &ctx)
        .await
        .unwrap();
    timeout(Duration::from_secs(8), async {
        loop {
            if broker
                .execute("browser_inspect", json!({}), &ctx)
                .await
                .is_ok_and(|result| result.content.contains("Sign in finished"))
            {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    let reservation = broker.reserve_browser(id).await.unwrap();
    {
        let mut slot = broker.browser.existing(id).await.unwrap();
        let session = slot.session.as_mut().unwrap();
        // Synthetic DOM events must not keep an abandoned window open.
        session
            .evaluate("window.dispatchEvent(new KeyboardEvent('keydown'))")
            .await
            .unwrap();
        session.last_activity = Instant::now() - super::activity::IDLE;
    }
    timeout(
        Duration::from_secs(12),
        reservation.expiration().cancelled(),
    )
    .await
    .unwrap();
    assert!(reservation.is_expired());
    drop(reservation);
    assert_eq!(
        broker
            .execute("browser_handoff", json!({}), &ctx)
            .await
            .unwrap_err(),
        super::NO_PAGE
    );
    server.abort();
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn protected_browser_keeps_file_boundaries() {
    exercise_chrome(LocalAccess::GuardedAccount, true).await;
}

// Cover the CDP protections independently of Bubblewrap on hosts that
// prevent Chromium from creating nested user namespaces.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "Requires a graphical desktop and installed Chrome"]
async fn chrome_protected_cdp() {
    exercise_chrome(LocalAccess::UserAccount, true).await;
}

#[tokio::test]
#[ignore = "Requires a graphical desktop and installed Chrome"]
async fn chrome_handoff_account() {
    exercise_chrome(LocalAccess::UserAccount, false).await;
}

#[tokio::test]
#[ignore = "Requires a graphical desktop and installed Chrome"]
async fn chrome_handoff_guarded() {
    exercise_chrome(LocalAccess::GuardedAccount, true).await;
}
