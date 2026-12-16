//! Read-only, per-tool working-tree snapshots. Existing edits are the baseline;
//! Git's index, HEAD, hooks, and configuration are never changed.
#[cfg(feature = "desktop")]
use crate::model::ProjectDiff;
use crate::{
    model::{CheckoutDiff, FileDiff},
    store::Store,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Mutex,
    time::{Duration, SystemTime},
};
use tokio::io::AsyncReadExt;

#[path = "project_diff_review.rs"]
mod review;

const MAX_FILE: u64 = 1_048_576;
const MAX_FILES: usize = 4_000;
const MAX_SNAPSHOT: usize = 32 * 1_048_576;
const MAX_PATCH: usize = 65_536;
const MAX_PATCHES: usize = 100;
const MAX_OBSERVATIONS: usize = 4_000;
const OBSERVATION_KIND: &str = "project_diff_observations";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum FileFingerprint {
    Text([u8; 32]),
    Deleted(SystemTime),
}

pub(crate) struct ObservedChange {
    path: PathBuf,
    fingerprint: Option<FileFingerprint>,
    preview: Option<FileDiff>,
}

impl ObservedChange {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

#[derive(Default)]
pub(crate) struct ToolChanges {
    pub files: Vec<ObservedChange>,
    pub partial: bool,
}

impl ToolChanges {
    pub fn take_previews(&mut self) -> Vec<FileDiff> {
        self.files
            .iter_mut()
            .filter_map(|file| file.preview.take())
            .collect()
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Observation {
    sprite_id: String,
    fingerprint: FileFingerprint,
    observed_at: i64,
}

type Observations = BTreeMap<PathBuf, Observation>;

#[derive(Default)]
pub(crate) struct ProjectDiffObservations {
    write: Mutex<()>,
    #[cfg(feature = "desktop")]
    cache: tokio::sync::Mutex<Option<review::CachedOverview>>,
    #[cfg(feature = "desktop")]
    generation: std::sync::atomic::AtomicU64,
}

impl ProjectDiffObservations {
    fn load(store: &Store) -> Result<Observations, String> {
        Ok(store.get(OBSERVATION_KIND, "files")?.unwrap_or_default())
    }

    pub(crate) fn invalidate(&self) {
        #[cfg(feature = "desktop")]
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    pub(crate) fn record(
        &self,
        sprite_id: &str,
        changes: Vec<ObservedChange>,
        store: &Store,
    ) -> Result<(), String> {
        if changes.is_empty() {
            return Ok(());
        }
        let _writer = self
            .write
            .lock()
            .map_err(|_| "Project observations are unavailable")?;
        let mut current = Self::load(store)?;
        let observed_at = chrono::Utc::now().timestamp_millis();
        for change in changes {
            if !change.path.is_absolute() || change.path.to_str().is_none() {
                continue;
            }
            match change.fingerprint {
                Some(fingerprint) => {
                    current.insert(
                        change.path,
                        Observation {
                            sprite_id: sprite_id.into(),
                            fingerprint,
                            observed_at,
                        },
                    );
                }
                None => {
                    current.remove(&change.path);
                }
            }
        }
        if current.len() > MAX_OBSERVATIONS {
            let mut oldest = current.into_iter().collect::<Vec<_>>();
            oldest.sort_unstable_by_key(|(_, observation)| observation.observed_at);
            let expired = oldest.len() - MAX_OBSERVATIONS;
            current = oldest.into_iter().skip(expired).collect();
        }
        store.put(OBSERVATION_KIND, "files", &current)?;
        self.invalidate();
        Ok(())
    }
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn get_project_diff(
    window: tauri::WebviewWindow,
    engine: tauri::State<'_, std::sync::Arc<crate::engine::Engine>>,
    project_id: String,
    sprite_id: Option<String>,
    unattributed: Option<bool>,
) -> Result<ProjectDiff, String> {
    if window.label() != "main" {
        return Err("Open the Projects page in the main Solar window".into());
    }
    review::project_detail(
        &engine,
        &project_id,
        sprite_id.as_deref(),
        unattributed.unwrap_or(false),
    )
    .await
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn get_project_diff_overview(
    window: tauri::WebviewWindow,
    engine: tauri::State<'_, std::sync::Arc<crate::engine::Engine>>,
    sprite_id: Option<String>,
) -> Result<review::Overview, String> {
    if window.label() != "main" {
        return Err("Review project changes in the main Solar window".into());
    }
    review::project_overview(&engine, sprite_id).await
}

#[cfg(test)]
async fn working_tree(root: &Path) -> Result<Option<CheckoutDiff>, String> {
    let root = tokio::fs::canonicalize(root)
        .await
        .map_err(|error| error.to_string())?;
    let Some(tree) = review::scan(&root).await? else {
        return Ok(None);
    };
    Ok(Some(review::materialize(&root, tree, None, |_| true).await))
}

async fn tracked_patch(
    root: &Path,
    path: &str,
    staged: bool,
    unstaged: bool,
) -> Option<(String, bool)> {
    let mut text = String::new();
    for (needed, flags, title) in [
        (staged, Some("--cached"), "Staged changes"),
        (unstaged, None, "Working tree changes"),
    ] {
        if needed {
            let mut args = vec![
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--color=never",
                "--relative",
            ];
            args.extend(flags);
            args.extend(["--", path]);
            let patch = String::from_utf8(git(root, &args).await?).ok()?;
            if staged && unstaged && !patch.is_empty() {
                text.push_str(title);
                text.push('\n');
            }
            text.push_str(&patch);
        }
    }
    if text.trim().is_empty() {
        return Some(("Git reports a change without a text patch.".into(), true));
    }
    Some(bounded_patch(text))
}

async fn untracked_patch(root: &Path, relative: &Path, label: &str) -> Option<(String, bool)> {
    let bytes = review::read_working_file(root, relative, MAX_FILE).await?;
    let content = std::str::from_utf8(&bytes).ok()?;
    if bytes.len() as u64 > MAX_FILE || bytes.contains(&0) {
        return None;
    }
    let mut text = format!(
        "--- /dev/null\n+++ b/{label}\n@@ -0,0 +1,{} @@\n",
        content.lines().count()
    );
    for line in content.lines() {
        text.push('+');
        text.push_str(line);
        text.push('\n');
        if text.len() > MAX_PATCH {
            break;
        }
    }
    Some(bounded_patch(text))
}

#[derive(PartialEq)]
enum Contents {
    Text(Vec<u8>),
    Binary(u64, [u8; 32]),
    Omitted(u64),
}

impl Contents {
    fn len(&self) -> u64 {
        match self {
            Self::Text(bytes) => bytes.len() as u64,
            Self::Binary(size, _) | Self::Omitted(size) => *size,
        }
    }

    fn changed(&self, other: &Self) -> bool {
        // A different file can consume the remaining preview budget. Switching
        // between captured and omitted contents isn't evidence of an edit.
        match (self, other) {
            (Self::Omitted(_), _) | (_, Self::Omitted(_)) => self.len() != other.len(),
            _ => self != other,
        }
    }
}

struct File {
    label: String,
    contents: Contents,
}

#[derive(Default)]
struct Tree {
    files: BTreeMap<PathBuf, File>,
    incomplete_listing: bool,
    omitted_contents: bool,
}

pub(crate) struct GitSnapshot {
    scopes: Vec<(PathBuf, PathBuf)>,
    denied: Vec<PathBuf>,
    before: Tree,
    temporary_root: PathBuf,
}

impl GitSnapshot {
    #[cfg(test)]
    async fn capture(workspace: &Path, project_roots: &[PathBuf]) -> Self {
        Self::capture_scoped(workspace, project_roots, &[]).await
    }

    pub(crate) async fn capture_scoped(
        workspace: &Path,
        project_roots: &[PathBuf],
        denied: &[PathBuf],
    ) -> Self {
        tokio::time::timeout(
            Duration::from_secs(6),
            Self::capture_inner(workspace, project_roots, denied),
        )
        .await
        .unwrap_or_else(|_| Self {
            scopes: Vec::new(),
            denied: Vec::new(),
            before: Tree::default(),
            temporary_root: workspace.parent().unwrap_or(workspace).join("tmp"),
        })
    }

    async fn capture_inner(
        workspace: &Path,
        project_roots: &[PathBuf],
        denied: &[PathBuf],
    ) -> Self {
        let mut scopes = BTreeSet::new();
        for path in std::iter::once(workspace).chain(project_roots.iter().map(PathBuf::as_path)) {
            let Ok(path) = tokio::fs::canonicalize(path).await else {
                continue;
            };
            if denied.iter().any(|root| path.starts_with(root)) {
                continue;
            }
            let Some(bytes) = git(&path, &["rev-parse", "--show-toplevel"]).await else {
                continue;
            };
            let Ok(root) = String::from_utf8(bytes) else {
                continue;
            };
            let Ok(root) = tokio::fs::canonicalize(root.trim_end()).await else {
                continue;
            };
            if path.starts_with(&root) {
                scopes.insert((root, path));
            }
        }
        let scopes: Vec<_> = scopes.into_iter().collect();
        let before = snapshot(&scopes, denied).await;
        Self {
            scopes,
            denied: denied.to_vec(),
            before,
            temporary_root: workspace.parent().unwrap_or(workspace).join("tmp"),
        }
    }

    #[cfg(test)]
    async fn finish(self) -> Vec<FileDiff> {
        self.finish_with_changes(|_| {}).await.take_previews()
    }

    pub(crate) async fn finish_with_changes(self, scrub: impl Fn(&mut String)) -> ToolChanges {
        let mut changes = ToolChanges::default();
        // A timeout isn't a changed file. Keep any previews already completed.
        if tokio::time::timeout(
            Duration::from_secs(6),
            self.finish_inner(scrub, &mut changes),
        )
        .await
        .is_err()
        {
            changes.partial = true;
        }
        changes
    }

    async fn finish_inner(self, scrub: impl Fn(&mut String), changes: &mut ToolChanges) {
        if self.scopes.is_empty() {
            return;
        }
        let after = snapshot(&self.scopes, &self.denied).await;
        let paths: BTreeSet<_> = self.before.files.keys().chain(after.files.keys()).collect();
        let mut preview_bytes = 0;
        changes.partial = self.before.incomplete_listing
            || after.incomplete_listing
            || self.before.omitted_contents
            || after.omitted_contents;
        for path in paths {
            let old = self.before.files.get(path);
            let new = after.files.get(path);
            // A bounded/incomplete snapshot cannot prove a file was absent.
            if (old.is_none() && self.before.incomplete_listing)
                || (new.is_none() && after.incomplete_listing)
            {
                continue;
            }
            if let (Some(old), Some(new)) = (old, new)
                && !old.contents.changed(&new.contents)
            {
                continue;
            }
            let fingerprint = match new.map(|file| &file.contents) {
                Some(Contents::Text(bytes)) => {
                    Some(FileFingerprint::Text(Sha256::digest(bytes).into()))
                }
                Some(Contents::Binary(..) | Contents::Omitted(..)) => None,
                None => deletion_stamp(path).map(FileFingerprint::Deleted),
            };
            changes.files.push(ObservedChange {
                path: path.clone(),
                fingerprint,
                preview: None,
            });
            if changes.files.len() > MAX_PATCHES || preview_bytes >= 512 * 1024 {
                changes.partial = true;
                continue;
            }
            let mut label = new.or(old).unwrap().label.clone();
            scrub(&mut label);
            let old_text = text_bytes(old);
            let new_text = text_bytes(new);
            let (patch, truncated) = match (old_text, new_text) {
                (Some(old), Some(new)) => {
                    let mut old = String::from_utf8_lossy(old).into_owned();
                    let mut new = String::from_utf8_lossy(new).into_owned();
                    scrub(&mut old);
                    scrub(&mut new);
                    match patch(&self.temporary_root, &label, old.as_bytes(), new.as_bytes()).await
                    {
                        Some(value) => value,
                        None => (
                            "This file changed. A text diff could not be generated.".into(),
                            true,
                        ),
                    }
                }
                _ => (
                    "Binary or large file changed. Text preview omitted.".into(),
                    true,
                ),
            };
            preview_bytes += patch.len();
            changes.files.last_mut().unwrap().preview = Some(FileDiff {
                path: label,
                patch,
                truncated,
            });
        }
    }
}

fn deletion_stamp(path: &Path) -> Option<SystemTime> {
    if !std::fs::symlink_metadata(path)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        return None;
    }
    std::fs::metadata(path.parent()?).ok()?.modified().ok()
}

fn text_bytes(file: Option<&File>) -> Option<&[u8]> {
    match file.map(|file| &file.contents) {
        None => Some(&[]),
        Some(Contents::Text(bytes)) => Some(bytes),
        Some(Contents::Binary(..) | Contents::Omitted(..)) => None,
    }
}

async fn snapshot(scopes: &[(PathBuf, PathBuf)], denied: &[PathBuf]) -> Tree {
    let mut tree = Tree::default();
    let mut total = 0usize;
    for (repo, scope) in scopes {
        let Some(paths) = git(
            scope,
            &[
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
                "--",
                ".",
            ],
        )
        .await
        else {
            tree.incomplete_listing = true;
            continue;
        };
        for relative in paths.split(|byte| *byte == 0).filter(|p| !p.is_empty()) {
            let Some(relative) = path_from_bytes(relative) else {
                tree.incomplete_listing = true;
                continue;
            };
            // Git names are relative to scope, and must never escape it.
            if relative.is_absolute()
                || relative
                    .components()
                    .any(|part| matches!(part, std::path::Component::ParentDir))
            {
                continue;
            }
            let path = scope.join(relative);
            if tree.files.contains_key(&path) {
                continue;
            }
            if tree.files.len() >= MAX_FILES {
                tree.incomplete_listing = true;
                break;
            }
            // Do not follow file or directory symlinks into an ungranted tree.
            let Ok(canonical) = tokio::fs::canonicalize(&path).await else {
                continue;
            };
            if !canonical.starts_with(scope)
                || denied.iter().any(|root| canonical.starts_with(root))
            {
                continue;
            }
            let Ok(meta) = tokio::fs::symlink_metadata(&path).await else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let contents = if meta.len() <= MAX_FILE
                && total.saturating_add(meta.len() as usize) <= MAX_SNAPSHOT
            {
                let Ok(file) = tokio::fs::File::open(&path).await else {
                    tree.incomplete_listing = true;
                    continue;
                };
                let mut bytes = Vec::new();
                if file
                    .take(MAX_FILE + 1)
                    .read_to_end(&mut bytes)
                    .await
                    .is_err()
                {
                    tree.incomplete_listing = true;
                    continue;
                }
                total += bytes.len();
                if bytes.len() as u64 <= MAX_FILE
                    && !bytes.contains(&0)
                    && std::str::from_utf8(&bytes).is_ok()
                {
                    Contents::Text(bytes)
                } else {
                    Contents::Binary(bytes.len() as u64, Sha256::digest(&bytes).into())
                }
            } else {
                tree.omitted_contents = true;
                Contents::Omitted(meta.len())
            };
            let relative = path.strip_prefix(repo).unwrap_or(&path);
            let label = format!(
                "{}/{}",
                repo.file_name().unwrap_or_default().to_string_lossy(),
                relative.to_string_lossy()
            );
            tree.files.insert(path, File { label, contents });
        }
    }
    tree
}

#[cfg(unix)]
fn path_from_bytes(bytes: &[u8]) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    Some(std::ffi::OsStr::from_bytes(bytes).into())
}
#[cfg(not(unix))]
fn path_from_bytes(bytes: &[u8]) -> Option<PathBuf> {
    std::str::from_utf8(bytes).ok().map(PathBuf::from)
}

async fn git(directory: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut command = tokio::process::Command::new("git");
    command
        .args([
            "--no-pager",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
        ])
        .args(args)
        .current_dir(directory)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_CONFIG_COUNT")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = command.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        let mut bytes = Vec::new();
        stdout
            .take(4 * 1_048_576)
            .read_to_end(&mut bytes)
            .await
            .ok()?;
        if bytes.len() == 4 * 1_048_576 {
            return None;
        }
        let status = child.wait().await.ok()?;
        (status.success() || status.code() == Some(1)).then_some(bytes)
    })
    .await;
    result.ok().flatten()
}

struct Temporary(PathBuf);
impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn patch(root: &Path, label: &str, before: &[u8], after: &[u8]) -> Option<(String, bool)> {
    tokio::fs::create_dir_all(root).await.ok()?;
    if tokio::fs::symlink_metadata(root)
        .await
        .ok()?
        .file_type()
        .is_symlink()
    {
        return None;
    }
    let temporary = Temporary(root.join(format!("diff-{}", uuid::Uuid::new_v4())));
    tokio::fs::create_dir(&temporary.0).await.ok()?;
    tokio::fs::write(temporary.0.join("before"), before)
        .await
        .ok()?;
    tokio::fs::write(temporary.0.join("after"), after)
        .await
        .ok()?;
    let bytes = git(
        &temporary.0,
        &[
            "diff",
            "--no-index",
            "--no-ext-diff",
            "--no-textconv",
            "--color=never",
            "--",
            "before",
            "after",
        ],
    )
    .await?;
    let text = String::from_utf8(bytes).ok()?;
    let hunks = text
        .lines()
        .skip_while(|line| !line.starts_with("@@"))
        .collect::<Vec<_>>()
        .join("\n");
    Some(bounded_patch(format!(
        "--- a/{label}\n+++ b/{label}\n{hunks}\n"
    )))
}

fn bounded_patch(mut preview: String) -> (String, bool) {
    let truncated = preview.len() > MAX_PATCH;
    if truncated {
        let mut boundary = MAX_PATCH;
        while !preview.is_char_boundary(boundary) {
            boundary -= 1;
        }
        preview.truncate(boundary);
        preview.push_str("\n… diff preview truncated\n");
    }
    (preview, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;
    async fn init(path: &Path) {
        assert!(git(path, &["init", "-q"]).await.is_some());
    }

    #[test]
    fn exhausting_the_preview_budget_does_not_turn_unchanged_files_into_edits() {
        let captured = Contents::Text(b"existing".to_vec());
        let omitted = Contents::Omitted(8);
        assert!(!captured.changed(&omitted));
        assert!(!omitted.changed(&captured));
        assert!(omitted.changed(&Contents::Omitted(9)));
    }

    #[tokio::test]
    async fn identical_binary_rewrites_are_quiet_but_real_binary_edits_are_reported() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path();
        init(repo).await;
        let file = repo.join("sample.bin");
        tokio::fs::write(&file, [0, 1]).await.unwrap();
        let before = GitSnapshot::capture(repo, &[]).await;
        tokio::fs::write(&file, [0, 1]).await.unwrap();
        assert!(before.finish().await.is_empty());
        let before = GitSnapshot::capture(repo, &[]).await;
        tokio::fs::write(&file, [0, 2]).await.unwrap();
        let diffs = before.finish().await;
        assert_eq!(diffs.len(), 1);
        assert!(diffs[0].path.ends_with("/sample.bin"));
    }

    #[tokio::test]
    async fn project_review_includes_staged_worktree_and_untracked_changes() {
        let repo = tempfile::tempdir().unwrap();
        let path = repo.path();
        init(path).await;
        tokio::fs::write(path.join("script.sh"), "original\n")
            .await
            .unwrap();
        git(path, &["add", "script.sh"]).await.unwrap();
        git(
            path,
            &[
                "-c",
                "user.name=Solar Test",
                "-c",
                "user.email=solar@example.invalid",
                "commit",
                "-qm",
                "Baseline",
            ],
        )
        .await
        .unwrap();
        tokio::fs::write(path.join("script.sh"), "staged\n")
            .await
            .unwrap();
        git(path, &["add", "script.sh"]).await.unwrap();
        tokio::fs::write(path.join("script.sh"), "original\n")
            .await
            .unwrap();
        tokio::fs::write(path.join("new with spaces.txt"), "added\n")
            .await
            .unwrap();
        let original_index = tokio::fs::read(path.join(".git/index")).await.unwrap();
        let review = working_tree(path).await.unwrap().unwrap();
        assert_eq!(review.files.len(), 2);
        let script = review
            .files
            .iter()
            .find(|diff| diff.path == "script.sh")
            .unwrap();
        assert!(script.patch.contains("+staged") && script.patch.contains("+original"));
        assert!(
            review
                .files
                .iter()
                .any(|diff| diff.path == "new with spaces.txt" && diff.patch.contains("+added"))
        );
        assert_eq!(
            tokio::fs::read(path.join(".git/index")).await.unwrap(),
            original_index
        );
    }

    #[tokio::test]
    async fn captures_incremental_edits_additions_and_deletions_without_touching_index() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("project");
        let workspace = temp.path().join("orbit/workspace");
        tokio::fs::create_dir_all(&repo).await.unwrap();
        tokio::fs::create_dir_all(&workspace).await.unwrap();
        init(&repo).await;
        tokio::fs::write(repo.join("edited.txt"), "already edited\n")
            .await
            .unwrap();
        tokio::fs::write(repo.join("removed.txt"), "remove me\n")
            .await
            .unwrap();
        git(&repo, &["add", "."]).await.unwrap();
        let index = tokio::fs::read(repo.join(".git/index")).await.unwrap();
        let snapshot = GitSnapshot::capture(&workspace, std::slice::from_ref(&repo)).await;
        tokio::fs::write(repo.join("edited.txt"), "tool update\n")
            .await
            .unwrap();
        tokio::fs::remove_file(repo.join("removed.txt"))
            .await
            .unwrap();
        tokio::fs::write(repo.join("new.txt"), "new contents\n")
            .await
            .unwrap();
        let diffs = snapshot.finish().await;
        assert_eq!(diffs.len(), 3);
        assert!(
            diffs
                .iter()
                .any(|d| d.patch.contains("-already edited") && d.patch.contains("+tool update"))
        );
        assert!(
            diffs
                .iter()
                .any(|d| d.path.ends_with("new.txt") && d.patch.contains("+new contents"))
        );
        assert!(
            diffs
                .iter()
                .any(|d| d.path.ends_with("removed.txt") && d.patch.contains("-remove me"))
        );
        assert_eq!(
            tokio::fs::read(repo.join(".git/index")).await.unwrap(),
            index
        );
    }

    #[tokio::test]
    async fn grants_cover_only_the_selected_subfolder_and_skip_ignored_files() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("project");
        let workspace = temp.path().join("orbit/workspace");
        tokio::fs::create_dir_all(repo.join("allowed"))
            .await
            .unwrap();
        tokio::fs::create_dir_all(&workspace).await.unwrap();
        init(&repo).await;
        tokio::fs::write(repo.join(".gitignore"), "ignored.txt\n")
            .await
            .unwrap();
        let snapshot = GitSnapshot::capture(&workspace, &[repo.join("allowed")]).await;
        tokio::fs::write(repo.join("outside.txt"), "outside grant\n")
            .await
            .unwrap();
        tokio::fs::write(repo.join("allowed/ignored.txt"), "ignored\n")
            .await
            .unwrap();
        tokio::fs::write(repo.join("allowed/visible.txt"), "visible\n")
            .await
            .unwrap();
        let diffs = snapshot.finish().await;
        assert_eq!(diffs.len(), 1);
        assert!(diffs[0].path.ends_with("allowed/visible.txt"));
    }
}
