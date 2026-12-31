//! Host-local vault. Paired clients manage only Orbit-scoped entries. Tools resolve
//! names after access checks and never serialize the resolved values.

use crate::engine::Engine;
use crate::relay_vault::VaultGrant;
use base64::{Engine as _, engine::general_purpose};
use cap_std::fs::{Dir, OpenOptions};
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
pub(crate) use solar_relay_protocol::SecretKind as VaultKind;
use solar_relay_protocol::{SecretChange, SecretContent};
use std::{
    collections::BTreeSet,
    io::{ErrorKind, Read, Write},
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use zeroize::{Zeroize, Zeroizing};

pub(crate) const VAULT_DIRECTORY: &str = "vault";
const VAULT_DATABASE: &str = "vault.sqlite";
const KEY_FILE: &str = "master.key";
const MAX_TEXT: usize = 64 * 1024;
const MAX_FILE: usize = 2 * 1024 * 1024;
const MAX_ENTRIES: usize = 128;
const MAX_BINDINGS: usize = 8;
const STORAGE_ERROR: &str = "Solar could not access its local secrets vault.";
const INVALID_RECORD: &str = "A saved entry in Solar's secrets vault is invalid.";
const UNAVAILABLE: &str = "That vault reference is unavailable for this Orbit.";
const CHANGED: &str =
    "This secret changed or is no longer available. Refresh Secrets and try again.";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct VaultEntry {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) kind: VaultKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) file_name: Option<String>,
    // Sprite-era vault rows stored the same grants as `spriteIds`.
    #[serde(alias = "spriteIds")]
    pub(crate) orbit_ids: Vec<String>,
}

impl VaultEntry {
    fn allows(&self, participants: &[String]) -> bool {
        !participants.is_empty()
            && participants
                .iter()
                .all(|id| self.orbit_ids.iter().any(|granted| granted == id))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct VaultDraft {
    id: Option<String>,
    name: String,
    kind: VaultKind,
    file_name: Option<String>,
    orbit_ids: Vec<String>,
    value: Option<Zeroizing<String>>,
    data_base64: Option<Zeroizing<String>>,
}

pub(crate) struct ResolvedVaultSecret {
    pub(crate) name: String,
    pub(crate) secret: VaultSecret,
}

pub(crate) enum VaultSecret {
    Text(Zeroizing<String>),
    File(Zeroizing<Vec<u8>>),
}

struct SealedEntry {
    entry: VaultEntry,
    nonce: [u8; 24],
    ciphertext: Vec<u8>,
}

impl SealedEntry {
    fn reveal(&self, key: &XChaCha20Poly1305) -> Result<Zeroizing<Vec<u8>>, String> {
        decrypt_entry(key, &self.nonce, &self.ciphertext, &self.entry)
    }
}

// Every persisted change seals the entry with a fresh random nonce.
// Hash that nonce to produce a revision independent of the plaintext.
fn revision(nonce: &[u8; 24]) -> String {
    general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(nonce))
}

#[derive(Clone, Copy)]
struct RemoteEdit<'a> {
    orbit_id: &'a str,
    revision: &'a str,
}

impl RemoteEdit<'_> {
    fn check(self, entry: &VaultEntry, nonce: &[u8; 24]) -> Result<(), String> {
        if entry.orbit_ids.as_slice() != [self.orbit_id] || revision(nonce) != self.revision {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}

pub(crate) struct SecretVault {
    directory: Dir,
    database: Mutex<Connection>,
    pub(crate) tool_gate: tokio::sync::RwLock<()>,
    mutations: Mutex<()>,
}

impl SecretVault {
    pub(crate) fn open(data_dir: &Path) -> Result<Self, String> {
        // SQLite's Unix VFS rejects symlinks anywhere in a NOFOLLOW path.
        // Resolve OS aliases such as macOS's /var before appending the vault
        // directory, which must itself still pass the no-symlink checks.
        #[cfg(unix)]
        let data_dir = data_dir
            .canonicalize()
            .map_err(|_| STORAGE_ERROR.to_owned())?;
        let path = data_dir.join(VAULT_DIRECTORY);
        crate::profile_config::secure_directory(&path).map_err(|_| STORAGE_ERROR.to_owned())?;
        #[cfg(unix)]
        let directory = {
            use std::os::unix::fs::OpenOptionsExt;
            let file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(&path)
                .map_err(|_| STORAGE_ERROR.to_owned())?;
            Dir::from_std_file(file)
        };
        #[cfg(not(unix))]
        let directory = Dir::open_ambient_dir(&path, cap_std::ambient_authority())
            .map_err(|_| STORAGE_ERROR.to_owned())?;
        cleanup_mounts(&directory);

        let db_path = path.join(VAULT_DATABASE);
        crate::profile_config::secure_file(&db_path).map_err(|_| STORAGE_ERROR.to_owned())?;
        let database = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(|_| STORAGE_ERROR.to_owned())?;
        crate::profile_config::secure_file(&db_path).map_err(|_| STORAGE_ERROR.to_owned())?;
        database
            .busy_timeout(Duration::from_secs(5))
            .and_then(|_| {
                database.execute_batch(
                    "PRAGMA journal_mode=DELETE;
                     PRAGMA secure_delete=ON;
                     CREATE TABLE IF NOT EXISTS vault_entries (
                         id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, metadata TEXT NOT NULL,
                         nonce BLOB NOT NULL CHECK(length(nonce)=24), ciphertext BLOB NOT NULL
                     ) STRICT;
                     CREATE TABLE IF NOT EXISTS vault_quarantine (
                         id TEXT PRIMARY KEY, name TEXT NOT NULL, metadata TEXT NOT NULL,
                         nonce BLOB NOT NULL CHECK(length(nonce)=24), ciphertext BLOB NOT NULL,
                         reason TEXT NOT NULL
                     ) STRICT;",
                )
            })
            .map_err(|_| STORAGE_ERROR.to_owned())?;
        let vault = Self {
            directory,
            database: Mutex::new(database),
            tool_gate: tokio::sync::RwLock::new(()),
            mutations: Mutex::new(()),
        };
        vault.migrate_legacy_entries()?;
        Ok(vault)
    }

    fn metadata(&self) -> Result<Vec<(VaultEntry, [u8; 24])>, String> {
        let mut database = self.database.lock().map_err(|_| STORAGE_ERROR.to_owned())?;
        let rows = load_vault_rows(&database)?;
        let mut entries = Vec::with_capacity(rows.len());
        let mut skipped = Vec::new();
        for row in rows {
            match parse_row_entry(&row) {
                Ok(entry) => entries.push((entry, row.nonce)),
                Err(_) => skipped.push(row),
            }
        }
        if !skipped.is_empty() {
            quarantine_rows(&mut database, &skipped, "invalid metadata")?;
        }
        Ok(entries)
    }

    pub(crate) fn list(&self) -> Result<Vec<VaultEntry>, String> {
        Ok(self
            .metadata()?
            .into_iter()
            .map(|(entry, _)| entry)
            .collect())
    }

    pub(crate) fn relay_references(
        &self,
        orbit_id: &str,
    ) -> Result<Vec<(VaultEntry, Option<String>)>, String> {
        Ok(self
            .metadata()?
            .into_iter()
            .filter(|(entry, _)| entry.orbit_ids.iter().any(|id| id == orbit_id))
            .map(|(entry, nonce)| {
                let revision = (entry.orbit_ids.len() == 1).then(|| revision(&nonce));
                (entry, revision)
            })
            .collect())
    }

    pub(crate) fn available_for(&self, participants: &[String]) -> Result<Vec<VaultEntry>, String> {
        if participants.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self
            .list()?
            .into_iter()
            .filter(|entry| entry.allows(participants))
            .collect())
    }

    pub(crate) fn resolve(
        &self,
        participants: &[String],
        names: &[String],
    ) -> Result<Vec<ResolvedVaultSecret>, String> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        if participants.is_empty() || names.len() > MAX_BINDINGS {
            return Err(UNAVAILABLE.into());
        }
        let mut database = self.database.lock().map_err(|_| STORAGE_ERROR.to_owned())?;
        // A read transaction snapshots all grants when one command binds several entries.
        let transaction = database
            .transaction()
            .map_err(|_| STORAGE_ERROR.to_owned())?;
        let mut selected = BTreeSet::new();
        let mut records = Vec::with_capacity(names.len());
        for name in names {
            let name = normalize_name(name).map_err(|_| UNAVAILABLE.to_owned())?;
            if !selected.insert(name.clone()) {
                return Err("Use each vault reference only once per command.".into());
            }
            let Some(record) = find_entry(&transaction, "name", &name)? else {
                return Err(UNAVAILABLE.into());
            };
            if !record.entry.allows(participants) {
                return Err(UNAVAILABLE.into());
            }
            records.push(record);
        }
        let cipher = self.cipher(false)?;
        records
            .into_iter()
            .map(|record| {
                let bytes = record.reveal(&cipher)?;
                let secret = match record.entry.kind {
                    VaultKind::Text | VaultKind::Password => VaultSecret::Text(Zeroizing::new(
                        std::str::from_utf8(&bytes)
                            .map_err(|_| INVALID_RECORD.to_owned())?
                            .to_owned(),
                    )),
                    VaultKind::File => VaultSecret::File(bytes),
                    VaultKind::Otp => VaultSecret::Text(crate::otp::code(
                        std::str::from_utf8(&bytes).map_err(|_| INVALID_RECORD.to_owned())?,
                    )?),
                };
                Ok(ResolvedVaultSecret {
                    name: record.entry.name,
                    secret,
                })
            })
            .collect()
    }

    /// Match the card's type and (when remote) exclusive grant and revision
    /// against the very same record that will be decrypted.
    fn read_checked(
        &self,
        id: &str,
        kind: VaultKind,
        edit: Option<RemoteEdit<'_>>,
    ) -> Result<(VaultEntry, Zeroizing<Vec<u8>>), String> {
        let database = self.database.lock().map_err(|_| STORAGE_ERROR.to_owned())?;
        let record = find_entry(&database, "id", id)?.ok_or(CHANGED)?;
        if let Some(edit) = edit {
            edit.check(&record.entry, &record.nonce)?;
        }
        if record.entry.kind != kind {
            return Err(CHANGED.into());
        }
        let bytes = record.reveal(&self.cipher(false)?)?;
        Ok((record.entry, bytes))
    }

    fn read_text(
        &self,
        id: &str,
        kind: VaultKind,
        edit: Option<RemoteEdit<'_>>,
    ) -> Result<String, String> {
        if !matches!(kind, VaultKind::Text | VaultKind::Password) {
            return Err(CHANGED.into());
        }
        let (_, bytes) = self.read_checked(id, kind, edit)?;
        std::str::from_utf8(&bytes)
            .map(str::to_owned)
            .map_err(|_| INVALID_RECORD.to_owned())
    }

    fn read_file(
        &self,
        id: &str,
        edit: Option<RemoteEdit<'_>>,
    ) -> Result<(String, Zeroizing<Vec<u8>>), String> {
        let (entry, bytes) = self.read_checked(id, VaultKind::File, edit)?;
        Ok((entry.file_name.ok_or(INVALID_RECORD)?, bytes))
    }

    fn otp_code(
        &self,
        id: &str,
        edit: Option<RemoteEdit<'_>>,
    ) -> Result<Zeroizing<String>, String> {
        let (_, bytes) = self.read_checked(id, VaultKind::Otp, edit)?;
        crate::otp::code(std::str::from_utf8(&bytes).map_err(|_| INVALID_RECORD.to_owned())?)
    }

    #[cfg(test)]
    fn save(&self, draft: VaultDraft) -> Result<(VaultEntry, Vec<String>), String> {
        self.save_checked(draft, None, |_, _| Ok(()))
    }
}

