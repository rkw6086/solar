use std::{env, fs, io::Write, net::SocketAddr, path::PathBuf};

use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use url::Url;

pub struct Config {
    pub listen: SocketAddr,
    pub public_url: String,
    pub data_dir: PathBuf,
    pub inbox_messages: u32,
    pub inbox_bytes: u64,
    pub devices: u32,
}

impl Config {
    pub fn load() -> Result<Self> {
        let data_dir = env::var_os("SOLAR_RELAY_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/data"));
        fs::create_dir_all(&data_dir).context("create relay data directory")?;

        let public_url =
            env::var("SOLAR_RELAY_PUBLIC_URL").unwrap_or_else(|_| "http://localhost:8080".into());
        let url = Url::parse(&public_url).context("parse SOLAR_RELAY_PUBLIC_URL")?;
        let is_loopback = match url.host() {
            Some(url::Host::Domain(domain)) => domain == "localhost",
            Some(url::Host::Ipv4(address)) => address.is_loopback(),
            Some(url::Host::Ipv6(address)) => address.is_loopback(),
            None => false,
        };
        ensure!(
            (url.scheme() == "https" || (url.scheme() == "http" && is_loopback))
                && url.has_host()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "SOLAR_RELAY_PUBLIC_URL must be an HTTPS base URL or an HTTP loopback URL"
        );

        Ok(Self {
            listen: env::var("SOLAR_RELAY_LISTEN")
                .unwrap_or_else(|_| "0.0.0.0:8080".into())
                .parse()
                .context("parse SOLAR_RELAY_LISTEN")?,
            public_url: url.as_str().trim_end_matches('/').to_owned(),
            data_dir,
            inbox_messages: setting("SOLAR_RELAY_MAX_INBOX_MESSAGES", 2048, 1_000_000)?,
            inbox_bytes: u64::from(setting("SOLAR_RELAY_MAX_INBOX_MIB", 128, 4096)?) * 1024 * 1024,
            devices: setting("SOLAR_RELAY_MAX_DEVICES", 128, 10_000)?,
        })
    }

    pub fn claim_token(&self) -> Result<String> {
        let environment_token = env::var("SOLAR_RELAY_CLAIM_TOKEN").ok();
        let configured_path = env::var_os("SOLAR_RELAY_CLAIM_TOKEN_FILE").map(PathBuf::from);
        match (environment_token, configured_path) {
            (Some(_), Some(_)) => bail!("configure only one relay claim token source"),
            (Some(token), None) => validated_token(&token),
            (None, Some(path)) => validated_token(
                &fs::read_to_string(path).context("read configured claim token file")?,
            ),
            (None, None) => self.local_token(),
        }
    }

    fn local_token(&self) -> Result<String> {
        let path = self.data_dir.join("claim-token");
        match fs::read_to_string(&path) {
            Ok(token) => return validated_token(&token),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error).context("read relay claim token"),
        }

        let mut random = [0u8; 32];
        getrandom::fill(&mut random)
            .map_err(|error| anyhow!("generate relay claim token: {error}"))?;
        let token = URL_SAFE_NO_PAD.encode(random);
        let mut temporary = tempfile::NamedTempFile::new_in(&self.data_dir)?;
        writeln!(temporary, "{token}")?;
        temporary.as_file().sync_all()?;
        match temporary.persist_noclobber(&path) {
            Ok(_) => Ok(token),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                validated_token(&fs::read_to_string(&path).context("read relay claim token")?)
            }
            Err(error) => Err(error.error).context("store relay claim token"),
        }
    }

    pub fn claim_link(&self, token: &str) -> String {
        format!("{}/setup#claim={token}", self.public_url)
    }
}

fn setting(name: &str, default: u32, max: u32) -> Result<u32> {
    let value = match env::var(name) {
        Ok(raw) => raw.parse().with_context(|| format!("parse {name}"))?,
        Err(env::VarError::NotPresent) => default,
        Err(error) => return Err(error).with_context(|| format!("read {name}")),
    };
    ensure!((1..=max).contains(&value), "{name} is out of range");
    Ok(value)
}

fn validated_token(raw: &str) -> Result<String> {
    let token = raw.trim();
    ensure!(
        token.len() <= 128
            && URL_SAFE_NO_PAD
                .decode(token)
                .is_ok_and(|bytes| bytes.len() >= 32),
        "claim token must contain at least 32 random bytes encoded as unpadded base64url"
    );
    Ok(token.to_owned())
}

pub fn token_matches(token: &str, digest: &[u8; 32]) -> bool {
    let supplied: [u8; 32] = Sha256::digest(token.as_bytes()).into();
    bool::from(supplied.ct_eq(digest))
}
