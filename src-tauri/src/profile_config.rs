//! Human-editable configuration for one Solar data root.
//!
//! TOML is authoritative at startup. SQLite stores runtime state and a cache of
//! these documents; settings screens write the TOML before updating that cache.

use crate::model::{McpServer, Orbit, Project, Routine, Settings, SharedFolder};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use solar_providers::ProviderProfile;
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OrbitReference {
    id: String,
    directory: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct LoggingConfig {
    key: String,
}

impl std::fmt::Debug for LoggingConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoggingConfig").finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct MasterConfig {
    version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    logging: Option<LoggingConfig>,
    settings: Settings,
    providers: Vec<ProviderProfile>,
    projects: Vec<Project>,
    shared_folders: Vec<SharedFolder>,
    mcp: Vec<McpServer>,
    routines: Vec<Routine>,
    orbits: Vec<OrbitReference>,
}

impl Default for MasterConfig {
    fn default() -> Self {
        Self {
            version: 3,
            logging: None,
            settings: Settings::default(),
            providers: vec![],
            projects: vec![],
            shared_folders: vec![],
            mcp: vec![],
            routines: vec![],
            orbits: vec![],
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OrbitConfig {
    version: u32,
    orbit: Orbit,
}

#[derive(Clone)]
pub(crate) struct ProfileConfig {
    root: PathBuf,
    master: MasterConfig,
    profiles: BTreeMap<String, Orbit>,
    locations: BTreeMap<String, String>,
}

pub(crate) const CONFIG_KINDS: [&str; 7] = [
    "settings",
    "providers",
    "projects",
    "shared_folders",
    "mcp",
    "routines",
    "orbits",
];

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

pub(crate) fn safe_component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 180
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        && Path::new(value)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

pub(crate) fn secure_directory(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
            return Err(format!(
                "Solar data directory must be a real directory: {}",
                path.display()
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(path).map_err(|e| format!("Cannot create {}: {e}", path.display()))?;
        }
        Err(error) => return Err(format!("Cannot inspect {}: {error}", path.display())),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(crate) fn secure_file(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => Err(format!(
            "Solar data file must be a regular file: {}",
            path.display()
        )),
        Ok(_) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o600))
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("Cannot inspect {}: {error}", path.display())),
    }
}

fn read_toml<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    secure_file(path)?;
    let text =
        fs::read_to_string(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    parse_toml(&text, path)
}

fn parse_toml<T: serde::de::DeserializeOwned>(text: &str, path: &Path) -> Result<T, String> {
    toml::from_str(text).map_err(|error| {
        // TOML errors can quote the source line or offending value, including a credential.
        let location = error
            .span()
            .map(|span| {
                let line = 1 + text.as_bytes()[..span.start.min(text.len())]
                    .iter()
                    .filter(|&&b| b == b'\n')
                    .count();
                format!(" at line {line}")
            })
            .unwrap_or_default();
        format!(
            "Invalid Solar configuration {}{location}. Check the TOML syntax and field types.",
            path.display()
        )
    })
}

/// Read only the master credential before the engine opens. The caller has
/// resolved the private data directory and applied any pending Solar reset.
pub(crate) fn logging_key(root: &Path) -> Option<String> {
    #[derive(Deserialize)]
    struct LoggingSection {
        logging: Option<LoggingConfig>,
    }
    read_toml::<LoggingSection>(&root.join("config.toml"))
        .ok()?
        .logging
        .map(|config| config.key)
}

fn write_toml(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let text = toml::to_string_pretty(value)
        .map_err(|_| format!("Cannot encode Solar configuration {}", path.display()))?;
    write_config_text(path, &text)
}

fn write_config_text(path: &Path, text: &str) -> Result<(), String> {
    secure_file(path)?;
    if path.try_exists().map_err(|e| e.to_string())? {
        let _: toml::Value = read_toml(path)?;
    }
    let temporary = path.with_file_name(format!(".config-{}.tmp", crate::model::id()));
    let result = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary).map_err(|e| e.to_string())?;
        file.write_all(text.as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(|e| e.to_string())?;
        fs::rename(&temporary, path).map_err(|e| format!("Cannot save {}: {e}", path.display()))?;
        #[cfg(unix)]
        {
            fs::File::open(path.parent().ok_or("Configuration has no parent")?)
                .and_then(|f| f.sync_all())
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

// Locate old fields by their TOML parse spans. Replacing only those spans keeps table
// order, comments, unrelated hand-edited settings and occurrences inside quoted text.
fn upgrade_master_text(text: &str, path: &Path) -> Result<Option<String>, String> {
    type Fields = BTreeMap<toml::Spanned<String>, serde::de::IgnoredAny>;
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Stored {
        version: Option<toml::Spanned<u32>>,
        settings: Fields,
        shared_folders: Vec<Fields>,
        routines: Vec<Fields>,
    }
    let stored: Stored = parse_toml(text, path)?;
    let version = stored.version.as_ref().map(|v| *v.get_ref()).unwrap_or(1);
    if !matches!(version, 1..=3) {
        return Err("Unsupported Solar config.toml version".into());
    }
    let mut edits = Vec::new();
    let mut rename_key = |row: &Fields, old: &str, new: &str| -> Result<(), String> {
        if let Some(key) = row.keys().find(|k| k.get_ref() == old) {
            if version == 3 {
                return Err(format!(
                    "Version 3 master config.toml uses {new}. Replace the obsolete {old} field."
                ));
            }
            if row.keys().any(|k| k.get_ref() == new) {
                return Err(format!("Conflicting {old} and {new} in master config.toml"));
            }
            edits.push((key.span(), new.to_string()));
        }
        Ok(())
    };
    for row in &stored.shared_folders {
        rename_key(row, "spriteIds", "orbitIds")?;
        rename_key(row, "allSprites", "allOrbits")?;
    }
    for row in &stored.routines {
        rename_key(row, "spriteId", "orbitId")?;
    }
    rename_key(&stored.settings, "spriteClusters", "orbitClusters")?;
    if version != 3 {
        if let Some(v) = stored.version {
            edits.push((v.span(), "3".into()));
        } else {
            edits.push((0..0, "version = 3\n".into()));
        }
    }
    if edits.is_empty() {
        return Ok(None);
    }
    edits.sort_unstable_by_key(|(span, _)| std::cmp::Reverse(span.start));
    let mut updated = text.to_owned();
    for (span, replacement) in edits {
        updated.replace_range(span, &replacement);
    }
    Ok(Some(updated))
}

fn validate_master(master: &MasterConfig) -> Result<(), String> {
    if master.version != 3 {
        return Err("Unsupported Solar config.toml version".into());
    }
    let settings = &master.settings;
    if !(1..=8).contains(&settings.max_concurrent_subagents)
        || !(1..=8).contains(&settings.max_stalled_attempts)
    {
        return Err(
            "Set maxConcurrentSubagents and maxStalledAttempts between 1 and 8 in Solar config.toml"
                .into(),
        );
    }
    if !(1..=8).contains(&settings.max_concurrent)
        || !settings.attention_volume.is_finite()
        || !(0.0..=1.0).contains(&settings.attention_volume)
        || !settings.sound_effects_volume.is_finite()
        || !(0.0..=0.5).contains(&settings.sound_effects_volume)
        || ![
            "birth",
            "welcome",
            "team",
            "desktop",
            "connection",
            "orbit",
            "workspace",
            "ready",
        ]
        .contains(&settings.onboarding_step.as_str())
    {
        return Err(
            "Invalid settings in Solar config.toml: check concurrency, volume, and onboarding step"
                .into(),
        );
    }
    for folder in &master.shared_folders {
        crate::sharing::validate_shared_folder(folder)?;
    }
    let mut mcp_ids = std::collections::HashSet::new();
    for server in &master.mcp {
        if !valid_id(&server.id)
            || server.id.len() > 48
            || !mcp_ids.insert(server.id.to_ascii_lowercase().replace('-', "_"))
        {
            return Err(
                "MCP ids must be unique, case-insensitive tool namespaces of at most 48 characters"
                    .into(),
            );
        }
    }
    Ok(())
}

fn validate_orbit(orbit: &Orbit) -> Result<(), String> {
    if !valid_id(&orbit.id)
        || orbit
            .avatar_seed
            .as_ref()
            .is_some_and(|seed| !valid_id(seed))
        || orbit.name.trim().is_empty()
        || orbit.name.len() > 100
        || orbit.role.trim().is_empty()
        || orbit.role.len() > 300
        || orbit.tasks.len() > 32_000
        || orbit.personality.len() > 8_000
        || orbit.instructions.len() > 32_000
        || !["ask", "workspace", "trusted"].contains(&orbit.autonomy.as_str())
        || orbit.x.is_some_and(|v| !v.is_finite())
        || orbit.y.is_some_and(|v| !v.is_finite())
    {
        return Err(
            "Invalid Orbit configuration: check its name, role, autonomy, and instruction lengths"
                .into(),
        );
    }
    Ok(())
}

impl ProfileConfig {
    pub fn open(root: &Path, mut locations: BTreeMap<String, String>) -> Result<Self, String> {
        secure_directory(root)?;
        secure_directory(&root.join("orbits"))?;
        let path = root.join("config.toml");
        let exists = path.try_exists().map_err(|e| e.to_string())?;
        let mut migrated_text = None;
        let master: MasterConfig = if exists {
            secure_file(&path)?;
            let text = fs::read_to_string(&path)
                .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
            let upgraded = upgrade_master_text(&text, &path)?;
            let config = parse_toml(upgraded.as_deref().unwrap_or(&text), &path)?;
            migrated_text = upgraded.map(|updated| (text, updated));
            config
        } else {
            MasterConfig::default()
        };
        validate_master(&master)?;
        let mut profiles = BTreeMap::new();
        let mut seen_directories = BTreeMap::new();
        for reference in &master.orbits {
            if !valid_id(&reference.id) || !safe_component(&reference.directory) {
                return Err("Invalid Orbit id or directory in config.toml".into());
            }
            let folded = reference.directory.to_ascii_lowercase();
            if seen_directories
                .insert(folded, reference.id.clone())
                .is_some()
            {
                return Err("Orbit directories must be unique, including case".into());
            }
            let directory = root.join("orbits").join(&reference.directory);
            secure_directory(&directory)?;
            let config: OrbitConfig = read_toml(&directory.join("config.toml"))?;
            if config.version != 1
                || config.orbit.id != reference.id
                || config.orbit.name.trim().is_empty()
            {
                return Err(format!(
                    "Invalid Orbit configuration: {}",
                    directory.display()
                ));
            }
            validate_orbit(&config.orbit)?;
            if profiles
                .insert(reference.id.clone(), config.orbit)
                .is_some()
            {
                return Err("Duplicate Orbit id in config.toml".into());
            }
            locations.insert(reference.id.clone(), reference.directory.clone());
            Self::ensure_layout(&directory)?;
        }
        let mut all_directories = std::collections::HashSet::new();
        for (id, directory) in &locations {
            if !valid_id(id)
                || !safe_component(directory)
                || !all_directories.insert(directory.to_ascii_lowercase())
            {
                return Err("Invalid or colliding stored Orbit location".into());
            }
        }
        for (kind, values) in [
            (
                "providers",
                master
                    .providers
                    .iter()
                    .map(|v| v.id.as_str())
                    .collect::<Vec<_>>(),
            ),
            (
                "projects",
                master.projects.iter().map(|v| v.id.as_str()).collect(),
            ),
            (
                "shared_folders",
                master
                    .shared_folders
                    .iter()
                    .map(|v| v.id.as_str())
                    .collect(),
            ),
            ("mcp", master.mcp.iter().map(|v| v.id.as_str()).collect()),
            (
                "routines",
                master.routines.iter().map(|v| v.id.as_str()).collect(),
            ),
        ] {
            let mut ids = std::collections::HashSet::new();
            if values.iter().any(|id| !valid_id(id) || !ids.insert(*id)) {
                return Err(format!("Invalid or duplicate {kind} id in config.toml"));
            }
        }
        if let Some((original, updated)) = migrated_text {
            let current = fs::read_to_string(&path).map_err(|e| e.to_string())?;
            if current == original {
                write_config_text(&path, &updated)?;
            } else if current != updated {
                return Err(
                    "Master config.toml changed during startup. Restart Solar to reload it.".into(),
                );
            }
        } else if !exists {
            write_toml(&path, &master)?;
        }
        Ok(Self {
            root: root.into(),
            master,
            profiles,
            locations,
        })
    }

    fn ensure_layout(directory: &Path) -> Result<(), String> {
        for child in ["workspace", "skills", "memory", "browser", "cache"] {
            secure_directory(&directory.join(child))?;
        }
        Ok(())
    }

    pub fn locations(&self) -> &BTreeMap<String, String> {
        &self.locations
    }

    pub(crate) fn shared_folders(&self) -> &[SharedFolder] {
        &self.master.shared_folders
    }

    pub(crate) fn replace_shared_folders(
        &mut self,
        folders: Vec<SharedFolder>,
    ) -> Result<(), String> {
        self.check_external_edits(None)?;
        let mut updated = self.clone();
        updated.master.shared_folders = folders;
        let mut ids = std::collections::HashSet::new();
        if updated
            .master
            .shared_folders
            .iter()
            .any(|folder| !ids.insert(folder.id.clone()))
        {
            return Err("Shared folder ids must be unique".into());
        }
        validate_master(&updated.master)?;
        write_toml(&updated.root.join("config.toml"), &updated.master)?;
        *self = updated;
        Ok(())
    }

    pub fn orbit_dir(&self, id: &str) -> Result<PathBuf, String> {
        let directory = self
            .locations
            .get(id)
            .ok_or("Orbit data directory is unavailable")?;
        let path = self.root.join("orbits").join(directory);
        secure_directory(&path)?;
        Ok(path)
    }

    pub fn documents(&self) -> Result<Vec<(&'static str, String, Value)>, String> {
        let mut docs = vec![(
            "settings",
            "app".into(),
            serde_json::to_value(&self.master.settings).map_err(|e| e.to_string())?,
        )];
        macro_rules! collect {
            ($kind:literal, $values:expr) => {
                for value in $values {
                    docs.push((
                        $kind,
                        value.id.clone(),
                        serde_json::to_value(value).map_err(|e| e.to_string())?,
                    ));
                }
            };
        }
        collect!("providers", &self.master.providers);
        collect!("projects", &self.master.projects);
        collect!("shared_folders", &self.master.shared_folders);
        collect!("mcp", &self.master.mcp);
        collect!("routines", &self.master.routines);
        collect!("orbits", self.profiles.values());
        Ok(docs)
    }

    fn directory_for_new(&self, orbit: &Orbit) -> Result<String, String> {
        if let Some(existing) = self.locations.get(&orbit.id) {
            return Ok(existing.clone());
        }
        let mut base = String::new();
        for c in orbit.name.chars() {
            if c.is_ascii_alphanumeric() {
                base.push(c.to_ascii_lowercase());
            } else if !base.ends_with('-') {
                base.push('-');
            }
            if base.len() >= 60 {
                break;
            }
        }
        let base = base.trim_matches('-');
        let base = if base.is_empty() { "orbit" } else { base };
        let occupied = fs::read_dir(self.root.join("orbits"))
            .map_err(|e| e.to_string())?
            .map(|e| e.map(|e| e.file_name().to_string_lossy().to_ascii_lowercase()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        if !occupied.iter().any(|name| name == base) {
            return Ok(base.into());
        }
        if let Ok(config) =
            read_toml::<OrbitConfig>(&self.root.join("orbits").join(base).join("config.toml"))
            && config.orbit.id == orbit.id
        {
            return Ok(base.into());
        }
        let suffix = orbit
            .id
            .chars()
            .take(8)
            .collect::<String>()
            .to_ascii_lowercase();
        for counter in 0..1000 {
            let candidate = if counter == 0 {
                format!("{base}-{suffix}")
            } else {
                format!("{base}-{suffix}-{counter}")
            };
            if !occupied.iter().any(|name| name == &candidate) {
                return Ok(candidate);
            }
            // Recover a previous config write whose root-config update failed.
            let path = self
                .root
                .join("orbits")
                .join(&candidate)
                .join("config.toml");
            if let Ok(config) = read_toml::<OrbitConfig>(&path)
                && config.orbit.id == orbit.id
            {
                return Ok(candidate);
            }
        }
        Err("Cannot allocate an Orbit data directory".into())
    }

    fn check_external_edits(&self, orbit_id: Option<&str>) -> Result<(), String> {
        let disk: MasterConfig = read_toml(&self.root.join("config.toml"))?;
        validate_master(&disk)?;
        if serde_json::to_value(&disk).map_err(|e| e.to_string())?
            != serde_json::to_value(&self.master).map_err(|e| e.to_string())?
        {
            return Err("config.toml changed outside Solar. Restart Solar to reload it before saving settings.".into());
        }
        if let Some(id) = orbit_id
            && let Some(previous) = self.profiles.get(id)
        {
            let disk: OrbitConfig = read_toml(&self.orbit_dir(id)?.join("config.toml"))?;
            validate_orbit(&disk.orbit)?;
            if disk.version != 1
                || serde_json::to_value(&disk.orbit).map_err(|e| e.to_string())?
                    != serde_json::to_value(previous).map_err(|e| e.to_string())?
            {
                return Err("This Orbit config.toml changed outside Solar. Restart Solar to reload it before saving.".into());
            }
        }
        Ok(())
    }

    /// Publish one configuration edit atomically. Folder names stay stable on
    /// display-name edits so active SQLite/browser/workspace handles remain valid.
    pub fn put(&mut self, kind: &str, id: &str, value: Value) -> Result<(), String> {
        self.check_external_edits(if kind == "orbits" { Some(id) } else { None })?;
        let mut updated = self.clone();
        macro_rules! replace {
            ($field:ident, $ty:ty) => {{
                let item: $ty = serde_json::from_value(value).map_err(|e| e.to_string())?;
                if item.id != id || !valid_id(id) {
                    return Err("Configuration id mismatch".into());
                }
                updated.master.$field.retain(|item| item.id != id);
                updated.master.$field.push(item);
            }};
        }
        match kind {
            "settings" => {
                if id != "app" {
                    return Err("Invalid master settings id".into());
                }
                updated.master.settings =
                    serde_json::from_value(value).map_err(|e| e.to_string())?;
            }
            "providers" => replace!(providers, ProviderProfile),
            "projects" => replace!(projects, Project),
            "shared_folders" => replace!(shared_folders, SharedFolder),
            "mcp" => replace!(mcp, McpServer),
            "routines" => replace!(routines, Routine),
            "orbits" => {
                let orbit: Orbit = serde_json::from_value(value).map_err(|e| e.to_string())?;
                validate_orbit(&orbit)?;
                if orbit.id != id {
                    return Err("Orbit configuration id mismatch".into());
                }
                let directory = updated.directory_for_new(&orbit)?;
                let path = updated.root.join("orbits").join(&directory);
                secure_directory(&path)?;
                Self::ensure_layout(&path)?;
                write_toml(
                    &path.join("config.toml"),
                    &OrbitConfig {
                        version: 1,
                        orbit: orbit.clone(),
                    },
                )?;
                updated.locations.insert(id.into(), directory.clone());
                updated.master.orbits.retain(|entry| entry.id != id);
                updated.master.orbits.push(OrbitReference {
                    id: id.into(),
                    directory,
                });
                updated.profiles.insert(id.into(), orbit);
            }
            _ => return Err("Not a Solar configuration document".into()),
        }
        validate_master(&updated.master)?;
        write_toml(&updated.root.join("config.toml"), &updated.master)?;
        *self = updated;
        Ok(())
    }

    pub fn remove(&mut self, kind: &str, id: &str) -> Result<(), String> {
        self.check_external_edits(None)?;
        let mut updated = self.clone();
        match kind {
            "providers" => updated.master.providers.retain(|item| item.id != id),
            "projects" => updated.master.projects.retain(|item| item.id != id),
            "shared_folders" => updated.master.shared_folders.retain(|item| item.id != id),
            "mcp" => updated.master.mcp.retain(|item| item.id != id),
            "routines" => updated.master.routines.retain(|item| item.id != id),
            "orbits" => {
                updated.master.orbits.retain(|item| item.id != id);
                updated.profiles.remove(id);
            }
            _ => return Err("Cannot remove this configuration document".into()),
        }
        validate_master(&updated.master)?;
        write_toml(&updated.root.join("config.toml"), &updated.master)?;
        *self = updated;
        Ok(())
    }
}

#[cfg(test)]
mod task_autonomy_tests {
    use super::*;
    use crate::engine::Engine;

    #[test]
    fn older_workspaces_get_task_defaults_and_retain_explicit_preferences() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        fs::write(
            &path,
            "version = 2\n[settings]\nunlimitedModelTurns = true\nautoResumeCancelled = false\n",
        )
        .unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        let mut settings = engine.settings().unwrap();
        assert!(settings.autonomous_tasks && settings.auto_delegate_tasks);
        assert!(settings.resume_unfinished_jobs && settings.notify_job_completion);
        assert_eq!(settings.max_concurrent_subagents, 3);
        assert_eq!(settings.max_stalled_attempts, 3);
        settings.autonomous_tasks = false;
        settings.auto_delegate_tasks = false;
        settings.resume_unfinished_jobs = false;
        settings.notify_job_completion = false;
        settings.max_concurrent_subagents = 2;
        settings.max_stalled_attempts = 5;
        engine.save_settings(settings).unwrap();
        drop(engine);
        let engine = Engine::open(root.path().into()).unwrap();
        let settings = engine.settings().unwrap();
        assert!(!settings.autonomous_tasks && !settings.auto_delegate_tasks);
        assert!(!settings.resume_unfinished_jobs && !settings.notify_job_completion);
        assert_eq!(settings.max_concurrent_subagents, 2);
        assert_eq!(settings.max_stalled_attempts, 5);
        assert!(settings.unlimited_model_turns);
        assert!(!settings.auto_resume_cancelled);
    }

    #[test]
    fn task_limits_in_config_must_be_between_one_and_eight() {
        let mut master = MasterConfig::default();
        for (workers, attempts) in [(0, 3), (9, 3), (3, 0), (3, 9), (1, 8), (8, 1)] {
            master.settings.max_concurrent_subagents = workers;
            master.settings.max_stalled_attempts = attempts;
            assert_eq!(
                validate_master(&master).is_ok(),
                (1..=8).contains(&workers) && (1..=8).contains(&attempts)
            );
        }
    }
}

#[cfg(test)]
mod logging_tests {
    use super::*;
    use crate::engine::Engine;

    #[test]
    fn master_logging_key_survives_upgrade_and_private_writes_without_entering_app_data() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        let key = "synthetic-persistence-test-key";
        fs::write(&path, format!("version = 1\n[logging]\nkey = '{key}'")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        }
        let engine = Engine::open(root.path().into()).unwrap();
        assert!(logging_key(root.path()).as_deref() == Some(key));
        let mut settings = engine.settings().unwrap();
        settings.attention_volume = 0.25;
        engine.save_settings(settings).unwrap();
        assert!(logging_key(root.path()).as_deref() == Some(key));
        assert!(
            !serde_json::to_string(&engine.bootstrap().unwrap())
                .unwrap()
                .contains(key)
        );
        let master: MasterConfig = read_toml(&path).unwrap();
        assert_eq!(master.version, 3);
        assert!(!format!("{master:?}").contains(key));
        let db = rusqlite::Connection::open(root.path().join("solar.sqlite")).unwrap();
        let stored: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM documents WHERE instr(data,?1)>0)",
                [key],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!stored);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn master_configuration_errors_report_the_location_without_echoing_a_secret() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        let key = "synthetic-error-test-key";
        for invalid in [
            format!("version = 2\n[logging]\nkey = '{key}"),
            format!("version = 2\n[logging]\nkey = ['{key}']"),
        ] {
            fs::write(&path, invalid).unwrap();
            let error = ProfileConfig::open(root.path(), BTreeMap::new())
                .err()
                .unwrap();
            assert!(error.contains("config.toml") && error.contains("line "));
            assert!(!error.contains(key));
            assert!(logging_key(root.path()).is_none());
        }
    }
}