#[cfg(test)]
impl crate::engine::Engine {
    pub(crate) fn save_test_text_secret(&self, name: &str, value: &str, orbit_id: &str) {
        self.vault
            .save(VaultDraft {
                id: None,
                name: name.into(),
                kind: VaultKind::Text,
                file_name: None,
                orbit_ids: vec![orbit_id.into()],
                value: Some(Zeroizing::new(value.into())),
                data_base64: None,
            })
            .unwrap();
    }
}

impl SecretVault {
    fn save_checked<T>(
        &self,
        mut draft: VaultDraft,
        edit: Option<RemoteEdit<'_>>,
        before_write: impl FnOnce(&[String], bool) -> Result<T, String>,
    ) -> Result<(VaultEntry, Vec<String>), String> {
        let name = normalize_name(&draft.name)?;
        draft.orbit_ids.sort();
        draft.orbit_ids.dedup();
        if draft.orbit_ids.len() > MAX_ENTRIES {
            return Err("Choose up to 128 Orbits for a vault entry.".into());
        }
        draft
            .orbit_ids
            .iter()
            .try_for_each(|id| crate::engine::validate_id(id))?;
        let original = self.metadata()?;
        let prior = match &draft.id {
            Some(id) if valid_id(id) => {
                Some(original.iter().find(|(e, _)| e.id == *id).ok_or(CHANGED)?)
            }
            Some(_) => return Err("Invalid vault entry ID.".into()),
            None => None,
        };
        if let Some(edit) = edit {
            let (entry, nonce) = prior.ok_or(CHANGED)?;
            edit.check(entry, nonce)?;
            if entry.kind != draft.kind || draft.orbit_ids != entry.orbit_ids {
                return Err(CHANGED.into());
            }
        }
        if prior.is_none() && original.len() >= MAX_ENTRIES {
            return Err("Solar's secrets vault can hold up to 128 entries.".into());
        }
        if original
            .iter()
            .any(|(entry, _)| entry.name == name && Some(&entry.id) != draft.id.as_ref())
        {
            return Err("A vault entry already uses that name.".into());
        }
        let (file_name, replacement) = draft_payload(&draft, prior.map(|(entry, _)| entry))?;
        let entry = VaultEntry {
            id: draft.id.unwrap_or_else(crate::model::id),
            name,
            kind: draft.kind,
            file_name,
            orbit_ids: draft.orbit_ids,
        };
        if replacement.is_none() {
            if prior.is_none_or(|(old, _)| old.kind != entry.kind) {
                return Err("Enter a new value or file for this vault entry.".into());
            }
            if prior.is_some_and(|(old, _)| old == &entry) {
                return Ok((entry, Vec::new()));
            }
        }
        let affected = prior
            .into_iter()
            .flat_map(|(old, _)| &old.orbit_ids)
            .chain(&entry.orbit_ids)
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();

        // Validate the entire draft before interrupting any running tools. Don't
        // hold SQLite while waiting for the tools that read this same vault.
        let _guard = before_write(&affected, original.is_empty())?;
        let mut database = self.database.lock().map_err(|_| STORAGE_ERROR.to_owned())?;
        let transaction = database
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| STORAGE_ERROR.to_owned())?;
        let current = find_entry(&transaction, "id", &entry.id)?;
        if current.as_ref().map(|r| (&r.entry, r.nonce)) != prior.map(|(e, n)| (e, *n)) {
            return Err(CHANGED.into());
        }
        let count: usize = transaction
            .query_row("SELECT count(*) FROM vault_entries", [], |row| row.get(0))
            .map_err(|_| STORAGE_ERROR.to_owned())?;
        if count != original.len() {
            return Err(CHANGED.into());
        }
        let cipher = self.cipher(count == 0)?;
        let plaintext = match replacement {
            Some(bytes) => bytes,
            None => current.ok_or(CHANGED)?.reveal(&cipher)?,
        };
        let nonce = random_bytes::<24>()?;
        let ciphertext = cipher
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    aad: &associated_data(&entry)?,
                    msg: &plaintext,
                },
            )
            .map_err(|_| STORAGE_ERROR.to_owned())?;
        let metadata = serde_json::to_string(&entry).map_err(|_| STORAGE_ERROR.to_owned())?;
        transaction
            .execute(
                "INSERT INTO vault_entries(id,name,metadata,nonce,ciphertext) VALUES(?1,?2,?3,?4,?5)
                 ON CONFLICT(id) DO UPDATE SET name=excluded.name,metadata=excluded.metadata,
                    nonce=excluded.nonce,ciphertext=excluded.ciphertext",
                params![entry.id, entry.name, metadata, nonce.as_slice(), ciphertext],
            )
            .map_err(|_| STORAGE_ERROR.to_owned())?;
        transaction.commit().map_err(|_| STORAGE_ERROR.to_owned())?;
        Ok((entry, affected))
    }

    #[cfg(test)]
    fn delete(&self, id: &str) -> Result<Vec<String>, String> {
        self.delete_checked(id, None, |_| Ok(()))
    }

    fn delete_checked<T>(
        &self,
        id: &str,
        edit: Option<RemoteEdit<'_>>,
        before_write: impl FnOnce(&[String]) -> Result<T, String>,
    ) -> Result<Vec<String>, String> {
        if !valid_id(id) {
            return Err("Invalid vault entry ID.".into());
        }
        let Some((entry, nonce)) = self
            .metadata()?
            .into_iter()
            .find(|(entry, _)| entry.id == id)
        else {
            return if edit.is_some() {
                Err(CHANGED.into())
            } else {
                Ok(Vec::new())
            };
        };
        if let Some(edit) = edit {
            edit.check(&entry, &nonce)?;
        }
        let _guard = before_write(&entry.orbit_ids)?;
        let database = self.database.lock().map_err(|_| STORAGE_ERROR.to_owned())?;
        let removed = database
            .execute(
                "DELETE FROM vault_entries WHERE id=?1 AND nonce=?2",
                params![id, nonce.as_slice()],
            )
            .map_err(|_| STORAGE_ERROR.to_owned())?;
        if removed == 0 {
            return Err(CHANGED.into());
        }
        Ok(entry.orbit_ids)
    }

    pub(crate) fn redactor(&self) -> Result<VaultRedactor, String> {
        let database = self.database.lock().map_err(|_| STORAGE_ERROR.to_owned())?;
        let rows = load_vault_rows(&database)?;
        let mut values = Vec::new();
        if !rows.is_empty() {
            let cipher = self.cipher(false)?;
            for row in rows {
                match parse_row_entry(&row).and_then(|entry| {
                    decrypt_entry(&cipher, &row.nonce, &row.ciphertext, &entry)
                        .map(|bytes| (entry, bytes))
                }) {
                    Ok((entry, bytes)) => {
                        if entry.kind == VaultKind::Otp {
                            let Ok(seed) = std::str::from_utf8(&bytes) else {
                                report_skipped_entry(&row.id, "unreadable entry");
                                continue;
                            };
                            values.extend(
                                crate::otp::redactions(seed)
                                    .into_iter()
                                    .map(|code| Zeroizing::new(code.as_bytes().to_vec())),
                            );
                        }
                        values.push(bytes);
                    }
                    Err(_) => report_skipped_entry(&row.id, "unreadable entry"),
                }
            }
        }
        // If one credential is a substring of another, scrub the longer one first.
        values.sort_by_key(|value| std::cmp::Reverse(value.len()));
        Ok(VaultRedactor { values })
    }

    fn cipher(&self, create: bool) -> Result<XChaCha20Poly1305, String> {
        let key = match self.load_key()? {
            Some(key) => key,
            None if create => self.create_key()?,
            None => return Err("Solar's local vault key is unavailable.".into()),
        };
        XChaCha20Poly1305::new_from_slice(&key[..]).map_err(|_| STORAGE_ERROR.to_owned())
    }

    fn load_key(&self) -> Result<Option<Zeroizing<[u8; 32]>>, String> {
        let metadata = match self.directory.symlink_metadata(KEY_FILE) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(STORAGE_ERROR.into()),
        };
        if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() != 32 {
            return Err("Solar's local vault key is invalid.".into());
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let mut file = self
            .directory
            .open_with(KEY_FILE, &options)
            .map_err(|_| STORAGE_ERROR.to_owned())?;
        let metadata = file.metadata().map_err(|_| STORAGE_ERROR.to_owned())?;
        if !metadata.is_file() || metadata.len() != 32 {
            return Err("Solar's local vault key is invalid.".into());
        }
        #[cfg(unix)]
        {
            use cap_std::fs::PermissionsExt;
            file.set_permissions(cap_std::fs::Permissions::from_mode(0o600))
                .map_err(|_| STORAGE_ERROR.to_owned())?;
        }
        let mut key = Zeroizing::new([0u8; 32]);
        file.read_exact(&mut key[..])
            .map_err(|_| STORAGE_ERROR.to_owned())?;
        Ok(Some(key))
    }

    fn create_key(&self) -> Result<Zeroizing<[u8; 32]>, String> {
        let mut key = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut key[..])
            .map_err(|_| "Solar could not generate a local vault key.".to_owned())?;
        let temporary = format!(".master-key-{}.tmp", crate::model::id());
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let publish = (|| {
            let mut file = self.directory.open_with(&temporary, &options)?;
            file.write_all(&key[..])?;
            file.sync_all()?;
            self.directory
                .hard_link(&temporary, &self.directory, KEY_FILE)
        })();
        let _ = self.directory.remove_file(&temporary);
        match publish {
            Ok(()) => {
                #[cfg(unix)]
                if let Err(error) = self
                    .directory
                    .try_clone()
                    .and_then(|directory| directory.into_std_file().sync_all())
                    && !matches!(error.raw_os_error(), Some(libc::EINVAL | libc::ENOTSUP))
                {
                    return Err(STORAGE_ERROR.into());
                }
                Ok(key)
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => self
                .load_key()?
                .ok_or_else(|| "Solar's local vault key is unavailable.".into()),
            Err(_) => Err(STORAGE_ERROR.into()),
        }
    }
}

