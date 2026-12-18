//! A profile selection always comes from the host-side inventory. The UI
//! never supplies a filesystem path or a browser command-line argument.
use super::*;
use sha2::{Digest, Sha256};
use uuid::Uuid;

const MISSING: &str = "That browser profile is no longer available. Choose another profile.";
const IN_USE: &str =
    "Fully quit this browser, including its other profiles and background windows, then reconnect.";
const LABEL: &str = "solar-browser.name";

#[derive(Clone, Serialize)]
pub(crate) struct Profile {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) kind: &'static str,
    #[serde(skip)]
    source: Source,
}

#[derive(Clone)]
enum Source {
    Default,
    Work { create: bool },
    Existing { root: PathBuf, directory: String },
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            id: "default".into(),
            name: "Solar work profile".into(),
            kind: "work",
            source: Source::Default,
        }
    }
}

impl Profile {
    pub(super) fn chromium_directory(&self) -> Option<&str> {
        match &self.source {
            Source::Existing { directory, .. } => Some(directory),
            _ => None,
        }
    }
}

fn label(value: &str) -> Option<&str> {
    let name = value.trim();
    (!name.is_empty() && name.chars().count() <= 48 && !name.chars().any(char::is_control))
        .then_some(name)
}

fn directory(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.is_dir() && !linked(&m))
}

fn metadata_text(path: &Path, limit: u64) -> Option<String> {
    let meta = path.symlink_metadata().ok()?;
    if linked(&meta) || !meta.is_file() || meta.len() > limit {
        return None;
    }
    let mut text = String::new();
    File::open(path)
        .ok()?
        .take(limit + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() as u64 <= limit).then_some(text)
}

fn valid_location(data_dir: &Path, host_key: &str) -> Result<(), String> {
    if !data_dir.is_absolute()
        || host_key.len() != 64
        || !host_key.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(PROFILE_ERROR.into());
    }
    Ok(())
}

fn saved_profiles(parent: &Path, browser: &str) -> Vec<Profile> {
    let prefix = format!("{browser}-work-");
    let mut profiles: Vec<_> = fs::read_dir(parent)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let file_name = entry.file_name();
            let uuid = file_name.to_str()?.strip_prefix(&prefix)?;
            if Uuid::parse_str(uuid).ok()?.to_string() != uuid || !directory(&entry.path()) {
                return None;
            }
            let text = metadata_text(&entry.path().join(LABEL), 192)?;
            Some(Profile {
                id: format!("work-{uuid}"),
                name: label(&text)?.into(),
                kind: "work",
                source: Source::Work { create: false },
            })
        })
        .collect();
    profiles.sort_by_key(|p| p.name.to_lowercase());
    profiles
}

// Chromium proxy switches are process-wide. All profiles under a user-data
// root share its single-instance lock. Never delete stale browser lock files.
fn require_closed(root: &Path) -> Result<(), String> {
    // After a crash or SIGTERM Chromium can leave its symlinks behind.
    // Let Chromium itself recover those only when the recorded owner is
    // provably dead on this host. An ambiguous or remote lock stays blocked.
    #[cfg(unix)]
    if let Ok(target) = fs::read_link(root.join("SingletonLock"))
        && let Some((machine, pid)) = target.to_str().and_then(|s| s.rsplit_once('-'))
        && let Ok(pid) = pid.parse::<i32>()
        && pid > 0
        && !running(pid as u32)
    {
        let mut hostname = [0u8; 256];
        // SAFETY: gethostname receives an owned, writable byte slice.
        if unsafe { libc::gethostname(hostname.as_mut_ptr().cast(), hostname.len()) } == 0
            && std::ffi::CStr::from_bytes_until_nul(&hostname)
                .is_ok_and(|name| !machine.is_empty() && machine.as_bytes() == name.to_bytes())
        {
            return Ok(());
        }
    }
    #[cfg(windows)]
    let locks = ["lockfile"];
    #[cfg(not(windows))]
    let locks = ["SingletonLock", "SingletonSocket"];
    for file in locks {
        if !matches!(root.join(file).symlink_metadata(), Err(e) if e.kind()==std::io::ErrorKind::NotFound)
        {
            return Err(IN_USE.into());
        }
    }
    Ok(())
}

