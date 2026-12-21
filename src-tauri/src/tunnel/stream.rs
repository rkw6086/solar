//! One short-lived, ordered link. The host generates independent random
//! traffic keys for each direction and seals them in the paired device reply.
//! The Relay cannot read, reorder, duplicate or splice records across sessions.
use anyhow::{Result, ensure};
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use solar_relay_client::BrowserStream;
use solar_relay_protocol::TunnelKeys;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream},
    time::{Duration, timeout},
};
use uuid::Uuid;

const DOMAIN: &[u8] = b"solar/desktop-web/v1";
const HELLO: &[u8] = b"solar/http2/1";
const DEAD: Duration = Duration::from_secs(40);
const IDLE: Duration = Duration::from_secs(15 * 60);

#[cfg(feature = "desktop")]
pub(super) fn fresh_keys() -> Result<TunnelKeys> {
    let mut keys = TunnelKeys {
        to_host: [0; 32],
        to_browser: [0; 32],
    };
    getrandom::fill(&mut keys.to_host)?;
    getrandom::fill(&mut keys.to_browser)?;
    Ok(keys)
}

struct Records {
    cipher: XChaCha20Poly1305,
    session: Uuid,
    index: u64,
}

impl Records {
    fn new(key: &[u8; 32], session: Uuid) -> Self {
        Self {
            cipher: XChaCha20Poly1305::new(key.into()),
            session,
            index: 0,
        }
    }
    fn next(&mut self) -> Result<XNonce> {
        let mut bytes = [0; 24];
        bytes[..16].copy_from_slice(self.session.as_bytes());
        bytes[16..].copy_from_slice(&self.index.to_be_bytes());
        self.index = self
            .index
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("session limit"))?;
        Ok(XNonce::from(bytes))
    }
    fn seal(&mut self, msg: &[u8]) -> Result<Vec<u8>> {
        let nonce = self.next()?;
        self.cipher
            .encrypt(&nonce, Payload { msg, aad: DOMAIN })
            .map_err(|_| anyhow::anyhow!("seal"))
    }
    fn open(&mut self, msg: &[u8]) -> Result<Vec<u8>> {
        let nonce = self.next()?;
        self.cipher
            .decrypt(&nonce, Payload { msg, aad: DOMAIN })
            .map_err(|_| anyhow::anyhow!("invalid record"))
    }
}

pub(super) struct Link {
    stream: BrowserStream,
    out: Records,
    input: Records,
}

impl Link {
    pub(super) fn new(stream: BrowserStream, id: Uuid, keys: &TunnelKeys, host: bool) -> Self {
        let to_host = Records::new(&keys.to_host, id);
        let to_browser = Records::new(&keys.to_browser, id);
        let (out, input) = if host {
            (to_browser, to_host)
        } else {
            (to_host, to_browser)
        };
        Self { stream, out, input }
    }

    pub(super) async fn handshake(&mut self) -> Result<()> {
        timeout(Duration::from_secs(20), async {
            self.stream.send(self.out.seal(HELLO)?).await?;
            let data = self
                .stream
                .recv()
                .await?
                .ok_or_else(|| anyhow::anyhow!("closed"))?;
            ensure!(self.input.open(&data)? == HELLO);
            Ok(())
        })
        .await?
    }

    pub(super) async fn pump(self, io: DuplexStream) -> Result<()> {
        let (mut tx, mut rx) = self.stream.split();
        let mut out = self.out;
        let mut input = self.input;
        let (mut reader, mut writer) = tokio::io::split(io);
        let (pulse, mut activity) = tokio::sync::watch::channel(());
        // Keep the reversible HTTP/2 byte stream independent of WS message
        // boundaries. Empty authenticated keepalives don't extend idle leases.
        let send = async {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let len = match timeout(Duration::from_secs(15), reader.read(&mut buf)).await {
                    Ok(result) => {
                        let n = result?;
                        if n == 0 {
                            return Ok(());
                        }
                        let _ = pulse.send(());
                        n
                    }
                    Err(_) => 0,
                };
                timeout(DEAD, tx.send(out.seal(&buf[..len])?)).await??;
            }
        };
        let receive = async {
            while let Some(data) = timeout(DEAD, rx.recv()).await?? {
                let record = input.open(&data)?;
                if !record.is_empty() {
                    let _ = pulse.send(());
                    timeout(DEAD, writer.write_all(&record)).await??;
                }
            }
            Ok(())
        };
        let idle = async { while let Ok(Ok(())) = timeout(IDLE, activity.changed()).await {} };
        tokio::select! { result=send=>result, result=receive=>result, _=idle=>Ok(()) }
    }
}

#[cfg(all(feature = "desktop", test))]
mod tests {
    use super::*;
    #[test]
    fn records_are_bound_to_the_fresh_session_direction_and_order() {
        let keys = fresh_keys().unwrap();
        let session = Uuid::new_v4();
        let mut tx = Records::new(&keys.to_host, session);
        let mut rx = Records::new(&keys.to_host, session);
        let data = tx.seal(b"example.org").unwrap();
        let next = tx.seal(b"second").unwrap();
        assert!(!data.windows(11).any(|w| w == b"example.org"));
        assert!(Records::new(&keys.to_host, session).open(&next).is_err());
        assert!(Records::new(&keys.to_browser, session).open(&data).is_err());
        assert!(
            Records::new(&keys.to_host, Uuid::new_v4())
                .open(&data)
                .is_err()
        );
        assert_eq!(rx.open(&data).unwrap(), b"example.org");
        assert!(rx.open(&data).is_err());
        let mut tampered = data;
        tampered[0] ^= 1;
        assert!(
            Records::new(&keys.to_host, session)
                .open(&tampered)
                .is_err()
        );
        assert!(!format!("{keys:?}").contains(&format!("{:?}", keys.to_host)));
    }
}
