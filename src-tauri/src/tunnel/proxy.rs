//! A loopback-only browser proxy. HTTP/2 is the multiplexer between paired
//! endpoints. The host validates each HTTP request / TLS CONNECT independently.
//! Only the paired desktop host opens destination sockets. Each client
//! can bind admission to its selected browser before reading any request.
#[cfg(feature = "desktop")]
use super::Policy;
use anyhow::{Result, ensure};
use http_body_util::Empty;
#[cfg(feature = "desktop")]
use http_body_util::{BodyExt, Full, combinators::UnsyncBoxBody};
#[cfg(feature = "desktop")]
use hyper::{
    Method, Response, StatusCode,
    body::Incoming,
    header::{self, HeaderValue},
    http::uri::Authority,
    service::service_fn,
};
use hyper::{Request, Version, body::Bytes};
use hyper_util::rt::{TokioExecutor, TokioIo};
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncWriteExt, DuplexStream, copy_bidirectional},
    net::{TcpListener, TcpStream},
    sync::{Semaphore, oneshot},
    time::timeout,
};
use tokio_util::sync::CancellationToken;
#[cfg(feature = "desktop")]
use {hyper_util::rt::TokioTimer, std::convert::Infallible};

const MAX_CONNECTIONS: usize = 96;
const OPEN: Duration = Duration::from_secs(15);
#[cfg(feature = "desktop")]
type Body = UnsyncBoxBody<Bytes, hyper::Error>;

#[cfg(feature = "desktop")]
fn reply(code: StatusCode, text: &'static str) -> Response<Body> {
    let mut response = Response::new(
        Full::new(Bytes::from_static(text.as_bytes()))
            .map_err(|never| match never {})
            .boxed_unsync(),
    );
    *response.status_mut() = code;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(feature = "desktop")]
fn strip_hops(headers: &mut header::HeaderMap) {
    let nominated: Vec<_> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .filter_map(|s| s.trim().parse::<header::HeaderName>().ok())
        .collect();
    for key in nominated {
        headers.remove(key);
    }
    for key in [
        "connection",
        "proxy-connection",
        "proxy-authorization",
        "proxy-authenticate",
        "keep-alive",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ] {
        headers.remove(key);
    }
}

fn supervised(token: CancellationToken, task: impl Future<Output = ()> + Send + 'static) {
    tokio::spawn(async move {
        tokio::select! {biased; _=token.cancelled()=>(), _=task=>()}
    });
}

// Keep destination policy outside the connector, including in loopback tests.
#[cfg(feature = "desktop")]
trait Connector: Clone + Send + Sync + 'static {
    fn connect(
        &self,
        host: String,
        port: u16,
    ) -> impl Future<Output = std::io::Result<TcpStream>> + Send;
}
#[cfg(feature = "desktop")]
#[derive(Clone)]
struct HostNetwork;
#[cfg(feature = "desktop")]
impl Connector for HostNetwork {
    async fn connect(&self, host: String, port: u16) -> std::io::Result<TcpStream> {
        super::policy::connect(&host, port).await
    }
}

