//! Launch a local, user-operated browser. The only URL Solar passes to the
//! browser is the tunnel's reserved welcome page. No relay tokens, credentials,
//! proxy settings or profile changes are installed into the user's browser.
use serde::Serialize;
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::process::{Child, Command};

mod profiles;
pub(crate) use profiles::Profile;

const START: &str = "http://start.solar.invalid/";
const PROFILE_ERROR: &str = "Solar couldn't prepare a private work browser profile.";
const BUSY: &str = "Quit the work browser for this computer before reconnecting.";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Browser {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) is_default: bool,
    #[serde(skip)]
    executable: PathBuf,
    #[serde(skip)]
    profiles: Vec<Profile>,
    #[serde(skip)]
    selected: Profile,
}

fn installed(path: &Path) -> bool {
    if !path.is_absolute() || !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    true
}

pub(crate) fn browsers() -> Vec<Browser> {
    let mut choices = platform::detect();
    // An unsupported default (including Safari) leaves all choices unselected.
    choices.sort_by_key(|b| !b.is_default);
    choices
}

fn choice(id: &str, name: &str, executable: PathBuf, is_default: bool) -> Browser {
    Browser {
        id: id.into(),
        name: name.into(),
        executable,
        is_default,
        profiles: Vec::new(),
        selected: Profile::default(),
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSBundle, NSString, NSURL};

    pub(super) fn detect() -> Vec<Browser> {
        // These NSWorkspace queries are thread-safe. A Tokio blocking worker
        // does not have AppKit's event loop to drain autoreleased objects.
        objc2::rc::autoreleasepool(|_| installed_browsers())
    }

    fn installed_browsers() -> Vec<Browser> {
        let workspace = NSWorkspace::sharedWorkspace();
        let default = NSURL::URLWithString(&NSString::from_str("https://start.solar.invalid/"))
            .and_then(|url| workspace.URLForApplicationToOpenURL(&url));
        let default_id = default
            .as_ref()
            .and_then(|url| NSBundle::bundleWithURL(url))
            .and_then(|bundle| bundle.bundleIdentifier())
            .map(|id| id.to_string());
        [
            ("zen", "Zen", "app.zen-browser.zen"),
            ("firefox", "Firefox", "org.mozilla.firefox"),
            ("chrome", "Google Chrome", "com.google.Chrome"),
            ("edge", "Microsoft Edge", "com.microsoft.edgemac"),
            ("brave", "Brave", "com.brave.Browser"),
            ("chromium", "Chromium", "org.chromium.Chromium"),
            ("vivaldi", "Vivaldi", "com.vivaldi.Vivaldi"),
            ("librewolf", "LibreWolf", "io.gitlab.librewolf-community"),
        ]
        .into_iter()
        .filter_map(|(id, name, bundle_id)| {
            let is_default = default_id.as_deref() == Some(bundle_id);
            let url = if is_default {
                default.clone()?
            } else {
                workspace.URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle_id))?
            };
            let bundle = NSBundle::bundleWithURL(&url)?;
            let path = PathBuf::from(bundle.executableURL()?.path()?.to_string());
            installed(&path).then(|| choice(id, name, path, is_default))
        })
        .collect()
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::os::windows::ffi::OsStringExt;

    #[link(name = "shlwapi")]
    unsafe extern "system" {
        fn AssocQueryStringW(
            flags: u32,
            kind: i32,
            association: *const u16,
            extra: *const u16,
            output: *mut u16,
            length: *mut u32,
        ) -> i32;
    }

    // Ask Windows for the executable itself. Never evaluate the registry's
    // shell command, which can contain placeholder arguments or DDE commands.
    fn associated(name: &str, flags: u32) -> Option<PathBuf> {
        let key: Vec<_> = name.encode_utf16().chain([0]).collect();
        let mut value = vec![0u16; 32768];
        let mut length = value.len() as u32;
        // SAFETY: the association is terminated and the buffer and size are paired.
        let code = unsafe {
            AssocQueryStringW(
                flags,
                2,
                key.as_ptr(),
                std::ptr::null(),
                value.as_mut_ptr(),
                &mut length,
            )
        };
        if code != 0 || length < 2 || length as usize > value.len() {
            return None;
        }
        let exe = PathBuf::from(std::ffi::OsString::from_wide(&value[..length as usize - 1]));
        installed(&exe).then_some(exe)
    }

    pub(super) fn detect() -> Vec<Browser> {
        let default = associated("https", 0x1000); // ASSOCF_IS_PROTOCOL
        let roots: Vec<_> = [
            "ProgramFiles",
            "ProgramFiles(x86)",
            "ProgramW6432",
            "LOCALAPPDATA",
        ]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .collect();
        [
            ("zen", "Zen", r"Zen Browser\zen.exe"),
            ("firefox", "Firefox", r"Mozilla Firefox\firefox.exe"),
            (
                "chrome",
                "Google Chrome",
                r"Google\Chrome\Application\chrome.exe",
            ),
            (
                "edge",
                "Microsoft Edge",
                r"Microsoft\Edge\Application\msedge.exe",
            ),
            (
                "brave",
                "Brave",
                r"BraveSoftware\Brave-Browser\Application\brave.exe",
            ),
            ("chromium", "Chromium", r"Chromium\Application\chrome.exe"),
            ("vivaldi", "Vivaldi", r"Vivaldi\Application\vivaldi.exe"),
            ("librewolf", "LibreWolf", r"LibreWolf\librewolf.exe"),
        ]
        .into_iter()
        .filter_map(|(id, name, relative)| {
            let file = Path::new(relative).file_name()?.to_str()?;
            let matches = |path: &Path| {
                path.file_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case(file))
                    && (file != "chrome.exe"
                        || (id == "chromium")
                            == path
                                .to_string_lossy()
                                .to_ascii_lowercase()
                                .contains("chromium"))
            };
            let selected = default.as_ref().filter(|p| matches(p));
            let executable = selected
                .cloned()
                .or_else(|| associated(file, 2).filter(|p| matches(p))) // ASSOCF_INIT_BYEXENAME
                .or_else(|| {
                    roots
                        .iter()
                        .map(|r| r.join(relative))
                        .find(|p| installed(p))
                })?;
            Some(choice(id, name, executable, selected.is_some()))
        })
        .collect()
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use super::*;

    fn default_desktop() -> Option<String> {
        let out = std::process::Command::new("/usr/bin/xdg-mime")
            .args(["query", "default", "x-scheme-handler/https"])
            .stdin(Stdio::null())
            .output()
            .ok()?;
        let name = std::str::from_utf8(&out.stdout)
            .ok()?
            .trim()
            .strip_suffix(".desktop")?;
        out.status.success().then(|| name.to_ascii_lowercase())
    }

    // Use known native commands only. A confined snap launcher may silently
    // reject profiles outside its sandbox. Never run command text from a .desktop file.
    fn native(path: &Path) -> bool {
        if !installed(path) {
            return false;
        }
        let mut data = [0; 4096];
        let Ok(n) = File::open(path).and_then(|mut f| f.read(&mut data)) else {
            return false;
        };
        !data[..n].starts_with(b"#!") || !String::from_utf8_lossy(&data[..n]).contains("/snap/")
    }

    pub(super) fn detect() -> Vec<Browser> {
        let default = default_desktop();
        let mut roots: Vec<_> = [
            "/usr/bin",
            "/usr/local/bin",
            "/opt/zen",
            "/opt/zen-browser",
            "/opt/firefox",
        ]
        .into_iter()
        .map(PathBuf::from)
        .collect();
        if let Some(home) = std::env::home_dir() {
            roots.push(home.join(".local/bin"));
        }
        [
            ("zen", "Zen", &["zen-browser", "zen"][..]),
            ("firefox", "Firefox", &["firefox", "firefox-esr"]),
            (
                "chrome",
                "Google Chrome",
                &["google-chrome", "google-chrome-stable"],
            ),
            (
                "edge",
                "Microsoft Edge",
                &["microsoft-edge", "microsoft-edge-stable"],
            ),
            ("brave", "Brave", &["brave-browser", "brave-browser-stable"]),
            (
                "brave-origin",
                "Brave Origin",
                &["brave-origin", "brave-origin-stable"],
            ),
            ("chromium", "Chromium", &["chromium", "chromium-browser"]),
            ("vivaldi", "Vivaldi", &["vivaldi", "vivaldi-stable"]),
            ("librewolf", "LibreWolf", &["librewolf"]),
        ]
        .into_iter()
        .filter_map(|(id, name, commands)| {
            let executable = commands
                .iter()
                .flat_map(|cmd| roots.iter().map(move |root| root.join(cmd)))
                .find(|path| native(path))?;
            let selected = default.as_deref().is_some_and(|d| {
                commands.contains(&d)
                    || matches!(
                        (id, d),
                        ("brave-origin", "com.brave.origin") | ("zen", "app.zen-browser.zen")
                    )
            });
            Some(choice(id, name, executable, selected))
        })
        .collect()
    }
}