fn cleanup_mounts(directory: &Dir) {
    let Ok(entries) = directory.entries() else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let Some((pid, id)) = name
            .to_str()
            .and_then(|name| name.strip_prefix("run-"))
            .and_then(|name| name.split_once('-'))
        else {
            continue;
        };
        let Ok(pid) = pid.parse::<u32>() else {
            continue;
        };
        if pid == 0 || pid == std::process::id() || !valid_id(id) {
            continue;
        }
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) || !mount_is_abandoned(&entry, pid) {
            continue;
        }
        // No symlink is accepted as a mount directory. The capability-rooted
        // removal also avoids walking symlinks within a stale mount.
        let _ = directory.remove_dir_all(&name);
    }
}

#[cfg(unix)]
fn mount_is_abandoned(_: &cap_std::fs::DirEntry, pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // Signal zero only tests for an existing process. EPERM means it may be alive.
    (unsafe { libc::kill(pid, 0) }) == -1
        && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(not(unix))]
fn mount_is_abandoned(entry: &cap_std::fs::DirEntry, _: u32) -> bool {
    entry
        .metadata()
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| modified.into_std().elapsed().ok())
        .is_some_and(|age| age > Duration::from_secs(24 * 60 * 60))
}

fn valid_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|value| value.to_string() == id)
}

fn normalize_name(name: &str) -> Result<String, String> {
    let name = name.trim().to_ascii_uppercase();
    if name.len() > 48
        || !name.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
    {
        return Err(
            "Use a name of up to 48 letters, numbers, or underscores, starting with a letter."
                .into(),
        );
    }
    Ok(name)
}

fn random_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut output = [0; N];
    getrandom::fill(&mut output)
        .map_err(|_| "Solar could not generate secure vault data.".to_owned())?;
    Ok(output)
}

fn associated_data(entry: &VaultEntry) -> Result<Vec<u8>, String> {
    let mut bytes = b"Solar secrets vault v1\0".to_vec();
    serde_json::to_writer(&mut bytes, entry).map_err(|_| INVALID_RECORD.to_owned())?;
    Ok(bytes)
}

// Sprite-era seals authenticated the same fields with `spriteIds` in the JSON AAD.
// AAD is rebuilt from the deserialized entry, so accepting the alias is not enough.
fn legacy_associated_data(entry: &VaultEntry) -> Result<Vec<u8>, String> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct LegacyVaultEntry<'a> {
        id: &'a str,
        name: &'a str,
        kind: VaultKind,
        #[serde(skip_serializing_if = "Option::is_none")]
        file_name: Option<&'a str>,
        sprite_ids: &'a [String],
    }

    let mut bytes = b"Solar secrets vault v1\0".to_vec();
    serde_json::to_writer(
        &mut bytes,
        &LegacyVaultEntry {
            id: &entry.id,
            name: &entry.name,
            kind: entry.kind,
            file_name: entry.file_name.as_deref(),
            sprite_ids: &entry.orbit_ids,
        },
    )
    .map_err(|_| INVALID_RECORD.to_owned())?;
    Ok(bytes)
}

fn decrypt_aad(
    key: &XChaCha20Poly1305,
    nonce: &[u8; 24],
    ciphertext: &[u8],
    aad: &[u8],
) -> Result<Zeroizing<Vec<u8>>, String> {
    let plaintext = key
        .decrypt(
            &XNonce::from(*nonce),
            Payload {
                aad,
                msg: ciphertext,
            },
        )
        .map_err(|_| INVALID_RECORD.to_owned())?;
    Ok(Zeroizing::new(plaintext))
}

fn decrypt_entry(
    key: &XChaCha20Poly1305,
    nonce: &[u8; 24],
    ciphertext: &[u8],
    entry: &VaultEntry,
) -> Result<Zeroizing<Vec<u8>>, String> {
    match decrypt_aad(key, nonce, ciphertext, &associated_data(entry)?) {
        Ok(plaintext) => Ok(plaintext),
        Err(_) => decrypt_aad(key, nonce, ciphertext, &legacy_associated_data(entry)?),
    }
}

fn parse_entry(id: &str, name: &str, metadata: &str) -> Result<VaultEntry, String> {
    let entry: VaultEntry =
        serde_json::from_str(metadata).map_err(|_| INVALID_RECORD.to_owned())?;
    if entry.id != id || entry.name != name {
        return Err(INVALID_RECORD.into());
    }
    Ok(entry)
}

struct VaultRow {
    id: String,
    name: String,
    metadata: String,
    nonce: [u8; 24],
    ciphertext: Vec<u8>,
}

fn parse_row_entry(row: &VaultRow) -> Result<VaultEntry, String> {
    if row.ciphertext.len() > MAX_FILE + 16 {
        return Err(INVALID_RECORD.into());
    }
    parse_entry(&row.id, &row.name, &row.metadata)
}

fn load_vault_rows(database: &Connection) -> Result<Vec<VaultRow>, String> {
    let mut statement = database
        .prepare("SELECT id,name,metadata,nonce,ciphertext FROM vault_entries ORDER BY name")
        .map_err(|_| STORAGE_ERROR.to_owned())?;
    let rows = statement
        .query_map([], |row| {
            let nonce: Vec<u8> = row.get(3)?;
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                nonce,
                row.get::<_, Vec<u8>>(4)?,
            ))
        })
        .map_err(|_| STORAGE_ERROR.to_owned())?;
    let mut loaded = Vec::new();
    for row in rows {
        let (id, name, metadata, nonce, ciphertext) = row.map_err(|_| STORAGE_ERROR.to_owned())?;
        let Ok(nonce) = nonce.try_into() else {
            report_skipped_entry(&id, "invalid metadata");
            continue;
        };
        loaded.push(VaultRow {
            id,
            name,
            metadata,
            nonce,
            ciphertext,
        });
    }
    Ok(loaded)
}

fn report_skipped_entry(id: &str, reason: &str) {
    eprintln!("Solar skipped an unreadable secrets vault entry {id}: {reason}");
}

