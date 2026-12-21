//! Local process launch policy. Desktop Sprites use the account's normal
//! permissions; explicitly isolated workers retain the workspace allowlist.
use crate::{ToolContext, files};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    path::{Path, PathBuf},
};

#[derive(Debug)]
struct Scope {
    #[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
    working_directory: PathBuf,
    reads: Vec<PathBuf>,
    #[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
    writes: Vec<PathBuf>,
    #[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
    readonly: Vec<PathBuf>,
    denied: Vec<PathBuf>,
    #[cfg(any(target_os = "macos", test))]
    tty: Option<PathBuf>,
}

pub(crate) fn fingerprint(context: &ToolContext) -> Result<String, String> {
    files::working_directory(".", context)?;
    if !context.local_access.uses_user_environment() {
        for mount in &context.mounts {
            files::validate_mount(context, mount)?;
        }
    }
    serde_json::to_string(&(
        format!("{:?}", context.local_access),
        &context.workspace,
        &context.data_directory,
        &context.mounts,
        &context.denied_roots,
    ))
    .map_err(|_| "Cannot identify process filesystem scope".into())
}

pub(crate) fn command(
    executable: &Path,
    arguments: &[OsString],
    context: &ToolContext,
    extra_writable: &[PathBuf],
) -> Result<tokio::process::Command, String> {
    command_with_tty(executable, arguments, context, extra_writable, None)
}

pub(crate) fn command_with_tty(
    executable: &Path,
    arguments: &[OsString],
    context: &ToolContext,
    extra_writable: &[PathBuf],
    tty: Option<&std::fs::File>,
) -> Result<tokio::process::Command, String> {
    if context.local_access == crate::LocalAccess::UserAccount {
        let mut command = tokio::process::Command::new(executable);
        command.args(arguments).current_dir(&context.workspace);
        return Ok(command);
    }
    if tty.is_some() && context.local_access != crate::LocalAccess::GuardedAccount {
        return Err("Interactive sessions require desktop account access".into());
    }
    let executable = resolve_executable(executable)?;
    if files::denied(
        &executable
            .canonicalize()
            .map_err(|_| "Executable is unavailable")?,
        context,
    ) {
        return Err("The executable is inside an unassigned project".into());
    }
    let scope = scope(context, &executable, extra_writable)?;
    #[cfg(target_os = "macos")]
    let scope = Scope {
        tty: tty.map(terminal_path).transpose()?,
        ..scope
    };
    if context.local_access == crate::LocalAccess::Container {
        return container_command(&executable, arguments, &scope);
    }
    scoped_command(&executable, arguments, &scope, false, &[])
}

#[cfg(target_os = "macos")]
pub(crate) fn terminal_path(slave: &std::fs::File) -> Result<PathBuf, String> {
    use std::{ffi::CStr, os::fd::AsRawFd};
    let mut name = [0u8; 128];
    // SAFETY: the live slave descriptor and writable buffer are held until
    // ttyname_r returns. The path comes from the kernel, never the client.
    if unsafe { libc::ttyname_r(slave.as_raw_fd(), name.as_mut_ptr().cast(), name.len()) } != 0 {
        return Err("Cannot identify the terminal device".into());
    }
    let path = CStr::from_bytes_until_nul(&name)
        .ok()
        .and_then(|s| s.to_str().ok())
        .ok_or("Invalid terminal device")?;
    Ok(PathBuf::from(path))
}

/// Preserve the tool pipes before the user's interactive startup files run.
/// This small launcher executes inside the same filesystem scope as the actual
/// selected shell. Saving descriptors after exec avoids interfering with the
/// process library's private spawn-error pipe in pre_exec.
pub(crate) fn captured_shell_command(
    executable: &Path,
    arguments: &[OsString],
    context: &ToolContext,
    descriptors: (u8, u8),
) -> Result<tokio::process::Command, String> {
    captured_shell_with_files(executable, arguments, context, descriptors, &[])
}

pub(crate) fn captured_shell_with_files(
    executable: &Path,
    arguments: &[OsString],
    context: &ToolContext,
    descriptors: (u8, u8),
    secret_files: &[PathBuf],
) -> Result<tokio::process::Command, String> {
    let executable = resolve_executable(executable)?;
    if files::denied(
        &executable
            .canonicalize()
            .map_err(|_| "Executable is unavailable")?,
        context,
    ) {
        return Err("The executable is inside an unassigned project".into());
    }
    // macOS needs Bash's multi-digit redirection syntax for capture FDs 20/21;
    // this noninteractive launcher does not replace the selected user shell.
    let launcher = resolve_executable(Path::new(if cfg!(target_os = "macos") {
        "/bin/bash"
    } else {
        "/bin/sh"
    }))?;
    let (out, err) = descriptors;
    let mut wrapped = vec![
        OsString::from("-c"),
        OsString::from(format!("exec {out}>&1 {err}>&2\nexec \"$@\"")),
        OsString::from("solar-capture"),
        executable.into_os_string(),
    ];
    wrapped.extend_from_slice(arguments);
    if context.local_access == crate::LocalAccess::UserAccount {
        if !secret_files.is_empty() {
            return Err("Secret files require process isolation".into());
        }
        let mut command = tokio::process::Command::new(launcher);
        command.args(wrapped).current_dir(&context.workspace);
        return Ok(command);
    }
    let scope = scope(context, Path::new(&wrapped[3]), &[])?;
    if context.local_access == crate::LocalAccess::Container {
        if !secret_files.is_empty() {
            return Err("Secret files require a desktop Sprite vault".into());
        }
        return container_command(&launcher, &wrapped, &scope);
    }
    scoped_command(&launcher, &wrapped, &scope, false, secret_files)
}

/// Validate literal absolute MCP path arguments before a server starts. The
/// OS allowlist remains authoritative for paths assembled by server code.
pub(crate) fn process_argument_path_allowed(
    executable: &Path,
    path: &Path,
    context: &ToolContext,
    extra_writable: &[PathBuf],
) -> Result<bool, String> {
    if context.local_access == crate::LocalAccess::UserAccount {
        return Ok(true);
    }
    if path
        .components()
        .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Ok(false);
    }
    let executable = resolve_executable(executable)?;
    let scope = scope(context, &executable, extra_writable)?;
    let mut existing_parent = path.to_owned();
    let mut missing = Vec::new();
    while !existing_parent.exists() {
        let Some(name) = existing_parent.file_name() else {
            return Ok(false);
        };
        missing.push(name.to_os_string());
        if !existing_parent.pop() {
            return Ok(false);
        }
    }
    let mut target = existing_parent
        .canonicalize()
        .map_err(|_| "Cannot resolve a local MCP path argument")?;
    for name in missing.into_iter().rev() {
        target.push(name);
    }
    Ok(!scope.denied.iter().any(|root| target.starts_with(root))
        && scope.reads.iter().any(|root| target.starts_with(root)))
}

