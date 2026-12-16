//! Working-tree review for the launcher. Counts do not generate text patches.
#[cfg(feature = "desktop")]
use super::ProjectDiffObservations;
use super::{
    CheckoutDiff, FileDiff, FileFingerprint, MAX_FILE, MAX_FILES, MAX_PATCHES, MAX_SNAPSHOT,
    Observations, bounded_patch, deletion_stamp, git, path_from_bytes, tracked_patch,
    untracked_patch,
};
#[cfg(feature = "desktop")]
use crate::model::Orbit;
use crate::{
    engine::Engine,
    model::{Project, ProjectDiff},
    project_location::{git_remote, verify_checkout},
    sprite_resources::page_items,
    validation::validate_id,
};
use futures::{StreamExt, stream};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(feature = "desktop")]
use std::sync::atomic::Ordering;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    time::Duration,
};
use tokio::io::AsyncReadExt;

const REVIEW_TIMEOUT: Duration = Duration::from_secs(8);
const RELAY_OVERVIEW_TIMEOUT: Duration = Duration::from_secs(4);
#[cfg(feature = "desktop")]
const CACHE_FRESHNESS: Duration = Duration::from_millis(850);

#[derive(Default)]
struct Change {
    staged: bool,
    unstaged: bool,
    untracked: bool,
    additions: u64,
    deletions: u64,
    untracked_fingerprint: Option<[u8; 32]>,
    partial: bool,
}

pub(super) struct Worktree {
    files: BTreeMap<PathBuf, Change>,
    partial: bool,
    index_revision: Option<std::time::SystemTime>,
    remaining_bytes: u64,
}

#[cfg(any(feature = "desktop", test))]
pub(super) async fn scan(root: &Path) -> Result<Option<Worktree>, String> {
    scan_visible(root, |_| true).await
}

async fn scan_visible(
    root: &Path,
    visible: impl Fn(&Path) -> bool,
) -> Result<Option<Worktree>, String> {
    let Some(repository) = git(root, &["rev-parse", "--show-toplevel"]).await else {
        return if root
            .ancestors()
            .any(|directory| directory.join(".git").exists())
        {
            Err("Could not inspect this Git working folder".into())
        } else {
            Ok(None)
        };
    };
    let Some(repository) = git_path(&repository) else {
        return Err("Git returned an invalid working folder".into());
    };
    let repo = tokio::fs::canonicalize(repository)
        .await
        .map_err(|_| "The Git working folder is unavailable")?;
    if !root.starts_with(&repo) {
        return Err("The Git working folder escaped the saved project".into());
    }
    let (staged, unstaged, untracked) = tokio::join!(
        git(
            root,
            &[
                "diff",
                "--cached",
                "--numstat",
                "-z",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                "--relative",
                "--",
                ".",
            ]
        ),
        git(
            root,
            &[
                "diff",
                "--numstat",
                "-z",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                "--relative",
                "--",
                ".",
            ]
        ),
        git(
            root,
            &[
                "ls-files",
                "-z",
                "--others",
                "--exclude-standard",
                "--",
                "."
            ]
        ),
    );
    let mut tree = Worktree {
        files: BTreeMap::new(),
        partial: false,
        index_revision: None,
        remaining_bytes: MAX_SNAPSHOT as u64,
    };
    for (output, staged) in [(staged, true), (unstaged, false)] {
        if let Some(output) = output {
            tree.partial |= !merge_numstat(&mut tree.files, &output, staged, &visible);
        } else {
            tree.partial = true;
        }
    }
    if let Some(output) = untracked {
        for record in records(&output) {
            let Some(path) = relative_path(record) else {
                tree.partial = true;
                continue;
            };
            if !visible(&path) {
                continue;
            }
            let Some(change) = bounded_change(&mut tree.files, path.clone()) else {
                tree.partial = true;
                break;
            };
            change.untracked = true;
            let budget = tree.remaining_bytes.min(MAX_FILE);
            if let Some(bytes) = read_working_file(root, &path, budget).await {
                tree.remaining_bytes -= bytes.len() as u64;
                if !bytes.contains(&0) && std::str::from_utf8(&bytes).is_ok() {
                    change.additions = change.additions.saturating_add(text_line_count(&bytes));
                    change.untracked_fingerprint = Some(Sha256::digest(bytes).into());
                }
            } else {
                change.partial = true;
            }
        }
    } else {
        tree.partial = true;
    }
    if tree.files.values().any(|change| change.staged)
        && let Some(index) = git(root, &["rev-parse", "--git-path", "index"]).await
        && let Some(index) = git_path(&index)
    {
        tree.index_revision = tokio::fs::metadata(root.join(index))
            .await
            .ok()
            .and_then(|metadata| metadata.modified().ok());
    }
    Ok(Some(tree))
}

fn records(output: &[u8]) -> impl Iterator<Item = &[u8]> {
    output
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
}

