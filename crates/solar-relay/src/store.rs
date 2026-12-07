use std::{collections::HashSet, path::Path, sync::Arc, time::Duration};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use solar_relay_protocol::{Envelope, Inbox, Membership, PublicDevice, Role, Roster};

use crate::{RelayError, Result, config::Config};

const SCHEMA: &str = "
    PRAGMA journal_mode = WAL;
    PRAGMA synchronous = FULL;
    CREATE TABLE IF NOT EXISTS owner (
        singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
        device TEXT NOT NULL
    ) STRICT;
    CREATE TABLE IF NOT EXISTS members (
        id TEXT PRIMARY KEY,
        active INTEGER NOT NULL CHECK (active IN (0, 1)),
        certificate TEXT NOT NULL
    ) STRICT;
    CREATE TABLE IF NOT EXISTS request_nonces (
        device TEXT NOT NULL,
        nonce TEXT NOT NULL,
        expires INTEGER NOT NULL,
        PRIMARY KEY (device, nonce)
    ) STRICT, WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS request_nonces_expiry ON request_nonces (expires);
    CREATE TABLE IF NOT EXISTS pairing_requests (
        id_hash BLOB PRIMARY KEY,
        device_id TEXT NOT NULL UNIQUE,
        expires INTEGER NOT NULL,
        request TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'rejected')),
        membership TEXT,
        protocol INTEGER NOT NULL DEFAULT 1 CHECK (protocol IN (1, 2)),
        CHECK ((status = 'approved') = (membership IS NOT NULL))
    ) STRICT;
    CREATE INDEX IF NOT EXISTS pairing_requests_expiry ON pairing_requests (expires);
    CREATE TABLE IF NOT EXISTS pairing_admissions (
        minute INTEGER PRIMARY KEY,
        count INTEGER NOT NULL CHECK (count > 0)
    ) STRICT;
    CREATE TABLE IF NOT EXISTS messages (
        sequence INTEGER PRIMARY KEY,
        id TEXT NOT NULL UNIQUE,
        recipient TEXT NOT NULL,
        digest BLOB NOT NULL,
        envelope TEXT,
        size INTEGER NOT NULL
    ) STRICT;
    CREATE INDEX IF NOT EXISTS messages_pending ON messages (recipient, sequence)
        WHERE envelope IS NOT NULL;
";

#[derive(Clone)]
pub struct Store {
    connection: Arc<tokio::sync::Mutex<Connection>>,
}

impl Store {
    pub fn open(directory: &Path) -> anyhow::Result<Self> {
        let mut connection = Connection::open(directory.join("relay.sqlite3"))?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.execute_batch(SCHEMA)?;
        let migration = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let has_protocol = {
            let mut columns = migration.prepare("PRAGMA table_info(pairing_requests)")?;
            let names = columns.query_map([], |row| row.get::<_, String>(1))?;
            names
                .collect::<rusqlite::Result<Vec<_>>>()?
                .iter()
                .any(|name| name == "protocol")
        };
        if !has_protocol {
            migration.execute_batch(
                "ALTER TABLE pairing_requests ADD COLUMN protocol INTEGER NOT NULL DEFAULT 1 CHECK (protocol IN (1, 2));",
            )?;
        }
        migration.commit()?;
        Ok(Self {
            connection: Arc::new(tokio::sync::Mutex::new(connection)),
        })
    }

    pub async fn transaction<T, F>(&self, run: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>) -> Result<T> + Send + 'static,
    {
        let mut connection = self.connection.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let output = run(&transaction)?;
            transaction.commit()?;
            Ok(output)
        })
        .await?
    }
}

pub fn owner(connection: &Connection) -> Result<Option<PublicDevice>> {
    let device: Option<String> = connection
        .query_row("SELECT device FROM owner WHERE singleton = 1", [], |row| {
            row.get(0)
        })
        .optional()?;
    device.as_deref().map(decode).transpose()
}

pub fn claim(connection: &Connection, device: &PublicDevice) -> Result<()> {
    let inserted = connection.execute(
        "INSERT INTO owner (singleton, device) VALUES (1, ?1) ON CONFLICT DO NOTHING",
        [encode(device)?],
    )?;
    if inserted == 0 {
        return Err(RelayError::Conflict("Relay already has an owner."));
    }
    Ok(())
}

pub fn active_member(connection: &Connection, id: &str) -> Result<Option<PublicDevice>> {
    if let Some(device) = owner(connection)?
        && device.id == id
    {
        return Ok(Some(device));
    }
    let Some(mut member) = member_certificate(connection, id)? else {
        return Ok(None);
    };
    let device = member.device.clone();
    let mut visited = HashSet::new();
    loop {
        if !member.active || !visited.insert(member.device.id.clone()) {
            return Ok(None);
        }
        let Some(delegation) = member.delegation else {
            return Ok(Some(device));
        };
        let Some(issuer) = member_certificate(connection, &delegation.issuer_id)? else {
            return Ok(None);
        };
        if issuer.device.role != Role::Client || issuer.revision != delegation.issuer_revision {
            return Ok(None);
        }
        member = issuer;
    }
}

pub fn member_certificate(connection: &Connection, id: &str) -> Result<Option<Membership>> {
    let certificate: Option<String> = connection
        .query_row(
            "SELECT certificate FROM members WHERE id = ?1",
            [id],
            |row| row.get(0),
        )
        .optional()?;
    certificate.as_deref().map(decode::<Membership>).transpose()
}