#[cfg(feature = "desktop")]
async fn forward(
    network: impl Connector,
    mut request: Request<Incoming>,
    policy: Arc<Policy>,
    cancel: CancellationToken,
) -> Result<Response<Body>> {
    let tls = request.method() == Method::CONNECT;
    let uri = request.uri();
    let authority = uri
        .authority()
        .ok_or_else(|| anyhow::anyhow!("missing authority"))?;
    if tls {
        ensure!(uri.scheme().is_none() && authority.port_u16().is_some());
    } else {
        ensure!(uri.scheme_str() == Some("http"));
    }
    if authority.port_u16().is_none() {
        ensure!(authority.as_str() == authority.host());
    }
    let port = authority.port_u16().unwrap_or(80);
    let Some(host) = policy.destination(authority.host(), port, tls) else {
        return Ok(reply(
            StatusCode::FORBIDDEN,
            "This site or port is not allowed by the Sprite's network settings.",
        ));
    };
    // Reject ambiguous routing. The connection, HTTP Host header and URL
    // must always agree, including on subsequent keepalive requests.
    ensure!(!authority.as_str().contains('@'));
    let expected = authority.to_string();
    let mut socket = timeout(OPEN, network.connect(host, port)).await??;
    socket.set_nodelay(true)?;
    if tls {
        let upgraded = hyper::upgrade::on(&mut request);
        supervised(cancel, async move {
            if let Ok(conn) = upgraded.await {
                let _ = copy_bidirectional(&mut TokioIo::new(conn), &mut socket).await;
            }
        });
        return Ok(reply(StatusCode::OK, ""));
    }
    // The browser speaks proxy-form HTTP. Reconstruct origin form for the
    // selected server and never send local proxy credentials upstream.
    let path = uri.path_and_query().map_or("/", |p| p.as_str()).parse()?;
    let websocket = request
        .headers()
        .get(header::UPGRADE)
        .is_some_and(|u| u.as_bytes().eq_ignore_ascii_case(b"websocket"))
        && request.method() == Method::GET;
    let upgrade = websocket.then(|| hyper::upgrade::on(&mut request));
    *request.uri_mut() = path;
    *request.version_mut() = Version::HTTP_11;
    strip_hops(request.headers_mut());
    request
        .headers_mut()
        .insert(header::HOST, HeaderValue::from_str(&expected)?);
    if websocket {
        request
            .headers_mut()
            .insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        request
            .headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    }
    let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(socket)).await?;
    supervised(cancel.clone(), async move {
        let _ = conn.with_upgrades().await;
    });
    let mut response = timeout(Duration::from_secs(120), tx.send_request(request)).await??;
    if response.status() == StatusCode::SWITCHING_PROTOCOLS {
        let source = upgrade.ok_or_else(|| anyhow::anyhow!("unexpected upgrade"))?;
        ensure!(
            response
                .headers()
                .get(header::UPGRADE)
                .is_some_and(|h| h.as_bytes().eq_ignore_ascii_case(b"websocket"))
        );
        let target = hyper::upgrade::on(&mut response);
        supervised(cancel, async move {
            if let Ok((source, target)) = tokio::try_join!(source, target) {
                let _ =
                    copy_bidirectional(&mut TokioIo::new(source), &mut TokioIo::new(target)).await;
            }
        });
    } else {
        strip_hops(response.headers_mut());
    }
    Ok(response.map(BodyExt::boxed_unsync))
}

#[cfg(feature = "desktop")]
pub(super) async fn host(
    io: DuplexStream,
    policy: Policy,
    cancel: CancellationToken,
) -> Result<()> {
    serve(io, policy, cancel, HostNetwork).await
}