// Only Chromium supports a process-local proxy independent of the profile's
// own preferences. Gecko would require changing the user's user.js or prefs.
fn chromium_root(browser: &str) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let (base, dir) = (
        std::env::home_dir()?.join("Library/Application Support"),
        match browser {
            "chrome" => "Google/Chrome",
            "chromium" => "Chromium",
            "edge" => "Microsoft Edge",
            "brave" => "BraveSoftware/Brave-Browser",
            "vivaldi" => "Vivaldi",
            _ => return None,
        },
    );
    #[cfg(windows)]
    let (base, dir) = (
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?),
        match browser {
            "chrome" => "Google/Chrome/User Data",
            "chromium" => "Chromium/User Data",
            "edge" => "Microsoft/Edge/User Data",
            "brave" => "BraveSoftware/Brave-Browser/User Data",
            "vivaldi" => "Vivaldi/User Data",
            _ => return None,
        },
    );
    #[cfg(not(any(target_os = "macos", windows)))]
    let (base, dir) = (
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::home_dir().map(|h| h.join(".config")))?,
        match browser {
            "chrome" => "google-chrome",
            "chromium" => "chromium",
            "edge" => "microsoft-edge",
            "brave" => "BraveSoftware/Brave-Browser",
            "brave-origin" => "BraveSoftware/Brave-Origin",
            "vivaldi" => "vivaldi",
            _ => return None,
        },
    );
    let mut root = base;
    if !root.is_absolute() || !directory(&root) {
        return None;
    }
    for part in dir.split('/') {
        root.push(part);
        if !directory(&root) {
            return None;
        }
    }
    Some(root)
}

fn existing_profiles(root: &Path) -> Vec<Profile> {
    if !directory(root) {
        return Vec::new();
    }
    let Some(state) = metadata_text(&root.join("Local State"), 16 * 1024 * 1024)
        .and_then(|json| serde_json::from_str::<serde_json::Value>(&json).ok())
    else {
        return Vec::new();
    };
    let Some(cache) = state
        .pointer("/profile/info_cache")
        .and_then(|v| v.as_object())
    else {
        return Vec::new();
    };
    cache
        .iter()
        .filter_map(|(key, value)| {
            let numbered = key.strip_prefix("Profile ").is_some_and(|n| {
                !n.is_empty() && n.len() <= 9 && n.bytes().all(|b| b.is_ascii_digit())
            });
            if (!numbered && key != "Default")
                || !directory(&root.join(key))
                || value["is_ephemeral"].as_bool() == Some(true)
                || value["is_omitted"].as_bool() == Some(true)
            {
                return None;
            }
            let prefs = root.join(key).join("Preferences").symlink_metadata().ok()?;
            if !prefs.is_file() || linked(&prefs) {
                return None;
            }
            let name = value["name"]
                .as_str()
                .and_then(label)
                .filter(|n| !n.contains(['/', '\\']))
                .unwrap_or(key);
            let mut hash = Sha256::new();
            hash.update(root.as_os_str().as_encoded_bytes());
            hash.update([0]);
            hash.update(key.as_bytes());
            Some(Profile {
                id: format!("existing-{:x}", hash.finalize()),
                name: name.into(),
                kind: "existing",
                source: Source::Existing {
                    root: root.to_owned(),
                    directory: key.clone(),
                },
            })
        })
        .collect()
}

impl Browser {
    pub(crate) fn load_profiles(
        &mut self,
        data_dir: &Path,
        host_key: &str,
    ) -> Result<Vec<Profile>, String> {
        valid_location(data_dir, host_key)?;
        self.selected = Profile::default();
        self.profiles = vec![self.selected.clone()];
        let base = data_dir.join("tunnel-browsers");
        let host = base.join(host_key);
        if directory(&base) && directory(&host) {
            self.profiles.extend(saved_profiles(&host, &self.id));
        }
        if let Some(root) = chromium_root(&self.id) {
            self.profiles.extend(existing_profiles(&root));
        }
        Ok(self.profiles.clone())
    }

