//! Exercise the real macOS protected browser over the public tool and takeover APIs.
use super::BrowserInput;
use crate::{LocalAccess, ToolBroker, ToolContext};
use serde_json::json;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::{Duration, sleep, timeout},
};

const PAGE: &str = r#"<!doctype html><title>Protected fixture</title>
<input id="field" autocomplete="off">
<button id="verify" onclick="if (document.getElementById('field').value==='fixture-entry') document.title='Form accepted'">Check</button>
<input id="manual" type="password" autocomplete="off" style="position:absolute;left:20px;top:100px;width:200px;height:50px">
<button style="position:absolute;left:20px;top:200px;width:200px;height:50px"
 onclick="if (document.getElementById('manual').value==='fixture-manual') document.title='Manual step done'">Finish</button>
<a href="/stall?fixture=private" target="_blank" style="position:absolute;left:20px;top:320px;width:200px;height:50px">Open tab</a>"#;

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
                Some("/slow-redirect") => ("302 Found\r\nLocation: /stall?fixture=private".into(), ""),
                Some("/stall?fixture=private") => {
                    // Keep the connection open beyond Solar's native deadline.
                    sleep(Duration::from_secs(35)).await;
                    return;
                }
                Some("/private") => (format!("302 Found\r\nLocation: {private_url}"), ""),
                Some("/external") => ("302 Found\r\nLocation: solar-test-only://example.invalid/".into(), ""),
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

#[tokio::test]
async fn protected_browser_keeps_file_boundaries() {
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
        local_access: LocalAccess::GuardedAccount,
        sprite_id: "protected".into(),
        data_directory,
        allowed_roots: vec![workspace.clone()],
        workspace,
        mounts: vec![],
        denied_roots: vec![denied],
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
    // Chrome prepares this profile before it can attempt to start.
    assert!(
        !ctx.data_directory
            .join("browser/Default/Preferences")
            .exists()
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

    let takeover = json!(broker.browser_take_over(id).await.unwrap());
    let frame = &takeover["frame"];
    let lease = takeover["lease"].as_str().unwrap();
    let document = frame["documentId"].as_str().unwrap();
    assert_eq!(frame["origin"], origin);
    assert!(frame["jpeg"].as_str().unwrap().starts_with("/9j/"));
    assert!(
        broker
            .execute("browser_inspect", json!({}), &ctx)
            .await
            .is_err()
    );
    assert!(
        broker
            .execute("browser_screenshot", json!({}), &ctx)
            .await
            .is_err()
    );
    assert!(
        broker
            .browser_input(id, lease, "stale", BrowserInput::Click { x: 120, y: 125 })
            .await
            .is_err()
    );
    for event in [
        BrowserInput::Click { x: 120, y: 125 },
        BrowserInput::Text {
            text: "fixture-manual".into(),
        },
        BrowserInput::Click { x: 120, y: 225 },
    ] {
        broker
            .browser_input(id, lease, document, event)
            .await
            .unwrap();
        broker.browser_frame(id, lease).await.unwrap();
    }
    broker.browser_release(id, lease).await;
    // Native input is delivered asynchronously to WebKit's content process.
    timeout(Duration::from_secs(8), async {
        loop {
            let page = broker
                .execute("browser_inspect", json!({}), &ctx)
                .await
                .unwrap();
            assert!(!page.content.contains("fixture-manual"));
            if page.content.contains("Manual step done") {
                break;
            }
            sleep(Duration::from_millis(80)).await;
        }
    })
    .await
    .expect("The protected browser did not handle manual input");

    assert!(
        broker
            .execute("files_read", json!({"path":file}), &ctx)
            .await
            .is_err()
    );
    for url in [
        private_url.to_string(),
        format!("{origin}/private"),
        format!("{origin}/external"),
        format!("{origin}/attachment"),
    ] {
        let err = broker
            .execute("browser_open", json!({"url":url}), &ctx)
            .await
            .expect_err("Unsafe navigation succeeded");
        assert!(!err.contains("fixture-private-file"));
        if url.ends_with("/attachment") {
            assert_eq!(err, super::failure("blocked_download"));
        }
        // Reject a crash or broken transport masquerading as a blocked navigation.
        let restored = broker
            .execute("browser_open", json!({"url":origin}), &ctx)
            .await
            .unwrap();
        assert!(restored.content.contains("Protected fixture"));
    }
    assert!(!ctx.workspace.join("fixture.bin").exists());
    check_stalled_loads(&broker, id, &origin).await;
    broker.invalidate_workspace_sessions().await;
    assert!(broker.browser_take_over(id).await.is_err());
    broker.shutdown().await;
    server.abort();
}

async fn check_stalled_loads(broker: &ToolBroker, id: &str, origin: &str) {
    let (lease, frame) = broker.browser_take_over(id).await.unwrap().into_parts();
    let input = async |frame: &serde_json::Value, event| {
        broker
            .browser_input(id, &lease, frame["documentId"].as_str().unwrap(), event)
            .await
    };
    let navigation = BrowserInput::Navigate {
        url: format!("{origin}/slow-redirect"),
    };
    let error = timeout(Duration::from_secs(27), input(&json!(frame), navigation))
        .await
        .expect("WebKit did not time out an uncommitted redirect")
        .unwrap_err();
    assert_eq!(error, super::failure("redirect_timeout"));

    // A popup has no pending Page.navigate caller. Its first failed load
    // must reach the frame loop without exposing the URL in diagnostics.
    let opener = json!(broker.browser_frame(id, &lease).await.unwrap());
    assert_eq!(opener["origin"], origin);
    input(&opener, BrowserInput::Click { x: 65, y: 340 })
        .await
        .unwrap();
    let error = timeout(Duration::from_secs(27), async {
        loop {
            if let Err(error) = broker.browser_frame(id, &lease).await {
                break error;
            }
            sleep(Duration::from_millis(300)).await;
        }
    })
    .await
    .expect("WebKit did not report the stalled popup");
    assert_eq!(error, super::failure("popup_timeout"));
    // The notice is consumed once. The current tab remains usable.
    let popup = json!(broker.browser_frame(id, &lease).await.unwrap());
    assert_eq!(popup["tabs"].as_array().unwrap().len(), 2);
    input(&popup, BrowserInput::Navigate { url: origin.into() })
        .await
        .unwrap();
    let recovered = json!(broker.browser_frame(id, &lease).await.unwrap());
    assert_eq!(recovered["origin"], origin);
    broker.browser_release(id, &lease).await;
}