fn quarantine_rows(
    database: &mut Connection,
    rows: &[VaultRow],
    reason: &str,
) -> Result<(), String> {
    if rows.is_empty() {
        return Ok(());
    }
    let transaction = database
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| STORAGE_ERROR.to_owned())?;
    for row in rows {
        report_skipped_entry(&row.id, reason);
        transaction
            .execute(
                "INSERT INTO vault_quarantine(id,name,metadata,nonce,ciphertext,reason)
                 VALUES(?1,?2,?3,?4,?5,?6)
                 ON CONFLICT(id) DO UPDATE SET name=excluded.name,metadata=excluded.metadata,
                    nonce=excluded.nonce,ciphertext=excluded.ciphertext,reason=excluded.reason",
                params![
                    row.id,
                    row.name,
                    row.metadata,
                    row.nonce.as_slice(),
                    row.ciphertext,
                    reason
                ],
            )
            .map_err(|_| STORAGE_ERROR.to_owned())?;
        transaction
            .execute("DELETE FROM vault_entries WHERE id=?1", [&row.id])
            .map_err(|_| STORAGE_ERROR.to_owned())?;
    }
    transaction.commit().map_err(|_| STORAGE_ERROR.to_owned())
}

fn canonical_metadata(entry: &VaultEntry) -> Result<String, String> {
    serde_json::to_string(entry).map_err(|_| STORAGE_ERROR.to_owned())
}

impl SecretVault {
    fn migrate_legacy_entries(&self) -> Result<(), String> {
        let mut database = self.database.lock().map_err(|_| STORAGE_ERROR.to_owned())?;
        let transaction = database
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| STORAGE_ERROR.to_owned())?;
        let rows = load_vault_rows(&transaction)?;
        if rows.is_empty() {
            return transaction.commit().map_err(|_| STORAGE_ERROR.to_owned());
        }

        let cipher = match self.load_key()? {
            Some(key) => Some(
                XChaCha20Poly1305::new_from_slice(&key[..])
                    .map_err(|_| STORAGE_ERROR.to_owned())?,
            ),
            None => None,
        };

        let mut quarantine = Vec::new();
        let mut unread = Vec::new();
        let mut readable = 0usize;
        for row in rows {
            let entry = match parse_row_entry(&row) {
                Ok(entry) => entry,
                Err(_) => {
                    quarantine.push((row, "invalid metadata"));
                    continue;
                }
            };
            let canonical = canonical_metadata(&entry)?;
            let Some(cipher) = cipher.as_ref() else {
                continue;
            };
            let current_aad = associated_data(&entry)?;
            if decrypt_aad(cipher, &row.nonce, &row.ciphertext, &current_aad).is_ok() {
                readable += 1;
                if row.metadata != canonical {
                    transaction
                        .execute(
                            "UPDATE vault_entries SET metadata=?1 WHERE id=?2",
                            params![canonical, row.id],
                        )
                        .map_err(|_| STORAGE_ERROR.to_owned())?;
                }
                continue;
            }
            let Ok(plaintext) = decrypt_aad(
                cipher,
                &row.nonce,
                &row.ciphertext,
                &legacy_associated_data(&entry)?,
            ) else {
                unread.push(row);
                continue;
            };
            readable += 1;
            let nonce = random_bytes::<24>()?;
            let ciphertext = cipher
                .encrypt(
                    &XNonce::from(nonce),
                    Payload {
                        aad: &current_aad,
                        msg: &plaintext,
                    },
                )
                .map_err(|_| STORAGE_ERROR.to_owned())?;
            transaction
                .execute(
                    "UPDATE vault_entries SET metadata=?1,nonce=?2,ciphertext=?3 WHERE id=?4",
                    params![canonical, nonce.as_slice(), ciphertext, row.id],
                )
                .map_err(|_| STORAGE_ERROR.to_owned())?;
        }
        // A missing or replaced master key makes every row fail authentication.
        // Keep those rows so a restored key can still recover them.
        if readable > 0 {
            for row in unread {
                quarantine.push((row, "unreadable entry"));
            }
        } else {
            for row in unread {
                report_skipped_entry(&row.id, "unreadable entry");
            }
        }
        for (row, reason) in &quarantine {
            report_skipped_entry(&row.id, reason);
            transaction
                .execute(
                    "INSERT INTO vault_quarantine(id,name,metadata,nonce,ciphertext,reason)
                     VALUES(?1,?2,?3,?4,?5,?6)
                     ON CONFLICT(id) DO UPDATE SET name=excluded.name,metadata=excluded.metadata,
                        nonce=excluded.nonce,ciphertext=excluded.ciphertext,reason=excluded.reason",
                    params![
                        row.id,
                        row.name,
                        row.metadata,
                        row.nonce.as_slice(),
                        row.ciphertext,
                        reason
                    ],
                )
                .map_err(|_| STORAGE_ERROR.to_owned())?;
            transaction
                .execute("DELETE FROM vault_entries WHERE id=?1", [&row.id])
                .map_err(|_| STORAGE_ERROR.to_owned())?;
        }
        transaction.commit().map_err(|_| STORAGE_ERROR.to_owned())
    }
}

fn read_sealed_entry(row: &rusqlite::Row<'_>) -> Result<SealedEntry, String> {
    let id: String = row.get(0).map_err(|_| INVALID_RECORD.to_owned())?;
    let name: String = row.get(1).map_err(|_| INVALID_RECORD.to_owned())?;
    let metadata: String = row.get(2).map_err(|_| INVALID_RECORD.to_owned())?;
    let nonce: Vec<u8> = row.get(3).map_err(|_| INVALID_RECORD.to_owned())?;
    let ciphertext: Vec<u8> = row.get(4).map_err(|_| INVALID_RECORD.to_owned())?;
    if ciphertext.len() > MAX_FILE + 16 {
        return Err(INVALID_RECORD.into());
    }
    Ok(SealedEntry {
        entry: parse_entry(&id, &name, &metadata)?,
        nonce: nonce.try_into().map_err(|_| INVALID_RECORD.to_owned())?,
        ciphertext,
    })
}

fn find_entry(db: &Connection, key: &str, value: &str) -> Result<Option<SealedEntry>, String> {
    let sql = if key == "id" {
        "SELECT id,name,metadata,nonce,ciphertext FROM vault_entries WHERE id=?1"
    } else {
        "SELECT id,name,metadata,nonce,ciphertext FROM vault_entries WHERE name=?1"
    };
    let mut statement = db
        .prepare_cached(sql)
        .map_err(|_| STORAGE_ERROR.to_owned())?;
    let mut rows = statement
        .query([value])
        .map_err(|_| STORAGE_ERROR.to_owned())?;
    rows.next()
        .map_err(|_| STORAGE_ERROR.to_owned())?
        .map(read_sealed_entry)
        .transpose()
}

type DraftPayload = (Option<String>, Option<Zeroizing<Vec<u8>>>);

fn draft_payload(draft: &VaultDraft, prior: Option<&VaultEntry>) -> Result<DraftPayload, String> {
    match draft.kind {
        VaultKind::Text | VaultKind::Password | VaultKind::Otp => {
            if draft.file_name.is_some() || draft.data_base64.is_some() {
                return Err("Provide a text value for this vault entry.".into());
            }
            let replacement = draft
                .value
                .as_ref()
                .map(|value| {
                    if value.is_empty() || value.len() > MAX_TEXT || value.as_bytes().contains(&0) {
                        return Err(
                            "Enter a text value of up to 64 KiB without null characters."
                                .to_owned(),
                        );
                    }
                    if draft.kind == VaultKind::Otp {
                        return Ok(Zeroizing::new(
                            crate::otp::normalize(value)?.as_bytes().to_vec(),
                        ));
                    }
                    Ok(Zeroizing::new(value.as_bytes().to_vec()))
                })
                .transpose()?;
            Ok((None, replacement))
        }
        VaultKind::File => {
            if draft.value.is_some() {
                return Err("Provide a file for this vault entry.".into());
            }
            let name = draft
                .file_name
                .clone()
                .or_else(|| prior.and_then(|record| record.file_name.clone()))
                .ok_or("Choose a file for this vault entry.")?;
            if name.is_empty()
                || name.len() > 255
                || name == "."
                || name == ".."
                || name.contains(['/', '\\', ':'])
                || name.chars().any(char::is_control)
            {
                return Err("Choose a file with an ordinary filename.".into());
            }
            let replacement = draft
                .data_base64
                .as_ref()
                .map(|encoded| {
                    if encoded.len() > MAX_FILE.div_ceil(3) * 4 {
                        return Err("Choose a vault file of 2 MiB or smaller.".to_owned());
                    }
                    let bytes = Zeroizing::new(
                        general_purpose::STANDARD
                            .decode(encoded.as_bytes())
                            .map_err(|_| {
                                "The selected vault file could not be decoded.".to_owned()
                            })?,
                    );
                    if bytes.is_empty() || bytes.len() > MAX_FILE {
                        return Err("Choose a non-empty vault file of 2 MiB or smaller.".to_owned());
                    }
                    Ok(bytes)
                })
                .transpose()?;
            Ok((Some(name), replacement))
        }
    }
}

pub(crate) struct VaultRedactor {
    values: Vec<Zeroizing<Vec<u8>>>,
}