#[cfg(target_os = "macos")]
pub(crate) const PROTECTED_CHROME: &[&str] = &[
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/Applications/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
];

/// Chrome cannot initialize its own sandbox inside macOS sandbox-exec.
/// Restrict protected launches to a fixed desktop installation. Its private
/// browser context refuses downloads, uploads and local document automation.
/// Shell, MCP and file tools still enforce the original file scope.
#[cfg(target_os = "macos")]
pub(crate) fn browser_command(
    executable: &Path,
    arguments: &[OsString],
    context: &ToolContext,
    extra_writable: &[PathBuf],
) -> Result<tokio::process::Command, String> {
    if context.local_access == crate::LocalAccess::UserAccount && context.denied_roots.is_empty() {
        return command(executable, arguments, context, extra_writable);
    }
    let canonical = executable
        .canonicalize()
        .map_err(|_| "Chrome is unavailable")?;
    if !PROTECTED_CHROME
        .iter()
        .any(|path| Path::new(path) == canonical)
        || context.denied_roots.iter().any(|root| {
            canonical.starts_with(root)
                || root.canonicalize().is_ok_and(|p| canonical.starts_with(p))
        })
    {
        return Err(
            "Protected browsing requires Google Chrome or Chromium installed in Applications."
                .into(),
        );
    }
    let mut command = tokio::process::Command::new(canonical);
    command.args(arguments).env_clear();
    Ok(command)
}

/// Chromium retains its own sandbox inside Linux's filesystem namespace.
#[cfg(not(target_os = "macos"))]
pub(crate) fn browser_command(
    executable: &Path,
    arguments: &[OsString],
    context: &ToolContext,
    extra_writable: &[PathBuf],
) -> Result<tokio::process::Command, String> {
    if context.local_access == crate::LocalAccess::UserAccount {
        return command(executable, arguments, context, extra_writable);
    }
    let executable = resolve_executable(executable)?;
    if files::denied(
        &executable
            .canonicalize()
            .map_err(|_| "Executable is unavailable")?,
        context,
    ) {
        return Err("The browser executable is inside an unassigned project".into());
    }
    let mut scope = scope(context, &executable, extra_writable)?;
    if let Some(directory) = executable.parent().filter(|directory| {
        directory.join("icudtl.dat").is_file()
            && [
                "resources.pak",
                "headless_lib_data.pak",
                "chrome_100_percent.pak",
            ]
            .iter()
            .any(|file| directory.join(file).is_file())
    }) {
        // Standalone Chromium distributions keep their runtime assets beside
        // the executable. Do not grant an arbitrary executable's parent.
        scope.reads.push(directory.to_owned());
    }
    #[cfg(target_os = "linux")]
    {
        for value in ["/etc/fonts", "/var/cache/fontconfig"] {
            if let Some(path) = existing(Path::new(value)) {
                scope.reads.push(path);
            }
        }
    }
    #[cfg(target_os = "linux")]
    if context.local_access == crate::LocalAccess::GuardedAccount && context.allow_host_execution {
        add_browser_display(&mut scope);
    }
    let mut command = scoped_command(&executable, arguments, &scope, true, &[])?;
    command.env_clear();
    Ok(command)
}

// A guarded desktop has the account filesystem, including /tmp/.X11-unix,
// except for a private /run. Restore only the selected display endpoint and
// Xauthority file hidden by this mount. Denied project masks apply last.
#[cfg(target_os = "linux")]
fn add_browser_display(scope: &mut Scope) {
    use std::os::unix::fs::FileTypeExt;
    let socket = |path: &Path| {
        path.symlink_metadata()
            .is_ok_and(|m| m.file_type().is_socket())
    };
    if let Some(display) = std::env::var_os("WAYLAND_DISPLAY") {
        let path = Path::new(&display);
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        if let Some(runtime) = runtime.filter(|p| p.starts_with("/run")) {
            let path = runtime.join(path);
            if path.parent() == Some(runtime.as_path()) && socket(&path) {
                scope.readonly.push(path);
            }
        }
    }
    if let Ok(display) = std::env::var("DISPLAY")
        && let Some(local) = display
            .strip_prefix(':')
            .or_else(|| display.strip_prefix("unix:"))
        && local
            .split('.')
            .next()
            .is_some_and(|s| s.parse::<u16>().is_ok())
        && let Some(path) = std::env::var_os("XAUTHORITY").map(PathBuf::from)
        && path.starts_with("/run")
        && path.symlink_metadata().is_ok_and(|m| m.is_file())
    {
        scope.readonly.push(path);
    }
}

fn resolve_executable(value: &Path) -> Result<PathBuf, String> {
    let path = if value.is_absolute() {
        value.to_owned()
    } else if value.components().count() == 1 {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .filter(|folder| folder.is_absolute())
            .map(|folder| folder.join(value))
            .find(|path| path.is_file())
            .ok_or("The configured executable was not found in PATH")?
    } else {
        return Err("Use an absolute executable path or a command in PATH".into());
    };
    if !path.is_file() {
        return Err("The configured executable is not a regular file".into());
    }
    if path
        .components()
        .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err("The configured executable cannot contain parent traversal".into());
    }
    let canonical = path
        .canonicalize()
        .map_err(|_| "The configured executable is unavailable")?;
    // Only a verified Python venv needs its invocation spelling to locate
    // pyvenv.cfg. Generic shell aliases must not become dangling mount targets.
    if python_venv_launcher(&path) {
        Ok(path)
    } else {
        Ok(canonical)
    }
}

fn existing(path: &Path) -> Option<PathBuf> {
    path.canonicalize()
        .ok()
        .filter(|path| path.parent().is_some())
}

fn add_runtime_path(roots: &mut BTreeSet<PathBuf>, path: &Path) {
    if let Some(canonical) = existing(path) {
        roots.insert(path.to_owned());
        roots.insert(canonical);
    }
}

fn package_name(path: &Path) -> Option<String> {
    let path = path.join("package.json");
    if !std::fs::metadata(&path).is_ok_and(|meta| meta.is_file() && meta.len() <= 65_536) {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    value
        .get("name")
        .and_then(|value| value.as_str())
        .map(str::to_owned)
}

fn executable_file(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn python_venv_launcher(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let python = name.strip_prefix("python").is_some_and(|suffix| {
        suffix
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b't'))
    });
    let Some(bin) = path
        .parent()
        .filter(|path| path.file_name().is_some_and(|name| name == "bin"))
    else {
        return false;
    };
    let Some(prefix) = bin.parent() else {
        return false;
    };
    let config = prefix.join("pyvenv.cfg");
    python
        && std::fs::symlink_metadata(config).is_ok_and(|meta| {
            meta.is_file() && !meta.file_type().is_symlink() && meta.len() <= 16_384
        })
        && executable_file(&bin.join("python"))
}

fn add_runtime_target(roots: &mut BTreeSet<PathBuf>, path: &Path) {
    if let Some(canonical) = existing(path) {
        roots.insert(canonical);
    }
}

