//! Explicit macOS clipboard transfers for the foreground human-operated browser.
//! File URLs stay on this device and require a native confirmation. Neither
//! the WebView nor the Relay API is allowed to choose a local path to read.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use solar_tools::{ClipboardItem, browser_failure as failure, clipboard_mime, validate_clipboard};
use std::{
    fs::OpenOptions,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

#[cfg(target_os = "macos")]
#[path = "browser_clipboard_macos.rs"]
mod native;

const MAX_BYTES: usize = 10 * 1024 * 1024;
const MAX_TEXT: usize = 1024 * 1024;
const MAX_COUNT: usize = 8;

enum Part {
    File(PathBuf),
    Data { name: String, bytes: Vec<u8> },
}

/// Only accept the pasteboard's explicit public.file-url flavor. Never
/// interpret plain text or URLs supplied by the web page as a local file.
fn file_url(value: &str) -> Result<PathBuf, String> {
    let invalid = || failure("clipboard_format");
    if !value.starts_with("file:///") && !value.starts_with("file://localhost/") {
        return Err(invalid());
    }
    let url = url::Url::parse(value).map_err(|_| invalid())?;
    if url.host_str().is_some() || url.query().is_some() || url.fragment().is_some() {
        return Err(invalid());
    }
    let path = url.to_file_path().map_err(|_| invalid())?;
    let text = path.to_str().ok_or_else(invalid)?;
    if !path.is_absolute()
        || text.len() > 512
        || text
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        || path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(clipboard_mime)
            .is_none()
    {
        return Err(invalid());
    }
    Ok(path)
}

#[cfg(target_os = "macos")]
const NO_LINKS: i32 = libc::O_NOFOLLOW_ANY;
#[cfg(not(target_os = "macos"))] // Linux path tests
const NO_LINKS: i32 = libc::O_NOFOLLOW;

fn read_file(path: &Path, remaining: usize) -> Result<Vec<u8>, String> {
    let unavailable = "Choose a regular local file without symbolic links.";
    // Reject devices, named pipes and directories before opening. macOS also
    // enforces this no-link policy on every path component during open(2).
    if path
        .ancestors()
        .skip(1)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .any(|p| !std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()))
    {
        return Err(unavailable.into());
    }
    let before = std::fs::symlink_metadata(path).map_err(|_| unavailable)?;
    if !before.is_file() {
        return Err(unavailable.into());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(NO_LINKS | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| unavailable)?;
    let live = file.metadata().map_err(|_| unavailable)?;
    if !live.is_file() || before.dev() != live.dev() || before.ino() != live.ino() {
        return Err(unavailable.into());
    }
    if live.len() > remaining as u64 {
        return Err(failure("clipboard_size"));
    }
    let mut bytes = Vec::with_capacity(live.len() as usize);
    file.take(remaining as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unavailable)?;
    if bytes.len() > remaining {
        return Err(failure("clipboard_size"));
    }
    Ok(bytes)
}

fn encode(parts: Vec<Part>) -> Result<Vec<ClipboardItem>, String> {
    let mut remaining = MAX_BYTES;
    if parts.len() > MAX_COUNT {
        return Err(failure("clipboard_size"));
    }
    let mut items = Vec::with_capacity(parts.len());
    for part in parts {
        let (name, bytes) = match part {
            Part::File(path) => {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or_else(|| failure("clipboard_format"))?;
                (name.to_owned(), read_file(&path, remaining)?)
            }
            Part::Data { name, bytes } => (name, bytes),
        };
        if name.is_empty() && bytes.len() > MAX_TEXT {
            return Err(failure("clipboard_size"));
        }
        remaining = remaining
            .checked_sub(bytes.len())
            .ok_or_else(|| failure("clipboard_size"))?;
        let mime = if name.is_empty() {
            "text/plain"
        } else {
            clipboard_mime(&name).ok_or_else(|| failure("clipboard_format"))?
        };
        items.push(ClipboardItem {
            name,
            mime: mime.to_owned(),
            data: STANDARD.encode(bytes),
        });
    }
    validate_clipboard(&items)?;
    Ok(items)
}

/// The save dialog is the sole source of this path. Never replace an existing
/// file, grant execute permissions or leave a shared copy in a temp folder.
fn save_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .custom_flags(NO_LINKS)
        .open(path)
        .map_err(|_| "Choose a new filename in a local folder without symbolic links.")?;
    file.write_all(bytes)
        .map_err(|_| "The file could not be saved completely.".into())
}

