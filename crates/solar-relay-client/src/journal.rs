use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use solar_relay_protocol::Envelope;
use std::{collections::HashSet, path::Path, time::Duration};

pub const FILE_MAX: usize = 10 * 1024 * 1024;
pub const CHUNK_MAX: usize = 1024 * 1024;
pub const TOTAL_MAX: usize = 20 * 1024 * 1024;
const INCOMING_MAX: usize = 128 * 1024 * 1024;
const OUTBOX_MAX: usize = 128 * 1024 * 1024;
const CHUNK_TTL: i64 = 60 * 60;

pub struct Journal(Connection);

pub enum Receipt {
    New,
    Uncertain,
    Complete,
}

pub struct Part<'a> {
    pub owner: &'a str,
    pub transfer_id: &'a str,
    pub index: u16,
    pub total: u16,
    pub name: &'a str,
    pub bytes: &'a [u8],
    pub now: i64,
}

impl Journal {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=FULL;
             CREATE TABLE IF NOT EXISTS relay_receipts (
                 id TEXT PRIMARY KEY, completed INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS relay_outbox (
                 id TEXT PRIMARY KEY, recipient TEXT NOT NULL, envelope BLOB NOT NULL
             );
             CREATE INDEX IF NOT EXISTS relay_outbox_recipient ON relay_outbox(recipient);
             CREATE TABLE IF NOT EXISTS relay_parts (
                 sender TEXT NOT NULL, transfer_id TEXT NOT NULL, part_index INTEGER NOT NULL,
                 total INTEGER NOT NULL, name TEXT NOT NULL, data BLOB NOT NULL, created_at INTEGER NOT NULL,
                 PRIMARY KEY(sender, transfer_id, part_index)
             );
             CREATE INDEX IF NOT EXISTS relay_parts_created ON relay_parts(created_at);",
        )?;
        Ok(Self(db))
    }

    pub fn receive(&self, envelope: &Envelope) -> Result<Receipt> {
        let inserted = self.0.execute(
            "INSERT OR IGNORE INTO relay_receipts (id, completed) VALUES (?1, 0)",
            [&envelope.id],
        )?;
        if inserted == 1 {
            return Ok(Receipt::New);
        }
        let completed: bool = self.0.query_row(
            "SELECT completed FROM relay_receipts WHERE id=?1",
            [&envelope.id],
            |row| row.get(0),
        )?;
        Ok(if completed {
            Receipt::Complete
        } else {
            Receipt::Uncertain
        })
    }

    pub fn complete(&mut self, id: &str, response: Option<&Envelope>) -> Result<()> {
        let tx = self.0.transaction()?;
        if let Some(response) = response {
            queue(&tx, response)?;
        }
        tx.execute("UPDATE relay_receipts SET completed=1 WHERE id=?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn enqueue(&mut self, envelopes: &[Envelope]) -> Result<()> {
        let tx = self.0.transaction()?;
        for envelope in envelopes {
            queue(&tx, envelope)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn has_pending(&self) -> Result<bool> {
        Ok(self
            .0
            .query_row("SELECT EXISTS(SELECT 1 FROM relay_outbox)", [], |row| {
                row.get(0)
            })?)
    }

    pub fn pending_after(&self, after: i64) -> Result<Option<(i64, Envelope)>> {
        let pending: Option<(i64, Vec<u8>)> = self
            .0
            .query_row(
                "SELECT item.rowid, item.envelope FROM relay_outbox item
                 WHERE item.rowid > ?1 AND NOT EXISTS (
                     SELECT 1 FROM relay_outbox older
                     WHERE older.recipient=item.recipient AND older.rowid<item.rowid
                 ) ORDER BY item.rowid LIMIT 1",
                [after],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        pending
            .map(|(rowid, bytes)| Ok((rowid, serde_json::from_slice(&bytes)?)))
            .transpose()
    }

    pub fn sent(&self, id: &str) -> Result<()> {
        self.0
            .execute("DELETE FROM relay_outbox WHERE id=?1", [id])?;
        Ok(())
    }

    pub fn remove_expired(&self, now: i64) -> Result<()> {
        self.0.execute(
            "DELETE FROM relay_parts WHERE created_at < ?1",
            [now - CHUNK_TTL],
        )?;
        Ok(())
    }

    pub fn write_part(&mut self, part: Part<'_>) -> Result<()> {
        ensure!(
            uuid::Uuid::parse_str(part.transfer_id).is_ok()
                && part.total > 0
                && usize::from(part.total) <= FILE_MAX / CHUNK_MAX
                && part.index < part.total
                && !part.name.is_empty()
                && part.name.len() <= 255
                && !part.name.chars().any(char::is_control)
                && !part.name.contains(['/', '\\'])
                && !matches!(part.name, "." | "..")
                && !part.bytes.is_empty()
                && part.bytes.len() <= CHUNK_MAX,
            "Invalid attachment part"
        );
        let tx = self.0.transaction()?;
        let existing: Option<(u16, String)> = tx
            .query_row(
                "SELECT total, name FROM relay_parts WHERE sender=?1 AND transfer_id=?2 LIMIT 1",
                params![part.owner, part.transfer_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((total, name)) = existing {
            ensure!(
                total == part.total && name == part.name,
                "Attachment transfer metadata differs between parts"
            );
        }
        let duplicate: Option<Vec<u8>> = tx
            .query_row(
                "SELECT data FROM relay_parts WHERE sender=?1 AND transfer_id=?2 AND part_index=?3",
                params![part.owner, part.transfer_id, part.index],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(duplicate) = duplicate {
            ensure!(
                duplicate == part.bytes,
                "A repeated attachment part has different data"
            );
            return Ok(());
        }
        let used: usize = tx.query_row(
            "SELECT COALESCE(SUM(length(data)),0) FROM relay_parts",
            [],
            |row| row.get(0),
        )?;
        ensure!(
            used.saturating_add(part.bytes.len()) <= INCOMING_MAX,
            "Pending attachments exceed this Sprite's storage limit"
        );
        tx.execute(
            "INSERT INTO relay_parts(sender,transfer_id,part_index,total,name,data,created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                part.owner,
                part.transfer_id,
                part.index,
                part.total,
                part.name,
                part.bytes,
                part.now
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn read_files(
        &self,
        sender: &str,
        transfers: &[String],
        mut budget: usize,
    ) -> Result<Vec<(String, Vec<u8>)>> {
        ensure!(
            transfers.iter().collect::<HashSet<_>>().len() == transfers.len(),
            "Repeated attachment transfer"
        );
        let mut statement = self.0.prepare(
            "SELECT part_index,total,name,data FROM relay_parts
             WHERE sender=?1 AND transfer_id=?2 ORDER BY part_index",
        )?;
        let mut result = Vec::new();
        for transfer in transfers {
            let mut rows = statement.query(params![sender, transfer])?;
            let mut bytes = Vec::new();
            let mut filename = None;
            let mut total = 0;
            let mut count = 0;
            while let Some(row) = rows.next()? {
                let index: u16 = row.get(0)?;
                let expected: u16 = row.get(1)?;
                let name: String = row.get(2)?;
                let chunk: Vec<u8> = row.get(3)?;
                ensure!(index == count, "An attachment transfer is missing a part");
                if filename.is_none() {
                    filename = Some(name);
                    total = expected;
                }
                ensure!(
                    bytes.len().saturating_add(chunk.len()) <= FILE_MAX,
                    "An attachment exceeds 10 MiB"
                );
                budget = budget
                    .checked_sub(chunk.len())
                    .context("Attachments total more than 20 MiB")?;
                bytes.extend_from_slice(&chunk);
                count += 1;
            }
            ensure!(
                count > 0 && count == total,
                "An attachment transfer is incomplete or expired"
            );
            result.push((filename.context("Attachment has no file name")?, bytes));
        }
        Ok(result)
    }

    pub fn delete_files(&mut self, sender: &str, transfers: &[String]) -> Result<()> {
        let tx = self.0.transaction()?;
        for id in transfers {
            tx.execute(
                "DELETE FROM relay_parts WHERE sender=?1 AND transfer_id=?2",
                params![sender, id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

fn queue(tx: &Transaction<'_>, response: &Envelope) -> Result<()> {
    let bytes = serde_json::to_vec(response)?;
    let used: usize = tx.query_row(
        "SELECT COALESCE(SUM(length(envelope)),0) FROM relay_outbox",
        [],
        |row| row.get(0),
    )?;
    ensure!(
        used.saturating_add(bytes.len()) <= OUTBOX_MAX,
        "The encrypted delivery queue is full"
    );
    tx.execute(
        "INSERT OR IGNORE INTO relay_outbox (id, recipient, envelope) VALUES (?1, ?2, ?3)",
        params![response.id, response.to, bytes],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope(id: &str) -> Envelope {
        Envelope {
            id: id.to_owned(),
            from: "fixture-sender".into(),
            to: "fixture-recipient".into(),
            ciphertext: "fixture-ciphertext".into(),
            signature: "fixture-signature".into(),
        }
    }

    #[test]
    fn interrupted_command_cannot_be_replayed_and_response_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite3");
        let request = envelope("request");
        let reply = envelope("reply");
        {
            let journal = Journal::open(&path).unwrap();
            assert!(matches!(journal.receive(&request).unwrap(), Receipt::New));
        }
        {
            let mut journal = Journal::open(&path).unwrap();
            assert!(matches!(
                journal.receive(&request).unwrap(),
                Receipt::Uncertain
            ));
            journal.complete(&request.id, Some(&reply)).unwrap();
        }
        let journal = Journal::open(&path).unwrap();
        assert!(matches!(
            journal.receive(&request).unwrap(),
            Receipt::Complete
        ));
        assert_eq!(journal.pending_after(0).unwrap().unwrap().1, reply);
        journal.sent(&reply.id).unwrap();
        assert!(journal.pending_after(0).unwrap().is_none());
    }

    #[test]
    fn attachment_parts_are_scoped_to_the_authenticated_sender() {
        let dir = tempfile::tempdir().unwrap();
        let mut journal = Journal::open(&dir.path().join("journal.sqlite3")).unwrap();
        let transfer = uuid::Uuid::new_v4().to_string();
        for (index, bytes) in [(1, &b"right"[..]), (0, &b"left "[..])] {
            journal
                .write_part(Part {
                    owner: "owning-client",
                    transfer_id: &transfer,
                    index,
                    total: 2,
                    name: "note.txt",
                    bytes,
                    now: 1,
                })
                .unwrap();
        }
        let transfers = [transfer];
        assert!(journal.read_files("other-client", &transfers, 100).is_err());
        assert!(journal.read_files("owning-client", &transfers, 5).is_err());
        assert_eq!(
            journal
                .read_files("owning-client", &transfers, 100)
                .unwrap(),
            vec![("note.txt".to_string(), b"left right".to_vec())],
        );
    }
}