impl VaultRedactor {
    pub(crate) fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Defense against accidental echoes. Bound shell output is suppressed
    /// independently because a command can transform a value arbitrarily.
    pub(crate) fn scrub(&self, text: &mut String) {
        for value in &self.values {
            if let Ok(plain) = std::str::from_utf8(value) {
                replace(text, plain);
                for line in plain.lines().map(str::trim).filter(|line| line.len() >= 6) {
                    replace(text, line);
                }
                if let Ok(escaped) = serde_json::to_string(plain) {
                    let escaped = Zeroizing::new(escaped);
                    replace(text, &escaped[1..escaped.len() - 1]);
                }
            }
            if value.len() > text.len() {
                continue;
            }
            if value.len().div_ceil(3) * 4 <= text.len().saturating_add(2) {
                for encoder in [
                    &general_purpose::STANDARD,
                    &general_purpose::STANDARD_NO_PAD,
                    &general_purpose::URL_SAFE,
                    &general_purpose::URL_SAFE_NO_PAD,
                ] {
                    let encoded = Zeroizing::new(encoder.encode(value));
                    replace(text, &encoded);
                }
            }
            let encoded =
                Zeroizing::new(url::form_urlencoded::byte_serialize(value).collect::<String>());
            replace(text, &encoded);
        }
    }
}

fn replace(text: &mut String, pattern: &str) {
    if !pattern.is_empty() && text.contains(pattern) {
        let scrubbed = text.replace(pattern, "<redacted>");
        text.zeroize();
        *text = scrubbed;
    }
}

#[cfg(feature = "desktop")]
type AppState<'a> = tauri::State<'a, Arc<Engine>>;

#[cfg(feature = "desktop")]
fn require_main(window: &tauri::WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Open Solar's launcher to manage the secrets vault.".into());
    }
    Ok(())
}

fn invalidate_vault_access(
    engine: &crate::engine::Engine,
    affected: &[String],
    first_entry: bool,
) -> Result<(), String> {
    if first_entry {
        let tasks: Vec<_> = engine
            .active
            .lock()
            .map_err(|_| "Could not stop active Orbit tasks before updating the vault.")?
            .keys()
            .cloned()
            .collect();
        for task_id in tasks {
            engine.stop_task(&task_id).map_err(|_| {
                "Could not stop active Orbit tasks before updating the vault.".to_owned()
            })?;
        }
        return Ok(());
    }
    if affected.is_empty() {
        engine.invalidate_workspace_sessions();
    }
    for orbit_id in affected {
        engine.cancel_project_access_tasks(orbit_id).map_err(|_| {
            "Could not stop affected Orbit tasks before updating the vault.".to_owned()
        })?;
    }
    Ok(())
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn list_vault_secrets(
    window: tauri::WebviewWindow,
    engine: AppState<'_>,
) -> Result<Vec<VaultEntry>, String> {
    require_main(&window)?;
    engine.ensure_running()?;
    engine.vault.list()
}

type VaultWriteGuard<'a> = (
    tokio::sync::RwLockWriteGuard<'a, ()>,
    Option<std::sync::MutexGuard<'a, ()>>,
);

