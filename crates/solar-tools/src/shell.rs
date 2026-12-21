use crate::{ToolContext, ToolDefinition, ToolOutput, ToolProgress, definition, required_str};
use serde_json::{Value, json};
use std::process::Stdio;
use std::time::Duration;
use std::{ffi::OsString, path::PathBuf};
use tokio::io::{AsyncRead, AsyncReadExt};

const MAX_SHELL_TIMEOUT_SECONDS: u64 = 3_600;

pub fn definitions() -> Vec<ToolDefinition> {
    vec![definition(
        "shell_run",
        "Run a bounded command in the user's default interactive/login shell with their account's environment, installed tools, and CLI configuration. Normal account filesystem permissions apply. Commands start in the Sprite workspace so new files stay organized; use another workingDirectory when the task requires it. Existing tool approval, cancellation, and timeout controls still apply.",
        json!({
            "command": {"type": "string"},
            "workingDirectory": {
                "type": "string",
                "description": "Optional working folder, either an absolute path or relative to the Sprite workspace. Defaults to the Sprite workspace; keep new files there unless the task calls for another folder."
            },
            "shell": {
                "type": "string",
                "description": "Optional absolute shell executable path. Omit to use the user's configured default shell; only override when a task specifically requires another shell."
            },
            "timeoutSeconds": {
                "type": "integer",
                "minimum": 1,
                "maximum": MAX_SHELL_TIMEOUT_SECONDS,
                "default": MAX_SHELL_TIMEOUT_SECONDS,
                "description": "Optional wall-clock limit in seconds. Omit for the full hour or choose a shorter deadline."
            },
            "secrets": {
                "type": "array", "maxItems": 8, "items": {"type":"string"},
                "description": "Optional names returned by vault_list. Reference each as SOLAR_SECRET_<NAME> in the command. Text and passwords are environment values. A file yields a temporary path. An OTP yields only the current one-time code and expires within 30 seconds. Output is withheld from chat for these commands. Never write, print, or copy the secret itself."
            }
        }),
        &["command"],
    )]
}

pub async fn execute(args: &Value, context: &ToolContext) -> Result<ToolOutput, String> {
    let session = session(args, context)?;
    run(args, context, session, None).await
}

pub async fn execute_with_secrets(
    args: &Value,
    context: &ToolContext,
    environment: &[(String, OsString)],
    files: &[PathBuf],
) -> Result<ToolOutput, String> {
    if context.local_access != crate::LocalAccess::GuardedAccount {
        return Err("This Sprite cannot start a protected secret command".into());
    }
    let session = session(args, context)?;
    run(args, context, session, Some((environment, files))).await
}

fn session(
    args: &Value,
    context: &ToolContext,
) -> Result<crate::shell_session::ShellSession, String> {
    if !context.allow_host_execution {
        return Err("Shell requires an explicit host-execution grant for this Sprite".into());
    }
    crate::shell_scope::fingerprint(context)?;
    let explicit = args
        .get("shell")
        .map(|value| {
            value
                .as_str()
                .ok_or("shell must be an absolute executable path")
        })
        .transpose()?;
    crate::shell_session::ShellSession::resolve_for_context(explicit, context)
}

#[cfg(test)]
async fn execute_with_session(
    args: &Value,
    context: &ToolContext,
    session: crate::shell_session::ShellSession,
) -> Result<ToolOutput, String> {
    run(args, context, session, None).await
}

