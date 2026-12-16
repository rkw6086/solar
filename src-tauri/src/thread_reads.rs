//! This device's read positions. Keep only opaque thread identities and timestamps.
use crate::validation::validate_id;
use anyhow::ensure;
use solar_relay_client::{private_dir, read_local_record, write_local_record};
use std::{collections::BTreeMap, fs, path::Path};
use tauri::{Emitter, EventTarget, Manager, WebviewWindow};

type Reads = BTreeMap<String, i64>;
const MAX_MARKERS: usize = 2048;
const BASELINE: &str = "since";

fn allowed(label: &str) -> bool {
    label == "main" || label.strip_prefix("chat-").is_some_and(|id| !id.is_empty())
}

fn valid_key(key: &str) -> bool {
    if key.len() > 512 {
        return false;
    }
    // A notice and the reply in the same thread can have different timestamps.
    let key = key.strip_prefix("notice:").unwrap_or(key);
    let Ok([host, sprite, thread]) = serde_json::from_str::<[&str; 3]>(key) else {
        return false;
    };
    (host.is_empty() || validate_id(host).is_ok())
        && validate_id(sprite).is_ok()
        && validate_id(thread).is_ok()
        && key == format!(r#"["{host}","{sprite}","{thread}"]"#)
}

fn valid_time(at: i64) -> bool {
    (1..=8_640_000_000_000_000).contains(&at) // Positive JS Date in milliseconds.
}

fn transact(data: &Path, mark: Option<(&str, i64)>) -> anyhow::Result<(Reads, bool)> {
    if let Some((key, at)) = mark {
        ensure!(valid_key(key) && valid_time(at), "Invalid read position");
    }
    let data = private_dir(data)?;
    // The record itself is atomically replaced. Lock a stable file across the
    // whole read/modify/write so concurrent chat windows can't lose updates.
    let lock_path = data.join("thread-reads.lock");
    ensure!(!lock_path.is_symlink(), "Invalid read position lock");
    let mut options = fs::File::options();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let lock = options.open(lock_path)?;
    ensure!(lock.metadata()?.is_file(), "Invalid read position lock");
    lock.lock()?;

    let path = data.join("thread-reads.json");
    let mut reads: Reads = match fs::symlink_metadata(&path) {
        Ok(_) => read_local_record(&path)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Reads::new(),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        reads.len() <= MAX_MARKERS + 1
            && reads
                .iter()
                .all(|(key, &at)| valid_time(at) && (key == BASELINE || valid_key(key))),
        "Invalid saved read positions"
    );
    let first = !reads.contains_key(BASELINE);
    if first {
        reads.insert(BASELINE.into(), chrono::Utc::now().timestamp_millis());
    }
    let mut changed = false;
    if let Some((key, at)) = mark
        && at > reads.get(key).copied().unwrap_or_default()
    {
        reads.insert(key.to_owned(), at);
        if reads.len() > MAX_MARKERS + 1 {
            let oldest = reads
                .iter()
                .filter(|(id, _)| *id != BASELINE)
                .min_by_key(|(_, value)| **value)
                .unwrap()
                .0
                .clone();
            reads.remove(&oldest);
        }
        changed = reads.contains_key(key);
    }
    if first || changed {
        write_local_record(&path, &reads)?;
    }
    Ok((reads, changed))
}

async fn access(
    window: &WebviewWindow,
    mark: Option<(String, i64)>,
) -> Result<(Reads, bool), String> {
    if !allowed(window.label()) {
        return Err("Only Solar chats can access read positions.".into());
    }
    #[cfg(feature = "desktop")]
    let engine = window
        .state::<std::sync::Arc<crate::engine::Engine>>()
        .inner()
        .clone();
    #[cfg(not(feature = "desktop"))]
    let directory = window.path().app_data_dir().map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(feature = "desktop")]
        let _operation = engine.reset_operations.blocking_read();
        #[cfg(feature = "desktop")]
        let directory = {
            engine.ensure_running()?;
            &engine.data_dir
        };
        transact(
            directory.as_path(),
            mark.as_ref().map(|(key, at)| (key.as_str(), *at)),
        )
        .map_err(|_| "Solar couldn't access thread read positions.".to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn get_thread_reads(window: WebviewWindow) -> Result<Reads, String> {
    Ok(access(&window, None).await?.0)
}

#[tauri::command]
pub(crate) async fn mark_thread_read(
    window: WebviewWindow,
    key: String,
    at: i64,
) -> Result<(), String> {
    if access(&window, Some((key.clone(), at))).await?.1 {
        let payload = serde_json::json!({"key": key, "at": at});
        let _ = window.emit_filter("solar://thread-read", payload, |target| match target {
            EventTarget::AnyLabel { label }
            | EventTarget::Window { label }
            | EventTarget::Webview { label }
            | EventTarget::WebviewWindow { label } => allowed(label) && label != window.label(),
            _ => false,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL: &str = r#"["","halo","abc"]"#;
    const REMOTE: &str = r#"["relay_host","halo","abc"]"#;

    #[test]
    fn first_read_persists_a_baseline_and_separates_local_and_remote_threads() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let baseline = transact(data, None).unwrap().0[BASELINE];
        assert!(baseline > 0);
        assert!(transact(data, Some((LOCAL, baseline + 2))).unwrap().1);
        assert!(!transact(data, Some((LOCAL, baseline + 1))).unwrap().1);
        assert!(!transact(data, Some((LOCAL, baseline + 2))).unwrap().1);
        assert!(transact(data, Some((REMOTE, baseline + 3))).unwrap().1);
        let notice = format!("notice:{REMOTE}");
        assert!(transact(data, Some((&notice, baseline + 4))).unwrap().1);
        let reads = transact(data, None).unwrap().0;
        assert_eq!(reads[BASELINE], baseline);
        assert_eq!(reads[LOCAL], baseline + 2);
        assert_eq!(reads[REMOTE], baseline + 3);
        assert_eq!(reads[&notice], baseline + 4);
    }

    #[test]
    fn concurrent_first_marks_survive_reopening_and_a_reset_starts_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        std::thread::scope(|scope| {
            for (key, at) in [(LOCAL, 1), (LOCAL, 3), (REMOTE, 2)] {
                scope.spawn(move || transact(data, Some((key, at))).unwrap());
            }
        });
        let reads = transact(data, None).unwrap().0;
        assert_eq!((reads[LOCAL], reads[REMOTE]), (3, 2));
        assert!(reads.contains_key(BASELINE));
        fs::remove_file(data.join("thread-reads.json")).unwrap();
        assert_eq!(transact(data, None).unwrap().0.len(), 1);
    }

    #[test]
    fn only_chat_windows_and_canonical_thread_positions_are_accepted() {
        assert!(allowed("main") && allowed("chat-halo"));
        for label in ["orbit-halo", "sun", "attention", "chat-"] {
            assert!(!allowed(label));
        }
        let dir = tempfile::tempdir().unwrap();
        for (key, at) in [
            (BASELINE, 1),
            (LOCAL, 0),
            (LOCAL, -1),
            (LOCAL, i64::MAX),
            (r#"["","hello world","abc"]"#, 1),
            (r#"["","halo",""]"#, 1),
            (r#"["", "halo","abc"]"#, 1),
            (r#"["halo","abc"]"#, 1),
        ] {
            assert!(transact(dir.path(), Some((key, at))).is_err());
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn bounded_positions_keep_the_baseline_and_most_recent_threads() {
        let dir = tempfile::tempdir().unwrap();
        let mut reads = Reads::from([(BASELINE.into(), 1)]);
        for n in 0..MAX_MARKERS {
            reads.insert(format!(r#"["","halo","{n}"]"#), n as i64 + 2);
        }
        write_local_record(&dir.path().join("thread-reads.json"), &reads).unwrap();
        assert!(!transact(dir.path(), Some((LOCAL, 1))).unwrap().1);
        let (reads, changed) = transact(dir.path(), Some((LOCAL, 10_000))).unwrap();
        assert!(changed);
        assert_eq!(reads.len(), MAX_MARKERS + 1);
        assert_eq!(reads[BASELINE], 1);
        assert!(!reads.contains_key(r#"["","halo","0"]"#));
        assert_eq!(reads[LOCAL], 10_000);
    }
}