fn relative_path(bytes: &[u8]) -> Option<PathBuf> {
    let path = path_from_bytes(bytes)?;
    (!path.as_os_str().is_empty()
        && path.to_str().is_some()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_))))
    .then_some(path)
}

fn git_path(bytes: &[u8]) -> Option<PathBuf> {
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    #[cfg(windows)]
    let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
    path_from_bytes(bytes)
}

fn bounded_change(files: &mut BTreeMap<PathBuf, Change>, path: PathBuf) -> Option<&mut Change> {
    if files.len() >= MAX_FILES && !files.contains_key(&path) {
        return None;
    }
    Some(files.entry(path).or_default())
}

fn merge_numstat(
    files: &mut BTreeMap<PathBuf, Change>,
    output: &[u8],
    staged: bool,
    visible: impl Fn(&Path) -> bool,
) -> bool {
    let mut complete = true;
    for row in records(output) {
        let mut parts = row.splitn(3, |byte| *byte == b'\t');
        let (Some(inserts), Some(removals), Some(path)) =
            (parts.next(), parts.next(), parts.next())
        else {
            complete = false;
            continue;
        };
        let Some(path) = relative_path(path) else {
            complete = false;
            continue;
        };
        if !visible(&path) {
            continue;
        }
        let Some(change) = bounded_change(files, path) else {
            return false;
        };
        let value = |bytes: &[u8]| {
            if bytes == b"-" {
                Some(0)
            } else {
                std::str::from_utf8(bytes).ok()?.parse::<u64>().ok()
            }
        };
        match (value(inserts), value(removals)) {
            (Some(additions), Some(deletions)) => {
                change.additions = change.additions.saturating_add(additions);
                change.deletions = change.deletions.saturating_add(deletions);
            }
            _ => change.partial = true,
        }
        if staged {
            change.staged = true;
        } else {
            change.unstaged = true;
        }
    }
    complete
}

fn text_line_count(bytes: &[u8]) -> u64 {
    bytes.iter().filter(|byte| **byte == b'\n').count() as u64
        + u64::from(bytes.last().is_some_and(|byte| *byte != b'\n'))
}

pub(super) async fn read_working_file(
    root: &Path,
    relative: &Path,
    maximum: u64,
) -> Option<Vec<u8>> {
    let file = root.join(relative);
    let metadata = tokio::fs::symlink_metadata(&file).await.ok()?;
    if !metadata.is_file() || metadata.len() > maximum {
        return None;
    }
    let scope = cap_std::fs::Dir::open_ambient_dir(root, cap_std::ambient_authority()).ok()?;
    let opened = scope.open(relative).ok()?;
    if !opened.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    tokio::fs::File::from_std(opened.into_std())
        .take(maximum + 1)
        .read_to_end(&mut bytes)
        .await
        .ok()?;
    (bytes.len() as u64 <= maximum).then_some(bytes)
}

async fn owner_for_file<'a>(
    root: &Path,
    relative: &Path,
    change: &Change,
    observations: &'a Observations,
    sprites: &BTreeSet<String>,
    remaining_bytes: &mut u64,
) -> Option<&'a str> {
    let path = root.join(relative);
    let item = observations.get(&path)?;
    if !sprites.contains(&item.sprite_id) {
        return None;
    }
    let matches = match &item.fingerprint {
        FileFingerprint::Text(expected) => {
            let result = if let Some(digest) = &change.untracked_fingerprint {
                *digest
            } else {
                let bytes =
                    read_working_file(root, relative, (*remaining_bytes).min(MAX_FILE)).await?;
                *remaining_bytes -= bytes.len() as u64;
                Sha256::digest(bytes).into()
            };
            result == *expected
        }
        FileFingerprint::Deleted(expected) => deletion_stamp(&path) == Some(*expected),
    };
    matches.then_some(item.sprite_id.as_str())
}

pub(super) async fn materialize(
    root: &Path,
    tree: Worktree,
    sprite_id: Option<String>,
    select: impl Fn(&Path) -> bool,
) -> CheckoutDiff {
    let mut result = CheckoutDiff {
        sprite_id,
        files: Vec::new(),
        truncated: tree.partial,
    };
    let mut preview_bytes = 0;
    for (relative, change) in tree.files {
        if !select(&relative) {
            continue;
        }
        if result.files.len() >= MAX_PATCHES || preview_bytes >= 512 * 1024 {
            result.truncated = true;
            break;
        }
        let Some(label) = relative.to_str() else {
            continue;
        };
        let mut previews = Vec::new();
        if change.staged || change.unstaged {
            previews.push(tracked_patch(root, label, change.staged, change.unstaged).await);
        }
        if change.untracked {
            previews.push(untracked_patch(root, &relative, label).await);
        }
        let mut truncated = change.partial;
        let mut patch = String::new();
        for preview in previews {
            let (text, omitted) = preview.unwrap_or_else(|| {
                (
                    "This file changed. A text preview is unavailable.".into(),
                    true,
                )
            });
            if !patch.is_empty() {
                patch.push('\n');
            }
            patch.push_str(&text);
            truncated |= omitted;
        }
        let (patch, trimmed) = bounded_patch(patch);
        preview_bytes += patch.len();
        result.files.push(FileDiff {
            path: label.into(),
            patch,
            truncated: truncated || trimmed,
        });
    }
    result
}

