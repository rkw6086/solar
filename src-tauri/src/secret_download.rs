//! The WebView gets a success flag, never the file contents or a writable path.
use tauri::WebviewWindow;
use zeroize::Zeroizing;

const FAILED: &str = "Solar couldn’t save the secret file. Choose another location.";
#[cfg(not(target_os = "android"))]
const EXISTS: &str = "That file already exists. Choose a new name or another location.";

fn valid_name(name: &str) -> bool {
    !name.trim_matches([' ', '.']).is_empty()
        && name.len() <= 255
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

pub(crate) async fn save(window: &WebviewWindow, name: &str, bytes: &[u8]) -> Result<bool, String> {
    if window.label() != "main"
        || !valid_name(name)
        || !(1..=2 * 1024 * 1024).contains(&bytes.len())
    {
        return Err(FAILED.into());
    }
    // Mobile pickers can only service one activity result at a time.
    static PICKER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _picker = PICKER
        .try_lock()
        .map_err(|_| "Finish the current download first.")?;
    pick_and_save(window, name, bytes).await
}

#[cfg(not(target_os = "ios"))]
async fn pick_and_save(window: &WebviewWindow, name: &str, bytes: &[u8]) -> Result<bool, String> {
    use tauri_plugin_dialog::DialogExt;

    let (tx, rx) = tokio::sync::oneshot::channel();
    let picker = window.dialog().file().set_file_name(name);
    #[cfg(target_os = "android")]
    let picker = picker.add_filter("Secret file", &["application/octet-stream"]);
    #[cfg(not(target_os = "android"))]
    let picker = picker.set_parent(window).set_title("Download secret file");
    picker.save_file(move |choice| {
        let _ = tx.send(choice);
    });
    let Some(choice) = rx.await.map_err(|_| FAILED)? else {
        return Ok(false);
    };

    let bytes = Zeroizing::new(bytes.to_vec());
    #[cfg(target_os = "android")]
    let window = window.clone();
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(target_os = "android")]
        {
            use std::io::Write;
            use tauri_plugin_fs::{FilePath, FsExt, OpenOptions};

            // Android creates a new document. Accept only the provider URI
            // returned by ACTION_CREATE_DOCUMENT, never a filesystem path.
            let FilePath::Url(uri) = choice else {
                return Err(FAILED.to_owned());
            };
            if uri.scheme() != "content" || uri.host_str().is_none() {
                return Err(FAILED.to_owned());
            }
            let mut options = OpenOptions::new();
            options.write(true).truncate(true);
            window
                .fs()
                .open(FilePath::Url(uri), options)
                .and_then(|mut file| file.write_all(&bytes))
                .map_err(|_| FAILED.to_owned())
        }
        #[cfg(not(target_os = "android"))]
        {
            let path = choice.into_path().map_err(|_| FAILED.to_owned())?;
            write_new(&path, &bytes)
        }
    })
    .await
    .map_err(|_| FAILED)??;
    Ok(true)
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn write_new(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::{ErrorKind, Write};
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;

    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path).map_err(|error| match error.kind() {
        ErrorKind::AlreadyExists => EXISTS,
        _ => FAILED,
    })?;
    if file.write_all(bytes).and_then(|_| file.sync_all()).is_err() {
        // An untrusted process might have replaced the chosen path. Clear
        // the open file rather than deleting a potentially unrelated one.
        let _ = file.set_len(0);
        return Err(FAILED.into());
    }
    Ok(())
}

#[cfg(target_os = "ios")]
async fn pick_and_save(window: &WebviewWindow, name: &str, bytes: &[u8]) -> Result<bool, String> {
    use std::ffi::{CString, c_char, c_void};
    use tokio::sync::oneshot;

    struct Export {
        bytes: Zeroizing<Vec<u8>>,
        result: oneshot::Sender<i32>,
    }

    unsafe extern "C" {
        fn solar_pick_folder(
            controller: *mut c_void,
            name: *const c_char,
            bytes: *const u8,
            size: usize,
            context: *mut c_void,
            finish: extern "C" fn(*mut c_void, i32),
        );
    }

    extern "C" fn finish(context: *mut c_void, status: i32) {
        // SAFETY: SecretDownload.m takes this box exactly once on any exit,
        // including picker cancellation, after its final use of the bytes.
        let export = unsafe { Box::from_raw(context.cast::<Export>()) };
        let _ = export.result.send(status);
    }

    let name = CString::new(name).map_err(|_| FAILED)?;
    let (result, reply) = oneshot::channel();
    let export = Box::new(Export {
        bytes: Zeroizing::new(bytes.to_vec()),
        result,
    });
    window
        .with_webview(move |view| {
            let data = export.bytes.as_ptr();
            let len = export.bytes.len();
            // SAFETY: UIKit presentation happens on Tauri's UI thread. The name
            // is copied synchronously and the export owns data until finish.
            unsafe {
                solar_pick_folder(
                    view.view_controller(),
                    name.as_ptr(),
                    data,
                    len,
                    Box::into_raw(export).cast(),
                    finish,
                );
            }
        })
        .map_err(|_| FAILED)?;
    match reply.await {
        Ok(1) => Ok(true),
        Ok(0) => Ok(false),
        Ok(2) => Err(EXISTS.into()),
        _ => Err(FAILED.into()),
    }
}

#[cfg(all(test, not(any(target_os = "android", target_os = "ios"))))]
mod tests {
    use super::*;

    #[test]
    fn only_suggest_a_single_ordinary_filename() {
        for name in ["private key.pem", ".env", "résumé.key"] {
            assert!(valid_name(name));
        }
        for name in [
            "",
            " ",
            ".",
            "..",
            "dir/file",
            "..\\key",
            "a:b",
            "a\0b",
            "x\u{202e}yp",
        ] {
            assert!(!valid_name(name));
        }
        assert!(!valid_name(&"x".repeat(256)));
    }

    #[test]
    fn export_preserves_binary_content_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key");
        let bytes = b"fixture\0\xff";
        write_new(&path, bytes).unwrap();
        assert_eq!(write_new(&path, b"replace").unwrap_err(), EXISTS);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            let link = dir.path().join("link");
            symlink(&path, &link).unwrap();
            assert!(write_new(&link, b"replace").is_err());
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
        }
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
}
