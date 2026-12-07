use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

pub(crate) struct GitRemote {
    pub url: String,
    pub identity: String,
    pub name: String,
}

pub(crate) fn git_remote(value: &str) -> Result<GitRemote, String> {
    const INVALID: &str =
        "Enter an HTTPS or SSH Git repository URL without an embedded password, query, or fragment";
    let value = value.trim();
    if value.len() > 2048
        || value
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
        || value.contains('\\')
    {
        return Err(INVALID.into());
    }
    let address = if value.contains("://") {
        value.to_owned()
    } else {
        let (host, path) = value.split_once(':').ok_or(INVALID)?;
        if host.is_empty()
            || host.starts_with('-')
            || host.contains(['/', '?', '#', '%'])
            || path.starts_with(['~', ':'])
        {
            return Err(INVALID.into());
        }
        format!("ssh://{host}/{}", path.trim_start_matches('/'))
    };
    let url = url::Url::parse(&address).map_err(|_| INVALID)?;
    if !matches!(url.scheme(), "https" | "ssh")
        || url.host_str().is_none()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.password().is_some()
        || (url.scheme() == "https" && !url.username().is_empty())
        || !url
            .username()
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-' | b'.'))
        || url.username().starts_with('-')
    {
        return Err(INVALID.into());
    }
    let decoded = decode_path(url.path()).ok_or(INVALID)?;
    let path = decoded.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    if path.is_empty()
        || path.contains('\\')
        || path.chars().any(char::is_control)
        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(INVALID.into());
    }
    let name = path.rsplit('/').next().ok_or(INVALID)?;
    if name.len() > 200 {
        return Err("The Git repository name is too long".into());
    }
    let host = url
        .host_str()
        .ok_or(INVALID)?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let port = url
        .port()
        .filter(|port| !matches!((url.scheme(), port), ("https", 443) | ("ssh", 22)));
    let host = port.map_or(host.clone(), |port| format!("{host}:{port}"));
    let identity = format!(
        "{host}/{}",
        if host == "github.com" {
            path.to_ascii_lowercase()
        } else {
            path.to_owned()
        }
    );
    Ok(GitRemote {
        url: value.to_owned(),
        identity,
        name: name.to_owned(),
    })
}

fn decode_path(path: &str) -> Option<String> {
    let mut bytes = path.bytes();
    let mut decoded = Vec::with_capacity(path.len());
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)? as u8;
            let low = char::from(bytes.next()?).to_digit(16)? as u8;
            decoded.push(high * 16 + low);
        } else {
            decoded.push(byte);
        }
    }
    String::from_utf8(decoded).ok()
}

pub(crate) fn local_git_identity(root: &Path) -> Option<String> {
    let mut command = git_command(root);
    command.args(["config", "--local", "--get", "remote.origin.url"]);
    let output = git_read(command)?;
    git_remote(std::str::from_utf8(&output).ok()?)
        .ok()
        .map(|origin| origin.identity)
}

pub(crate) fn verify_checkout(directory: &Path, expected_git_identity: &str) -> Result<(), String> {
    if !std::fs::symlink_metadata(directory.join(".git"))
        .is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink())
        || find_git_root(directory).as_deref() != Some(directory)
        || local_git_identity(directory).as_deref() != Some(expected_git_identity)
    {
        return Err("The managed checkout folder already contains a different project".into());
    }
    Ok(())
}

pub(crate) fn clone_repository(
    remote: &str,
    staging: &Path,
    cancellation: &CancellationToken,
) -> Result<(), String> {
    if cancellation.is_cancelled() {
        return Err("Cancelled".into());
    }
    let mut command = git_command(staging);
    #[cfg(windows)]
    command.args(["-c", "core.hooksPath=NUL"]);
    #[cfg(not(windows))]
    command.args(["-c", "core.hooksPath=/dev/null"]);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command
        .args([
            "clone",
            "--no-recurse-submodules",
            "--template=",
            "--",
            remote,
            ".",
        ])
        .env("GIT_ALLOW_PROTOCOL", "https:ssh")
        .stdout(Stdio::null());
    let mut child = command
        .spawn()
        .map_err(|_| "Git is unavailable on this computer")?;
    let started = Instant::now();
    loop {
        if cancellation.is_cancelled() || started.elapsed() >= Duration::from_secs(300) {
            stop_git(&mut child);
            return Err(if cancellation.is_cancelled() {
                "Cancelled"
            } else {
                "Git checkout timed out"
            }
            .into());
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => return Err("Git could not clone this repository. Check its URL and your Git authentication on this computer.".into()),
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(_) => {
                stop_git(&mut child);
                return Err("Could not wait for Git checkout".into());
            }
        }
    }
}

