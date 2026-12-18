//! An ephemeral browser channel. The caller encrypts and authenticates every
//! binary message end to end. The Relay never receives a destination URL.
use super::*;
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use reqwest::header::{
    CONNECTION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_EXTENSIONS, SEC_WEBSOCKET_KEY,
    SEC_WEBSOCKET_PROTOCOL, SEC_WEBSOCKET_VERSION, UPGRADE,
};
use tokio::time::timeout;
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::{client::generate_key, derive_accept_key},
        protocol::{Role as SocketRole, WebSocketConfig},
    },
};

pub const MAX_BROWSER_FRAME: usize = 256 * 1024;
type Socket = WebSocketStream<reqwest::Upgraded>;

pub struct BrowserStream(BrowserStreamSender, BrowserStreamReceiver);
pub struct BrowserStreamSender(SplitSink<Socket, Message>);
pub struct BrowserStreamReceiver(SplitStream<Socket>);

impl Relay {
    /// Connecting only establishes transport to the Relay. Authenticate the
    /// remote endpoint in the encrypted session before accepting its traffic.
    pub async fn connect_browser_stream(
        &self,
        peer_id: &str,
        session_id: &str,
    ) -> Result<BrowserStream> {
        let me = self.identity.public();
        ensure!(
            me.role != Role::Sprite
                && peer_id != me.id
                && peer_id.len() == 43
                && peer_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
            "Invalid browser peer"
        );
        ensure!(
            uuid::Uuid::parse_str(session_id).is_ok_and(|id| id.get_version_num() == 4
                && id.get_variant() == uuid::Variant::RFC4122
                && id.to_string() == session_id),
            "Invalid browser session"
        );
        let transport = Url::parse(&self.transport)?;
        ensure!(
            transport.scheme() == "https"
                || matches!(transport.host(),
                Some(url::Host::Ipv4(ip)) if ip.is_loopback())
                || matches!(transport.host(), Some(url::Host::Ipv6(ip)) if ip.is_loopback()),
            "Browser sharing requires a secure Relay connection"
        );

        // Keep the paired Relay's no-redirect policy and TLS verification,
        // including Android roots. Use a separate HTTP/1.1 pool so an existing
        // HTTP/2 inbox connection cannot strip the WebSocket upgrade.
        let path = format!("/v1/browser-stream?peer={peer_id}&session={session_id}");
        let auth = self.identity.authorize(
            &self.audience,
            "GET",
            &path,
            &[],
            chrono::Utc::now().timestamp(),
        );
        let key = generate_key();
        let response = http_client_builder()?
            .http1_only()
            .build()?
            .get(format!("{}{path}", self.transport))
            .timeout(Duration::from_secs(12))
            .header(HEADER_DEVICE, auth.device)
            .header(HEADER_TIME, auth.time)
            .header(HEADER_NONCE, auth.nonce)
            .header(HEADER_SIGNATURE, auth.signature)
            .header(CONNECTION, "Upgrade")
            .header(UPGRADE, "websocket")
            .header(SEC_WEBSOCKET_VERSION, "13")
            .header(SEC_WEBSOCKET_KEY, &key)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Cannot reach the browser Relay"))?;
        if response.status() != StatusCode::SWITCHING_PROTOCOLS {
            return Err(RelayStatus(response.status()).into());
        }
        let headers = response.headers();
        let connection = headers
            .get(CONNECTION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        ensure!(
            connection
                .split(',')
                .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
                && headers
                    .get(UPGRADE)
                    .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"))
                && headers
                    .get(SEC_WEBSOCKET_ACCEPT)
                    .is_some_and(|v| v.as_bytes() == derive_accept_key(key.as_bytes()).as_bytes())
                && !headers.contains_key(SEC_WEBSOCKET_EXTENSIONS)
                && !headers.contains_key(SEC_WEBSOCKET_PROTOCOL),
            "Invalid browser stream handshake"
        );
        let io = timeout(Duration::from_secs(5), response.upgrade())
            .await?
            .map_err(|_| anyhow::anyhow!("Cannot upgrade the browser connection"))?;
        let config = WebSocketConfig::default()
            .read_buffer_size(16 * 1024)
            .write_buffer_size(0)
            .max_write_buffer_size(MAX_BROWSER_FRAME + 4096)
            .max_frame_size(Some(MAX_BROWSER_FRAME))
            .max_message_size(Some(MAX_BROWSER_FRAME));
        let (tx, rx) = WebSocketStream::from_raw_socket(io, SocketRole::Client, Some(config))
            .await
            .split();
        Ok(BrowserStream(
            BrowserStreamSender(tx),
            BrowserStreamReceiver(rx),
        ))
    }
}

impl BrowserStream {
    pub fn split(self) -> (BrowserStreamSender, BrowserStreamReceiver) {
        (self.0, self.1)
    }

    pub async fn send(&mut self, frame: Vec<u8>) -> Result<()> {
        self.0.send(frame).await
    }

    pub async fn recv(&mut self) -> Result<Option<Vec<u8>>> {
        self.1.recv().await
    }

    pub async fn close(&mut self) -> Result<()> {
        self.0.close().await
    }
}

impl BrowserStreamSender {
    pub async fn send(&mut self, frame: Vec<u8>) -> Result<()> {
        ensure!(
            !frame.is_empty() && frame.len() <= MAX_BROWSER_FRAME,
            "Invalid browser frame size"
        );
        timeout(
            Duration::from_secs(15),
            self.0.send(Message::Binary(frame.into())),
        )
        .await??;
        Ok(())
    }
    pub async fn close(&mut self) -> Result<()> {
        timeout(Duration::from_secs(2), self.0.close()).await??;
        Ok(())
    }
}

impl BrowserStreamReceiver {
    pub async fn recv(&mut self) -> Result<Option<Vec<u8>>> {
        while let Some(message) = self.0.next().await {
            match message? {
                Message::Binary(frame) if !frame.is_empty() => return Ok(Some(frame.to_vec())),
                Message::Ping(_) | Message::Pong(_) => continue,
                Message::Close(_) => break,
                _ => bail!("Invalid browser frame"),
            }
        }
        Ok(None)
    }
}