/// Recognize installed language runtimes structurally, not by granting every
/// PATH parent. The prefix itself (and .npmrc, credentials, etc.) stays hidden.
fn language_runtime_paths(executable: &Path) -> BTreeSet<PathBuf> {
    let mut roots = BTreeSet::new();
    let canonical = executable.canonicalize().ok();
    for candidate in std::iter::once(executable).chain(canonical.as_deref()) {
        let mut node_prefixes = BTreeSet::new();
        if candidate
            .parent()
            .is_some_and(|parent| parent.file_name().is_some_and(|name| name == "bin"))
        {
            if let Some(prefix) = candidate.parent().and_then(Path::parent) {
                node_prefixes.insert(prefix.to_owned());
            }
        }
        // Canonical npx/npm/pnpm entrypoints are often inside lib/node_modules.
        for modules in candidate
            .ancestors()
            .filter(|path| path.file_name().is_some_and(|name| name == "node_modules"))
        {
            if let Some(lib) = modules
                .parent()
                .filter(|path| path.file_name().is_some_and(|name| name == "lib"))
            {
                if let Some(prefix) = lib.parent() {
                    node_prefixes.insert(prefix.to_owned());
                }
            }
        }
        for prefix in node_prefixes {
            let modules = prefix.join("lib/node_modules");
            let npm = modules.join("npm");
            let corepack = modules.join("corepack");
            if !executable_file(&prefix.join("bin/node"))
                || !(package_name(&npm).as_deref() == Some("npm")
                    || package_name(&corepack).as_deref() == Some("corepack"))
            {
                continue;
            }
            add_runtime_path(&mut roots, &prefix.join("bin"));
            add_runtime_target(&mut roots, &prefix.join("bin/node"));
            for (path, name) in [(&npm, "npm"), (&corepack, "corepack")] {
                if package_name(path).as_deref() == Some(name) {
                    add_runtime_path(&mut roots, path);
                }
            }
            if let Ok(relative) = candidate.strip_prefix(&modules) {
                let mut components = relative.components();
                if let Some(first) = components.next() {
                    let mut package = modules.join(first.as_os_str());
                    if first.as_os_str().to_string_lossy().starts_with('@') {
                        if let Some(second) = components.next() {
                            package.push(second.as_os_str());
                        }
                    }
                    if package_name(&package).is_some() {
                        add_runtime_path(&mut roots, &package);
                    }
                }
            }
        }
        let Some(bin) = candidate
            .parent()
            .filter(|path| path.file_name().is_some_and(|name| name == "bin"))
        else {
            continue;
        };
        let Some(prefix) = bin.parent() else {
            continue;
        };
        let config = prefix.join("pyvenv.cfg");
        let venv = std::fs::metadata(&config)
            .is_ok_and(|meta| meta.is_file() && meta.len() <= 16_384)
            && executable_file(&bin.join("python"));
        let python = candidate
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("python"));
        if !venv && !python {
            continue;
        }
        let libraries = python_library_paths(prefix, venv);
        if venv || !libraries.is_empty() {
            add_runtime_path(&mut roots, bin);
            for library in libraries {
                add_runtime_path(&mut roots, &library);
            }
        }
        if venv {
            add_runtime_path(&mut roots, &config);
            add_runtime_target(&mut roots, &bin.join("python"));
            if let Ok(contents) = std::fs::read_to_string(&config) {
                if let Some(home) = contents
                    .lines()
                    .filter_map(|line| line.split_once('='))
                    .find_map(|(key, value)| {
                        (key.trim() == "home").then(|| PathBuf::from(value.trim()))
                    })
                {
                    if home.is_absolute() && executable_file(&home.join("python3")) {
                        add_runtime_target(&mut roots, &home.join("python3"));
                        if let Some(base) = home.parent() {
                            for library in python_library_paths(base, false) {
                                add_runtime_path(&mut roots, &library);
                            }
                        }
                    }
                }
            }
        }
    }
    roots
}

fn python_library_paths(prefix: &Path, venv: bool) -> Vec<PathBuf> {
    let mut result = Vec::new();
    for lib in [prefix.join("lib"), prefix.join("lib64")] {
        let Ok(entries) = std::fs::read_dir(&lib) else {
            continue;
        };
        for entry in entries.take(64).flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("libpython") && path.is_file() {
                result.push(path);
                continue;
            }
            let version = name.strip_prefix("python").unwrap_or("");
            if version.is_empty()
                || !version
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b't'))
                || !path.is_dir()
            {
                continue;
            }
            if venv {
                let packages = path.join("site-packages");
                if packages.is_dir() {
                    result.push(packages);
                }
            } else if path.join("encodings/__init__.py").is_file() && path.join("os.py").is_file() {
                result.push(path);
            }
        }
    }
    result
}

fn scope(
    context: &ToolContext,
    executable: &Path,
    extra_writable: &[PathBuf],
) -> Result<Scope, String> {
    fingerprint(context)?;
    let workspace = context
        .workspace
        .canonicalize()
        .map_err(|_| "Sprite workspace is unavailable")?;
    let data = context
        .data_directory
        .canonicalize()
        .map_err(|_| "Sprite storage is unavailable")?;
    let mut access = BTreeMap::from([(workspace.clone(), true)]);
    for mount in &context.mounts {
        access
            .entry(mount.target.clone())
            .and_modify(|write| *write &= mount.writable)
            .or_insert(mount.writable);
    }
    // These are private tool state, not the profile, conversation database, or
    // other Sprites. Explicit shared aliases take precedence over private defaults.
    for name in ["cache", "config", "data", "state", "tmp"] {
        if let Some(path) = existing(&data.join(name)) {
            access.entry(path).or_insert(true);
        }
    }
    let mut reads = runtime_paths(executable);
    if let Some(path) = existing(&data.join("shell")) {
        reads.insert(path);
    }
    for path in extra_writable {
        let path = path
            .canonicalize()
            .map_err(|_| "Private process storage is unavailable")?;
        if !(path.starts_with(&workspace) || (path.starts_with(&data) && path != data)) {
            return Err(
                "Process storage must stay inside this Sprite's private directories".into(),
            );
        }
        access.entry(path).or_insert(true);
    }
    // Any read-only ancestor wins over writable aliases to the same data.
    let readonly = access
        .iter()
        .filter_map(|(path, writable)| (!writable).then_some(path.clone()))
        .collect::<Vec<_>>();
    let mut writes = access
        .iter()
        .filter_map(|(path, writable)| {
            (*writable && !readonly.iter().any(|root| path.starts_with(root)))
                .then_some(path.clone())
        })
        .collect::<Vec<_>>();
    reads.extend(access.keys().cloned());
    if context.local_access == crate::LocalAccess::GuardedAccount {
        // The process retains account access with explicit protected trees.
        // A fresh namespace on Linux keeps host process descriptors and /run out.
        reads.insert(PathBuf::from("/"));
        writes.push(PathBuf::from("/"));
    }
    let denied = context
        .denied_roots
        .iter()
        .map(|path| {
            if !path.is_absolute() || path.parent().is_none() {
                return Err("Invalid excluded project boundary".to_owned());
            }
            Ok(path.canonicalize().unwrap_or_else(|_| path.clone()))
        })
        .collect::<Result<BTreeSet<_>, String>>()?
        .into_iter()
        .collect();
    Ok(Scope {
        working_directory: workspace,
        reads: reads.into_iter().collect(),
        writes,
        readonly,
        denied,
        #[cfg(any(target_os = "macos", test))]
        tty: None,
    })
}