async fn run(
    args: &Value,
    context: &ToolContext,
    session: crate::shell_session::ShellSession,
    secrets: Option<(&[(String, OsString)], &[PathBuf])>,
) -> Result<ToolOutput, String> {
    if !context.allow_host_execution {
        return Err("Shell requires an explicit host-execution grant for this Sprite".into());
    }
    let command = required_str(args, "command")?;
    let timeout_seconds = match args.get("timeoutSeconds") {
        None | Some(Value::Null) => MAX_SHELL_TIMEOUT_SECONDS,
        Some(value) => value
            .as_u64()
            .ok_or("timeoutSeconds must be a whole number of seconds")?
            .clamp(1, MAX_SHELL_TIMEOUT_SECONDS),
    };
    let timeout = Duration::from_secs(timeout_seconds);
    let working_directory = crate::files::working_directory(
        args.get("workingDirectory")
            .map(|path| {
                path.as_str()
                    .ok_or("workingDirectory must be a string path")
            })
            .transpose()?
            .unwrap_or("."),
        context,
    )?;
    let descriptors = session.capture_descriptors();
    let arguments = session.captured_arguments(command, &working_directory, descriptors)?;
    let mut cmd = if let Some((_, files)) = secrets {
        crate::shell_scope::captured_shell_with_files(
            session.executable(),
            &arguments,
            context,
            descriptors,
            files,
        )?
    } else {
        crate::shell_scope::captured_shell_command(
            session.executable(),
            &arguments,
            context,
            descriptors,
        )?
    };
    session.apply_environment(&mut cmd);
    if let Some((environment, _)) = secrets {
        cmd.envs(environment.iter().map(|(name, value)| (name, value)));
    }
    cmd.current_dir(working_directory)
        .stdin(Stdio::null())
        .stdout(if secrets.is_some() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stderr(if secrets.is_some() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .kill_on_drop(true);
    #[cfg(unix)]
    // Interactive startup must not take control of the launching app's terminal.
    // A new session also owns a process group for cancellation and timeout cleanup.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Could not start shell: {e}"))?;
    let mut process_group = ProcessGroup(child.id());
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let foreground_finished = crate::CancellationToken::new();
    // Readers are joined inside the same future so cancellation cannot detach them.
    let execution = async {
        let wait = async {
            let status = child.wait().await;
            process_group.terminate();
            foreground_finished.cancel();
            status
        };
        let (status, stdout, stderr) = tokio::join!(
            wait,
            read_shell_pipe(stdout, context, &foreground_finished),
            read_shell_pipe(stderr, context, &foreground_finished),
        );
        let status = status.map_err(|e| e.to_string())?;
        let (mut stdout, out_truncated) = stdout?;
        let (stderr, err_truncated) = stderr?;
        if secrets.is_some() {
            stdout = "Output withheld because this command used vault secrets.".into();
        }
        #[cfg(unix)]
        let termination_signal = {
            use std::os::unix::process::ExitStatusExt;
            status.signal()
        };
        #[cfg(not(unix))]
        let termination_signal: Option<i32> = None;
        Ok(ToolOutput::json(
            json!({"exitCode":status.code(),"success":status.success(),"terminationSignal":termination_signal,
                "stdoutBytes":stdout.len(),"stderrBytes":stderr.len(),"stdout":stdout,"stderr":stderr,
                "truncated":out_truncated || err_truncated}),
        ))
    };
    tokio::select! {
        biased;
        _ = context.cancellation.cancelled() => Err("Shell cancelled; owned process group terminated".into()),
        result = tokio::time::timeout(timeout, execution) => result.map_err(|_| format!("Shell timed out after {timeout_seconds}s. The command was stopped."))?,
    }
}

async fn read_shell_pipe(
    pipe: Option<impl AsyncRead + Unpin>,
    context: &ToolContext,
    finished: &crate::CancellationToken,
) -> Result<(String, bool), String> {
    match pipe {
        Some(pipe) => read_bounded(pipe, context.progress.as_ref(), Some(finished)).await,
        None => Ok((String::new(), false)),
    }
}

pub(crate) struct ProcessGroup(#[cfg_attr(not(unix), allow(dead_code))] pub Option<u32>);

impl ProcessGroup {
    pub fn terminate(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.0.take() {
            // Each launched executable owns a new process group. This also
            // terminates descendants that kept pipes open after their parent exited.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.terminate();
    }
}

/// Decode complete UTF-8 sequences only; a pipe read may split a character.
fn take_display_text(pending: &mut Vec<u8>, eof: bool) -> String {
    let mut text = String::new();
    loop {
        match std::str::from_utf8(pending) {
            Ok(valid) => {
                text.push_str(valid);
                pending.clear();
                break;
            }
            Err(error) => {
                let valid = error.valid_up_to();
                // SAFETY: valid_up_to is guaranteed by Utf8Error.
                text.push_str(std::str::from_utf8(&pending[..valid]).unwrap());
                pending.drain(..valid);
                if let Some(invalid) = error.error_len() {
                    text.push('�');
                    pending.drain(..invalid);
                } else {
                    if eof && !pending.is_empty() {
                        text.push('�');
                        pending.clear();
                    }
                    break;
                }
            }
        }
    }
    text
}

fn publish_progress(
    progress: Option<&tokio::sync::watch::Sender<ToolProgress>>,
    text: &str,
    truncated: bool,
) {
    if let Some(progress) = progress {
        progress.send_modify(|current| {
            let mut end = text
                .len()
                .min(131_072usize.saturating_sub(current.output.len()));
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            current.output.push_str(&text[..end]);
            current.truncated |= truncated || end < text.len();
        });
    }
}

async fn read_bounded(
    mut reader: impl AsyncRead + Unpin,
    progress: Option<&tokio::sync::watch::Sender<ToolProgress>>,
    foreground_finished: Option<&crate::CancellationToken>,
) -> Result<(String, bool), String> {
    let mut bytes = Vec::new();
    let mut pending = Vec::new();
    let mut buffer = [0; 8192];
    let mut truncated = false;
    let mut drain_deadline = None;
    loop {
        let count = if let Some(deadline) = drain_deadline {
            tokio::select! {
                biased;
                _ = tokio::time::sleep_until(deadline) => {
                    truncated = true;
                    break;
                }
                count = reader.read(&mut buffer) => count,
            }
        } else if let Some(finished) = foreground_finished {
            tokio::select! {
                biased;
                _ = finished.cancelled() => {
                    // Account startup can detach helpers that retain pipe FDs.
                    // Drain queued command output, but never wait indefinitely
                    // for those unrelated sessions to close their copies.
                    drain_deadline = Some(tokio::time::Instant::now() + Duration::from_millis(250));
                    continue;
                }
                count = reader.read(&mut buffer) => count,
            }
        } else {
            reader.read(&mut buffer).await
        }
        .map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        let remaining = 65_536usize.saturating_sub(bytes.len());
        let accepted = count.min(remaining);
        bytes.extend_from_slice(&buffer[..accepted]);
        pending.extend_from_slice(&buffer[..accepted]);
        let was_truncated = truncated;
        truncated |= count > remaining;
        let text = take_display_text(&mut pending, truncated);
        if !text.is_empty() || truncated != was_truncated {
            publish_progress(progress, &text, truncated);
        }
        // Keep draining after the display limit so a full pipe never deadlocks a process.
    }
    publish_progress(progress, &take_display_text(&mut pending, true), truncated);
    Ok((String::from_utf8_lossy(&bytes).into_owned(), truncated))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Keep tests away from the operator's real startup files and CLI logins.
    async fn execute(args: &Value, context: &ToolContext) -> Result<ToolOutput, String> {
        let session = crate::shell_session::ShellSession::for_test(
            args.get("shell")
                .and_then(Value::as_str)
                .unwrap_or("/bin/sh"),
            &context.data_directory,
            &context.workspace,
            vec![
                ("PATH".into(), "/usr/bin:/bin:/usr/sbin:/sbin".into()),
                ("TERM".into(), "dumb".into()),
            ],
        )?;
        execute_with_session(args, context, session).await
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn unassigned_projects_are_hidden_from_shell_and_its_children() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let allowed = root.path().join("allowed");
        let denied = root.path().join("unassigned");
        for path in [&workspace, &allowed, &denied] {
            std::fs::create_dir(path).unwrap();
        }
        std::fs::write(denied.join("private.txt"), "excluded project contents").unwrap();
        std::fs::write(allowed.join("visible.txt"), "allowed project contents").unwrap();
        let project_link = workspace.join("project");
        #[cfg(unix)]
        std::os::unix::fs::symlink(allowed.canonicalize().unwrap(), &project_link).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&denied, workspace.join("alias")).unwrap();
        let context = ToolContext {
            local_access: crate::LocalAccess::Workspace,
            sprite_id: "scoped-shell".into(),
            workspace: workspace.clone(),
            data_directory: root.path().join("data"),
            allowed_roots: vec![allowed.clone()],
            mounts: vec![crate::WorkspaceMount {
                path: project_link.clone(),
                target: allowed.canonicalize().unwrap(),
                writable: true,
            }],
            denied_roots: vec![denied.clone()],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        // Values enter shell as data rather than interpolated command syntax.
        let literal =
            |path: &std::path::Path| format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"));
        for command in [
            format!("cat {}/private.txt", literal(&denied)),
            format!("printf changed > {}/private.txt", literal(&denied)),
            format!("cd {} && cat private.txt", literal(&denied)),
            format!(
                "/bin/sh -c 'cat \"$1/private.txt\"' sh {}",
                literal(&denied)
            ),
            "cat alias/private.txt".into(),
            "printf changed > alias/private.txt".into(),
        ] {
            let result = execute(&json!({"command":command}), &context)
                .await
                .unwrap();
            let output: Value = serde_json::from_str(&result.content).unwrap();
            assert_eq!(
                output["success"], false,
                "command bypassed exclusions: {command}"
            );
            assert!(
                !output["stdout"]
                    .as_str()
                    .unwrap()
                    .contains("excluded project contents")
            );
            assert_eq!(
                std::fs::read_to_string(denied.join("private.txt")).unwrap(),
                "excluded project contents"
            );
        }
        let result = execute(&json!({"command":"cat visible.txt; printf updated > written.txt", "workingDirectory": project_link}), &context).await.unwrap();
        let output: Value = serde_json::from_str(&result.content).unwrap();
        assert_eq!(output["success"], true);
        assert!(
            output["stdout"]
                .as_str()
                .unwrap()
                .contains("allowed project contents")
        );
        assert_eq!(
            std::fs::read_to_string(allowed.join("written.txt")).unwrap(),
            "updated"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn guarded_account_supports_uname_and_xargs_with_a_blocked_project() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let blocked = root.path().join("blocked");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::create_dir(&blocked).unwrap();
        std::fs::write(blocked.join("private.txt"), "blocked project").unwrap();
        let context = ToolContext {
            local_access: crate::LocalAccess::GuardedAccount,
            sprite_id: "guarded-shell".into(),
            workspace,
            data_directory: root.path().join("data"),
            allowed_roots: Vec::new(),
            mounts: Vec::new(),
            denied_roots: vec![blocked],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        let command = r#"
            /usr/bin/uname -a >/dev/null &&
            test "$(/usr/bin/getconf ARG_MAX)" -gt 0 &&
            ! /bin/cat ../blocked/private.txt >/dev/null 2>&1 &&
            printf '%s\n' ready | /usr/bin/xargs /bin/echo
        "#;
        let result = execute(&json!({"command": command}), &context)
            .await
            .unwrap();
        let output: Value = serde_json::from_str(&result.content).unwrap();
        assert_eq!(output["success"], true, "{output}");
        assert_eq!(output["stdout"].as_str().unwrap().trim(), "ready");
        let stderr = output["stderr"].as_str().unwrap();
        assert!(!stderr.contains("uname: sysctl"), "{stderr}");
        assert!(!stderr.contains("sysconf(_SC_ARG_MAX)"), "{stderr}");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn guarded_account_hides_blocked_projects_and_releases_only_bound_secret_files() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let project = root.path().join("blocked");
        let vault = root.path().join("vault");
        for path in [&workspace, &project, &vault] {
            std::fs::create_dir(path).unwrap();
        }
        let restricted = project.join("private.txt");
        let allowed_file = vault.join("run-a").join("file");
        let other_file = vault.join("other-secret");
        std::fs::create_dir(allowed_file.parent().unwrap()).unwrap();
        std::fs::write(&allowed_file, "value from a fixture file").unwrap();
        std::fs::write(&other_file, "must not be mounted").unwrap();
        std::fs::write(&restricted, "blocked project").unwrap();
        std::os::unix::fs::symlink(&project, workspace.join("link")).unwrap();
        let context = ToolContext {
            local_access: crate::LocalAccess::GuardedAccount,
            sprite_id: "guarded-shell".into(),
            workspace: workspace.clone(),
            data_directory: root.path().to_path_buf(),
            allowed_roots: Vec::new(),
            mounts: Vec::new(),
            denied_roots: vec![project, vault],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        let read = execute(&json!({"shell":"/bin/sh", "command":"test ! -r link/private.txt && printf visible > sibling.txt"}), &context).await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&read.content).unwrap()["success"],
            true,
            "{}",
            read.content
        );
        assert_eq!(
            std::fs::read_to_string(workspace.join("sibling.txt")).unwrap(),
            "visible"
        );
        let bound = execute_with_secrets(
            &json!({"shell":"/bin/sh", "command":format!("test ! -r '{}' && test ! -w \"$SOLAR_SECRET_FILE\" && test \"$(cat \"$SOLAR_SECRET_FILE\")\" = 'value from a fixture file' && test \"$SOLAR_SECRET_TEXT\" = 'fixture password' && printf \"%s\" \"$SOLAR_SECRET_TEXT\"", other_file.display())}),
            &context,
            &[("SOLAR_SECRET_FILE".into(), allowed_file.as_os_str().to_owned()), ("SOLAR_SECRET_TEXT".into(), "fixture password".into())],
            &[allowed_file],
        ).await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&bound.content).unwrap()["success"],
            true,
            "{}",
            bound.content
        );
        assert!(!bound.content.contains("fixture password"));
        assert!(!bound.content.contains("value from a fixture file"));
        assert_eq!(
            std::fs::read_to_string(&restricted).unwrap(),
            "blocked project"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn shell_cannot_reopen_host_proc_or_remove_the_exclusion_mount() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let denied = root.path().join("unassigned");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::create_dir(&denied).unwrap();
        std::fs::write(denied.join("private.txt"), "excluded project contents").unwrap();
        let context = ToolContext {
            local_access: crate::LocalAccess::Workspace,
            sprite_id: "scoped-shell".into(),
            workspace,
            data_directory: root.path().join("data"),
            allowed_roots: vec![],
            mounts: vec![],
            denied_roots: vec![denied.clone()],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        let command = format!(
            "cat /proc/1/root{}/private.txt; umount '{}'; mv '{}' '{}-moved'",
            denied.display(),
            denied.display(),
            denied.display(),
            denied.display()
        );
        let result = execute(&json!({"command": command}), &context)
            .await
            .unwrap();
        let output: Value = serde_json::from_str(&result.content).unwrap();
        assert_eq!(output["success"], false);
        assert!(
            !output["stdout"]
                .as_str()
                .unwrap()
                .contains("excluded project contents")
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn cancellation_terminates_scoped_shell_descendants() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let denied = root.path().join("unassigned");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::create_dir(&denied).unwrap();
        let context = ToolContext {
            local_access: crate::LocalAccess::Workspace,
            sprite_id: "scoped-cancel".into(),
            workspace: workspace.clone(),
            data_directory: root.path().join("data"),
            allowed_roots: vec![],
            mounts: vec![],
            denied_roots: vec![denied],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        let token = context.cancellation.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            token.cancel();
        });
        let started = std::time::Instant::now();
        assert!(
            execute(
                &json!({"command":"(sleep 1; echo survived > escaped.txt) & wait"}),
                &context
            )
            .await
            .unwrap_err()
            .contains("cancelled")
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert!(
            !workspace.join("escaped.txt").exists(),
            "scoped child survived cancellation"
        );
    }

    #[tokio::test]
    async fn progress_arrives_before_command_finishes_and_survives_cancellation() {
        let root = tempfile::tempdir().unwrap();
        let (progress, mut updates) = tokio::sync::watch::channel(ToolProgress::default());
        let context = ToolContext {
            local_access: crate::LocalAccess::Workspace,
            sprite_id: "stream-test".into(),
            workspace: root.path().into(),
            data_directory: root.path().into(),
            allowed_roots: vec![],
            mounts: vec![],
            denied_roots: vec![],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: Some(progress),
        };
        let args = json!({"command":"printf first; sleep 20; printf last"});
        let execution = execute(&args, &context);
        tokio::pin!(execution);
        tokio::select! {
            result = &mut execution => panic!("command finished before output: {result:?}"),
            result = tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    updates.changed().await.unwrap();
                    if updates.borrow().output.contains("first") { break; }
                }
            }) => result.unwrap(),
        }
        assert!(updates.borrow().output.contains("first"));
        context.cancellation.cancel();
        assert!(execution.await.unwrap_err().contains("cancelled"));
        assert!(!updates.borrow().output.contains("last"));
    }

    #[tokio::test]
    async fn progress_preserves_split_utf8_and_bounds_a_flood_without_blocking() {
        let (progress, updates) = tokio::sync::watch::channel(ToolProgress::default());
        let (mut writer, reader) = tokio::io::duplex(16);
        let producer = tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            for byte in "🪐 é".as_bytes() {
                writer.write_all(&[*byte]).await.unwrap();
                tokio::task::yield_now().await;
            }
            writer.write_all(&vec![b'x'; 100_000]).await.unwrap();
        });
        let (output, truncated) = read_bounded(reader, Some(&progress), None).await.unwrap();
        producer.await.unwrap();
        let latest = updates.borrow();
        assert!(latest.output.starts_with("🪐 é"));
        assert_eq!(latest.output, output);
        assert!(truncated && latest.truncated);
        assert_eq!(latest.output.len(), 65_536);
    }

    #[tokio::test]
    async fn account_detached_profile_helpers_cannot_hold_completed_command_output_open() {
        use tokio::io::AsyncWriteExt;
        let (mut writer, reader) = tokio::io::duplex(128);
        let (progress, updates) = tokio::sync::watch::channel(ToolProgress::default());
        let finished = crate::CancellationToken::new();
        writer
            .write_all("foreground output 🪐".as_bytes())
            .await
            .unwrap();
        finished.cancel();
        let started = std::time::Instant::now();
        // The writer deliberately stays open, as a detached profile helper can.
        let (output, truncated) = tokio::time::timeout(
            Duration::from_secs(1),
            read_bounded(reader, Some(&progress), Some(&finished)),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(output, "foreground output 🪐");
        assert!(truncated);
        assert_eq!(updates.borrow().output, output);
        assert!(updates.borrow().truncated);
        assert!(started.elapsed() < Duration::from_secs(1));
        drop(writer);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn user_shell_uses_account_startup_cli_config_and_external_working_directory() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let home = root.join("account-home");
        let config = home.join(".config/glab-cli");
        let bin = home.join("bin");
        let workspace = root.join("sprite/workspace");
        let project = root.join("outside-workspace-project");
        for path in [&config, &bin, &workspace, &project] {
            std::fs::create_dir_all(path).unwrap();
        }
        let configuration = config.join("config.yml");
        std::fs::write(&configuration, "host: account-fixture.invalid\n").unwrap();
        std::fs::set_permissions(&configuration, std::fs::Permissions::from_mode(0o444)).unwrap();
        let glab = bin.join("glab");
        std::fs::write(&glab, "#!/bin/sh\n[ \"$GITLAB_TOKEN\" = synthetic-account-token ] || exit 41\n[ \"$GLAB_USE_KEYRING\" = account-setting ] || exit 42\n[ \"$ACCOUNT_STARTUP\" = loaded ] || exit 43\ncat \"$GLAB_CONFIG_DIR/config.yml\"\nprintf 'account CLI stderr\\n' >&2\n").unwrap();
        std::fs::set_permissions(&glab, std::fs::Permissions::from_mode(0o700)).unwrap();
        let profile = home.join(".bash_profile");
        let profile_text = "export ACCOUNT_STARTUP=loaded\nexport PATH=\"$HOME/bin:$PATH\"\ncd /\n";
        std::fs::write(&profile, profile_text).unwrap();
        let context = ToolContext {
            local_access: crate::LocalAccess::UserAccount,
            sprite_id: "account-shell-test".into(),
            data_directory: root.join("sprite"),
            workspace,
            allowed_roots: vec![],
            mounts: vec![],
            denied_roots: vec![],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        let session = crate::shell_session::ShellSession::user_for_test(
            "/bin/bash",
            &home,
            vec![
                ("PATH".into(), "/usr/bin:/bin".into()),
                ("GITLAB_TOKEN".into(), "synthetic-account-token".into()),
                ("GLAB_USE_KEYRING".into(), "account-setting".into()),
                ("GLAB_CONFIG_DIR".into(), config.into_os_string()),
            ],
        )
        .unwrap();
        let output = execute_with_session(
            &json!({"command":"glab auth status && printf '%s\\n%s\\n' \"$HOME\" \"$PWD\"", "workingDirectory":project}),
            &context,
            session,
        ).await.unwrap();
        let value: Value = serde_json::from_str(&output.content).unwrap();
        assert_eq!(value["exitCode"], 0, "{value}");
        let expected = format!(
            "host: account-fixture.invalid\n{}\n{}\n",
            home.display(),
            project.display()
        );
        assert!(
            value["stdout"].as_str().unwrap().ends_with(&expected),
            "{value}"
        );
        assert!(
            value["stderr"]
                .as_str()
                .unwrap()
                .contains("account CLI stderr"),
            "{value}"
        );
        assert_eq!(
            std::fs::read_to_string(&configuration).unwrap(),
            "host: account-fixture.invalid\n"
        );
        assert_eq!(
            std::fs::metadata(configuration)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o444
        );
        assert_eq!(std::fs::read_to_string(profile).unwrap(), profile_text);
        assert!(!home.join(".ssh").exists());
        assert!(!context.data_directory.join("shell").exists());
    }

    #[tokio::test]
    async fn private_cli_login_is_separate_per_orbit_and_startup_restores_working_directory() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("installed-cli");
        std::fs::create_dir(&bin).unwrap();
        let glab = bin.join("glab");
        std::fs::write(&glab, "#!/bin/sh\n[ -z \"$GITLAB_TOKEN$SSH_AUTH_SOCK\" ] || exit 41\n[ \"$GLAB_USE_KEYRING\" = false ] || exit 42\n[ -f \"$GLAB_CONFIG_DIR/config.yml\" ] || exit 40\n[ \"$(cat \"$GLAB_CONFIG_DIR/config.yml\")\" = orbit-a-login ] || exit 43\nprintf 'Authenticated Sprite A CLI\\n'\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&glab, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let contexts: Vec<_> = ["a", "b"]
            .into_iter()
            .map(|name| {
                let data = root.path().join(name);
                let workspace = data.join("workspace with spaces ' and $dollars");
                std::fs::create_dir_all(&workspace).unwrap();
                std::fs::write(
                    workspace.join(".bashrc"),
                    "export RC_MARKER=private\ncd /\n",
                )
                .unwrap();
                #[cfg(unix)]
                std::os::unix::fs::symlink(bin.canonicalize().unwrap(), workspace.join("tools"))
                    .unwrap();
                ToolContext {
                    local_access: crate::LocalAccess::Workspace,
                    sprite_id: name.into(),
                    data_directory: data,
                    workspace: workspace.clone(),
                    allowed_roots: vec![],
                    mounts: vec![crate::WorkspaceMount {
                        path: workspace.join("tools"),
                        target: bin.canonicalize().unwrap(),
                        writable: false,
                    }],
                    denied_roots: vec![],
                    allow_host_execution: true,
                    screen_share_allowed: false,
                    cancellation: Default::default(),
                    progress: None,
                }
            })
            .collect();
        let host = root.path().join("host-login");
        std::fs::create_dir(&host).unwrap();
        std::fs::write(host.join("config.yml"), "host-login-must-not-be-used").unwrap();
        let environment = vec![
            (
                "PATH".into(),
                format!("{}:/usr/bin:/bin", bin.display()).into(),
            ),
            ("GLAB_CONFIG_DIR".into(), host.clone().into_os_string()),
            ("XDG_CONFIG_HOME".into(), host.clone().into_os_string()),
            ("GITLAB_TOKEN".into(), "host-token-must-not-be-used".into()),
            ("SSH_AUTH_SOCK".into(), "host-agent-must-not-be-used".into()),
            ("ZDOTDIR".into(), host.into_os_string()),
        ];
        let args = json!({"command":"glab auth status && printf '%s\\n' \"$HOME\" \"$PWD\" \"$RC_MARKER\""});
        async fn run(
            args: &Value,
            context: &ToolContext,
            environment: &[(std::ffi::OsString, std::ffi::OsString)],
        ) -> Result<ToolOutput, String> {
            let session = crate::shell_session::ShellSession::for_test(
                "/bin/bash",
                &context.data_directory,
                &context.workspace,
                environment.to_vec(),
            )
            .unwrap();
            execute_with_session(args, context, session).await
        }
        let first = run(&args, &contexts[0], &environment).await.unwrap();
        let first_value: Value = serde_json::from_str(&first.content).unwrap();
        assert_eq!(first_value["exitCode"], 40, "{}", first.content,);
        std::fs::write(
            contexts[0]
                .data_directory
                .join("config/glab-cli/config.yml"),
            "orbit-a-login",
        )
        .unwrap();
        let logged_in = run(&args, &contexts[0], &environment).await.unwrap();
        let value: Value = serde_json::from_str(&logged_in.content).unwrap();
        assert_eq!(value["exitCode"], 0, "{value}");
        let expected = format!(
            "Authenticated Sprite A CLI\n{}\n{}\nprivate\n",
            contexts[0].workspace.canonicalize().unwrap().display(),
            contexts[0].workspace.canonicalize().unwrap().display()
        );
        assert!(
            value["stdout"].as_str().unwrap().ends_with(&expected),
            "{value}"
        );
        let other = run(&args, &contexts[1], &environment).await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&other.content).unwrap()["exitCode"],
            40
        );
    }

    #[tokio::test]
    async fn private_zsh_startup_files_run_inside_project_exclusions() {
        if !std::path::Path::new("/bin/zsh").is_file() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("orbit");
        let workspace = data.join("workspace");
        let denied = root.path().join("unassigned");
        let host = root.path().join("host");
        for path in [&workspace, &denied, &host] {
            std::fs::create_dir_all(path).unwrap();
        }
        std::fs::write(denied.join("secret"), "must not reach startup").unwrap();
        std::fs::write(host.join(".zshrc"), "export HOST_SECRET=should-not-load\n").unwrap();
        std::fs::write(workspace.join(".zshenv"), "export PRIVATE_ENV=loaded\n").unwrap();
        std::fs::write(
            workspace.join(".zprofile"),
            "export PRIVATE_PROFILE=loaded\n",
        )
        .unwrap();
        let secret = denied
            .join("secret")
            .to_string_lossy()
            .replace('\'', "'\\''");
        std::fs::write(workspace.join(".zshrc"), format!("if cat '{secret}' 2>/dev/null; then export STARTUP_SCOPE=leaked; else export STARTUP_SCOPE=protected; fi\nexport PRIVATE_RC=loaded\ncd /\n")).unwrap();
        let context = ToolContext {
            local_access: crate::LocalAccess::Workspace,
            sprite_id: "private-zsh".into(),
            data_directory: data.clone(),
            workspace: workspace.clone(),
            allowed_roots: vec![],
            mounts: vec![],
            denied_roots: vec![denied],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        let session = crate::shell_session::ShellSession::for_test(
            "/bin/zsh",
            &data,
            &workspace,
            vec![("ZDOTDIR".into(), host.into_os_string())],
        )
        .unwrap();
        let output = execute_with_session(&json!({"command":"printf '%s|%s|%s|%s|%s|%s' \"$PRIVATE_ENV\" \"$PRIVATE_PROFILE\" \"$PRIVATE_RC\" \"$STARTUP_SCOPE\" \"$HOST_SECRET\" \"$PWD\""}), &context, session).await.unwrap();
        let value: Value = serde_json::from_str(&output.content).unwrap();
        assert_eq!(value["exitCode"], 0, "{value}");
        assert_eq!(
            value["stdout"],
            format!(
                "loaded|loaded|loaded|protected||{}",
                workspace.canonicalize().unwrap().display()
            )
        );
    }

    #[tokio::test]
    async fn grants_output_and_timeout() {
        let root = tempfile::tempdir().unwrap();
        let mut ctx = ToolContext {
            local_access: crate::LocalAccess::Workspace,
            sprite_id: "test".into(),
            workspace: root.path().into(),
            data_directory: root.path().into(),
            allowed_roots: vec![],
            mounts: vec![],
            denied_roots: vec![],
            allow_host_execution: false,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        assert!(
            execute(&json!({"command":"printf hello"}), &ctx)
                .await
                .is_err()
        );
        ctx.allow_host_execution = true;
        assert!(
            execute(
                &json!({"command":"printf hello","timeoutSeconds":"soon"}),
                &ctx
            )
            .await
            .unwrap_err()
            .contains("whole number")
        );
        assert!(
            execute(&json!({"command":"printf hello"}), &ctx)
                .await
                .unwrap()
                .content
                .contains("hello")
        );
        let started = std::time::Instant::now();
        assert!(
            execute(&json!({"command":"sleep 20","timeoutSeconds":1}), &ctx)
                .await
                .unwrap_err()
                .contains("timed out")
        );
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn long_running_shell_can_finish_cancel_or_time_out_at_one_hour() {
        use futures::FutureExt;

        let schema = &definitions()[0].input_schema["properties"]["timeoutSeconds"];
        assert_eq!(schema["default"], 3_600);
        assert_eq!(schema["maximum"], 3_600);

        for requested in [None, Some(1_800), Some(7_200)] {
            let root = tempfile::tempdir().unwrap();
            let (progress, mut updates) = tokio::sync::watch::channel(ToolProgress::default());
            let context = ToolContext {
                local_access: crate::LocalAccess::Workspace,
                sprite_id: "long-shell".into(),
                workspace: root.path().into(),
                data_directory: root.path().into(),
                allowed_roots: vec![],
                mounts: vec![],
                denied_roots: vec![],
                allow_host_execution: true,
                screen_share_allowed: false,
                cancellation: Default::default(),
                progress: Some(progress),
            };
            let mut args = json!({"command":"printf ready; while [ ! -f finish ]; do sleep 0.05; done; printf done"});
            if let Some(seconds) = requested {
                args["timeoutSeconds"] = json!(seconds);
            }
            let execution = execute(&args, &context);
            tokio::pin!(execution);
            tokio::select! {
                result = &mut execution => panic!("command finished before ready: {result:?}"),
                result = tokio::time::timeout(Duration::from_secs(10),
                    updates.wait_for(|update| update.output.contains("ready"))) => result.unwrap().map(drop).unwrap(),
            }

            // Gate the real child on a file while advancing only its Tokio deadline.
            tokio::time::pause();
            let elapsed = requested.unwrap_or(3_600).min(3_600) - 10;
            tokio::time::advance(Duration::from_secs(elapsed)).await;
            assert!(execution.as_mut().now_or_never().is_none());
            match requested {
                None => {
                    tokio::time::resume();
                    std::fs::write(root.path().join("finish"), b"").unwrap();
                    let output = execution.await.unwrap();
                    let value: Value = serde_json::from_str(&output.content).unwrap();
                    assert_eq!(value["exitCode"], 0);
                    assert_eq!(value["stdout"], "readydone");
                }
                Some(1_800) => {
                    context.cancellation.cancel();
                    assert!(execution.await.unwrap_err().contains("cancelled"));
                    tokio::time::resume();
                }
                _ => {
                    tokio::time::advance(Duration::from_secs(11)).await;
                    assert!(execution.await.unwrap_err().contains("timed out"));
                    tokio::time::resume();
                }
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn startup_redirects_cannot_swallow_command_output() {
        let mut shells = vec![("/bin/bash", ".bashrc")];
        if let Some(zsh) = [
            "/bin/zsh",
            "/usr/bin/zsh",
            "/opt/homebrew/bin/zsh",
            "/usr/local/bin/zsh",
            "/home/linuxbrew/.linuxbrew/bin/zsh",
        ]
        .into_iter()
        .find(|path| std::path::Path::new(path).is_file())
        {
            shells.push((zsh, ".zshrc"));
        }
        for (shell, rc_file) in shells {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().join("workspace");
            let cwd = workspace.join("chosen directory");
            std::fs::create_dir_all(&cwd).unwrap();
            // Prompt plugins can divert streams until precmd. A -c shell never
            // displays that first prompt; the requested command still needs its pipes.
            std::fs::write(
                workspace.join(rc_file),
                "export CAPTURE_MARKER=startup-loaded\nset -m\ncd /\nexec >\"$HOME/startup-output\" 2>&1\n",
            )
            .unwrap();
            let context = ToolContext {
                local_access: crate::LocalAccess::Workspace,
                sprite_id: "capture-startup".into(),
                workspace: workspace.clone(),
                data_directory: root.path().join("data"),
                allowed_roots: vec![],
                mounts: vec![],
                denied_roots: vec![],
                allow_host_execution: true,
                screen_share_allowed: false,
                cancellation: Default::default(),
                progress: None,
            };
            let run = |command: &str| {
                let session = crate::shell_session::ShellSession::for_test(
                    shell,
                    &context.data_directory,
                    &context.workspace,
                    vec![
                        ("PATH".into(), "/usr/bin:/bin".into()),
                        ("TERM".into(), "dumb".into()),
                    ],
                )
                .unwrap();
                let (out, err) = session.capture_descriptors();
                let command = command
                    .replace("__CAPTURE_OUT_FD__", &out.to_string())
                    .replace("__CAPTURE_ERR_FD__", &err.to_string());
                let args = json!({"command":command,"workingDirectory":cwd});
                let context = &context;
                async move { execute_with_session(&args, context, session).await.unwrap() }
            };
            let output = run(
                "case \"$-\" in *m*) exit 31;; esac; printf '%s|%s' \"$CAPTURE_MARKER\" \"$PWD\"; printf 'separate stderr' >&2; exit 7",
            )
            .await;
            let value: Value = serde_json::from_str(&output.content).unwrap();
            assert_eq!(value["exitCode"], 7, "{shell}: {value}");
            assert_eq!(
                value["stdout"],
                format!("startup-loaded|{}", cwd.canonicalize().unwrap().display()),
                "{shell}: {value}"
            );
            assert!(
                value["stderr"]
                    .as_str()
                    .unwrap()
                    .contains("separate stderr"),
                "{shell}: {value}"
            );
            let output = run("printf 'intentional file' > deliberate.txt; printf visible; if ( : >&__CAPTURE_OUT_FD__ ) 2>/dev/null || ( : >&__CAPTURE_ERR_FD__ ) 2>/dev/null; then exit 31; fi").await;
            let value: Value = serde_json::from_str(&output.content).unwrap();
            assert_eq!(value["stdout"], "visible", "{shell}: {value}");
            assert_ne!(
                value["exitCode"], 31,
                "Capture descriptors leaked to the user's command"
            );
            assert_eq!(value["exitCode"], 0, "{shell}: {value}");
            assert_eq!(
                std::fs::read_to_string(cwd.join("deliberate.txt")).unwrap(),
                "intentional file"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn captured_fish_preserves_startup_and_separate_streams() {
        let fish = std::env::var_os("SOLAR_TEST_FISH")
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_file())
            .or_else(|| {
                [
                    "/usr/bin/fish",
                    "/opt/homebrew/bin/fish",
                    "/usr/local/bin/fish",
                ]
                .into_iter()
                .map(std::path::PathBuf::from)
                .find(|path| path.is_file())
            });
        let Some(fish) = fish else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let cwd = workspace.join("selected directory");
        std::fs::create_dir_all(&cwd).unwrap();
        let context = ToolContext {
            local_access: crate::LocalAccess::Workspace,
            sprite_id: "capture-fish".into(),
            workspace: workspace.clone(),
            data_directory: root.path().join("data"),
            allowed_roots: vec![],
            mounts: vec![],
            denied_roots: vec![],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        let session = crate::shell_session::ShellSession::for_test(
            fish.to_str().unwrap(),
            &context.data_directory,
            &context.workspace,
            vec![
                ("PATH".into(), "/usr/bin:/bin".into()),
                ("TERM".into(), "dumb".into()),
            ],
        )
        .unwrap();
        let config = context.data_directory.join("config/fish");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join("config.fish"),
            "set -gx CAPTURE_MARKER startup-loaded\ncd /\n",
        )
        .unwrap();
        let output = execute_with_session(&json!({"command":"printf '%s|%s' \"$CAPTURE_MARKER\" \"$PWD\"; printf 'fish stderr' >&2; printf 'intentional file' > deliberate.txt; exit 7", "workingDirectory":cwd}), &context, session).await.unwrap();
        let value: Value = serde_json::from_str(&output.content).unwrap();
        assert_eq!(
            value["stdout"],
            format!("startup-loaded|{}", cwd.canonicalize().unwrap().display())
        );
        assert!(
            value["stderr"].as_str().unwrap().contains("fish stderr"),
            "{value}"
        );
        assert_eq!(value["exitCode"], 7, "{value}");
        assert_eq!(
            std::fs::read_to_string(cwd.join("deliberate.txt")).unwrap(),
            "intentional file"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn signal_termination_keeps_output_and_reports_safe_counts() {
        let root = tempfile::tempdir().unwrap();
        let context = ToolContext {
            local_access: crate::LocalAccess::Workspace,
            sprite_id: "capture-signal".into(),
            workspace: root.path().into(),
            data_directory: root.path().into(),
            allowed_roots: vec![],
            mounts: vec![],
            denied_roots: vec![],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        let result = execute(&json!({"command":"printf before; kill -KILL $$"}), &context)
            .await
            .unwrap();
        let value: Value = serde_json::from_str(&result.content).unwrap();
        // Bubblewrap reports its child's signal as exit 128+signal. A wrapper
        // that execs the child directly instead reports a signal ExitStatus.
        assert!(
            (value["exitCode"].is_null() && value["terminationSignal"] == libc::SIGKILL)
                || (value["exitCode"] == 128 + libc::SIGKILL
                    && value["terminationSignal"].is_null()),
            "{value}"
        );
        assert_eq!(value["success"], false);
        assert_eq!(value["stdout"], "before");
        assert_eq!(value["stdoutBytes"], 6);
        assert_eq!(
            value["stderrBytes"].as_u64().unwrap(),
            value["stderr"].as_str().unwrap().len() as u64
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn plain_sh_captures_stdout_and_stderr_with_zero_exit() {
        let root = tempfile::tempdir().unwrap();
        let context = ToolContext {
            local_access: crate::LocalAccess::Workspace,
            sprite_id: "plain-sh-capture".into(),
            workspace: root.path().join("workspace"),
            data_directory: root.path().join("data"),
            allowed_roots: vec![],
            mounts: vec![],
            denied_roots: vec![],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        std::fs::create_dir_all(&context.workspace).unwrap();
        let result = execute(&json!({"shell":"/bin/sh","command":"printf 'shell stdout OK\\n'; printf 'shell stderr OK\\n' >&2; exit 0"}), &context).await.unwrap();
        let value: Value = serde_json::from_str(&result.content).unwrap();
        assert_eq!(value["exitCode"], 0, "{value}");
        assert_eq!(value["success"], true, "{value}");
        assert!(value["terminationSignal"].is_null(), "{value}");
        assert_eq!(value["stdout"], "shell stdout OK\n", "{value}");
        assert!(
            value["stderr"]
                .as_str()
                .unwrap()
                .contains("shell stderr OK\n"),
            "{value}"
        );
    }

    #[tokio::test]
    async fn shell_working_directory_requires_an_approved_workspace_alias() {
        let root = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let project_link = root.path().join("project");
        #[cfg(unix)]
        std::os::unix::fs::symlink(project.path().canonicalize().unwrap(), &project_link).unwrap();
        let context = ToolContext {
            local_access: crate::LocalAccess::Workspace,
            sprite_id: "test".into(),
            workspace: root.path().into(),
            data_directory: root.path().into(),
            allowed_roots: vec![project.path().into()],
            mounts: vec![crate::WorkspaceMount {
                path: project_link.clone(),
                target: project.path().canonicalize().unwrap(),
                writable: true,
            }],
            denied_roots: vec![],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        let result = execute(
            &json!({"command":"pwd", "workingDirectory":"project"}),
            &context,
        )
        .await
        .unwrap();
        let result: Value = serde_json::from_str(&result.content).unwrap();
        assert_eq!(
            result["stdout"].as_str().unwrap().trim(),
            root.path()
                .canonicalize()
                .unwrap()
                .join("project")
                .to_string_lossy()
        );
        assert!(
            execute(
                &json!({"command":"pwd", "workingDirectory":project.path()}),
                &context
            )
            .await
            .is_err()
        );
        assert!(
            execute(
                &json!({"command":"pwd", "workingDirectory":"project/.."}),
                &context
            )
            .await
            .is_err()
        );
        assert!(
            execute(
                &json!({"command":"pwd", "workingDirectory":outside.path()}),
                &context
            )
            .await
            .is_err()
        );
        assert!(
            execute(&json!({"command":"pwd", "workingDirectory":42}), &context)
                .await
                .unwrap_err()
                .contains("must be a string")
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn scope_hides_unshared_host_files_and_private_metadata_and_preserves_readonly() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("sprite");
        let workspace = data.join("workspace");
        let shared = root.path().join("shared");
        let hidden = root.path().join("hidden");
        for path in [&workspace, &shared, &hidden] {
            std::fs::create_dir_all(path).unwrap();
        }
        std::fs::write(hidden.join("secret"), "host-only-secret").unwrap();
        std::fs::write(data.join("metadata.db"), "private-app-metadata").unwrap();
        std::fs::write(shared.join("note"), "readable-shared").unwrap();
        std::os::unix::fs::symlink(shared.canonicalize().unwrap(), workspace.join("reference"))
            .unwrap();
        let context = ToolContext {
            local_access: crate::LocalAccess::Workspace,
            sprite_id: "isolated".into(),
            data_directory: data.clone(),
            workspace: workspace.clone(),
            allowed_roots: vec![hidden.clone()],
            mounts: vec![crate::WorkspaceMount {
                path: workspace.join("reference"),
                target: shared.canonicalize().unwrap(),
                writable: false,
            }],
            denied_roots: vec![],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        let quote =
            |path: &std::path::Path| format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"));
        for command in [
            format!("cat {}", quote(&hidden.join("secret"))),
            format!("printf changed > {}", quote(&hidden.join("secret"))),
            format!("cat {}", quote(&data.join("metadata.db"))),
            "printf changed > reference/note".into(),
            format!("printf changed > {}", quote(&shared.join("note"))),
        ] {
            let value: Value = serde_json::from_str(
                &execute(&json!({"command":command}), &context)
                    .await
                    .unwrap()
                    .content,
            )
            .unwrap();
            assert_eq!(value["success"], false, "{command}");
            assert!(
                !value["stdout"]
                    .as_str()
                    .unwrap()
                    .contains("host-only-secret")
            );
            assert!(
                !value["stdout"]
                    .as_str()
                    .unwrap()
                    .contains("private-app-metadata")
            );
        }
        let value: Value = serde_json::from_str(
            &execute(
                &json!({"command":"cat reference/note; printf kept > local.txt"}),
                &context,
            )
            .await
            .unwrap()
            .content,
        )
        .unwrap();
        assert_eq!(value["success"], true, "{value}");
        assert!(
            value["stdout"]
                .as_str()
                .unwrap()
                .contains("readable-shared")
        );
        assert_eq!(
            std::fs::read_to_string(workspace.join("local.txt")).unwrap(),
            "kept"
        );
        assert_eq!(
            std::fs::read_to_string(shared.join("note")).unwrap(),
            "readable-shared"
        );
        assert_eq!(
            std::fs::read_to_string(hidden.join("secret")).unwrap(),
            "host-only-secret"
        );
    }

    #[tokio::test]
    async fn cancellation_stops_an_owned_process_group() {
        let root = tempfile::tempdir().unwrap();
        let ctx = ToolContext {
            local_access: crate::LocalAccess::Workspace,
            sprite_id: "test".into(),
            workspace: root.path().into(),
            data_directory: root.path().into(),
            allowed_roots: vec![],
            mounts: vec![],
            denied_roots: vec![],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        let token = ctx.cancellation.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            token.cancel();
        });
        let started = std::time::Instant::now();
        assert!(
            execute(&json!({"command":"sleep 20 & wait"}), &ctx)
                .await
                .unwrap_err()
                .contains("cancelled")
        );
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