#[cfg(feature = "desktop")]
async fn serve(
    io: DuplexStream,
    policy: Policy,
    cancel: CancellationToken,
    network: impl Connector,
) -> Result<()> {
    let policy = Arc::new(policy);
    let service = service_fn(move |mut req: Request<Incoming>| {
        let network = network.clone();
        let cancel = cancel.clone();
        let policy = policy.clone();
        async move {
            if req.method() != Method::CONNECT
                || req.uri().authority().map(Authority::as_str) != Some("browser.solar.invalid:443")
            {
                return Ok::<_, Infallible>(reply(StatusCode::BAD_REQUEST, ""));
            }
            let stream = hyper::upgrade::on(&mut req);
            supervised(cancel.clone(), async move {
                let Ok(stream) = stream.await else {
                    return;
                };
                let service = service_fn(move |request| {
                    let policy = policy.clone();
                    let network = network.clone();
                    let cancel = cancel.clone();
                    async move {
                        Ok::<_, Infallible>(
                            forward(network, request, policy, cancel)
                                .await
                                .unwrap_or_else(|_| {
                                    reply(
                                        StatusCode::BAD_GATEWAY,
                                        "The Sprite host could not reach this site.",
                                    )
                                }),
                        )
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .timer(TokioTimer::new())
                    .header_read_timeout(Duration::from_secs(30))
                    .serve_connection(stream, service)
                    .with_upgrades()
                    .await;
            });
            Ok(reply(StatusCode::OK, ""))
        }
    });
    hyper::server::conn::http2::Builder::new(TokioExecutor::new())
        .max_concurrent_streams(MAX_CONNECTIONS as u32)
        .max_header_list_size(8192)
        .serve_connection(TokioIo::new(io), service)
        .await?;
    Ok(())
}

type Sender = hyper::client::conn::http2::SendRequest<Empty<Bytes>>;

async fn bridge(mut browser: TcpStream, mut tx: Sender) -> Result<()> {
    browser.set_nodelay(true)?;
    let request = Request::connect("browser.solar.invalid:443")
        .version(Version::HTTP_2)
        .body(Empty::new())?;
    let response = timeout(OPEN, tx.send_request(request)).await??;
    ensure!(response.status().is_success());
    let stream = hyper::upgrade::on(response).await?;
    copy_bidirectional(&mut browser, &mut TokioIo::new(stream)).await?;
    Ok(())
}

const START: &[u8] = b"GET http://start.solar.invalid/ HTTP/1.";
const PAGE: &str = include_str!("connected.html");

async fn welcome(mut browser: TcpStream, notify: tokio::sync::mpsc::Sender<()>) {
    use tokio::io::AsyncReadExt;
    let mut data = [0u8; 8192];
    let mut n = 0;
    while n < data.len() {
        let Ok(count) = browser.read(&mut data[n..]).await else {
            return;
        };
        if count == 0 {
            return;
        }
        n += count;
        if !data[..n].starts_with(&START[..n.min(START.len())]) {
            return;
        }
        if data[..n].windows(4).any(|s| s == b"\r\n\r\n") {
            let message = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=UTF-8\r\nContent-Length: {}\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{}",
                PAGE.len(),
                PAGE
            );
            if browser.write_all(message.as_bytes()).await.is_ok() {
                let _ = notify.try_send(());
            }
            return;
        }
    }
}

#[cfg(feature = "desktop")]
pub(super) async fn client(
    io: DuplexStream,
    listener: Arc<TcpListener>,
    ready: oneshot::Sender<()>,
    cancel: CancellationToken,
) -> Result<()> {
    checked_client(io, listener, ready, cancel, |_| std::future::ready(true)).await
}

// Android's per-app routes do not make a loopback port private. Ask Android
// about the owner of this exact live TCP connection before either the start
// page or an HTTP/2 stream can be opened. A missing or slow answer denies it.
pub(super) async fn checked_client<F>(
    io: DuplexStream,
    listener: Arc<TcpListener>,
    ready: oneshot::Sender<()>,
    cancel: CancellationToken,
    check_owner: impl Fn(u16) -> F + Clone + Send + 'static,
) -> Result<()>
where
    F: Future<Output = bool> + Send + 'static,
{
    let (sender, conn) =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(io)).await?;
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let serve = async {
        let mut ready = Some(ready);
        loop {
            let permit = slots.clone().acquire_owned().await?;
            tokio::select! {
                biased;
                Some(())=rx.recv(), if ready.is_some()=> {
                    if let Some(signal)=ready.take(){let _=signal.send(());}
                }
                pair=listener.accept()=> {
                    let (socket,addr)=pair?;
                    // Android looks up the owner of the four-tuple on 127.0.0.1.
                    // A different loopback alias must never match that lookup.
                    if addr.ip() != std::net::Ipv4Addr::LOCALHOST {
                        continue;
                    }
                    let owner = check_owner.clone();
                    let startup = ready.is_some().then(|| tx.clone());
                    let sender = sender.clone();
                    supervised(cancel.clone(), async move {
                        let _permit = permit;
                        if !matches!(timeout(Duration::from_secs(3), owner(addr.port())).await, Ok(true)) {
                            return;
                        }
                        if let Some(tx) = startup {
                            // Only the reserved page can be served before the
                            // selected browser confirms its proxy settings.
                            let _ = timeout(Duration::from_secs(4), welcome(socket, tx)).await;
                        } else {
                            let _ = bridge(socket, sender).await;
                        }
                    });
                }
            }
        }
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Ok(()),
        result = conn => Ok(result?),
        result = serve => result,
    }
}

#[cfg(all(feature = "desktop", test))]
mod redirect_test;

#[cfg(all(feature = "desktop", test))]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    #[derive(Clone)]
    struct Origin(std::net::SocketAddr);
    impl Connector for Origin {
        async fn connect(&self, host: String, port: u16) -> std::io::Result<TcpStream> {
            assert_eq!(host, "example.test");
            assert!(matches!(port, 80 | 443));
            TcpStream::connect(self.0).await
        }
    }

    #[tokio::test]
    async fn android_proxy_checks_the_browser_for_every_connection() {
        use std::sync::atomic::{AtomicU16, Ordering};
        use tokio::net::TcpSocket;

        timeout(Duration::from_secs(8), async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let (net, local) = tokio::io::duplex(64 * 1024);
            let cancel = CancellationToken::new();
            let _guard = cancel.clone().drop_guard();
            let (signal, mut ready) = oneshot::channel();
            let server = tokio::spawn(host(net, Policy::default(), cancel.clone()));
            let allowed = Arc::new(AtomicU16::new(0));
            let approved = allowed.clone();
            let client = tokio::spawn(checked_client(
                local,
                Arc::new(listener),
                signal,
                cancel.clone(),
                move |source_port| std::future::ready(approved.load(Ordering::Acquire) == source_port),
            ));

            // Simulate the Android UID lookup with an exact, pre-bound source port.
            let request = |selected: bool, request: &'static [u8]| {
                let allowed = allowed.clone();
                async move {
                    let socket = TcpSocket::new_v4().unwrap();
                    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
                    let port = socket.local_addr().unwrap().port();
                    allowed.store(if selected { port } else { 0 }, Ordering::Release);
                    let mut stream = socket.connect(addr).await.unwrap();
                    let mut bytes = Vec::new();
                    // Closing a local socket before reading can signal reset or EOF.
                    let _ = stream.write_all(request).await;
                    let _ = stream.read_to_end(&mut bytes).await;
                    bytes
                }
            };
            let start = b"GET http://start.solar.invalid/ HTTP/1.1\r\nHost: start.solar.invalid\r\n\r\n";
            let site = b"GET http://elsewhere.invalid/ HTTP/1.1\r\nHost: elsewhere.invalid\r\nConnection: close\r\n\r\n";
            assert!(request(false, start).await.is_empty());
            assert!(matches!(ready.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
            assert!(request(true, site).await.is_empty());
            assert!(request(true, start).await.starts_with(b"HTTP/1.1 200"));
            ready.await.unwrap();
            assert!(request(false, site).await.is_empty());
            assert!(request(true, site).await.starts_with(b"HTTP/1.1 403"));
            cancel.cancel();
            client.await.unwrap().unwrap();
            assert!(TcpStream::connect(addr).await.is_err());
            server.abort();
        })
        .await
        .expect("browser authorization stalled");
    }

    #[tokio::test]
    async fn multiplexes_approved_requests_and_keeps_tls_bytes_opaque() {
        timeout(Duration::from_secs(8), async {
            let origin=TcpListener::bind("127.0.0.1:0").await.unwrap();
            let proxy=TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address=proxy.local_addr().unwrap();
            let (net,local)=tokio::io::duplex(64*1024);
            let cancel=CancellationToken::new();
            let _guard=cancel.clone().drop_guard();
            let (signal,ready)=oneshot::channel();
            let policy=Policy{all_hosts:false,allowed_hosts:vec!["example.test".into()]};
            let server=tokio::spawn(serve(net,policy,cancel.clone(),Origin(origin.local_addr().unwrap())));
            let client=tokio::spawn(client(local,Arc::new(proxy),signal,cancel.clone()));
            let mut welcome=TcpStream::connect(address).await.unwrap();
            welcome.write_all(b"GET http://start.solar.invalid/ HTTP/1.1\r\nHost: start.solar.invalid\r\n\r\n").await.unwrap();
            ready.await.unwrap();
            let mut tls=TcpStream::connect(address).await.unwrap();
            tls.write_all(b"CONNECT example.test:443 HTTP/1.1\r\nHost: example.test:443\r\n\r\n").await.unwrap();
            let (mut remote,_)=origin.accept().await.unwrap();
            let mut buf=[0u8;2048];
            let n=tls.read(&mut buf).await.unwrap();
            assert!(buf[..n].starts_with(b"HTTP/1.1 200"));
            let mut http=TcpStream::connect(address).await.unwrap();
            http.write_all(b"GET http://example.test/start?a=b HTTP/1.1\r\nHost: wrong.invalid\r\nProxy-Authorization: secret\r\nConnection: close\r\n\r\n").await.unwrap();
            let (mut site,_)=origin.accept().await.unwrap();
            let n=site.read(&mut buf).await.unwrap();
            let text=String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
            assert!(text.starts_with("get /start?a=b http/1.1\r\n"));
            assert!(text.contains("host: example.test\r\n"));
            assert!(!text.contains("wrong.invalid")&&!text.contains("secret"));
            site.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ntest").await.unwrap();
            let mut body=String::new();
            http.read_to_string(&mut body).await.unwrap();
            assert!(body.ends_with("test"));
            let data=vec![0xA6; 128*1024];
            let mut received=vec![0;data.len()];
            tokio::try_join!(tls.write_all(&data),remote.read_exact(&mut received)).unwrap();
            assert_eq!(data,received);
            remote.write_all(b"reply").await.unwrap();
            tls.read_exact(&mut buf[..5]).await.unwrap();
            assert_eq!(&buf[..5],b"reply");
            cancel.cancel();
            assert_eq!(remote.read(&mut buf).await.unwrap(),0);
            client.abort();
            server.abort();
        }).await.expect("browser session stalled");
    }
}