fn runtime_paths(executable: &Path) -> BTreeSet<PathBuf> {
    let mut roots = BTreeSet::new();
    // Installed code and public OS data only. No blanket /etc, /var, /home,
    // /Users, /Applications, or root-filesystem grant.
    for value in [
        "/bin",
        "/sbin",
        "/lib",
        "/lib64",
        "/usr/bin",
        "/usr/sbin",
        "/usr/lib",
        "/usr/lib64",
        "/usr/libexec",
        "/usr/share",
        "/usr/local/bin",
        "/usr/local/sbin",
        "/usr/local/lib",
        "/usr/local/libexec",
        "/usr/local/share",
        "/usr/local/Cellar",
        "/usr/local/opt",
        "/opt/homebrew/bin",
        "/opt/homebrew/sbin",
        "/opt/homebrew/lib",
        "/opt/homebrew/share",
        "/opt/homebrew/Cellar",
        "/opt/homebrew/opt",
        "/opt/local/bin",
        "/opt/local/sbin",
        "/opt/local/lib",
        "/opt/local/libexec",
        "/opt/local/share",
        "/nix/store",
        "/home/linuxbrew/.linuxbrew/bin",
        "/home/linuxbrew/.linuxbrew/lib",
        "/home/linuxbrew/.linuxbrew/share",
        "/home/linuxbrew/.linuxbrew/Cellar",
        "/home/linuxbrew/.linuxbrew/opt",
        "/etc/ld.so.cache",
        "/etc/ld.so.conf",
        "/etc/ld.so.conf.d",
        "/etc/resolv.conf",
        "/etc/hosts",
        "/etc/nsswitch.conf",
        "/etc/passwd",
        "/etc/group",
        "/etc/localtime",
        "/etc/ssl/certs",
        "/etc/pki",
        "/etc/ca-certificates",
        "/etc/protocols",
        "/etc/services",
        "/etc/inputrc",
        "/etc/shells",
        "/etc/profile",
        "/etc/profile.d",
        "/etc/bash.bashrc",
        "/etc/zsh",
        "/etc/zshrc",
        "/etc/zprofile",
        "/etc/zshenv",
        "/etc/zlogin",
        "/System/Library",
        "/System/Cryptexes/App",
        "/System/Cryptexes/OS",
        "/System/Volumes/Preboot/Cryptexes",
        "/Library/Apple",
        "/Library/Frameworks",
        "/private/var/db/dyld",
        "/private/var/db/timezone",
    ] {
        let path = Path::new(value);
        if let Some(canonical) = existing(path) {
            roots.insert(canonical);
            roots.insert(path.to_owned());
        }
    }
    add_runtime_target(&mut roots, executable);
    roots.extend(language_runtime_paths(executable));
    // Chrome ships code, locales and resources together; grant only its chosen
    // installation bundle, never every application or a user profile.
    if let Some(bundle) = executable
        .ancestors()
        .find(|path| path.extension().is_some_and(|ext| ext == "app"))
    {
        roots.insert(bundle.to_owned());
    } else if executable.file_name().is_some_and(|name| {
        ["chrome", "chromium", "chromium-browser"]
            .iter()
            .any(|value| name == *value)
    }) {
        if let Some(parent) = executable
            .parent()
            .filter(|path| !matches!(path.to_str(), Some("/bin" | "/usr/bin" | "/usr/local/bin")))
        {
            roots.insert(parent.to_owned());
        }
    }
    roots
}

#[cfg(target_os = "linux")]
fn container_command(
    executable: &Path,
    arguments: &[OsString],
    scope: &Scope,
) -> Result<tokio::process::Command, String> {
    use landlock::{
        ABI, Access, AccessFs, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset, RulesetAttr,
        RulesetCreatedAttr, RulesetStatus,
    };

    // Container workers only expose their own workspace and tool state. Reject
    // additional mounts rather than weakening the rule set to resolve overlap.
    if !scope.denied.is_empty() || !scope.readonly.is_empty() {
        return Err("Direct shared mounts are unavailable in Solar Sprite containers.".into());
    }
    let all = AccessFs::from_all(ABI::V3);
    let read = AccessFs::from_read(ABI::V3);
    let unavailable = |_: landlock::RulesetError| {
        "Container process isolation requires Linux Landlock ABI v3 and allowed Landlock syscalls. No command was started.".to_owned()
    };
    let mut rules = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(all)
        .map_err(unavailable)?
        .create()
        .map_err(unavailable)?;
    let devices = ["/dev/null", "/dev/urandom", "/dev/random"];
    let mut paths = scope.reads.clone();
    paths.extend(
        devices
            .iter()
            .map(PathBuf::from)
            .filter(|path| path.exists()),
    );
    paths.sort();
    paths.dedup();
    for path in paths {
        let rights = if scope.writes.iter().any(|root| path.starts_with(root)) {
            all
        } else if path.is_dir() {
            read
        } else if path == Path::new("/dev/null") {
            AccessFs::ReadFile | AccessFs::WriteFile | AccessFs::Truncate
        } else {
            AccessFs::ReadFile | AccessFs::Execute
        };
        let rule = PathBeneath::new(
            PathFd::new(&path).map_err(|err| format!("Cannot scope a container path: {err}"))?,
            rights,
        );
        rules = rules.add_rule(rule).map_err(unavailable)?;
    }
    let mut command = tokio::process::Command::new(executable);
    command
        .args(arguments)
        .current_dir(&scope.working_directory);
    let mut rules = Some(rules);
    // The child applies the prebuilt rule set with prctl/landlock syscalls
    // and closes it on the way into exec. No parent-thread state is changed.
    unsafe {
        command.pre_exec(move || {
            let rules = rules
                .take()
                .ok_or_else(|| std::io::Error::from_raw_os_error(libc::EPERM))?;
            if matches!(
                rules.restrict_self(),
                Ok(status) if status.ruleset == RulesetStatus::FullyEnforced && status.no_new_privs
            ) {
                Ok(())
            } else {
                Err(std::io::Error::from_raw_os_error(libc::EPERM))
            }
        });
    }
    Ok(command)
}

#[cfg(not(target_os = "linux"))]
fn container_command(
    _: &Path,
    _: &[OsString],
    _: &Scope,
) -> Result<tokio::process::Command, String> {
    Err("Solar Sprite container tools require Linux.".into())
}