fn private_dir(path: &Path) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    #[cfg(unix)]
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    #[cfg(unix)]
    let result = fs::DirBuilder::new().mode(0o700).create(path);
    #[cfg(not(unix))]
    let result = fs::create_dir(path);
    match result {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            let metadata = path.symlink_metadata()?;
            if !metadata.is_dir() || linked(&metadata) {
                return Err(Error::from(ErrorKind::InvalidInput));
            }
            #[cfg(unix)]
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn linked(data: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        data.file_attributes() & 0x400 != 0 // Reparse points include directory junctions.
    }
    #[cfg(not(windows))]
    data.is_symlink()
}

#[cfg(unix)]
fn running(pid: u32) -> bool {
    // SAFETY: signal zero only tests whether a process is still present.
    pid > 0
        && pid <= i32::MAX as u32
        && (unsafe { libc::kill(pid as i32, 0) } == 0
            || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH))
}

#[cfg(windows)]
fn running(pid: u32) -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        fn WaitForSingleObject(handle: isize, millis: u32) -> u32;
        fn CloseHandle(handle: isize) -> i32;
    }
    // SAFETY: only wait rights, no process mutation. Close the owned handle once.
    unsafe {
        let handle = OpenProcess(0x100000, 0, pid);
        if handle == 0 {
            return std::io::Error::last_os_error().raw_os_error() != Some(87);
        }
        let alive = WaitForSingleObject(handle, 0) != 0;
        CloseHandle(handle);
        alive
    }
}

