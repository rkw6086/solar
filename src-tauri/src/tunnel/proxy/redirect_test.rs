//! Run the browser and host proxy halves over an in-memory duplex. Only the
//! final connection is stubbed. Neither test requires DNS or a real login.
use super::*;
use std::net::SocketAddr;

#[derive(Clone)]
struct Fixture(SocketAddr);

impl Connector for Fixture {
    async fn connect(&self, host: String, port: u16) -> std::io::Result<TcpStream> {
        if port != 80 || !matches!(host.as_str(), "app.test" | "identity.test") {
            return Err(std::io::ErrorKind::ConnectionRefused.into());
        }
        TcpStream::connect(self.0).await
    }
}

fn site(req: Request<Incoming>, done: &tokio::sync::Notify) -> Response<Body> {
    let host = req.headers()[header::HOST].to_str().unwrap();
    let path = req.uri().path();
    eprintln!("Fixture: {host}{path}");
    let html = |body| {
        let mut result = reply(StatusCode::OK, body);
        result
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html"));
        result
    };
    let redirect = |location| {
        let mut result = reply(StatusCode::FOUND, "");
        result
            .headers_mut()
            .insert(header::LOCATION, HeaderValue::from_static(location));
        result
    };
    match (host, path) {
        ("app.test", "/") => html(
            r#"
            <title>Solar sign-in test</title>
            <button autofocus>Open sign-in popup</button>
            <script>
              let popup;
              document.querySelector('button').onclick = () => {
                popup = window.open('/start', 'sign-in', 'popup,width=450,height=300');
              };
              onmessage = e => {
                if (e.origin === location.origin && e.source === popup && e.data === 'complete') {
                  location.replace('/dashboard');
                }
              };
            </script>"#,
        ),
        ("app.test", "/start") => redirect("http://identity.test/verify"),
        ("identity.test", "/verify") => redirect("http://app.test/callback?state=fixture"),
        ("app.test", "/callback") if req.uri().query() == Some("state=fixture") => {
            let mut response = html(
                r#"<script>
              window.opener.postMessage('complete', location.origin);
              window.close();
            </script>"#,
            );
            response.headers_mut().insert(
                header::SET_COOKIE,
                HeaderValue::from_static("session=fixture; Path=/; HttpOnly; SameSite=Lax"),
            );
            response
        }
        ("app.test", "/dashboard")
            if req
                .headers()
                .get(header::COOKIE)
                .is_some_and(|c| c == "session=fixture") =>
        {
            html(
                r#"
            <title>Back in the app</title>
            <h1>Complete</h1>
            <script>requestAnimationFrame(() => requestAnimationFrame(() => fetch('/ready')));</script>"#,
            )
        }
        ("app.test", "/ready") => {
            done.notify_one();
            reply(StatusCode::OK, "")
        }
        _ => reply(StatusCode::NOT_FOUND, ""),
    }
}

async fn setup(
    hosts: &[&str],
    token: CancellationToken,
) -> (SocketAddr, oneshot::Receiver<()>, Arc<tokio::sync::Notify>) {
    let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let browser = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = browser.local_addr().unwrap();
    let (net, local) = tokio::io::duplex(64 * 1024);
    let (signal, started) = oneshot::channel();
    let policy = Policy {
        all_hosts: false,
        allowed_hosts: hosts.iter().map(|s| s.to_string()).collect(),
    }
    .validated()
    .unwrap();
    let network = Fixture(origin.local_addr().unwrap());
    let done = Arc::new(tokio::sync::Notify::new());
    let notifier = done.clone();
    supervised(token.clone(), async move {
        let sites = async {
            while let Ok((socket, _)) = origin.accept().await {
                let notifier = notifier.clone();
                supervised(token.clone(), async move {
                    let service = service_fn(move |request| {
                        std::future::ready(Ok::<_, Infallible>(site(request, &notifier)))
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(socket), service)
                        .await;
                });
            }
        };
        tokio::select! {
            _ = sites => panic!("fixture closed"),
            result = serve(net, policy, token.clone(), network) => result.unwrap(),
            result = client(local, Arc::new(browser), signal, token.clone()) => result.unwrap(),
        };
    });
    (addr, started, done)
}

#[tokio::test]
async fn cross_origin_redirects_recheck_the_host_allowlist_and_preserve_callback_state() {
    for (hosts, expected) in [
        (&["app.test"][..], StatusCode::FORBIDDEN),
        (&["app.test", "identity.test"][..], StatusCode::OK),
    ] {
        let cancel = CancellationToken::new();
        let _guard = cancel.clone().drop_guard();
        let (proxy, started, _) = setup(hosts, cancel).await;
        let browser = reqwest::Client::builder()
            .proxy(reqwest::Proxy::http(format!("http://{proxy}")).unwrap())
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let get = async |url| browser.get(url).send().await.unwrap();
        assert!(
            get("http://start.solar.invalid/")
                .await
                .status()
                .is_success()
        );
        timeout(Duration::from_secs(5), started)
            .await
            .unwrap()
            .unwrap();
        let result = get("http://app.test/start").await;
        assert_eq!(result.status(), expected);
        assert_eq!(
            result.url().as_str(),
            if expected == StatusCode::OK {
                "http://app.test/callback?state=fixture"
            } else {
                "http://identity.test/verify"
            }
        );
    }
}

// Run with --ignored --nocapture in an interactive session. Set
// SOLAR_TEST_BROWSER=zen or firefox to exercise another installed browser.
// The gesture, popup opener, cookie and two frames in the returned page
// must all work for the test to complete.
#[tokio::test]
#[ignore = "open http://app.test in the disposable browser and click Open sign-in popup"]
async fn browser_popup_returns_to_the_rendered_app_through_the_tunnel() {
    let selected = std::env::var("SOLAR_TEST_BROWSER").unwrap_or_else(|_| "chrome".into());
    let mut browser = tokio::task::spawn_blocking(crate::tunnel_browser::browsers)
        .await
        .unwrap()
        .into_iter()
        .find(|b| b.id == selected)
        .unwrap_or_else(|| panic!("Test browser {selected} was not discovered"));
    let data = tempfile::tempdir().unwrap();
    browser.select_profile("new", Some("Fixture")).unwrap();
    let cancel = CancellationToken::new();
    let _guard = cancel.clone().drop_guard();
    let (proxy, started, done) = setup(&["app.test", "identity.test"], cancel).await;
    let mut child = browser
        .launch(data.path(), &"a".repeat(64), proxy.port())
        .unwrap();
    timeout(Duration::from_secs(30), started)
        .await
        .expect("browser did not reach proxy")
        .unwrap();
    eprintln!("Open http://app.test/ in the test browser and click Open sign-in popup.");
    let rendered = timeout(Duration::from_secs(60), done.notified()).await;
    let _ = child.kill().await;
    rendered.expect("application did not signal readiness after the callback");
}