#[cfg(target_os = "linux")]
fn scoped_command(
    executable: &Path,
    arguments: &[OsString],
    scope: &Scope,
    browser: bool,
    secret_files: &[PathBuf],
) -> Result<tokio::process::Command, String> {
    let wrapper = ["/usr/bin/bwrap", "/bin/bwrap"]
        .into_iter()
        .find(|path| Path::new(path).is_file())
        .ok_or(
            "Workspace isolation requires Bubblewrap (bwrap). No unsandboxed command was started.",
        )?;
    let mut command = tokio::process::Command::new(wrapper);
    command.args([
        "--unshare-all",
        "--unshare-user",
        "--share-net",
        "--cap-drop",
        "ALL",
    ]);
    let account = scope.writes.iter().any(|path| path == Path::new("/"));
    if account {
        command.args(["--bind", "/", "/"]);
    }
    command.args([
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/run",
        "--tmpfs",
        "/dev/shm",
        "--new-session",
        "--die-with-parent",
    ]);
    if !account {
        command.args(["--tmpfs", "/tmp"]);
    }
    // Chromium retains its own sandbox. Nested user namespaces inherit locked
    // mounts and cannot uncover our denied trees or the host root. See
    // https://man7.org/linux/man-pages/man7/mount_namespaces.7.html
    if !browser {
        command.arg("--disable-userns");
    }
    let mut roots = scope.reads.iter().cloned().collect::<BTreeSet<_>>();
    roots.extend(scope.writes.iter().cloned());
    // Parent mounts must precede narrower mounts. Read-only exceptions and
    // denied project masks are then applied last and cannot be overridden.
    let mut roots = roots.into_iter().collect::<Vec<_>>();
    roots.sort_by_key(|path| path.components().count());
    for path in roots.into_iter().filter(|_| !account) {
        let writable = scope.writes.iter().any(|root| path.starts_with(root))
            && !scope.readonly.iter().any(|root| path.starts_with(root));
        command
            .arg(if writable { "--bind" } else { "--ro-bind" })
            .arg(&path)
            .arg(&path);
    }
    for path in &scope.readonly {
        command.arg("--ro-bind").arg(path).arg(path);
    }
    for path in &scope.denied {
        if path.is_dir() {
            command.arg("--tmpfs").arg(path);
        } else if path.exists() {
            command.args(["--ro-bind", "/dev/null"]).arg(path);
        }
    }
    for path in secret_files {
        command.arg("--ro-bind").arg(path).arg(path);
    }
    for path in &scope.denied {
        if path.is_dir() {
            command.arg("--remount-ro").arg(path);
        }
    }
    command
        .arg("--chdir")
        .arg(&scope.working_directory)
        .arg("--")
        .arg(executable)
        .args(arguments);
    Ok(command)
}