// Serialize launches before touching user.js. A second Chromium launch would
// otherwise forward its URL to the existing process, keeping the old proxy.
fn reserve(directory: &Path) -> Result<File, String> {
    let mut options = File::options();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let mut file = options
        .open(directory.join("solar-browser.pid"))
        .map_err(|_| PROFILE_ERROR)?;
    let metadata = file.metadata().map_err(|_| PROFILE_ERROR)?;
    if linked(&metadata) || !metadata.is_file() || metadata.len() > 16 {
        return Err(PROFILE_ERROR.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(PROFILE_ERROR.into());
        }
    }
    file.try_lock().map_err(|_| BUSY)?;
    let mut owner = String::new();
    file.read_to_string(&mut owner).map_err(|_| PROFILE_ERROR)?;
    if owner.trim().parse::<u32>().is_ok_and(running) {
        return Err(BUSY.into());
    }
    file.set_len(0)
        .and_then(|_| std::io::Seek::rewind(&mut file))
        .map_err(|_| PROFILE_ERROR)?;
    Ok(file)
}

fn firefox_prefs(profile: &Path, port: u16, is_zen: bool) -> std::io::Result<()> {
    // The managed profile reloads user.js before each launch. Write a complete
    // replacement so a failed update can never leave just one scheme proxied.
    let mut preferences = format!(
        r#"user_pref("network.proxy.type", 1);
user_pref("network.proxy.http", "127.0.0.1");
user_pref("network.proxy.http_port", {port});
user_pref("network.proxy.ssl", "127.0.0.1");
user_pref("network.proxy.ssl_port", {port});
user_pref("network.proxy.no_proxies_on", "");
user_pref("network.proxy.allow_hijacking_localhost", true);
user_pref("network.proxy.allow_bypass", false);
user_pref("network.proxy.failover_direct", false);
user_pref("network.captive-portal-service.enabled", false);
user_pref("network.connectivity-service.enabled", false);
user_pref("network.dns.disablePrefetch", true);
user_pref("network.dns.disablePrefetchFromHTTPS", true);
user_pref("network.trr.mode", 5);
user_pref("network.http.speculative-parallel-limit", 0);
user_pref("network.http.http3.enable", false);
user_pref("network.prefetch-next", false);
user_pref("network.predictor.enabled", false);
user_pref("media.peerconnection.enabled", false);
user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("browser.aboutwelcome.enabled", false);
user_pref("browser.startup.page", 0);
user_pref("browser.startup.homepage_override.mstone", "ignore");
user_pref("browser.sessionstore.resume_from_crash", false);
user_pref("browser.sessionstore.resume_session_once", false);
"#
    );
    // Zen's separate first-run tour covers the requested page and offers to
    // import personal history and passwords into this otherwise empty profile.
    if is_zen {
        preferences.push_str("user_pref(\"zen.welcome-screen.seen\", true);\n");
    }
    let temp = profile.join(format!(".prefs-{}", uuid::Uuid::new_v4()));
    let mut create = File::options();
    create.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        create.mode(0o600);
    }
    let mut file = create.open(&temp)?;
    let result = file
        .write_all(preferences.as_bytes())
        .and_then(|_| file.sync_all());
    drop(file);
    result
        .and_then(|_| fs::rename(&temp, profile.join("user.js")))
        .inspect_err(|_| {
            let _ = fs::remove_file(&temp);
        })
}