fn stop_git(child: &mut Child) {
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(child.id()) {
        // The child started a new process group with its own PID.
        unsafe { libc::kill(-pid, libc::SIGKILL) };
    }
    #[cfg(windows)]
    let _ = Command::new("taskkill")
        .args(["/PID", &child.id().to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectLocation {
    pub directory: String,
    pub name: String,
    pub is_git_root: bool,
}

/// Resolve from the chosen folder without changing Git state or executing hooks.
/// A worktree is its own project even when it shares another repository's objects.
pub(crate) fn resolve(directory: &str) -> Result<ProjectLocation, String> {
    let selected = std::fs::canonicalize(directory)
        .map_err(|error| format!("Select an existing project folder: {error}"))?;
    if !selected.is_dir() {
        return Err("The project path must be a folder".into());
    }
    let git_root = find_git_root(&selected);
    let directory = git_root.as_ref().unwrap_or(&selected);
    let name = directory
        .file_name()
        .filter(|name| !name.is_empty())
        .ok_or("Select a named project folder instead of the filesystem root")?
        .to_str()
        .ok_or("Project folders must have a UTF-8 name")?
        .to_owned();
    if name.len() > 200 {
        return Err("The project folder name is too long".into());
    }
    Ok(ProjectLocation {
        directory: directory
            .to_str()
            .ok_or("Project folders must have a UTF-8 path")?
            .to_owned(),
        name,
        is_git_root: git_root.is_some(),
    })
}

fn find_git_root(selected: &Path) -> Option<PathBuf> {
    let mut command = git_command(selected);
    command.args(["rev-parse", "--show-toplevel"]);
    let bytes = git_read(command)?;
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(std::ffi::OsString::from_vec(bytes))
    };
    #[cfg(not(unix))]
    let path = PathBuf::from(String::from_utf8(bytes).ok()?.trim_end_matches('\r'));
    let root = std::fs::canonicalize(path).ok()?;
    (root.is_dir() && selected.starts_with(&root)).then_some(root)
}

fn git_command(directory: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .args(["--no-pager", "-c", "core.fsmonitor=false"])
        .current_dir(directory)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command
}

fn git_read(mut command: Command) -> Option<Vec<u8>> {
    let mut child = command.spawn().ok()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) if started.elapsed() < Duration::from_secs(2) => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    use std::io::Read;
    let mut bytes = Vec::new();
    child
        .stdout
        .take()?
        .take(65_536)
        .read_to_end(&mut bytes)
        .ok()?;
    // Git terminates its path with a newline; preserve legal spaces in folder names.
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    Some(bytes)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn resolve_project_directory(
    window: tauri::WebviewWindow,
    directory: String,
) -> Result<ProjectLocation, String> {
    if window.label() != "main" {
        return Err("Choose project folders in the main Solar window".into());
    }
    tauri::async_runtime::spawn_blocking(move || resolve(&directory))
        .await
        .map_err(|_| "Could not inspect the project folder".to_owned())?
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn choose_project_directory(
    window: tauri::WebviewWindow,
    directory: Option<String>,
) -> Result<Option<ProjectLocation>, String> {
    use tauri_plugin_dialog::DialogExt;
    if window.label() != "main" {
        return Err("Choose project folders in the main Solar window".into());
    }
    let mut dialog = window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Choose a project folder");
    if let Some(path) = directory.filter(|path| Path::new(path).is_dir()) {
        dialog = dialog.set_directory(path);
    }
    let (sender, receiver) = tokio::sync::oneshot::channel();
    dialog.pick_folder(move |folder| {
        let _ = sender.send(folder);
    });
    let Some(folder) = receiver
        .await
        .map_err(|_| "The folder picker closed unexpectedly".to_owned())?
    else {
        return Ok(None);
    };
    let path = folder
        .into_path()
        .map_err(|_| "Select a local folder".to_owned())?;
    let path = path
        .to_str()
        .ok_or("Project folders must have a UTF-8 path")?
        .to_owned();
    tauri::async_runtime::spawn_blocking(move || resolve(&path).map(Some))
        .await
        .map_err(|_| "Could not inspect the project folder".to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;
    fn git(path: &Path, args: &[&str]) {
        assert!(
            std::process::Command::new("git")
                .current_dir(path)
                .args(args)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success()
        );
    }
    #[test]
    fn remote_repository_urls_match_git_identities_without_accepting_helpers_or_passwords() {
        let a = git_remote("https://GitHub.com/Owner/My%52epo.git").unwrap();
        let b = git_remote("git@github.com:owner/myrepo").unwrap();
        let c = git_remote("ssh://git@github.com:22/owner/myrepo.git").unwrap();
        assert_eq!(a.name, "MyRepo");
        assert_eq!(a.identity, b.identity);
        assert_eq!(b.identity, c.identity);
        for value in [
            "file:///tmp/local",
            "ext::helper",
            "https://name@example.com/owner/repo",
            "https://example.com/owner/repo?token=secret",
            "ssh://-option@example.com/repo",
            "https://example.com/owner/repo%0a.git",
        ] {
            assert!(
                git_remote(value).is_err(),
                "Unexpected accepted URL: {value}"
            );
        }
    }
    #[test]
    fn plain_folder_and_invalid_selection() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Plain project");
        std::fs::create_dir(&path).unwrap();
        let selected = resolve(path.to_str().unwrap()).unwrap();
        assert_eq!(selected.name, "Plain project");
        assert!(!selected.is_git_root);
        assert!(resolve(path.join("missing").to_str().unwrap()).is_err());
        std::fs::write(path.join("file"), "x").unwrap();
        assert!(resolve(path.join("file").to_str().unwrap()).is_err());
    }
    #[test]
    fn git_subfolders_use_root_and_save_derives_the_name() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("My repo");
        std::fs::create_dir_all(path.join("src/nested")).unwrap();
        git(&path, &["init", "-q"]);
        let selected = resolve(path.join("src/nested").to_str().unwrap()).unwrap();
        assert_eq!(selected.name, "My repo");
        assert!(selected.is_git_root);
        assert_eq!(Path::new(&selected.directory), path.canonicalize().unwrap());
        let engine = crate::engine::Engine::open(temp.path().join("solar")).unwrap();
        let saved = engine
            .save_project(crate::model::Project {
                git_url: None,
                git_identity: None,
                id: "test".into(),
                name: "ignored custom name".into(),
                directory: path.join("src").to_string_lossy().into(),
                description: "Context".into(),
            })
            .unwrap();
        assert_eq!(saved.name, "My repo");
        assert_eq!(saved.directory, selected.directory);
    }
    #[test]
    fn worktree_and_bare_repositories_keep_the_selected_working_root() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        git(
            &repo,
            &[
                "-c",
                "user.name=Solar Test",
                "-c",
                "user.email=solar@example.invalid",
                "commit",
                "--allow-empty",
                "-qm",
                "init",
            ],
        );
        let worktree = temp.path().join("linked");
        git(
            &repo,
            &["worktree", "add", "--detach", worktree.to_str().unwrap()],
        );
        std::fs::create_dir(worktree.join("subdir")).unwrap();
        assert_eq!(
            resolve(worktree.join("subdir").to_str().unwrap())
                .unwrap()
                .name,
            "linked"
        );
        let bare = temp.path().join("bare.git");
        std::fs::create_dir(&bare).unwrap();
        git(&bare, &["init", "--bare", "-q"]);
        assert_eq!(resolve(bare.to_str().unwrap()).unwrap().name, "bare.git");
    }

    #[test]
    fn changing_project_scope_stops_existing_commands_but_context_edits_do_not() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("project");
        std::fs::create_dir(&folder).unwrap();
        let engine = crate::engine::Engine::open(temp.path().join("solar")).unwrap();
        let token = tokio_util::sync::CancellationToken::new();
        engine
            .active
            .lock()
            .unwrap()
            .insert("existing-work".into(), token.clone());
        let project = engine
            .save_project(crate::model::Project {
                git_url: None,
                git_identity: None,
                id: "project".into(),
                name: String::new(),
                directory: folder.to_string_lossy().into(),
                description: String::new(),
            })
            .unwrap();
        assert!(token.is_cancelled());
        let token = tokio_util::sync::CancellationToken::new();
        engine
            .active
            .lock()
            .unwrap()
            .insert("existing-work".into(), token.clone());
        let mut edited = project;
        edited.description = "Updated context".into();
        let mut edited = engine.save_project(edited).unwrap();
        assert!(!token.is_cancelled());
        let other = temp.path().join("other");
        std::fs::create_dir(&other).unwrap();
        edited.directory = other.to_string_lossy().into();
        engine.save_project(edited).unwrap();
        assert!(token.is_cancelled());
    }

    #[cfg(unix)]
    #[test]
    fn resolves_symlinks_and_preserves_spaces_in_selected_names() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("Folder with trailing space ");
        std::fs::create_dir(&folder).unwrap();
        let alias = temp.path().join("alias");
        std::os::unix::fs::symlink(&folder, &alias).unwrap();
        let location = resolve(alias.to_str().unwrap()).unwrap();
        assert_eq!(location.name, "Folder with trailing space ");
        assert_eq!(Path::new(&location.directory), folder);
    }
}