#[cfg(target_os = "macos")]
fn scoped_command(
    executable: &Path,
    arguments: &[OsString],
    scope: &Scope,
    browser: bool,
    secret_files: &[PathBuf],
) -> Result<tokio::process::Command, String> {
    let wrapper = Path::new("/usr/bin/sandbox-exec");
    if !wrapper.is_file() {
        return Err(
            "Workspace isolation is unavailable on this Mac. No command was started.".into(),
        );
    }
    let mut command = tokio::process::Command::new(wrapper);
    command
        .current_dir(&scope.working_directory)
        .arg("-p")
        .arg(macos_profile_with_files(scope, browser, secret_files)?)
        .arg(executable)
        .args(arguments);
    Ok(command)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn scoped_command(
    _: &Path,
    _: &[OsString],
    _: &Scope,
    _: bool,
    _: &[PathBuf],
) -> Result<tokio::process::Command, String> {
    Err("Workspace process isolation is not supported on this operating system. No command was started.".into())
}

#[cfg(test)]
fn macos_profile(scope: &Scope) -> Result<String, String> {
    macos_profile_for(scope, false)
}

#[cfg(test)]
fn macos_profile_for(scope: &Scope, browser: bool) -> Result<String, String> {
    macos_profile_with_files(scope, browser, &[])
}

#[cfg(any(target_os = "macos", test))]
fn macos_profile_with_files(
    scope: &Scope,
    browser: bool,
    secret_files: &[PathBuf],
) -> Result<String, String> {
    // Supported operations and same-sandbox inheritance follow Chromium's
    // production Seatbelt policy and Anthropic's sandbox-runtime implementation:
    // https://chromium.googlesource.com/chromium/src/+/refs/heads/main/sandbox/policy/mac/common.sb
    // https://github.com/anthropics/sandbox-runtime/blob/main/src/sandbox/macos-sandbox-utils.ts
    let mut profile = String::from(
        "(version 1)\n(deny default)\n(allow process-fork)\n(allow process-info* (target same-sandbox))\n(allow signal (target same-sandbox))\n(allow sysctl-read (sysctl-name-prefix \"hw.\") (sysctl-name \"kern.osrelease\") (sysctl-name \"kern.ostype\") (sysctl-name \"kern.osversion\") (sysctl-name \"kern.osproductversion\") (sysctl-name \"kern.hostname\") (sysctl-name \"kern.maxfilesperproc\"))\n(allow system-socket (socket-domain AF_INET) (socket-domain AF_INET6) (socket-domain AF_UNIX))\n(allow network-outbound (remote ip \"*:*\"))\n(allow network-inbound (local ip \"*:*\"))\n(allow network-bind (local ip \"*:*\"))\n(allow mach-lookup (global-name \"com.apple.logd\") (global-name \"com.apple.system.logger\") (global-name \"com.apple.system.opendirectoryd.libinfo\") (global-name \"com.apple.system.opendirectoryd.membership\") (global-name \"com.apple.bsd.dirhelper\") (global-name \"com.apple.trustd.agent\"))\n",
    );
    // uname -a/-v reads the kernel version. xargs uses sysconf(_SC_ARG_MAX)
    // to size its command lines before starting any child process.
    profile.push_str(
        "(allow sysctl-read (sysctl-name \"kern.version\") (sysctl-name \"kern.argmax\"))\n",
    );
    // dyld reads the root directory vnode while initializing an executable.
    // Metadata-only access aborts before the shell can write even an error.
    // A literal rule permits that one vnode, never any descendant's contents.
    // See anthropics/sandbox-runtime's allow-read root-level deny regression.
    profile.push_str("(allow file-read* (literal \"/\"))\n");
    // Apple's /bin/sh dispatcher reads this single OS selector before choosing
    // its installed implementation. This does not grant the surrounding tree.
    profile.push_str("(allow file-read-data file-read-metadata (literal \"/private/var/select/sh\"))\n(allow file-read-metadata (literal \"/private\") (literal \"/private/var\") (literal \"/private/var/select\"))\n");
    let mut ancestors = BTreeSet::from([PathBuf::from("/")]);
    for path in &scope.reads {
        profile.push_str(&format!(
            "(allow file-read* file-map-executable process-exec ({} {}))\n",
            if path.is_dir() { "subpath" } else { "literal" },
            profile_path(path)?
        ));
        ancestors.extend(path.ancestors().skip(1).map(Path::to_owned));
    }
    for path in &scope.writes {
        let path = profile_path(path)?;
        profile.push_str(&format!("(allow file-read* file-write* file-map-executable process-exec (subpath {path}))\n(allow network-bind (local unix-socket (subpath {path})))\n(allow network-outbound (remote unix-socket (subpath {path})))\n"));
    }
    // CLI temporary files use private TMPDIR. /tmp itself is metadata-only.
    for path in ["/dev/null", "/dev/zero", "/dev/random", "/dev/urandom"] {
        profile.push_str(&format!(
            "(allow file-read* file-write-data file-ioctl (literal \"{path}\"))\n"
        ));
    }
    if let Some(tty) = &scope.tty {
        // Only the already-attached slave and its controlling-terminal alias
        // need job control and terminal modes. Do not grant PTY allocation.
        if !tty
            .to_str()
            .and_then(|name| name.strip_prefix("/dev/ttys"))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err("Invalid terminal device".into());
        }
        profile.push_str("(deny file-read-data file-write-data (regex #\"^/dev/ttys[0-9]+$\"))\n");
        profile.push_str(&format!(
            "(allow file-read-data file-write-data file-ioctl (literal {}) (literal \"/dev/tty\"))\n",
            profile_path(tty)?
        ));
    }
    for path in ancestors {
        profile.push_str(&format!(
            "(allow file-read-metadata (literal {}))\n",
            profile_path(&path)?
        ));
    }
    let mut pinned = scope.writes.iter().cloned().collect::<BTreeSet<_>>();
    for path in &scope.readonly {
        profile.push_str(&format!(
            "(deny file-write* (subpath {}))\n",
            profile_path(path)?
        ));
        pinned.extend(
            path.ancestors()
                .take_while(|path| path.parent().is_some())
                .map(Path::to_owned),
        );
    }
    for path in &scope.denied {
        profile.push_str(&format!(
            "(deny file-read* file-write* file-map-executable process-exec (subpath {}))\n",
            profile_path(path)?
        ));
        pinned.extend(
            path.ancestors()
                .take_while(|path| path.parent().is_some())
                .map(Path::to_owned),
        );
    }
    for path in secret_files {
        // A command may read its own materialized file. It cannot list, write,
        // or execute another file in the vault.
        profile.push_str(&format!(
            "(allow file-read-data file-read-metadata (literal {}))\n",
            profile_path(path)?
        ));
    }
    for path in pinned {
        profile.push_str(&format!(
            "(deny file-write-unlink (literal {}))\n",
            profile_path(&path)?
        ));
    }
    // Never let a shell ask a host service to launch an unsandboxed process.
    profile.push_str("(deny appleevent-send)\n(deny lsopen)\n(deny mach-lookup (global-name \"com.apple.cfprefsd.daemon\") (global-name \"com.apple.coreservices.appleevents\") (global-name \"com.apple.coreservices.launchservicesd\") (global-name \"com.apple.lsd.open\") (global-name \"com.apple.lsd.openurl\"))\n(deny mach-lookup (global-name \"com.apple.securityd.xpc\") (global-name \"com.apple.SecurityServer\"))\n(deny process-exec (regex #\"(^|/)git-credential-osxkeychain$\") (literal \"/usr/bin/security\") (literal \"/usr/bin/open\") (literal \"/usr/bin/osascript\") (literal \"/bin/launchctl\") (literal \"/usr/bin/automator\"))\n");
    if browser {
        // Remaining platform checks from Chromium's sandbox/policy/mac/common.sb.
        // Restrict these to browser children and these exact read-only keys.
        profile.push_str("(allow sysctl-read (sysctl-name \"kern.hv_vmm_present\") (sysctl-name \"kern.osvariant_status\") (sysctl-name \"kern.secure_kernel\") (sysctl-name \"kern.usrstack64\") (sysctl-name \"sysctl.proc_cputype\"))\n");
        // Selected display/GPU services from Chromium's own macOS GPU policy:
        // https://chromium.googlesource.com/chromium/src/+/main/sandbox/policy/mac/gpu.sb
        // LaunchServices, AppleEvents, preferences and Keychain remain denied.
        profile.push_str("(allow mach-lookup (global-name \"com.apple.windowserver.active\") (global-name \"com.apple.CARenderServer\") (global-name \"com.apple.tsm.uiserver\") (global-name \"com.apple.cvmsServ\") (global-name \"com.apple.gpumemd.source\") (xpc-service-name \"com.apple.MTLCompilerService\"))\n(allow ipc-posix-shm)\n(allow iokit-open (iokit-user-client-class \"IOSurfaceRootUserClient\") (iokit-user-client-class \"IOFramebufferSharedUserClient\") (iokit-user-client-class \"IOAccelerationUserClient\"))\n");
        profile.push_str("(allow mach-lookup (global-name \"com.apple.FontObjectsServer\") (global-name \"com.apple.fonts\"))\n");
        // Chromium's browser-to-child rendezvous service authenticates clients
        // against its registered child PIDs. Limit bootstrap access to those
        // service names, not arbitrary Chrome/host application IPC.
        // https://chromium.googlesource.com/chromium/src/+/main/sandbox/policy/mac/common.sb
        let rendezvous = r##"#"^((com\.google\.Chrome|org\.chromium\.Chromium|com\.brave\.Browser)(\.(beta|dev|canary))?|com\.google\.chrome\.for\.testing|com\.microsoft\.edgemac)\.MachPortRendezvousServer\.[0-9]+$""##;
        profile.push_str(&format!("(allow mach-lookup (global-name-regex {rendezvous}))\n(allow mach-register (global-name-regex {rendezvous}))\n"));
    }
    Ok(profile)
}