impl Browser {
    fn prepare(
        &self,
        data_dir: &Path,
        host_key: &str,
        port: u16,
    ) -> Result<(Command, File), String> {
        if port == 0 {
            return Err(PROFILE_ERROR.into());
        }
        if !installed(&self.executable) {
            return Err("That browser is no longer available. Choose another browser.".into());
        }
        let gecko = match self.id.as_str() {
            "firefox" | "zen" | "librewolf" => true,
            "chrome" | "edge" | "brave" | "brave-origin" | "chromium" | "vivaldi" => false,
            _ => return Err("Choose a browser with a separate work profile.".into()),
        };
        let (profile, owner) = self.prepare_profile(data_dir, host_key)?;
        let mut command = Command::new(&self.executable);
        command
            .kill_on_drop(!self.is_existing_profile())
            .current_dir(&profile)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .env_clear();
        // Keep the desktop session but do not forward credentials or proxy
        // overrides inherited by Solar from a login shell.
        for key in [
            "PATH",
            "HOME",
            "USER",
            "LOGNAME",
            "LANG",
            "LC_ALL",
            "LC_CTYPE",
            "TZ",
            "TMPDIR",
            "TEMP",
            "TMP",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XAUTHORITY",
            "XDG_RUNTIME_DIR",
            "XDG_SESSION_TYPE",
            "DBUS_SESSION_BUS_ADDRESS",
            "USERPROFILE",
            "SystemRoot",
            "APPDATA",
            "LOCALAPPDATA",
            "ProgramData",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "WINDIR",
            "HOMEDRIVE",
            "HOMEPATH",
            "USERNAME",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        if gecko {
            firefox_prefs(&profile, port, self.id == "zen").map_err(|_| PROFILE_ERROR)?;
            #[cfg(windows)]
            command.arg("--wait-for-browser");
            command
                .args(["--no-remote", "--new-instance", "--profile"])
                .arg(&profile)
                .arg("--new-window");
        } else {
            if let Some(directory) = self.selected.chromium_directory() {
                command.arg(format!("--profile-directory={directory}"));
            }
            let mut dir = std::ffi::OsString::from("--user-data-dir=");
            dir.push(&profile);
            // One fixed proxy for all schemes, no DIRECT alternative. Local
            // and link-local destinations must also go through the tunnel's ACL.
            command
                .arg(dir)
                .arg(format!("--proxy-server=http://127.0.0.1:{port}"))
                .args([
                    "--proxy-bypass-list=<-loopback>",
                    "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
                    "--disable-quic",
                    "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
                    "--disable-background-networking",
                    "--disable-sync",
                    "--no-first-run",
                    "--no-default-browser-check",
                    "--hide-crash-restore-bubble",
                    "--new-window",
                ]);
        }
        command.arg(START);
        Ok((command, owner))
    }

    pub(crate) fn launch(
        &self,
        data_dir: &Path,
        host_key: &str,
        port: u16,
    ) -> Result<Child, String> {
        let (mut command, mut owner) = self.prepare(data_dir, host_key, port)?;
        let child = command.spawn().map_err(
            |_| "Could not start the work browser. Check that its installation is available.",
        )?;
        let pid = child.id().ok_or(PROFILE_ERROR)?;
        writeln!(owner, "{pid}")
            .and_then(|_| owner.sync_all())
            .map_err(|_| PROFILE_ERROR)?;
        Ok(child)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(id: &str) -> Browser {
        choice(id, "Fixture", std::env::current_exe().unwrap(), true)
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn appkit_can_discover_browsers_on_a_blocking_worker() {
        let choices = tokio::task::spawn_blocking(browsers).await.unwrap();
        assert!(choices.iter().filter(|b| b.is_default).count() <= 1);
        assert!(choices.iter().all(|b| installed(&b.executable)));
    }

    #[test]
    fn choices_never_expose_launch_commands_or_accept_unscoped_apps() {
        let root = tempfile::tempdir().unwrap();
        let metadata = serde_json::to_value(fixture("zen")).unwrap();
        assert_eq!(
            metadata,
            serde_json::json!({"id":"zen","name":"Fixture","isDefault":true})
        );
        for browser in ["safari", "../chrome", "browser"] {
            assert!(
                fixture(browser)
                    .prepare(root.path(), &"a".repeat(64), 3333)
                    .is_err()
            );
        }
        assert!(
            fixture("chrome")
                .prepare(root.path(), "../host", 3333)
                .is_err()
        );
        assert!(
            fixture("chrome")
                .prepare(root.path(), &"f".repeat(64), 0)
                .is_err()
        );
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn chromium_has_no_direct_fallback_and_uses_one_proxy_for_all_web_traffic() {
        let root = tempfile::tempdir().unwrap();
        let host = "a".repeat(64);
        let (command, _reservation) = fixture("chrome")
            .prepare(root.path(), &host, 38453)
            .unwrap();
        let args: Vec<_> = command
            .as_std()
            .get_args()
            .map(|arg| arg.to_string_lossy())
            .collect();
        assert_eq!(args.last().unwrap(), START);
        for flag in [
            "--proxy-server=http://127.0.0.1:38453",
            "--proxy-bypass-list=<-loopback>",
            "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
            "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
            "--disable-quic",
        ] {
            assert!(args.iter().any(|arg| arg == flag), "{flag}");
        }
        assert!(!args.iter().any(|a| a.contains("direct://")
            || a.contains("no-sandbox")
            || a.contains("remote-debugging")));
        let path = root
            .path()
            .join("tunnel-browsers")
            .join(&host)
            .join("chrome");
        assert!(
            args.iter()
                .any(|arg| arg == &format!("--user-data-dir={}", path.display()))
        );
    }

    #[test]
    fn gecko_work_profiles_stay_local_to_each_host_and_roll_proxy_ports() {
        let root = tempfile::tempdir().unwrap();
        let host = "a".repeat(64);
        for id in ["zen", "firefox"] {
            let browser = fixture(id);
            let profile = root.path().join("tunnel-browsers").join(&host).join(id);
            let (command, guard) = browser.prepare(root.path(), &host, 31001).unwrap();
            let args: Vec<_> = command.as_std().get_args().collect();
            assert!(
                args.windows(2)
                    .any(|pair| pair[0] == "--profile" && pair[1] == profile.as_os_str())
            );
            assert!(args.iter().any(|a| *a == "--no-remote"));
            assert!(browser.prepare(root.path(), &host, 31002).is_err());
            drop(guard);
            fs::write(profile.join("cookies-fixture"), b"kept").unwrap();
            fs::write(
                profile.join("solar-browser.pid"),
                std::process::id().to_string(),
            )
            .unwrap();
            assert_eq!(
                browser.prepare(root.path(), &host, 31002).unwrap_err(),
                BUSY
            );
            assert!(browser.prepare(root.path(), &"b".repeat(64), 31002).is_ok());
            fs::write(profile.join("solar-browser.pid"), "").unwrap();
            drop(browser.prepare(root.path(), &host, 31003).unwrap());
            let prefs = fs::read_to_string(profile.join("user.js")).unwrap();
            for key in ["http_port", "ssl_port"] {
                assert!(prefs.contains(&format!(r#""network.proxy.{key}", 31003"#)));
            }
            assert!(prefs.contains(r#""network.proxy.failover_direct", false"#));
            assert!(prefs.contains(r#""media.peerconnection.enabled", false"#));
            assert_eq!(
                prefs.contains(r#""zen.welcome-screen.seen", true"#),
                id == "zen"
            );
            assert!(!prefs.contains("31001"));
            assert_eq!(fs::read(profile.join("cookies-fixture")).unwrap(), b"kept");
        }
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_profile_redirect_and_does_not_overwrite_other_files() {
        let data = tempfile::tempdir().unwrap();
        let private = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(private.path(), data.path().join("tunnel-browsers")).unwrap();
        assert!(
            fixture("zen")
                .prepare(data.path(), &"a".repeat(64), 31000)
                .is_err()
        );
        assert_eq!(fs::read_dir(private.path()).unwrap().count(), 0);
    }
}