#[cfg(feature = "desktop")]
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Overview {
    rows: Vec<OverviewRow>,
    partial: bool,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct OverviewRow {
    project_id: String,
    sprite_id: Option<String>,
    additions: u64,
    deletions: u64,
    file_count: usize,
    truncated: bool,
    revision: String,
}

#[cfg(feature = "desktop")]
pub(super) struct CachedOverview {
    sprite_id: Option<String>,
    generation: u64,
    sampled_at: tokio::time::Instant,
    data: Overview,
}

struct CheckoutScope {
    project_id: String,
    sprite_id: Option<String>,
    root: PathBuf,
}

#[cfg(feature = "desktop")]
fn sources(
    engine: &Engine,
    projects: &[Project],
    sprites: &BTreeSet<String>,
    filter: Option<&str>,
    unattributed: bool,
    observations: &Observations,
) -> (Vec<CheckoutScope>, bool) {
    let mut scopes = Vec::new();
    let mut partial = false;
    for project in projects {
        if project.git_url.is_some() {
            if unattributed {
                continue;
            }
            for sprite in sprites
                .iter()
                .filter(|sprite| filter.is_none_or(|id| id == sprite.as_str()))
            {
                match engine.project_directory_for_sprite(project, sprite) {
                    Ok(root) if root.is_dir() => scopes.push(CheckoutScope {
                        project_id: project.id.clone(),
                        sprite_id: Some(sprite.clone()),
                        root,
                    }),
                    Ok(_) => {}
                    Err(_) => partial = true,
                }
            }
        } else {
            if let Some(sprite) = filter
                && !observations.iter().any(|(path, entry)| {
                    entry.sprite_id == sprite && path.starts_with(&project.directory)
                })
            {
                continue;
            }
            match engine.approved_source(&project.directory) {
                Ok(root) if root.is_dir() => scopes.push(CheckoutScope {
                    project_id: project.id.clone(),
                    sprite_id: None,
                    root,
                }),
                _ => partial = true,
            }
        }
    }
    (scopes, partial)
}

#[cfg(feature = "desktop")]
fn sprite_ids(engine: &Engine) -> Result<BTreeSet<String>, String> {
    Ok(engine
        .store
        .list::<Orbit>("orbits")?
        .into_iter()
        .map(|sprite| sprite.id)
        .collect())
}

#[cfg(feature = "desktop")]
pub(super) async fn project_overview(
    engine: &Engine,
    filter: Option<String>,
) -> Result<Overview, String> {
    let state = &engine.project_diff_observations;
    let mut cache = state.cache.lock().await;
    let generation = state.generation.load(Ordering::Relaxed);
    if let Some(cached) = cache.as_ref()
        && cached.sprite_id == filter
        && cached.generation == generation
        && cached.sampled_at.elapsed() < CACHE_FRESHNESS
    {
        return Ok(cached.data.clone());
    }
    let projects = engine.store.list::<Project>("projects")?;
    let sprites = sprite_ids(engine)?;
    let observed = ProjectDiffObservations::load(&engine.store)?;
    let (scopes, partial) = sources(
        engine,
        &projects,
        &sprites,
        filter.as_deref(),
        false,
        &observed,
    );
    let mut overview = Overview {
        rows: Vec::new(),
        partial,
    };
    let scans = stream::iter(scopes)
        .map(|scope| {
            let filter = filter.as_deref();
            let observed = &observed;
            let sprites = &sprites;
            async move {
                match scan(&scope.root).await? {
                    Some(tree) => Ok(count_rows(&scope, tree, filter, observed, sprites).await),
                    None => Ok::<_, String>((Vec::new(), scope.sprite_id.is_some())),
                }
            }
        })
        .buffer_unordered(4);
    tokio::pin!(scans);
    let deadline = tokio::time::Instant::now() + REVIEW_TIMEOUT;
    loop {
        match tokio::time::timeout_at(deadline, scans.next()).await {
            Ok(Some(Ok((rows, partial)))) => {
                overview.rows.extend(rows);
                overview.partial |= partial;
            }
            Ok(Some(Err(_))) => overview.partial = true,
            Ok(None) => break,
            Err(_) => {
                overview.partial = true;
                break;
            }
        }
    }
    overview.rows.sort_unstable_by(|left, right| {
        (&left.project_id, &left.sprite_id).cmp(&(&right.project_id, &right.sprite_id))
    });
    *cache = Some(CachedOverview {
        sprite_id: filter.clone(),
        generation,
        sampled_at: tokio::time::Instant::now(),
        data: overview.clone(),
    });
    Ok(overview)
}

#[derive(Default)]
struct Stats {
    additions: u64,
    deletions: u64,
    count: usize,
    partial: bool,
    revision: DefaultHasher,
}

async fn count_rows(
    scope: &CheckoutScope,
    tree: Worktree,
    filter: Option<&str>,
    observed: &Observations,
    sprites: &BTreeSet<String>,
) -> (Vec<OverviewRow>, bool) {
    let mut rows = BTreeMap::<Option<String>, Stats>::new();
    let mut remaining = tree.remaining_bytes;
    for (path, change) in tree.files {
        let mut owner = scope.sprite_id.as_deref();
        if owner.is_none() {
            owner = owner_for_file(
                &scope.root,
                &path,
                &change,
                observed,
                sprites,
                &mut remaining,
            )
            .await;
        }
        if filter.is_some() && owner != filter {
            continue;
        }
        let stats = rows.entry(owner.map(str::to_owned)).or_default();
        stats.additions = stats.additions.saturating_add(change.additions);
        stats.deletions = stats.deletions.saturating_add(change.deletions);
        stats.count += 1;
        stats.partial |= change.partial;
        (
            &path,
            change.additions,
            change.deletions,
            change.staged,
            change.unstaged,
            change.untracked,
        )
            .hash(&mut stats.revision);
        if change.staged {
            tree.index_revision.hash(&mut stats.revision);
        }
        change.untracked_fingerprint.hash(&mut stats.revision);
        if let Ok(metadata) = tokio::fs::symlink_metadata(scope.root.join(&path)).await {
            (metadata.len(), metadata.modified().ok()).hash(&mut stats.revision);
        }
    }
    let partial = tree.partial || rows.values().any(|stats| stats.partial);
    let rows = rows
        .into_iter()
        .map(|(sprite_id, stats)| OverviewRow {
            project_id: scope.project_id.clone(),
            sprite_id,
            additions: stats.additions,
            deletions: stats.deletions,
            file_count: stats.count,
            truncated: stats.partial || tree.partial,
            revision: format!("{:x}", stats.revision.finish()),
        })
        .collect();
    (rows, partial)
}

struct RelayProjectGrants {
    projects: Vec<Project>,
    denied: Vec<PathBuf>,
}

fn same_project(left: &Project, right: &Project) -> bool {
    left.id == right.id
        && left.directory == right.directory
        && left.git_url == right.git_url
        && left.git_identity == right.git_identity
}

impl Engine {
    fn relay_project_grants(&self, sprite_id: &str) -> Result<RelayProjectGrants, String> {
        let _write = self
            .orbit_write
            .lock()
            .map_err(|_| "Project access is unavailable")?;
        self.ensure_running()?;
        let sprite = self.orbit(sprite_id)?;
        if !sprite.enabled {
            return Err("This Sprite is unavailable.".into());
        }
        let denied = self.denied_project_roots(&[sprite_id.to_owned()])?;
        let mut projects = self.projects_for_sprites(&[sprite])?;
        projects.retain(|project| {
            project.git_url.is_some()
                || !denied
                    .iter()
                    .any(|root| Path::new(&project.directory).starts_with(root))
        });
        Ok(RelayProjectGrants { projects, denied })
    }

    pub async fn relay_projects_page(
        &self,
        sprite_id: &str,
        before: Option<&str>,
    ) -> Result<Value, String> {
        let RelayProjectGrants { projects, denied } = self.relay_project_grants(sprite_id)?;
        let (page, next_cursor) = page_items(projects.into_iter(), before, |project| &project.id)?;
        let observed = super::ProjectDiffObservations::load(&self.store)?;
        let sprites = BTreeSet::from([sprite_id.to_owned()]);
        let mut summaries = BTreeMap::new();
        {
            let scans = stream::iter(page.clone())
                .map(|project| {
                    let (observed, sprites, denied) = (&observed, &sprites, &denied);
                    async move {
                        if project.git_url.is_none()
                            && !observed.iter().any(|(path, item)| {
                                item.sprite_id == sprite_id && path.starts_with(&project.directory)
                            })
                        {
                            return None;
                        }
                        let (scope, tree) =
                            relay_worktree(self, &project, sprite_id, observed, sprites, denied)
                                .await
                                .ok()??;
                        let (rows, _) =
                            count_rows(&scope, tree, Some(sprite_id), observed, sprites).await;
                        rows.into_iter().next()
                    }
                })
                .buffer_unordered(4);
            tokio::pin!(scans);
            let deadline = tokio::time::Instant::now() + RELAY_OVERVIEW_TIMEOUT;
            while let Ok(Some(row)) = tokio::time::timeout_at(deadline, scans.next()).await {
                if let Some(row) = row {
                    summaries.insert(row.project_id.clone(), row);
                }
            }
        }
        let current = self.relay_project_grants(sprite_id)?;
        if denied != current.denied {
            summaries.clear();
        }
        let items: Vec<_> = page.iter().filter_map(|project| {
            let project = current.projects.iter().find(|candidate| same_project(project, candidate))?;
            let mut item = json!({
                "id": project.id, "spriteId": sprite_id, "name": project.name,
                "source": if project.git_url.is_some() { "git" } else { "folder" },
            });
            if let Some(row) = summaries.remove(&project.id) {
                item["diff"] = json!({
                    "additions": row.additions, "deletions": row.deletions, "fileCount": row.file_count,
                    "truncated": row.truncated, "revision": row.revision,
                });
            }
            Some(item)
        }).collect();
        Ok(json!({"kind": "spriteResources", "items": items, "nextCursor": next_cursor}))
    }

    pub async fn relay_project_diff(
        &self,
        sprite_id: &str,
        project_id: &str,
    ) -> Result<Value, String> {
        validate_id(project_id)?;
        let RelayProjectGrants { projects, denied } = self.relay_project_grants(sprite_id)?;
        let project = projects
            .into_iter()
            .find(|project| project.id == project_id)
            .ok_or("This project is unavailable to the shared Sprite.")?;
        let observed = super::ProjectDiffObservations::load(&self.store)?;
        let sprites = BTreeSet::from([sprite_id.to_owned()]);
        let mut diff = ProjectDiff {
            is_git: project.git_url.is_some(),
            checkouts: Vec::new(),
        };
        let operation = async {
            let Some((scope, tree)) =
                relay_worktree(self, &project, sprite_id, &observed, &sprites, &denied).await?
            else {
                return Ok::<_, String>(None);
            };
            let mut checkout = materialize(&scope.root, tree, scope.sprite_id, |_| true).await;
            let redactor = self.vault.redactor()?;
            for file in &mut checkout.files {
                redactor.scrub(&mut file.path);
                redactor.scrub(&mut file.patch);
                let (bounded, trimmed) = bounded_patch(std::mem::take(&mut file.patch));
                file.patch = bounded;
                file.truncated |= trimmed;
            }
            Ok(Some(checkout))
        };
        if let Some(checkout) = tokio::time::timeout(REVIEW_TIMEOUT, operation)
            .await
            .map_err(|_| "Reading project changes timed out. Try refreshing the preview.")??
        {
            diff.is_git = true;
            diff.checkouts.push(checkout);
        }
        let current = self.relay_project_grants(sprite_id)?;
        if current.denied != denied
            || !current
                .projects
                .iter()
                .any(|candidate| same_project(candidate, &project))
        {
            return Err(
                "Project access changed. Refresh the Sprite’s projects and try again.".into(),
            );
        }
        self.project_directory_for_sprite(&project, sprite_id)
            .map_err(
                |_| "The project folder changed on the host. Refresh the preview and try again.",
            )?;
        Ok(json!({"kind": "projectDiff", "projectId": project_id, "diff": diff}))
    }
}

async fn relay_worktree(
    engine: &Engine,
    project: &Project,
    sprite_id: &str,
    observed: &Observations,
    sprites: &BTreeSet<String>,
    denied: &[PathBuf],
) -> Result<Option<(CheckoutScope, Worktree)>, String> {
    let root = engine
        .project_directory_for_sprite(project, sprite_id)
        .map_err(|_| "The project folder is unavailable on the host.")?;
    if denied.iter().any(|path| root.starts_with(path)) {
        return Err("This project is unavailable to the shared Sprite.".into());
    }
    if let Some(url) = project.git_url.as_deref() {
        if !root.is_dir() {
            return Ok(None);
        }
        let identity = git_remote(url)?.identity;
        let checkout = root.clone();
        tokio::task::spawn_blocking(move || verify_checkout(&checkout, &identity))
            .await
            .map_err(|_| "Could not verify the host’s project checkout.")??;
    }
    let Some(mut tree) = scan_visible(&root, |relative| {
        !denied
            .iter()
            .any(|path| root.join(relative).starts_with(path))
    })
    .await?
    else {
        return Ok(None);
    };
    if project.git_url.is_none() {
        let mut selected = BTreeSet::new();
        let mut remaining = tree.remaining_bytes;
        for (path, change) in &tree.files {
            if owner_for_file(&root, path, change, observed, sprites, &mut remaining).await
                == Some(sprite_id)
            {
                selected.insert(path.clone());
            }
        }
        tree.files.retain(|path, _| selected.contains(path));
    }
    Ok(Some((
        CheckoutScope {
            root,
            project_id: project.id.clone(),
            sprite_id: Some(sprite_id.to_owned()),
        },
        tree,
    )))
}

#[cfg(feature = "desktop")]
pub(super) async fn project_detail(
    engine: &Engine,
    project_id: &str,
    filter: Option<&str>,
    unattributed: bool,
) -> Result<ProjectDiff, String> {
    if filter.is_some() && unattributed {
        return Err("Choose a Sprite or unattributed changes".into());
    }
    let project = engine.project(project_id)?;
    let sprites = sprite_ids(engine)?;
    let observed = ProjectDiffObservations::load(&engine.store)?;
    let (scopes, partial) = sources(
        engine,
        std::slice::from_ref(&project),
        &sprites,
        None,
        unattributed,
        &observed,
    );
    if scopes.is_empty() && partial {
        return Err("The saved project working folder is unavailable".into());
    }
    let redactor = engine.vault.redactor()?;
    let mut is_git = project.git_url.is_some();
    let mut checkouts = Vec::new();
    for scope in scopes.into_iter().filter(|scope| {
        scope
            .sprite_id
            .as_deref()
            .is_none_or(|id| filter.is_none_or(|filter| filter == id))
    }) {
        let operation = async {
            let Some(tree) = scan(&scope.root).await? else {
                return Ok::<_, String>(None);
            };
            let selected = if scope.sprite_id.is_none() && (filter.is_some() || unattributed) {
                let mut remaining = tree.remaining_bytes;
                let mut selected = BTreeSet::new();
                for (path, change) in &tree.files {
                    if owner_for_file(
                        &scope.root,
                        path,
                        change,
                        &observed,
                        &sprites,
                        &mut remaining,
                    )
                    .await
                        == filter
                    {
                        selected.insert(path.clone());
                    }
                }
                Some(selected)
            } else {
                None
            };
            let sprite_id = scope.sprite_id.or_else(|| filter.map(str::to_owned));
            let mut checkout = materialize(&scope.root, tree, sprite_id, |path| {
                selected.as_ref().is_none_or(|items| items.contains(path))
            })
            .await;
            checkout.truncated |= partial;
            for file in &mut checkout.files {
                redactor.scrub(&mut file.path);
                redactor.scrub(&mut file.patch);
            }
            Ok(Some(checkout))
        };
        if let Some(checkout) = tokio::time::timeout(REVIEW_TIMEOUT, operation)
            .await
            .map_err(|_| "Reading project changes timed out. Try refreshing the preview.")??
        {
            is_git = true;
            checkouts.push(checkout);
        }
    }
    Ok(ProjectDiff { is_git, checkouts })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use crate::tool_diffs::{GitSnapshot, ProjectDiffObservations};

    async fn run_git(path: &Path, arguments: &[&str]) {
        assert!(git(path, arguments).await.is_some());
    }

    #[tokio::test]
    async fn diff_numstat_counts_staged_unstaged_and_untracked_without_writes() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        run_git(&root, &["init", "-q"]).await;
        tokio::fs::write(root.join("tracked file"), "one\ntwo\n")
            .await
            .unwrap();
        run_git(&root, &["add", "."]).await;
        run_git(
            &root,
            &[
                "-c",
                "user.name=Solar",
                "-c",
                "user.email=solar@example.invalid",
                "commit",
                "-qm",
                "baseline",
            ],
        )
        .await;
        tokio::fs::write(root.join("tracked file"), "one\nthree\n")
            .await
            .unwrap();
        run_git(&root, &["add", "."]).await;
        tokio::fs::write(root.join("tracked file"), "one\nthree\nfour\n")
            .await
            .unwrap();
        tokio::fs::write(root.join("new"), "line one\nline two")
            .await
            .unwrap();
        tokio::fs::write(root.join("binary"), &[0u8, 1, 2, b'\n'])
            .await
            .unwrap();
        let index = tokio::fs::read(root.join(".git/index")).await.unwrap();
        let tree = scan(&root).await.unwrap().unwrap();
        let tracked = &tree.files[Path::new("tracked file")];
        assert!(tracked.staged && tracked.unstaged);
        assert_eq!((tracked.additions, tracked.deletions), (2, 1));
        assert_eq!(tree.files[Path::new("new")].additions, 2);
        assert_eq!(tree.files[Path::new("binary")].additions, 0);
        assert_eq!(tree.files.len(), 3);
        assert_eq!(
            tokio::fs::read(root.join(".git/index")).await.unwrap(),
            index
        );
    }

    #[tokio::test]
    async fn local_diff_ownership_follows_current_observed_content_and_survives_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let project = root.join("repo");
        let workspace = root.join("sprite/workspace");
        tokio::fs::create_dir_all(&project).await.unwrap();
        tokio::fs::create_dir_all(&workspace).await.unwrap();
        run_git(&project, &["init", "-q"]).await;
        tokio::fs::write(project.join("written"), "first\n")
            .await
            .unwrap();
        tokio::fs::write(project.join("deleted"), "remove me\n")
            .await
            .unwrap();
        run_git(&project, &["add", "."]).await;
        run_git(
            &project,
            &[
                "-c",
                "user.name=Solar",
                "-c",
                "user.email=solar@example.invalid",
                "commit",
                "-qm",
                "baseline",
            ],
        )
        .await;
        tokio::fs::write(project.join("manual"), "outside the Sprite tool\n")
            .await
            .unwrap();
        let before =
            GitSnapshot::capture_scoped(&workspace, std::slice::from_ref(&project), &[]).await;
        tokio::fs::write(project.join("written"), "sprite\n")
            .await
            .unwrap();
        tokio::fs::remove_file(project.join("deleted"))
            .await
            .unwrap();
        let changes = before.finish_with_changes(|_| {}).await.files;
        assert_eq!(changes.len(), 2);
        let db = root.join("observations.sqlite");
        let store = Store::open(&db).unwrap();
        ProjectDiffObservations::default()
            .record("sprite", changes, &store)
            .unwrap();
        drop(store);
        let observed = ProjectDiffObservations::load(&Store::open(&db).unwrap()).unwrap();
        let sprites = BTreeSet::from(["sprite".to_owned()]);
        let tree = scan(&project).await.unwrap().unwrap();
        for (path, expected) in [
            ("written", Some("sprite")),
            ("deleted", Some("sprite")),
            ("manual", None),
        ] {
            let relative = Path::new(path);
            let mut remaining = tree.remaining_bytes;
            assert_eq!(
                owner_for_file(
                    &project,
                    relative,
                    &tree.files[relative],
                    &observed,
                    &sprites,
                    &mut remaining
                )
                .await,
                expected
            );
        }
        // Same line and byte counts do not preserve ownership after an external edit.
        tokio::fs::write(project.join("written"), "manual\n")
            .await
            .unwrap();
        let tree = scan(&project).await.unwrap().unwrap();
        let relative = Path::new("written");
        let mut remaining = tree.remaining_bytes;
        assert_eq!(
            owner_for_file(
                &project,
                relative,
                &tree.files[relative],
                &observed,
                &sprites,
                &mut remaining
            )
            .await,
            None
        );
    }

    #[tokio::test]
    async fn git_subfolder_overview_and_details_exclude_sibling_changes() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let scope = root.join("scope");
        tokio::fs::create_dir_all(&scope).await.unwrap();
        run_git(&root, &["init", "-q"]).await;
        tokio::fs::write(scope.join("inside"), "inside\n")
            .await
            .unwrap();
        tokio::fs::write(root.join("outside"), "outside\n")
            .await
            .unwrap();
        run_git(&root, &["add", "."]).await;
        let tree = scan(&scope).await.unwrap().unwrap();
        assert_eq!(
            tree.files.keys().collect::<Vec<_>>(),
            [&PathBuf::from("inside")]
        );
        let details = materialize(&scope, tree, None, |_| true).await;
        assert_eq!(details.files[0].path, "inside");
        assert!(details.files[0].patch.contains("+inside"));
        assert!(!details.files[0].patch.contains("outside"));
    }

    fn add_review_sprites(engine: &Engine) {
        crate::test_support::add_assistant(engine);
        let mut other = engine.orbit("assistant").unwrap();
        other.id = "other".into();
        other.name = "Other Sprite".into();
        engine.save_orbit(other).unwrap();
    }

    #[tokio::test]
    async fn relay_local_project_previews_follow_current_grants_and_attribution() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let repo = root.join("repo");
        let restricted = repo.join("restricted");
        let unrelated = root.join("unrelated");
        tokio::fs::create_dir_all(&restricted).await.unwrap();
        tokio::fs::create_dir(&unrelated).await.unwrap();
        let engine = Engine::open_headless(root.join("solar")).unwrap();
        add_review_sprites(&engine);
        // These are distinct approved folders before their parent becomes a Git repo.
        for (id, path) in [
            ("whole", &repo),
            ("nested", &restricted),
            ("unrelated", &unrelated),
        ] {
            engine
                .save_project(Project {
                    id: id.into(),
                    name: String::new(),
                    directory: path.to_str().unwrap().into(),
                    description: String::new(),
                    git_url: None,
                    git_identity: None,
                })
                .unwrap();
        }
        for (project, sprite) in [
            ("whole", "assistant"),
            ("nested", "assistant"),
            ("whole", "other"),
            ("unrelated", "other"),
        ] {
            engine
                .set_project_sprite_access(project, sprite, true)
                .unwrap();
        }

        run_git(&repo, &["init", "-q"]).await;
        for name in [
            "owned.txt",
            "other.txt",
            "manual.txt",
            "restricted/nested.txt",
        ] {
            tokio::fs::write(repo.join(name), "baseline\n")
                .await
                .unwrap();
        }
        run_git(&repo, &["add", "."]).await;
        run_git(
            &repo,
            &[
                "-c",
                "user.name=Solar",
                "-c",
                "user.email=solar@example.invalid",
                "commit",
                "-qm",
                "baseline",
            ],
        )
        .await;
        for (sprite, files) in [
            (
                "assistant",
                &[
                    ("owned.txt", "assistant edit\n"),
                    ("restricted/nested.txt", "restricted edit\n"),
                ][..],
            ),
            ("other", &[("other.txt", "other Sprite edit\n")][..]),
        ] {
            let snapshot = GitSnapshot::capture_scoped(
                &engine.workspace(sprite).unwrap(),
                std::slice::from_ref(&repo),
                &[],
            )
            .await;
            for (path, content) in files {
                tokio::fs::write(repo.join(path), content).await.unwrap();
            }
            let observed = snapshot.finish_with_changes(|_| {}).await.files;
            assert_eq!(observed.len(), files.len());
            engine
                .project_diff_observations
                .record(sprite, observed, &engine.store)
                .unwrap();
        }
        tokio::fs::write(repo.join("manual.txt"), "unattributed edit\n")
            .await
            .unwrap();
        engine
            .set_project_sprite_access("nested", "assistant", false)
            .unwrap();

        let catalog = engine.relay_projects_page("assistant", None).await.unwrap();
        let projects = catalog["items"].as_array().unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0]["id"], "whole");
        assert_eq!(projects[0]["spriteId"], "assistant");
        assert_eq!(projects[0]["source"], "folder");
        assert_eq!(projects[0]["diff"]["fileCount"], 1);
        assert!(projects[0].get("directory").is_none());
        let other_catalog = engine.relay_projects_page("other", None).await.unwrap();
        assert!(
            other_catalog["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["id"] == "unrelated" && item.get("diff").is_none())
        );

        for (sprite, path, addition) in [
            ("assistant", "owned.txt", "+assistant edit"),
            ("other", "other.txt", "+other Sprite edit"),
        ] {
            let preview = engine.relay_project_diff(sprite, "whole").await.unwrap();
            assert_eq!(preview["diff"]["checkouts"][0]["spriteId"], sprite);
            let files = preview["diff"]["checkouts"][0]["files"].as_array().unwrap();
            assert_eq!(files.len(), 1);
            assert_eq!(files[0]["path"], path);
            assert!(files[0]["patch"].as_str().unwrap().contains(addition));
        }
        for project in ["nested", "unrelated"] {
            assert!(
                engine
                    .relay_project_diff("assistant", project)
                    .await
                    .is_err()
            );
        }
        engine
            .set_project_sprite_access("whole", "assistant", false)
            .unwrap();
        assert_eq!(
            engine.relay_projects_page("assistant", None).await.unwrap()["items"],
            json!([])
        );
        assert!(
            engine
                .relay_project_diff("assistant", "whole")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn relay_git_project_reviews_only_the_selected_verified_checkout() {
        let directory = tempfile::tempdir().unwrap();
        let engine = Engine::open_headless(directory.path().join("solar")).unwrap();
        add_review_sprites(&engine);
        let origin = "https://example.invalid/solar/fictional.git";
        let project = engine
            .save_project(Project {
                id: "managed".into(),
                name: String::new(),
                directory: String::new(),
                description: String::new(),
                git_url: Some(origin.into()),
                git_identity: None,
            })
            .unwrap();
        for sprite in ["assistant", "other"] {
            engine
                .set_project_sprite_access(&project.id, sprite, true)
                .unwrap();
            let checkout = engine
                .project_directory_for_sprite(&project, sprite)
                .unwrap();
            tokio::fs::create_dir_all(&checkout).await.unwrap();
            run_git(&checkout, &["init", "-q"]).await;
            run_git(&checkout, &["remote", "add", "origin", origin]).await;
            let filename = format!("{sprite}.txt");
            tokio::fs::write(checkout.join(&filename), format!("{sprite} edits\n"))
                .await
                .unwrap();
        }

        for sprite in ["assistant", "other"] {
            let catalog = engine.relay_projects_page(sprite, None).await.unwrap();
            let item = &catalog["items"][0];
            assert_eq!(item["source"], "git");
            assert_eq!(item["diff"]["fileCount"], 1);
            assert!(item.get("gitUrl").is_none());
            assert!(item.get("directory").is_none());
            let result = engine
                .relay_project_diff(sprite, &project.id)
                .await
                .unwrap();
            let checkout = &result["diff"]["checkouts"][0];
            assert_eq!(checkout["spriteId"], sprite);
            let files = checkout["files"].as_array().unwrap();
            assert_eq!(files.len(), 1);
            assert_eq!(files[0]["path"], format!("{sprite}.txt"));
            assert!(
                files[0]["patch"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("+{sprite} edits"))
            );
        }
        let checkout = engine
            .project_directory_for_sprite(&project, "assistant")
            .unwrap();
        run_git(
            &checkout,
            &[
                "remote",
                "set-url",
                "origin",
                "https://example.invalid/solar/other.git",
            ],
        )
        .await;
        assert!(
            engine
                .relay_project_diff("assistant", &project.id)
                .await
                .is_err()
        );
    }
}