impl Engine {
    async fn write_vault<T: Send + 'static>(
        self: &Arc<Self>,
        operation: impl FnOnce(&Self) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let engine = self.clone();
        tokio::task::spawn_blocking(move || {
            let _operation = engine.reset_operations.blocking_read();
            let _mutation = engine
                .vault
                .mutations
                .lock()
                .map_err(|_| STORAGE_ERROR.to_owned())?;
            engine.ensure_running()?;
            operation(&engine)
        })
        .await
        .map_err(|_| STORAGE_ERROR.to_owned())?
    }

    fn vault_write_gate(
        &self,
        affected: &[String],
        first_entry: bool,
        grant: Option<&VaultGrant>,
    ) -> Result<VaultWriteGuard<'_>, String> {
        // Tools hold the read gate through host execution. Cancel existing
        // work before waiting for the writer that makes the new grants durable.
        invalidate_vault_access(self, affected, first_entry)?;
        let guard = self.vault.tool_gate.blocking_write();
        self.ensure_running()?;
        if first_entry {
            #[cfg(feature = "desktop")]
            self.terminals.clear();
            // These sessions may have started with unrestricted account access.
            tokio::runtime::Handle::current().block_on(self.tools.invalidate_workspace_sessions());
        }
        // Take sharing last, after all waits on running tools. Hold it until
        // the write commits so a Relay revocation cannot race the mutation.
        let sharing = match grant {
            Some(grant) => grant.acquire(self)?,
            None => None,
        };
        Ok((guard, sharing))
    }

    fn store_secret(
        &self,
        draft: VaultDraft,
        edit: Option<RemoteEdit<'_>>,
        grant: Option<&VaultGrant>,
    ) -> Result<VaultEntry, String> {
        for orbit_id in &draft.orbit_ids {
            crate::engine::validate_id(orbit_id)?;
            self.orbit(orbit_id)?;
        }
        let (entry, _) = self.vault.save_checked(draft, edit, |affected, first| {
            self.vault_write_gate(affected, first, grant)
        })?;
        Ok(entry)
    }

    fn remove_secret(
        &self,
        id: &str,
        edit: Option<RemoteEdit<'_>>,
        grant: Option<&VaultGrant>,
    ) -> Result<(), String> {
        self.vault.delete_checked(id, edit, |affected| {
            self.vault_write_gate(affected, false, grant)
        })?;
        Ok(())
    }

    // Authorization for the route is checked by the desktop/worker before
    // dispatch. The client can never supply an audience or alter shared grants.
    pub(crate) async fn relay_change_secret(
        self: &Arc<Self>,
        grant: VaultGrant,
        mut change: SecretChange,
    ) -> Result<(), String> {
        self.write_vault(move |engine| {
            // The reset and mutation locks may have queued this request.
            // Check before invalidating sessions, then drop before waiting.
            drop(grant.acquire(engine)?);
            let orbit_id = &grant.orbit_id;
            match &mut change {
                SecretChange::Save {
                    id,
                    revision,
                    name,
                    kind,
                    value,
                    file_name,
                    data_base64,
                } => {
                    if id.is_some() != revision.is_some() {
                        return Err(CHANGED.into());
                    }
                    let edit = revision
                        .as_deref()
                        .map(|revision| RemoteEdit { orbit_id, revision });
                    let draft = VaultDraft {
                        id: id.take(),
                        name: std::mem::take(name),
                        kind: *kind,
                        file_name: file_name.take(),
                        orbit_ids: vec![orbit_id.clone()],
                        value: value.take().map(Zeroizing::new),
                        data_base64: data_base64.take().map(Zeroizing::new),
                    };
                    engine.store_secret(draft, edit, Some(&grant))?;
                }
                SecretChange::Delete { id, revision } => {
                    crate::engine::validate_id(orbit_id)?;
                    engine.orbit(orbit_id)?;
                    engine.remove_secret(
                        id,
                        Some(RemoteEdit { orbit_id, revision }),
                        Some(&grant),
                    )?;
                }
            }
            Ok(())
        })
        .await
    }

    pub(crate) fn relay_secret_content(
        &self,
        orbit_id: &str,
        id: &str,
        revision: &str,
        kind: VaultKind,
    ) -> Result<SecretContent, String> {
        self.ensure_running()?;
        crate::engine::validate_id(orbit_id)?;
        self.orbit(orbit_id)?;
        let edit = Some(RemoteEdit { orbit_id, revision });
        match kind {
            VaultKind::Text => Ok(SecretContent::Text {
                value: self.vault.read_text(id, kind, edit)?,
            }),
            VaultKind::Password => Ok(SecretContent::Password {
                value: self.vault.read_text(id, kind, edit)?,
            }),
            VaultKind::File => {
                let (name, bytes) = self.vault.read_file(id, edit)?;
                Ok(SecretContent::File {
                    name,
                    data: general_purpose::STANDARD.encode(&*bytes),
                })
            }
            VaultKind::Otp => Err(CHANGED.into()),
        }
    }

    pub(crate) fn relay_secret_code(
        self: &Arc<Self>,
        orbit_id: &str,
        id: &str,
        revision: &str,
    ) -> Result<Zeroizing<String>, String> {
        self.ensure_running()?;
        crate::engine::validate_id(orbit_id)?;
        self.orbit(orbit_id)?;
        self.vault
            .otp_code(id, Some(RemoteEdit { orbit_id, revision }))
    }
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn save_vault_secret(
    window: tauri::WebviewWindow,
    engine: AppState<'_>,
    draft: VaultDraft,
) -> Result<VaultEntry, String> {
    require_main(&window)?;
    engine
        .write_vault(move |engine| engine.store_secret(draft, None, None))
        .await
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn delete_vault_secret(
    window: tauri::WebviewWindow,
    engine: AppState<'_>,
    secret_id: String,
) -> Result<(), String> {
    require_main(&window)?;
    engine
        .write_vault(move |engine| engine.remove_secret(&secret_id, None, None))
        .await
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn reveal_vault_secret(
    window: tauri::WebviewWindow,
    engine: AppState<'_>,
    secret_id: String,
    kind: VaultKind,
) -> Result<String, String> {
    require_main(&window)?;
    engine.ensure_running()?;
    engine.vault.read_text(&secret_id, kind, None)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn download_vault_secret(
    window: tauri::WebviewWindow,
    engine: AppState<'_>,
    secret_id: String,
) -> Result<bool, String> {
    require_main(&window)?;
    engine.ensure_running()?;
    let (name, bytes) = engine.vault.read_file(&secret_id, None)?;
    crate::secret_download::save(&window, &name, &bytes).await
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn vault_secret_code(
    window: tauri::WebviewWindow,
    engine: AppState<'_>,
    secret_id: String,
) -> Result<String, String> {
    require_main(&window)?;
    engine.ensure_running()?;
    Ok(engine.vault.otp_code(&secret_id, None)?.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_secret(name: &str, value: &str, orbits: &[&str]) -> VaultDraft {
        VaultDraft {
            id: None,
            name: name.into(),
            kind: VaultKind::Text,
            file_name: None,
            orbit_ids: orbits.iter().map(|id| (*id).into()).collect(),
            value: Some(Zeroizing::new(value.into())),
            data_base64: None,
        }
    }

    #[test]
    fn relay_lists_only_granted_references_without_values_or_other_grants() {
        let root = tempfile::tempdir().unwrap();
        let engine = crate::engine::Engine::open_headless(root.path().into()).unwrap();
        let (shared, _) = engine
            .vault
            .save(VaultDraft {
                id: None,
                name: "DEPLOY_KEY".into(),
                kind: VaultKind::File,
                file_name: Some("private-file-name.key".into()),
                orbit_ids: vec!["alpha".into(), "beta".into()],
                value: None,
                data_base64: Some(Zeroizing::new(
                    general_purpose::STANDARD.encode(b"synthetic fixture"),
                )),
            })
            .unwrap();
        engine
            .vault
            .save(text_secret(
                "unrelated",
                "synthetic private value",
                &["gamma"],
            ))
            .unwrap();

        let expected = serde_json::json!([{
            "id": shared.id, "name": "DEPLOY_KEY", "kind": "file", "orbitId": "alpha",
        }]);
        assert_eq!(
            engine.relay_secrets_page("alpha", None).unwrap()["items"],
            expected
        );
        assert_eq!(
            engine.relay_secrets_page("ungranted", None).unwrap()["items"],
            serde_json::json!([])
        );
        engine.vault.delete(&shared.id).unwrap();
        assert_eq!(
            engine.relay_secrets_page("alpha", None).unwrap()["items"],
            serde_json::json!([])
        );
    }

    fn change(
        name: &str,
        kind: VaultKind,
        value: Option<&str>,
        entry: Option<&serde_json::Value>,
    ) -> SecretChange {
        SecretChange::Save {
            id: entry.map(|e| e["id"].as_str().unwrap().into()),
            revision: entry.map(|e| e["revision"].as_str().unwrap().into()),
            name: name.into(),
            kind,
            value: value.map(str::to_owned),
            data_base64: None,
            file_name: None,
        }
    }

    fn delete(entry: &serde_json::Value) -> SecretChange {
        SecretChange::Delete {
            id: entry["id"].as_str().unwrap().into(),
            revision: entry["revision"].as_str().unwrap().into(),
        }
    }

    fn direct(orbit_id: &str) -> VaultGrant {
        VaultGrant {
            orbit_id: orbit_id.to_owned(),
            expires_at: chrono::Utc::now().timestamp() + 30,
            relay: None,
        }
    }

    async fn pending_save(
        engine: &Arc<Engine>,
        expires_at: i64,
        relay: Option<(String, bool)>,
    ) -> tokio::task::JoinHandle<Result<solar_relay_protocol::Payload, String>> {
        use solar_relay_protocol::{Payload, SecretAction};
        let request = Payload::Secret {
            orbit_id: "assistant".into(),
            expires_at,
            action: SecretAction::Change(Box::new(change(
                "TOKEN",
                VaultKind::Text,
                Some("fixture"),
                None,
            ))),
        };
        let writer = engine.clone();
        let save = tokio::spawn(async move {
            writer
                .relay_vault_request("assistant", "test", request, relay)
                .await
        });
        // The caller holds a read permit. Tokio blocks new readers once
        // the writer is queued, which gives us a deterministic race window.
        tokio::time::timeout(Duration::from_secs(5), async {
            while engine.vault.tool_gate.try_read().is_ok() {
                assert!(!save.is_finished());
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        save
    }

    #[tokio::test]
    async fn expired_request_cannot_write_after_waiting_for_a_tool() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open_headless(root.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        let tool = engine.vault.tool_gate.read().await;
        let expires_at = chrono::Utc::now().timestamp() + 2;
        let save = pending_save(&engine, expires_at, None).await;
        while chrono::Utc::now().timestamp() < expires_at {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        drop(tool);
        assert!(save.await.unwrap().is_err());
        assert!(engine.vault.list().unwrap().is_empty());
    }

    #[cfg(feature = "desktop")]
    #[tokio::test]
    async fn unsharing_during_a_tool_prevents_a_queued_relay_write() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        let share = |enabled| {
            crate::relay_sharing::set_orbit_sharing(&engine, "work", false, "assistant", enabled)
                .unwrap()
        };
        share(true);
        let tool = engine.vault.tool_gate.read().await;
        let save = pending_save(
            &engine,
            chrono::Utc::now().timestamp() + 30,
            Some(("work".into(), false)),
        )
        .await;
        share(false);
        drop(tool);
        assert!(save.await.unwrap().is_err());
        assert!(engine.vault.list().unwrap().is_empty());
    }

    #[tokio::test]
    async fn relay_edits_are_scoped_and_revision_checked_and_never_echo_values() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open_headless(root.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        let mut other = engine.orbit("assistant").unwrap();
        other.id = "other".into();
        other.name = "Other".into();
        engine.save_orbit(other).unwrap();
        let page = || engine.relay_secrets_page("assistant", None).unwrap();
        assert_eq!(page()["canManageSecrets"], true);

        let password = "synthetic-password";
        let create = change("login", VaultKind::Password, Some(password), None);
        engine
            .relay_change_secret(direct("assistant"), create.clone())
            .await
            .unwrap();
        let first = page()["items"][0].clone();
        assert_eq!(first["kind"], "password");
        assert_eq!(first["name"], "LOGIN");
        assert!(!page().to_string().contains(password));
        assert_eq!(
            engine.relay_secrets_page("other", None).unwrap()["items"],
            serde_json::json!([])
        );
        assert!(
            engine
                .relay_change_secret(direct("other"), create)
                .await
                .is_err()
        );
        let renamed = change("NEW_LOGIN", VaultKind::Password, None, Some(&first));
        assert_eq!(
            engine
                .relay_change_secret(direct("other"), renamed.clone())
                .await
                .unwrap_err(),
            CHANGED
        );
        assert_eq!(
            engine
                .relay_change_secret(direct("other"), delete(&first))
                .await
                .unwrap_err(),
            CHANGED
        );
        engine
            .relay_change_secret(direct("assistant"), renamed.clone())
            .await
            .unwrap();
        let second = page()["items"][0].clone();
        assert_eq!(first["id"], second["id"]);
        assert_ne!(first["revision"], second["revision"]);
        assert_eq!(
            engine
                .relay_change_secret(direct("assistant"), renamed)
                .await
                .unwrap_err(),
            CHANGED
        );
        assert_eq!(
            engine
                .relay_change_secret(direct("assistant"), delete(&first))
                .await
                .unwrap_err(),
            CHANGED
        );
        let resolve = || {
            engine
                .vault
                .resolve(&["assistant".into()], &["NEW_LOGIN".into()])
                .unwrap()
                .remove(0)
                .secret
        };
        assert!(matches!(resolve(), VaultSecret::Text(v) if *v == password));
        let replacement = change(
            "NEW_LOGIN",
            VaultKind::Password,
            Some("rotated"),
            Some(&second),
        );
        engine
            .relay_change_secret(direct("assistant"), replacement)
            .await
            .unwrap();
        let current = page()["items"][0].clone();
        assert_ne!(second["revision"], current["revision"]);
        assert!(matches!(resolve(), VaultSecret::Text(v) if *v == "rotated"));
        engine
            .relay_change_secret(direct("assistant"), delete(&current))
            .await
            .unwrap();
        assert!(engine.vault.list().unwrap().is_empty());
    }

    #[tokio::test]
    async fn only_exclusive_files_offer_names_and_downloads_to_managing_devices() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open_headless(root.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        let file = b"secret-file-fixture-\x00\xff";
        let encoded = general_purpose::STANDARD.encode(file);
        let create = SecretChange::Save {
            id: None,
            revision: None,
            name: "CREDENTIALS".into(),
            kind: VaultKind::File,
            file_name: Some("private-filename.txt".into()),
            value: None,
            data_base64: Some(encoded.clone()),
        };
        engine
            .relay_change_secret(direct("assistant"), create)
            .await
            .unwrap();
        let reference =
            || engine.relay_secrets_page("assistant", None).unwrap()["items"][0].clone();
        let first = reference();
        assert_eq!(first["fileName"], "private-filename.txt");
        assert_eq!(first["canReveal"], true);
        assert!(!first.to_string().contains(&encoded));
        engine
            .relay_change_secret(
                direct("assistant"),
                change("KEY", VaultKind::File, None, Some(&first)),
            )
            .await
            .unwrap();
        let resolved = engine
            .vault
            .resolve(&["assistant".into()], &["KEY".into()])
            .unwrap();
        assert!(
            matches!(&resolved[0].secret, VaultSecret::File(bytes) if bytes.as_slice() == file)
        );

        let mut old = reference();
        engine
            .vault
            .save(VaultDraft {
                id: Some(old["id"].as_str().unwrap().into()),
                name: "KEY".into(),
                kind: VaultKind::File,
                file_name: None,
                data_base64: None,
                value: None,
                orbit_ids: vec!["assistant".into(), "second".into()],
            })
            .unwrap();
        assert!(reference().get("revision").is_none());
        assert!(reference().get("fileName").is_none());
        assert!(reference().get("canReveal").is_none());
        // Even an otherwise valid revision cannot widen the remote authority.
        old["revision"] = revision(&engine.vault.metadata().unwrap()[0].1).into();
        let id = old["id"].as_str().unwrap();
        assert_eq!(
            engine
                .relay_secret_content(
                    "assistant",
                    id,
                    old["revision"].as_str().unwrap(),
                    VaultKind::File,
                )
                .unwrap_err(),
            CHANGED
        );
        let (name, content) = engine.vault.read_file(id, None).unwrap();
        assert_eq!(name, "private-filename.txt");
        assert_eq!(content.as_slice(), file);
        assert!(engine.vault.read_text(id, VaultKind::Text, None).is_err());
        assert_eq!(
            engine
                .relay_change_secret(direct("assistant"), delete(&old))
                .await
                .unwrap_err(),
            CHANGED
        );
        let rename = change("RENAME", VaultKind::File, None, Some(&old));
        assert_eq!(
            engine
                .relay_change_secret(direct("assistant"), rename)
                .await
                .unwrap_err(),
            CHANGED
        );
        assert_eq!(
            engine.vault.list().unwrap()[0].orbit_ids,
            ["assistant", "second"]
        );
    }

    #[tokio::test]
    async fn otp_references_resolve_and_redact_only_codes_while_seeds_stay_encrypted() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open_headless(root.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        let seed = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        let invalid = change("MFA", VaultKind::Otp, Some("!!!"), None);
        assert!(
            engine
                .relay_change_secret(direct("assistant"), invalid)
                .await
                .is_err()
        );
        assert!(engine.vault.list().unwrap().is_empty());
        engine
            .relay_change_secret(
                direct("assistant"),
                change("MFA", VaultKind::Otp, Some(seed), None),
            )
            .await
            .unwrap();
        let page = engine.relay_secrets_page("assistant", None).unwrap();
        assert!(!page.to_string().contains(seed));
        let entry = &page["items"][0];
        let id = entry["id"].as_str().unwrap();
        let revision = entry["revision"].as_str().unwrap();
        let code = engine.relay_secret_code("assistant", id, revision).unwrap();
        assert_eq!(code.len(), 6);
        assert!(code.bytes().all(|b| b.is_ascii_digit()));
        assert_eq!(
            engine
                .relay_secret_code("assistant", id, "stale")
                .unwrap_err(),
            CHANGED
        );
        assert!(engine.vault.otp_code(id, None).is_ok());
        let resolved = engine
            .vault
            .resolve(&["assistant".into()], &["MFA".into()])
            .unwrap();
        assert!(
            matches!(&resolved[0].secret, VaultSecret::Text(code) if code.len()==6 && code.bytes().all(|b| b.is_ascii_digit()))
        );
        let mut output = format!("{} {seed}", code.as_str());
        engine.vault.redactor().unwrap().scrub(&mut output);
        assert_eq!(output, "<redacted> <redacted>");
    }

    #[test]
    fn persisted_values_are_encrypted_and_grants_apply_to_every_participant() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(VAULT_DIRECTORY);
        let vault = SecretVault::open(root.path()).unwrap();
        assert!(vault.list().unwrap().is_empty());
        assert!(!path.join(KEY_FILE).exists());

        let secret = "synthetic-private-value-1804";
        let (entry, affected) = vault
            .save(text_secret("my_token", secret, &["alpha", "beta"]))
            .unwrap();
        assert_eq!(entry.name, "MY_TOKEN");
        assert_eq!(affected, ["alpha", "beta"]);
        assert!(!serde_json::to_string(&entry).unwrap().contains(secret));
        let bytes = std::fs::read(path.join(VAULT_DATABASE)).unwrap();
        assert!(
            !bytes
                .windows(secret.len())
                .any(|part| part == secret.as_bytes())
        );
        drop(vault);

        let vault = SecretVault::open(root.path()).unwrap();
        let permitted = ["alpha".into(), "beta".into()];
        let denied = ["alpha".into(), "gamma".into()];
        let requested = ["MY_TOKEN".into()];
        assert_eq!(vault.available_for(&permitted).unwrap(), vec![entry]);
        assert!(vault.available_for(&denied).unwrap().is_empty());
        assert!(vault.resolve(&denied, &requested).is_err());
        assert!(vault.resolve(&[], &requested).is_err());
        let resolved = vault.resolve(&permitted, &requested).unwrap();
        assert_eq!(resolved[0].name, "MY_TOKEN");
        assert!(
            matches!(&resolved[0].secret, VaultSecret::Text(value) if value.as_str() == secret)
        );
    }

    #[test]
    fn updates_preserve_payload_and_authenticate_changed_grants() {
        let root = tempfile::tempdir().unwrap();
        let vault = SecretVault::open(root.path()).unwrap();
        let (entry, _) = vault
            .save(text_secret(
                "service_key",
                "synthetic-stored-token",
                &["alpha"],
            ))
            .unwrap();
        let mut draft = text_secret("service_key", "ignored-edit", &["beta"]);
        draft.id = Some(entry.id.clone());
        draft.value = None;
        let (changed, affected) = vault.save(draft).unwrap();
        assert_eq!(changed.id, entry.id);
        assert_eq!(affected, ["alpha", "beta"]);
        assert!(
            vault
                .save(text_secret("SERVICE_KEY", "synthetic-conflict", &["alpha"]))
                .is_err()
        );
        let requested = ["SERVICE_KEY".into()];
        assert!(vault.resolve(&["alpha".into()], &requested).is_err());
        let resolved = vault.resolve(&["beta".into()], &requested).unwrap();
        assert!(
            matches!(&resolved[0].secret, VaultSecret::Text(value) if value.as_str() == "synthetic-stored-token")
        );

        let mut tampered = changed;
        tampered.orbit_ids = vec!["gamma".into()];
        vault
            .database
            .lock()
            .unwrap()
            .execute(
                "UPDATE vault_entries SET metadata=?1 WHERE id=?2",
                params![serde_json::to_string(&tampered).unwrap(), tampered.id],
            )
            .unwrap();
        assert!(vault.resolve(&["gamma".into()], &requested).is_err());
        assert_eq!(vault.delete(&tampered.id).unwrap(), ["gamma"]);
        assert!(vault.list().unwrap().is_empty());
    }

    #[test]
    fn file_bytes_remain_binary_and_accidental_echoes_are_scrubbed() {
        let root = tempfile::tempdir().unwrap();
        let vault = SecretVault::open(root.path()).unwrap();
        let bytes = b"private-key-part-\xff\x00";
        vault
            .save(VaultDraft {
                id: None,
                name: "TLS_KEY".into(),
                kind: VaultKind::File,
                file_name: Some("test.key".into()),
                orbit_ids: vec!["alpha".into()],
                value: None,
                data_base64: Some(Zeroizing::new(general_purpose::STANDARD.encode(bytes))),
            })
            .unwrap();
        let secret = "private synthetic/value\nprivate-second-line";
        vault
            .save(text_secret("API_TOKEN", secret, &["alpha"]))
            .unwrap();
        let resolved = vault
            .resolve(&["alpha".into()], &["TLS_KEY".into()])
            .unwrap();
        assert!(
            matches!(&resolved[0].secret, VaultSecret::File(value) if value.as_slice() == bytes)
        );
        let redactor = vault.redactor().unwrap();
        assert!(!redactor.is_empty());
        let mut output = format!(
            "a {secret} b {} c {} d private-second-line",
            general_purpose::STANDARD.encode(bytes),
            general_purpose::URL_SAFE_NO_PAD.encode(secret),
        );
        redactor.scrub(&mut output);
        assert_eq!(
            output,
            "a <redacted> b <redacted> c <redacted> d <redacted>"
        );
        let mut one_line = "private-second-line".to_owned();
        redactor.scrub(&mut one_line);
        assert_eq!(one_line, "<redacted>");
    }

    #[cfg(unix)]
    #[test]
    fn private_permissions_and_symlinked_key_are_checked() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(VAULT_DIRECTORY);
        let vault = SecretVault::open(root.path()).unwrap();
        vault
            .save(text_secret("TOKEN", "synthetic-private-value", &["alpha"]))
            .unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o700
        );
        for item in [VAULT_DATABASE, KEY_FILE] {
            assert_eq!(
                std::fs::metadata(path.join(item))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        let original = path.join("renamed-test-key");
        std::fs::rename(path.join(KEY_FILE), &original).unwrap();
        symlink(&original, path.join(KEY_FILE)).unwrap();
        assert!(vault.resolve(&["alpha".into()], &["TOKEN".into()]).is_err());
        assert_eq!(std::fs::metadata(&original).unwrap().len(), 32);
    }

    #[cfg(unix)]
    #[test]
    fn a_profile_under_an_aliased_parent_reopens_the_same_vault() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real");
        let profile = real.join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        let alias = root.path().join("alias");
        symlink(&real, &alias).unwrap();

        let vault = SecretVault::open(&alias.join("profile")).unwrap();
        let (saved, _) = vault
            .save(text_secret("TOKEN", "synthetic-vault-value", &["alpha"]))
            .unwrap();
        drop(vault);

        let vault = SecretVault::open(&profile).unwrap();
        assert_eq!(vault.available_for(&["alpha".into()]).unwrap(), [saved]);
        assert!(matches!(
            &vault.resolve(&["alpha".into()], &["TOKEN".into()]).unwrap()[0].secret,
            VaultSecret::Text(value) if value.as_str() == "synthetic-vault-value"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn linked_vault_directory_and_database_stay_blocked() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let vault_path = root.path().join(VAULT_DIRECTORY);
        symlink(elsewhere.path(), &vault_path).unwrap();
        assert!(SecretVault::open(root.path()).is_err());
        assert!(!elsewhere.path().join(VAULT_DATABASE).exists());

        std::fs::remove_file(&vault_path).unwrap();
        std::fs::create_dir(&vault_path).unwrap();
        let target = elsewhere.path().join("other-db");
        std::fs::write(&target, b"unrelated file").unwrap();
        symlink(&target, vault_path.join(VAULT_DATABASE)).unwrap();
        assert!(SecretVault::open(root.path()).is_err());
        assert_eq!(std::fs::read(target).unwrap(), b"unrelated file");
    }

    #[cfg(unix)]
    #[test]
    fn startup_removes_only_abandoned_mount_directories() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(VAULT_DIRECTORY);
        let outside = root.path().join("unrelated");
        std::fs::create_dir(&path).unwrap();
        std::fs::create_dir(&outside).unwrap();
        let dead_pid = i32::MAX;
        let stale = path.join(format!("run-{dead_pid}-{}", crate::model::id()));
        let active = path.join(format!("run-{}-{}", std::process::id(), crate::model::id()));
        let link = path.join(format!("run-{dead_pid}-{}", crate::model::id()));
        let unfamiliar = path.join(format!("run-{dead_pid}-unrecognized"));
        for directory in [&stale, &active, &unfamiliar] {
            std::fs::create_dir(directory).unwrap();
        }
        std::fs::write(stale.join("temporary-secret"), b"test value").unwrap();
        symlink(&outside, &link).unwrap();
        let vault = SecretVault::open(root.path()).unwrap();
        assert!(vault.redactor().unwrap().is_empty());
        assert!(!stale.exists());
        assert!(active.is_dir());
        assert!(unfamiliar.is_dir());
        assert!(link.is_symlink());
        assert!(outside.is_dir());
    }

    fn stored_metadata(root: &Path, id: &str) -> String {
        Connection::open(root.join(VAULT_DIRECTORY).join(VAULT_DATABASE))
            .unwrap()
            .query_row(
                "SELECT metadata FROM vault_entries WHERE id=?1",
                [id],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn rewrite_sprite_era_row(root: &Path, entry: &VaultEntry) {
        let vault_dir = root.join(VAULT_DIRECTORY);
        let key = std::fs::read(vault_dir.join(KEY_FILE)).unwrap();
        let cipher = XChaCha20Poly1305::new_from_slice(&key).unwrap();
        let db = Connection::open(vault_dir.join(VAULT_DATABASE)).unwrap();
        let (metadata, nonce, ciphertext): (String, Vec<u8>, Vec<u8>) = db
            .query_row(
                "SELECT metadata,nonce,ciphertext FROM vault_entries WHERE id=?1",
                [&entry.id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        let parsed = parse_entry(&entry.id, &entry.name, &metadata).unwrap();
        let nonce: [u8; 24] = nonce.try_into().unwrap();
        let plaintext = decrypt_entry(&cipher, &nonce, &ciphertext, &parsed).unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&metadata).unwrap();
        let ids = value
            .as_object_mut()
            .unwrap()
            .remove("orbitIds")
            .expect("current vault metadata uses orbitIds");
        value["spriteIds"] = ids;
        assert!(
            decrypt_aad(
                &cipher,
                &nonce,
                &ciphertext,
                &associated_data(&parsed).unwrap()
            )
            .is_ok()
        );
        let nonce = random_bytes::<24>().unwrap();
        let legacy = legacy_associated_data(&parsed).unwrap();
        assert_ne!(legacy, associated_data(&parsed).unwrap());
        let ciphertext = cipher
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    aad: &legacy,
                    msg: &plaintext,
                },
            )
            .unwrap();
        assert!(
            decrypt_aad(
                &cipher,
                &nonce,
                &ciphertext,
                &associated_data(&parsed).unwrap()
            )
            .is_err()
        );
        db.execute(
            "UPDATE vault_entries SET metadata=?1,nonce=?2,ciphertext=?3 WHERE id=?4",
            params![value.to_string(), nonce.as_slice(), ciphertext, entry.id],
        )
        .unwrap();
        assert!(stored_metadata(root, &entry.id).contains("spriteIds"));
        assert!(!stored_metadata(root, &entry.id).contains("orbitIds"));
    }

    fn insert_corrupt_row(root: &Path) {
        let db = Connection::open(root.join(VAULT_DIRECTORY).join(VAULT_DATABASE)).unwrap();
        db.execute(
            "INSERT INTO vault_entries(id,name,metadata,nonce,ciphertext) VALUES(?1,?2,?3,?4,?5)",
            params![
                "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
                "CORRUPT",
                "{\"id\":\"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa\",\"name\":\"CORRUPT\",\"kind\":\"text\",\"spriteIds\":[\"alpha\"],\"extra\":true}",
                [7u8; 24].as_slice(),
                b"not-a-valid-ciphertext".as_slice()
            ],
        )
        .unwrap();
    }

    #[test]
    fn sprite_era_vault_rows_migrate_and_keep_the_same_secret() {
        let root = tempfile::tempdir().unwrap();
        let vault = SecretVault::open(root.path()).unwrap();
        let secret = "synthetic-sprite-era-token";
        let (entry, _) = vault
            .save(text_secret("api_token", secret, &["alpha"]))
            .unwrap();
        drop(vault);
        rewrite_sprite_era_row(root.path(), &entry);

        let vault = SecretVault::open(root.path()).unwrap();
        let listed = vault.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, entry.id);
        assert_eq!(listed[0].orbit_ids, ["alpha"]);
        let metadata = stored_metadata(root.path(), &entry.id);
        assert!(metadata.contains("orbitIds"));
        assert!(!metadata.contains("spriteIds"));
        let resolved = vault
            .resolve(&["alpha".into()], &["API_TOKEN".into()])
            .unwrap();
        assert!(
            matches!(&resolved[0].secret, VaultSecret::Text(value) if value.as_str() == secret)
        );
        let mut output = format!("token={secret}");
        vault.redactor().unwrap().scrub(&mut output);
        assert_eq!(output, "token=<redacted>");
        drop(vault);

        let vault = SecretVault::open(root.path()).unwrap();
        assert_eq!(vault.list().unwrap()[0].orbit_ids, ["alpha"]);
        assert_eq!(stored_metadata(root.path(), &entry.id), metadata);
        let resolved = vault
            .resolve(&["alpha".into()], &["API_TOKEN".into()])
            .unwrap();
        assert!(
            matches!(&resolved[0].secret, VaultSecret::Text(value) if value.as_str() == secret)
        );
    }

    #[test]
    fn mixed_and_corrupt_vault_rows_do_not_block_readable_secrets() {
        let root = tempfile::tempdir().unwrap();
        let vault = SecretVault::open(root.path()).unwrap();
        let (legacy, _) = vault
            .save(text_secret(
                "legacy_key",
                "synthetic-legacy-value",
                &["alpha"],
            ))
            .unwrap();
        let (current, _) = vault
            .save(text_secret(
                "current_key",
                "synthetic-current-value",
                &["alpha"],
            ))
            .unwrap();
        drop(vault);
        rewrite_sprite_era_row(root.path(), &legacy);
        insert_corrupt_row(root.path());

        let vault = SecretVault::open(root.path()).unwrap();
        let listed = vault.list().unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().any(|entry| entry.id == legacy.id));
        assert!(listed.iter().any(|entry| entry.id == current.id));
        assert!(
            vault
                .resolve(&["alpha".into()], &["LEGACY_KEY".into()])
                .is_ok()
        );
        assert!(
            vault
                .resolve(&["alpha".into()], &["CURRENT_KEY".into()])
                .is_ok()
        );
        let mut output = "synthetic-legacy-value synthetic-current-value".to_owned();
        vault.redactor().unwrap().scrub(&mut output);
        assert_eq!(output, "<redacted> <redacted>");
        let quarantined: i64 = vault
            .database
            .lock()
            .unwrap()
            .query_row("SELECT count(*) FROM vault_quarantine", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(quarantined, 1);
    }

    #[test]
    fn leftover_sprite_ids_still_reveal_before_the_row_is_rewritten() {
        let root = tempfile::tempdir().unwrap();
        let vault = SecretVault::open(root.path()).unwrap();
        let secret = "synthetic-partial-upgrade";
        let (entry, _) = vault
            .save(text_secret("partial", secret, &["beta"]))
            .unwrap();
        rewrite_sprite_era_row(root.path(), &entry);
        assert_eq!(vault.list().unwrap()[0].orbit_ids, ["beta"]);
        let resolved = vault
            .resolve(&["beta".into()], &["PARTIAL".into()])
            .unwrap();
        assert!(
            matches!(&resolved[0].secret, VaultSecret::Text(value) if value.as_str() == secret)
        );
        let mut output = secret.to_owned();
        vault.redactor().unwrap().scrub(&mut output);
        assert_eq!(output, "<redacted>");
    }
}