    pub(crate) fn select_profile(
        &mut self,
        id: &str,
        new_name: Option<&str>,
    ) -> Result<(), String> {
        let profile = if id == "new" {
            let name = new_name
                .and_then(label)
                .ok_or("Choose a work profile name of 1 to 48 characters.")?;
            if self
                .profiles
                .iter()
                .any(|p| p.kind == "work" && p.name.to_lowercase() == name.to_lowercase())
            {
                return Err(
                    "That work profile already exists. Select it or choose another name.".into(),
                );
            }
            Profile {
                id: format!("work-{}", Uuid::new_v4()),
                name: name.into(),
                kind: "work",
                source: Source::Work { create: true },
            }
        } else {
            self.profiles
                .iter()
                .find(|p| p.id == id)
                .cloned()
                .ok_or(MISSING)?
        };
        if let Source::Existing { root, .. } = &profile.source {
            require_closed(root)?;
        }
        self.selected = profile;
        Ok(())
    }

    pub(crate) fn is_existing_profile(&self) -> bool {
        matches!(self.selected.source, Source::Existing { .. })
    }

    pub(crate) fn selected_profile_id(&self) -> String {
        self.selected.id.clone()
    }

    pub(super) fn prepare_profile(
        &self,
        data_dir: &Path,
        host_key: &str,
    ) -> Result<(PathBuf, File), String> {
        valid_location(data_dir, host_key)?;
        let base = data_dir.join("tunnel-browsers");
        private_dir(&base).map_err(|_| PROFILE_ERROR)?;
        if let Source::Existing { root, .. } = &self.selected.source {
            // Serialize Solar launches across hosts without writing a single
            // lock or preference inside the real browser's user-data folder.
            let latch = base.join(format!("{}-launch", self.id));
            private_dir(&latch).map_err(|_| PROFILE_ERROR)?;
            let owner = reserve(&latch).map_err(|_| IN_USE)?;
            if !existing_profiles(root)
                .iter()
                .any(|p| p.id == self.selected.id)
            {
                return Err(MISSING.into());
            }
            require_closed(root)?;
            return Ok((root.clone(), owner));
        }
        let host = base.join(host_key);
        private_dir(&host).map_err(|_| PROFILE_ERROR)?;
        let path = if let Source::Work { create } = self.selected.source {
            let path = host.join(format!("{}-{}", self.id, self.selected.id));
            if create {
                private_dir(&path).map_err(|_| PROFILE_ERROR)?;
                let mut label = File::create_new(path.join(LABEL)).map_err(|_| PROFILE_ERROR)?;
                label
                    .write_all(self.selected.name.as_bytes())
                    .map_err(|_| PROFILE_ERROR)?;
            } else if !directory(&path)
                || metadata_text(&path.join(LABEL), 192).as_deref()
                    != Some(self.selected.name.as_str())
            {
                return Err(MISSING.into());
            }
            path
        } else {
            host.join(&self.id)
        };
        private_dir(&path).map_err(|_| PROFILE_ERROR)?;
        let owner = reserve(&path)?;
        Ok((path, owner))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_browser(id: &str) -> Browser {
        choice(id, "Fixture", std::env::current_exe().unwrap(), true)
    }

    #[cfg(unix)]
    #[test]
    fn chromium_may_recover_only_a_dead_local_owner_without_solar_deleting_any_lock() {
        let root = tempfile::tempdir().unwrap();
        let link = root.path().join("SingletonLock");
        let mut hostname = [0u8; 256];
        // SAFETY: the destination buffer has the exact capacity passed here.
        assert_eq!(
            unsafe { libc::gethostname(hostname.as_mut_ptr().cast(), hostname.len()) },
            0
        );
        let host = std::ffi::CStr::from_bytes_until_nul(&hostname)
            .unwrap()
            .to_str()
            .unwrap();
        let mut owner = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let target = format!("{host}-{}", owner.id());
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert_eq!(require_closed(root.path()).unwrap_err(), IN_USE);
        owner.wait().unwrap();
        require_closed(root.path()).unwrap();
        assert_eq!(fs::read_link(link).unwrap(), Path::new(&target));
    }

    #[test]
    fn named_work_profiles_only_appear_after_approval_and_reuse_their_storage() {
        let data = tempfile::tempdir().unwrap();
        let host = "7".repeat(64);
        let mut browser = test_browser("zen");
        assert_eq!(browser.load_profiles(data.path(), &host).unwrap().len(), 1);
        for invalid in ["", "  ", "x\ny", &"a".repeat(49)] {
            assert!(browser.select_profile("new", Some(invalid)).is_err());
        }
        assert!(browser.select_profile("../existing", None).is_err());
        browser.select_profile("new", Some("  My work  ")).unwrap();
        let id = browser.selected_profile_id();
        assert!(!id.contains("My work"));
        assert_eq!(fs::read_dir(data.path()).unwrap().count(), 0);
        let (profile, guard) = browser.prepare_profile(data.path(), &host).unwrap();
        drop(guard);
        assert!(profile.starts_with(data.path()));
        let mut next = test_browser("zen");
        let inventory = next.load_profiles(data.path(), &host).unwrap();
        assert_eq!(inventory[1].name, "My work");
        assert!(next.select_profile("new", Some("my work")).is_err());
        next.select_profile(&id, None).unwrap();
        assert!(!next.is_existing_profile());
        assert_eq!(next.prepare_profile(data.path(), &host).unwrap().0, profile);
        for (browser_id, other_host) in [("zen", "b".repeat(64)), ("firefox", host.clone())] {
            let mut other = test_browser(browser_id);
            assert_eq!(
                other.load_profiles(data.path(), &other_host).unwrap().len(),
                1
            );
            assert!(other.select_profile(&id, None).is_err());
        }
        fs::rename(&profile, data.path().join("removed")).unwrap();
        assert!(next.prepare_profile(data.path(), &host).is_err());
        assert!(!profile.exists());
    }

    #[test]
    fn chromium_inventory_is_metadata_only_and_all_windows_must_be_closed() {
        let data = tempfile::tempdir().unwrap();
        let host = "8".repeat(64);
        let root = data.path().join("private-native");
        for profile in [
            "Profile 4",
            "Default",
            "Guest Profile",
            "Profile 5",
            "Profile 6",
        ] {
            fs::create_dir_all(root.join(profile)).unwrap();
            fs::write(root.join(profile).join("Preferences"), "private-content").unwrap();
        }
        fs::write(
            root.join("Local State"),
            r#"{"profile":{"info_cache":{
          "Profile 4":{"name":"Work", "user_name":"private-account"},
          "Guest Profile":{}, "Profile 5":{"is_ephemeral":true},
          "Profile 6":{"is_omitted":true}, "Profile 7":{},
          "Profile 0/../Default":{}, "../Default":{},
          "Default":{"name":"Personal"}
        }}}"#,
        )
        .unwrap();
        let mut browser = test_browser("chromium");
        browser.profiles = existing_profiles(&root);
        assert_eq!(browser.profiles.len(), 2);
        let profile = browser.profiles.iter().find(|p| p.name == "Work").unwrap();
        let id = profile.id.clone();
        assert_eq!(
            serde_json::to_value(profile).unwrap(),
            serde_json::json!({"id":id,"name":"Work","kind":"existing"})
        );
        assert!(browser.select_profile("Profile 4", None).is_err());
        browser.select_profile(&id, None).unwrap();
        assert!(browser.is_existing_profile());
        let (cmd, lock) = browser.prepare(data.path(), &host, 3001).unwrap();
        let args: Vec<_> = cmd.as_std().get_args().collect();
        assert!(args.iter().any(|a| *a == "--profile-directory=Profile 4"));
        assert!(
            args.iter()
                .any(|a| *a == "--proxy-server=http://127.0.0.1:3001")
        );
        assert!(browser.prepare(data.path(), &"9".repeat(64), 3002).is_err());
        assert!(!root.join("solar-browser.pid").exists());
        assert_eq!(
            fs::read(root.join("Profile 4/Preferences")).unwrap(),
            b"private-content"
        );
        drop(lock);
        #[cfg(windows)]
        fs::write(root.join("lockfile"), "").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("machine-345", root.join("SingletonLock")).unwrap();
        assert_eq!(
            browser.prepare(data.path(), &host, 3002).unwrap_err(),
            IN_USE
        );
        assert_eq!(browser.select_profile(&id, None).unwrap_err(), IN_USE);
        assert_eq!(
            browser
                .select_profile(&browser.profiles[0].id.clone(), None)
                .unwrap_err(),
            IN_USE
        );
    }
}