pub fn roster(connection: &Connection) -> Result<Roster> {
    let owner = owner(connection)?.ok_or(RelayError::Unauthorized)?;
    let mut query = connection.prepare("SELECT certificate FROM members ORDER BY id")?;
    let certificates = query.query_map([], |row| row.get::<_, String>(0))?;
    let members = certificates
        .map(|certificate| decode::<Membership>(&certificate?))
        .collect::<Result<Vec<_>>>()?;
    Ok(Roster { owner, members })
}

pub fn update_member(connection: &Connection, membership: &Membership, limit: u32) -> Result<()> {
    if membership.device.role == Role::Owner {
        return Err(RelayError::Invalid("The owner cannot be changed."));
    }
    let previous: Option<String> = connection
        .query_row(
            "SELECT certificate FROM members WHERE id = ?1",
            [&membership.device.id],
            |row| row.get(0),
        )
        .optional()?;
    let encoded = encode(membership)?;
    if let Some(previous) = previous {
        if previous == encoded {
            return Ok(());
        }
        let old: Membership = decode(&previous)?;
        if membership.revision <= old.revision {
            return Err(RelayError::Conflict("Membership revision is stale."));
        }
        if old.device.verify_key != membership.device.verify_key
            || old.device.recipient != membership.device.recipient
            || old.device.role != membership.device.role
        {
            return Err(RelayError::Conflict(
                "Use a new device ID to change device keys or role.",
            ));
        }
    } else {
        let count: u32 =
            connection.query_row("SELECT COUNT(*) FROM members", [], |row| row.get(0))?;
        if count >= limit {
            return Err(RelayError::Full("Relay device limit reached."));
        }
    }
    connection.execute(
        "INSERT INTO members (id, active, certificate) VALUES (?1, ?2, ?3)
         ON CONFLICT (id) DO UPDATE SET active = excluded.active, certificate = excluded.certificate",
        params![membership.device.id, membership.active, encoded],
    )?;
    Ok(())
}

pub fn use_nonce(
    connection: &Connection,
    device: &str,
    nonce: &str,
    expires: i64,
    now: i64,
) -> Result<()> {
    connection.execute("DELETE FROM request_nonces WHERE expires < ?1", [now])?;
    let inserted = connection.execute(
        "INSERT INTO request_nonces (device, nonce, expires) VALUES (?1, ?2, ?3)
         ON CONFLICT DO NOTHING",
        params![device, nonce, expires],
    )?;
    if inserted == 0 {
        return Err(RelayError::Conflict("Request nonce has already been used."));
    }
    Ok(())
}

pub fn insert_message(connection: &Connection, envelope: &Envelope, config: &Config) -> Result<()> {
    let encoded = encode(envelope)?;
    let digest: [u8; 32] = Sha256::digest(encoded.as_bytes()).into();
    let previous: Option<Vec<u8>> = connection
        .query_row(
            "SELECT digest FROM messages WHERE id = ?1",
            [&envelope.id],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(previous) = previous {
        return if previous == digest {
            Ok(())
        } else {
            Err(RelayError::Conflict("Message ID has already been used."))
        };
    }
    if active_member(connection, &envelope.to)?.is_none() {
        return Err(RelayError::Missing("Recipient is unavailable."));
    }
    let (count, pending_bytes): (u32, u64) = connection.query_row(
        "SELECT COUNT(*), COALESCE(SUM(size), 0) FROM messages
         WHERE recipient = ?1 AND envelope IS NOT NULL",
        [&envelope.to],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let size = encoded.len() as u64;
    if count >= config.inbox_messages || pending_bytes.saturating_add(size) > config.inbox_bytes {
        return Err(RelayError::Full("Recipient inbox is full."));
    }
    connection.execute(
        "INSERT INTO messages (id, recipient, digest, envelope, size) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![envelope.id, envelope.to, digest, encoded, size],
    )?;
    Ok(())
}

pub fn inbox(
    connection: &Connection,
    recipient: &str,
    limit: u32,
    max_bytes: u64,
) -> Result<Inbox> {
    let mut query = connection.prepare(
        "SELECT envelope, size FROM messages WHERE recipient = ?1 AND envelope IS NOT NULL
         ORDER BY sequence LIMIT ?2",
    )?;
    let mut rows = query.query(params![recipient, limit])?;
    let mut messages = Vec::new();
    let mut bytes = 0;
    while let Some(row) = rows.next()? {
        let size: u64 = row.get(1)?;
        if !messages.is_empty() && bytes + size > max_bytes {
            break;
        }
        let encoded: String = row.get(0)?;
        messages.push(decode(&encoded)?);
        bytes += size;
    }
    Ok(Inbox { messages })
}

pub fn acknowledge(connection: &Connection, recipient: &str, ids: &[String]) -> Result<()> {
    let mut update = connection.prepare(
        "UPDATE messages SET envelope = NULL, size = 0
         WHERE id = ?1 AND recipient = ?2 AND envelope IS NOT NULL",
    )?;
    for id in ids {
        update.execute(params![id, recipient])?;
    }
    Ok(())
}

pub(crate) fn encode(value: &impl Serialize) -> Result<String> {
    serde_json::to_string(value).map_err(RelayError::Serialization)
}

pub(crate) fn decode<T: DeserializeOwned>(value: &str) -> Result<T> {
    serde_json::from_str(value).map_err(RelayError::Serialization)
}