#[cfg(target_os = "macos")]
mod commands {
    use super::*;
    use crate::engine::Engine;
    use std::sync::Arc;
    use tauri::{State, WebviewWindow};
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};
    use tokio::sync::oneshot;

    #[derive(serde::Serialize)]
    pub(crate) struct Contents {
        items: Vec<ClipboardItem>,
    }

    fn check(window: &WebviewWindow, engine: &Engine, lease: &str) -> Result<(), String> {
        crate::desktop_viewer::clipboard(window, lease)?;
        crate::desktop_browser::visible(window)?;
        engine.ensure_running()?;
        if !window.is_focused().unwrap_or(false) || !engine.browser_popups.active(Some(lease)) {
            return Err("Return to the active browser view to use the clipboard.".into());
        }
        Ok(())
    }

    async fn main_thread<T: Send + 'static>(
        window: &WebviewWindow,
        f: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let (sender, receiver) = oneshot::channel();
        window
            .run_on_main_thread(move || {
                let _ = sender.send(f());
            })
            .map_err(|_| "The clipboard is unavailable.")?;
        receiver
            .await
            .map_err(|_| "The clipboard is unavailable.")?
    }

    async fn confirm(window: &WebviewWindow, message: String) -> Result<(), String> {
        let (sender, receiver) = oneshot::channel();
        window
            .dialog()
            .message(message)
            .title("Paste into the Sprite’s browser?")
            .parent(window)
            .buttons(MessageDialogButtons::OkCancelCustom(
                "Paste".into(),
                "Cancel".into(),
            ))
            .show(move |ok| {
                let _ = sender.send(ok);
            });
        if !receiver.await.unwrap_or(false) {
            return Err("Paste cancelled.".into());
        }
        Ok(())
    }

    #[tauri::command]
    pub(crate) async fn browser_clipboard_read(
        window: WebviewWindow,
        engine: State<'_, Arc<Engine>>,
        lease: String,
    ) -> Result<Contents, String> {
        check(&window, &engine, &lease)?;
        // A WebView accessibility action may have no corresponding key or
        // mouse event. In that case ask natively before touching the board.
        if !main_thread(&window, native::recent_gesture).await? {
            confirm(
                &window,
                "Share this Mac’s clipboard with the active browser page?".into(),
            )
            .await?;
            check(&window, &engine, &lease)?;
        }
        let (version, parts) = main_thread(&window, native::snapshot).await?;
        let files = parts
            .iter()
            .filter_map(|p| {
                if let Part::File(path) = p {
                    path.to_str()
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        if !files.is_empty() {
            confirm(
                &window,
                format!(
                    "The active page can read and upload these files.\n\n{}",
                    files.join("\n")
                ),
            )
            .await?;
            check(&window, &engine, &lease)?;
            main_thread(&window, move || native::unchanged(version)).await?;
        }
        let items = tauri::async_runtime::spawn_blocking(move || encode(parts))
            .await
            .map_err(|_| "The clipboard could not be read.")??;
        check(&window, &engine, &lease)?;
        main_thread(&window, move || native::unchanged(version)).await?;
        Ok(Contents { items })
    }

    #[tauri::command]
    pub(crate) async fn browser_clipboard_write(
        window: WebviewWindow,
        engine: State<'_, Arc<Engine>>,
        lease: String,
        items: Vec<ClipboardItem>,
    ) -> Result<(), String> {
        check(&window, &engine, &lease)?;
        validate_clipboard(&items)?;
        let mut board = Vec::new();
        for item in items {
            let bytes = STANDARD
                .decode(item.data)
                .map_err(|_| failure("clipboard_format"))?;
            if item.name.is_empty() || item.mime.starts_with("image/") {
                board.push(native::Output::Clipboard(item.mime, bytes));
                continue;
            }
            check(&window, &engine, &lease)?;
            let (sender, receiver) = oneshot::channel();
            window
                .dialog()
                .file()
                .set_parent(&window)
                .set_title("Save and copy from the Sprite’s browser")
                .set_file_name(item.name)
                .save_file(move |path| {
                    let _ = sender.send(path);
                });
            let path = receiver
                .await
                .ok()
                .flatten()
                .ok_or("Save cancelled.")?
                .into_path()
                .map_err(|_| "Choose a local folder.")?;
            check(&window, &engine, &lease)?;
            // Finder pastes movies as files. Publish only the local URL
            // picked in this dialog, and only once the write has succeeded.
            let url = url::Url::from_file_path(&path).map_err(|_| "Choose a local folder.")?;
            tauri::async_runtime::spawn_blocking(move || save_new(&path, &bytes))
                .await
                .map_err(|_| "The file could not be saved.")??;
            board.push(native::Output::SavedFile(url));
        }
        if !board.is_empty() {
            check(&window, &engine, &lease)?;
            main_thread(&window, move || native::write(board)).await?;
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
pub(crate) use commands::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasteboard_urls_must_be_local_plain_files() {
        for url in [
            "https://example.org/document.pdf",
            "file://other/tmp/secret.txt",
            "file:///private/file.txt?download",
            "file:///tmp/executable.app",
            "file:///tmp/line%0abreak.jpg",
            "file:///tmp/photo%00.jpg",
        ] {
            assert!(file_url(url).is_err());
        }
        assert_eq!(
            file_url("file:///Users/Example/Two%20words.MOV").unwrap(),
            Path::new("/Users/Example/Two words.MOV")
        );
    }

    #[test]
    fn clipboard_files_are_bounded_and_never_follow_links_or_overwrite() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let original = root.join("note.txt");
        save_new(&original, b"example").unwrap();
        assert!(save_new(&original, b"replacement").is_err());
        let linked = root.join("link.txt");
        std::os::unix::fs::symlink(&original, &linked).unwrap();
        assert!(read_file(&linked, MAX_BYTES).is_err());
        let directory = root.join("indirect");
        std::os::unix::fs::symlink(&root, &directory).unwrap();
        assert!(read_file(&directory.join("note.txt"), MAX_BYTES).is_err());
        assert!(read_file(&root, MAX_BYTES).is_err());
        assert!(read_file(Path::new("/dev/null"), MAX_BYTES).is_err());
        assert!(read_file(&original, 3).is_err());
        let items = encode(vec![Part::File(original)]).unwrap();
        assert_eq!(items[0].name, "note.txt");
        assert_eq!(STANDARD.decode(&items[0].data).unwrap(), b"example");
        let oversized = Part::Data {
            name: String::new(),
            bytes: vec![b'a'; MAX_TEXT + 1],
        };
        assert!(encode(vec![oversized]).is_err());
    }
}
