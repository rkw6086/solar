use crate::secret_vault::{SecretVault, VAULT_DIRECTORY, VaultSecret};
use serde_json::Value;
use solar_tools::{ToolContext, ToolOutput};
use std::{
    ffi::OsString,
    io::Write,
    path::{Path, PathBuf},
};

pub(crate) fn names(arguments: &Value) -> Result<Vec<String>, String> {
    let Some(value) = arguments.get("secrets").filter(|value| !value.is_null()) else {
        return Ok(Vec::new());
    };
    let values = value
        .as_array()
        .filter(|names| names.len() <= 8)
        .ok_or("Choose up to eight vault names for a shell command")?;
    values
        .iter()
        .map(|value| {
            value
                .as_str()
                .filter(|name| !name.is_empty() && name.len() <= 48)
                .map(str::to_owned)
                .ok_or_else(|| "Use the exact secret name returned by vault_list".into())
        })
        .collect()
}

pub(crate) async fn run(
    vault: &SecretVault,
    data_dir: &Path,
    participants: &[String],
    names: &[String],
    arguments: &Value,
    context: &ToolContext,
) -> Result<ToolOutput, String> {
    if !cfg!(any(target_os = "macos", target_os = "linux")) {
        return Err("Protected vault commands are available on macOS and Linux".into());
    }
    let resolved = vault.resolve(participants, names)?;
    let mut directory = None;
    let mut files = Vec::new();
    let mut environment = Vec::with_capacity(resolved.len());
    for entry in resolved {
        let variable = format!("SOLAR_SECRET_{}", entry.name);
        let value = match entry.secret {
            VaultSecret::Text(value) => OsString::from(value.as_str()),
            VaultSecret::File(value) => {
                if directory.is_none() {
                    directory = Some(BoundFiles::new(&data_dir.join(VAULT_DIRECTORY))?);
                }
                let file = directory.as_ref().unwrap().create(&value)?;
                files.push(file.clone());
                file.into_os_string()
            }
        };
        environment.push((variable, value));
    }
    solar_tools::run_shell_with_secrets(arguments, context, &environment, &files).await
}

struct BoundFiles(PathBuf);

impl BoundFiles {
    fn new(vault_root: &Path) -> Result<Self, String> {
        let root = vault_root
            .canonicalize()
            .map_err(|_| "Vault storage is unavailable")?;
        let path = root.join(format!(
            "run-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(&path)
            .map_err(|_| "Could not prepare a private vault file")?;
        Ok(Self(path))
    }

    fn create(&self, bytes: &[u8]) -> Result<PathBuf, String> {
        let path = self.0.join(uuid::Uuid::new_v4().to_string());
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .open(&path)
            .and_then(|mut file| file.write_all(bytes))
            .map_err(|_| "Could not prepare a private vault file")?;
        Ok(path)
    }
}

impl Drop for BoundFiles {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