#[cfg(any(target_os = "macos", test))]
fn profile_path(path: &Path) -> Result<String, String> {
    let text = path
        .to_str()
        .ok_or("Filesystem isolation requires UTF-8 paths on macOS")?;
    if text.chars().any(char::is_control) {
        return Err("Filesystem isolation cannot use control characters in paths".into());
    }
    serde_json::to_string(text).map_err(|_| "Cannot encode a filesystem boundary".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn container_process_can_write_workspace_and_cannot_read_peer_identity() {
        use landlock::{ABI, Access, AccessFs, CompatLevel, Compatible, Ruleset, RulesetAttr};
        if Ruleset::default()
            .set_compatibility(CompatLevel::HardRequirement)
            .handle_access(AccessFs::from_all(ABI::V3))
            .and_then(|rules| rules.create())
            .is_err()
        {
            return;
        }

        let root = tempfile::tempdir().unwrap();
        let data_directory = root.path().join("sprite");
        let workspace = data_directory.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let identity = root.path().join("identity.json");
        std::fs::write(&identity, "test identity").unwrap();
        let context = ToolContext {
            local_access: crate::LocalAccess::Container,
            sprite_id: "container-test".into(),
            data_directory,
            workspace: workspace.clone(),
            allowed_roots: vec![workspace.clone()],
            mounts: vec![],
            denied_roots: vec![],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        let output = command(
            Path::new("/bin/sh"),
            &[
                "-ce".into(),
                "if cat \"$1\" 2>/dev/null; then exit 1; fi; if cat /proc/1/environ 2>/dev/null; then exit 1; fi; printf scoped > result; cat result"
                    .into(),
                "scope-check".into(),
                identity.into_os_string(),
            ],
            &context,
            &[],
        )
        .unwrap()
        .output()
        .await
        .unwrap();
        assert!(output.status.success(), "{:?}", output);
        assert_eq!(output.stdout, b"scoped");
        assert_eq!(std::fs::read(workspace.join("result")).unwrap(), b"scoped");
    }

    #[cfg(unix)]
    fn node_fixture(root: &Path, node: &Path) -> PathBuf {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let prefix = root.join("versions/node/v24");
        std::fs::create_dir_all(prefix.join("bin")).unwrap();
        std::fs::create_dir_all(prefix.join("lib/node_modules/npm/bin")).unwrap();
        std::fs::create_dir_all(prefix.join("lib/node_modules/npm/lib")).unwrap();
        std::fs::write(
            prefix.join("lib/node_modules/npm/package.json"),
            r#"{"name":"npm"}"#,
        )
        .unwrap();
        let cli = prefix.join("lib/node_modules/npm/bin/npx-cli.js");
        std::fs::write(
            &cli,
            "#!/usr/bin/env node\nconsole.log(require('../lib/message.js'));\n",
        )
        .unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            prefix.join("lib/node_modules/npm/lib/message.js"),
            "module.exports = 'scoped-node-ok';\n",
        )
        .unwrap();
        symlink(node, prefix.join("bin/node")).unwrap();
        symlink(
            "../lib/node_modules/npm/bin/npx-cli.js",
            prefix.join("bin/npx"),
        )
        .unwrap();
        prefix
    }

    #[cfg(unix)]
    #[test]
    fn recognized_node_prefix_grants_runtime_code_without_home_or_config() {
        let root = tempfile::tempdir().unwrap();
        let prefix = node_fixture(root.path(), Path::new("/bin/sh"));
        let command = prefix.join("bin/npx");
        assert_eq!(
            resolve_executable(&command).unwrap(),
            command.canonicalize().unwrap()
        );
        let paths = language_runtime_paths(&command);
        assert!(paths.contains(&prefix.join("bin")));
        assert!(paths.contains(&prefix.join("lib/node_modules/npm")));
        assert!(!paths.contains(&prefix));
        assert!(
            !paths
                .iter()
                .any(|path| prefix.join(".npmrc").starts_with(path))
        );
        assert!(
            !paths
                .iter()
                .any(|path| root.path().join("credentials").starts_with(path))
        );
        std::fs::write(
            prefix.join("lib/node_modules/npm/package.json"),
            r#"{"name":"not-npm"}"#,
        )
        .unwrap();
        assert!(language_runtime_paths(&command).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn recognized_python_venv_preserves_its_launcher_and_limits_library_roots() {
        let root = tempfile::tempdir().unwrap();
        let venv = root.path().join("venv");
        std::fs::create_dir_all(venv.join("bin")).unwrap();
        std::fs::create_dir_all(venv.join("lib/python3.13/site-packages")).unwrap();
        std::fs::write(
            venv.join("pyvenv.cfg"),
            "home = /usr/bin\ninclude-system-site-packages = false\n",
        )
        .unwrap();
        std::os::unix::fs::symlink("/bin/sh", venv.join("bin/python")).unwrap();
        assert_eq!(
            resolve_executable(&venv.join("bin/python")).unwrap(),
            venv.join("bin/python")
        );
        let paths = language_runtime_paths(&venv.join("bin/python"));
        assert!(paths.contains(&venv.join("pyvenv.cfg")));
        assert!(paths.contains(&venv.join("bin")));
        assert!(paths.contains(&venv.join("lib/python3.13/site-packages")));
        assert!(!paths.contains(&venv));
        assert!(!paths.iter().any(|path| venv.join(".env").starts_with(path)));
        assert!(
            !paths
                .iter()
                .any(|path| root.path().join("other-venv/lib").starts_with(path))
        );
    }

    #[cfg(unix)]
    #[test]
    fn generic_shell_aliases_resolve_to_their_installed_executable() {
        let root = tempfile::tempdir().unwrap();
        let alias = root.path().join("zsh");
        std::os::unix::fs::symlink("/bin/sh", &alias).unwrap();
        assert_eq!(
            resolve_executable(&alias).unwrap(),
            Path::new("/bin/sh").canonicalize().unwrap()
        );
        assert!(!runtime_paths(&resolve_executable(&alias).unwrap()).contains(&alias));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn scoped_generic_shell_alias_starts_without_a_dangling_mount() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let alias = root.path().join("zsh");
        std::os::unix::fs::symlink("/bin/sh", &alias).unwrap();
        let context = ToolContext {
            local_access: crate::LocalAccess::Workspace,
            sprite_id: "shell-alias-test".into(),
            data_directory: workspace.clone(),
            workspace,
            allowed_roots: vec![],
            mounts: vec![],
            denied_roots: vec![],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        let output = command(
            &alias,
            &["-c".into(), "printf alias-ok".into()],
            &context,
            &[],
        )
        .unwrap()
        .output()
        .await
        .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"alias-ok");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn scoped_npx_launcher_can_find_node_and_its_own_package_code() {
        let node = [Path::new("/usr/bin/node"), Path::new("/usr/local/bin/node")]
            .into_iter()
            .find(|path| path.is_file());
        let Some(node) = node else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let prefix = node_fixture(root.path(), node);
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let context = ToolContext {
            local_access: crate::LocalAccess::Workspace,
            sprite_id: "runtime-test".into(),
            data_directory: workspace.clone(),
            workspace: workspace.clone(),
            allowed_roots: vec![],
            mounts: vec![],
            denied_roots: vec![],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            command(&prefix.join("bin/npx"), &[], &context, &[])
                .unwrap()
                .env_clear()
                .env("HOME", &workspace)
                .env(
                    "PATH",
                    format!("{}:/usr/bin:/bin", prefix.join("bin").display()),
                )
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "scoped-node-ok"
        );
    }

    #[test]
    fn literal_process_paths_require_an_approved_tree() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let context = ToolContext {
            local_access: crate::LocalAccess::Workspace,
            sprite_id: "paths".into(),
            data_directory: workspace.clone(),
            workspace: workspace.clone(),
            allowed_roots: vec![],
            mounts: vec![],
            denied_roots: vec![],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        assert!(
            process_argument_path_allowed(
                Path::new("/bin/sh"),
                &workspace.join("new/file"),
                &context,
                &[]
            )
            .unwrap()
        );
        assert!(
            !process_argument_path_allowed(
                Path::new("/bin/sh"),
                &root.path().join("private"),
                &context,
                &[]
            )
            .unwrap()
        );
        assert!(
            !process_argument_path_allowed(
                Path::new("/bin/sh"),
                &workspace.join("new/../../private"),
                &context,
                &[]
            )
            .unwrap()
        );
    }
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn browser_nested_namespace_cannot_uncover_denied_host_files() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let shared = root.path().join("shared");
        let denied = shared.join("private-project");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&denied).unwrap();
        std::fs::write(denied.join("secret"), "private data").unwrap();
        std::fs::write(shared.join("keep.txt"), "read-only data").unwrap();
        let link = workspace.join("reference");
        std::os::unix::fs::symlink(&shared, &link).unwrap();
        let context = ToolContext {
            local_access: crate::LocalAccess::Workspace,
            sprite_id: "browser-boundary".into(),
            data_directory: workspace.clone(),
            workspace: workspace.clone(),
            allowed_roots: vec![],
            mounts: vec![crate::WorkspaceMount {
                path: link,
                target: shared.clone(),
                writable: false,
            }],
            denied_roots: vec![denied.clone()],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        let script = r#"test ! -r "$1/secret" || exit 1
test -z "$XAUTHORITY$DISPLAY$WAYLAND_DISPLAY" || exit 5
if printf overwritten > "$3/keep.txt" 2>/dev/null; then exit 4; fi
unshare -Ur -m /bin/sh -c 'umount "$1" 2>/dev/null; if test -r "$1/secret"; then printf leaked > "$2"; fi; mount -o remount,rw "$3" 2>/dev/null; if printf overwritten > "$3/keep.txt" 2>/dev/null; then printf leaked > "$2"; fi' sh "$1" "$2" "$3" 2>/dev/null || true
test ! -e "$2" || exit 2
test ! -r /proc/1/root/etc/shadow || exit 3"#;
        let args = vec![
            "-c".into(),
            script.into(),
            "sh".into(),
            denied.into_os_string(),
            workspace.join("leak").into_os_string(),
            workspace.join("reference").into_os_string(),
        ];
        let output = browser_command(Path::new("/bin/sh"), &args, &context, &[])
            .unwrap()
            .output()
            .await
            .unwrap();
        if !output.status.success()
            && String::from_utf8_lossy(&output.stderr).contains("No permissions to create")
        {
            return;
        }
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!workspace.join("leak").exists());
        assert_eq!(
            std::fs::read_to_string(shared.join("keep.txt")).unwrap(),
            "read-only data"
        );
    }

    #[test]
    fn macos_terminal_ioctls_are_limited_to_its_own_slave() {
        let mut scope = Scope {
            working_directory: PathBuf::from("/Users/me"),
            reads: vec![PathBuf::from("/")],
            writes: vec![PathBuf::from("/")],
            readonly: vec![],
            denied: vec![PathBuf::from("/Users/me/private")],
            tty: None,
        };
        assert!(!macos_profile(&scope).unwrap().contains("/dev/tty"));
        scope.tty = Some(PathBuf::from("/dev/ttys004"));
        let profile = macos_profile(&scope).unwrap();
        assert!(profile.contains(
            "(allow file-read-data file-write-data file-ioctl (literal \"/dev/ttys004\") (literal \"/dev/tty\"))"
        ));
        assert!(
            profile
                .contains("(deny file-read-data file-write-data (regex #\"^/dev/ttys[0-9]+$\"))")
        );
        assert!(profile.contains("(deny file-read* file-write* file-map-executable process-exec (subpath \"/Users/me/private\"))"));
        assert!(!profile.contains("(allow pseudo-tty"));
        assert!(!profile.contains("(allow file-ioctl)"));
        for path in [
            "/dev/ttys",
            "/dev/ttys002/../other",
            "/dev/ptmx",
            "/dev/disk0",
        ] {
            scope.tty = Some(PathBuf::from(path));
            assert!(macos_profile(&scope).is_err());
        }
    }

    #[test]
    fn macos_is_default_deny_with_scoped_writes_and_no_automation_escape() {
        let scope = Scope {
            working_directory: PathBuf::from("/Users/me/sprite"),
            reads: vec![PathBuf::from("/usr/bin"), PathBuf::from("/Users/me/sprite")],
            writes: vec![PathBuf::from("/Users/me/sprite")],
            readonly: vec![PathBuf::from("/Users/me/sprite/reference")],
            denied: vec![PathBuf::from("/Users/me/sprite/private\"project")],
            tty: None,
        };
        let profile = macos_profile(&scope).unwrap();
        assert!(profile.contains("(deny default)"));
        assert!(profile.contains("(sysctl-name \"kern.version\")"));
        assert!(profile.contains("(sysctl-name \"kern.argmax\")"));
        assert!(!profile.contains("(sysctl-name-prefix \"kern.\")"));
        assert!(!profile.contains("(allow sysctl-read)"));
        assert!(!profile.contains("(allow sysctl-write"));
        assert!(profile.contains("(allow file-read* (literal \"/\"))"));
        assert!(!profile.contains("(allow file-read* (subpath \"/\"))"));
        assert!(!profile.contains("(allow file-read*)"));
        assert!(profile.contains(
            "(allow file-read-data file-read-metadata (literal \"/private/var/select/sh\"))"
        ));
        assert!(!profile.contains("(subpath \"/private/var\")"));
        assert!(profile.contains(
            "(allow file-read* file-map-executable process-exec (subpath \"/usr/bin\"))"
        ));
        assert!(!profile.contains("(allow default)"));
        assert!(profile.contains("(deny appleevent-send)"));
        assert!(profile.contains("(deny lsopen)"));
        assert!(!profile.contains("(allow mach-lookup)"));
        assert!(profile.contains("(deny file-write* (subpath \"/Users/me/sprite/reference\"))"));
        assert!(profile.contains("(deny file-write-unlink (literal \"/Users/me/sprite\"))"));
        assert!(profile.contains("private\\\"project"));
        assert!(profile_path(Path::new("/tmp/new\nline")).is_err());
        assert!(!profile.contains("com.apple.windowserver.active"));
        assert!(!profile.contains("kern.osvariant_status"));
        let browser = macos_profile_for(&scope, true).unwrap();
        assert!(browser.contains("kern.osvariant_status"));
        assert!(browser.contains("com.apple.windowserver.active"));
        assert!(browser.contains("(deny appleevent-send)"));
        assert!(browser.contains("(deny lsopen)"));
        assert!(browser.contains("(deny mach-lookup (global-name \"com.apple.cfprefsd.daemon\")"));
        assert!(browser.contains(r"com\.google\.chrome\.for\.testing"));
        assert!(browser.contains(r"com\.microsoft\.edgemac"));
        assert!(!browser.contains("(allow mach-lookup)"));
    }
}
