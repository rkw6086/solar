//! Interactive desktop sessions for a paired user. The host authorizes access
//! and owns the lifetime of each session.
use crate::{
    CancellationToken, LocalAccess, ToolContext, shell_scope, shell_session::ShellSession,
};
use std::{
    collections::VecDeque,
    ffi::OsString,
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::process::CommandExt,
    },
    process::{Child, Stdio},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
};

const HISTORY: usize = 256 * 1024;
const CHUNK: usize = 32 * 1024;
const QUEUE: usize = 64 * 1024;
const UNAVAILABLE: &str = "The terminal is unavailable.";
const START_FAILED: &str = "Could not start a protected terminal.";

pub struct Chunk {
    pub output: Vec<u8>,
    pub cursor: u64,
    pub exited: bool,
    pub truncated: bool,
}

pub struct Terminal {
    state: Arc<Mutex<State>>,
    stop: CancellationToken,
    worker: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct State {
    size: (u16, u16),
    input: VecDeque<u8>,
    output: VecDeque<u8>,
    end: u64,
    exited: bool,
}

impl State {
    fn append(&mut self, bytes: &[u8]) {
        let excess = (self.output.len() + bytes.len()).saturating_sub(HISTORY);
        self.output.drain(..excess);
        self.output.extend(bytes);
        self.end += bytes.len() as u64;
    }

    fn chunk(&self, cursor: u64) -> Chunk {
        let first = self.end - self.output.len() as u64;
        let start = cursor.clamp(first, self.end);
        let offset = (start - first) as usize;
        let output: Vec<_> = self.output.range(offset..).take(CHUNK).copied().collect();
        let next = start + output.len() as u64;
        Chunk {
            output,
            cursor: next,
            // Allow a client to drain the final output before ending its poll loop.
            exited: self.exited && next == self.end,
            truncated: start != cursor,
        }
    }
}

fn dimensions(cols: u16, rows: u16) -> Result<libc::winsize, String> {
    if !(1..=1000).contains(&cols) || !(1..=1000).contains(&rows) {
        return Err("Invalid terminal size.".into());
    }
    Ok(libc::winsize {
        ws_col: cols,
        ws_row: rows,
        ws_xpixel: 0,
        ws_ypixel: 0,
    })
}

impl Terminal {
    pub fn start(context: &ToolContext, cols: u16, rows: u16) -> Result<Self, String> {
        if !context.allow_host_execution
            || context.cancellation.is_cancelled()
            || !context.local_access.uses_user_environment()
            || (context.local_access == LocalAccess::UserAccount
                && !context.denied_roots.is_empty())
        {
            return Err(UNAVAILABLE.into());
        }
        let session = ShellSession::resolve_for_context(None, context).map_err(|_| START_FAILED)?;
        Self::launch(context, session, cols, rows)
    }

    fn launch(
        context: &ToolContext,
        session: ShellSession,
        cols: u16,
        rows: u16,
    ) -> Result<Self, String> {
        let size = dimensions(cols, rows)?;
        shell_scope::fingerprint(context).map_err(|_| START_FAILED)?;
        let process = Pty::spawn(context, session, size).map_err(|_| START_FAILED)?;
        let state = Arc::new(Mutex::new(State {
            size: (cols, rows),
            ..State::default()
        }));
        let stop = context.cancellation.child_token();
        let shared = state.clone();
        let cancel = stop.clone();
        // Keep draining while the network is idle so a noisy program won't
        // block on a full PTY or allocate an unbounded transport backlog.
        let worker = thread::Builder::new()
            .name("solar-pty".into())
            .spawn(move || {
                process.run(&shared, &cancel, (cols, rows));
                if let Ok(mut state) = shared.lock() {
                    state.exited = true;
                    state.input.clear();
                }
            })
            .map_err(|_| START_FAILED)?;
        Ok(Self {
            state,
            stop,
            worker: Some(worker),
        })
    }

    /// Cursor is a byte offset, so split UTF-8 and terminal escape sequences
    /// can be streamed to a client decoder without modification.
    pub fn exchange(
        &mut self,
        cursor: u64,
        input: &[u8],
        cols: u16,
        rows: u16,
    ) -> Result<Chunk, String> {
        dimensions(cols, rows)?;
        if self.stop.is_cancelled() {
            return Err(UNAVAILABLE.into());
        }
        let mut state = self.state.lock().map_err(|_| UNAVAILABLE)?;
        if input.len() > CHUNK || state.input.len() + input.len() > QUEUE {
            return Err("Terminal input is full. Try again with a smaller input.".into());
        }
        if !state.exited {
            state.size = (cols, rows);
            state.input.extend(input);
        }
        Ok(state.chunk(cursor))
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn open_pair(mut size: libc::winsize) -> io::Result<(File, File)> {
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: openpty returns two independent descriptors on success. Each
    // becomes an owned File before any subsequent fallible setup.
    unsafe {
        if libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut size,
        ) == -1
        {
            return Err(io::Error::last_os_error());
        }
        let master = File::from_raw_fd(master);
        let slave = File::from_raw_fd(slave);
        for fd in [master.as_raw_fd(), slave.as_raw_fd()] {
            if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) == -1 {
                return Err(io::Error::last_os_error());
            }
        }
        let fd = master.as_raw_fd();
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags == -1 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok((master, slave))
    }
}

struct Pty {
    master: File,
    child: Option<Child>,
}

impl Pty {
    fn spawn(
        context: &ToolContext,
        session: ShellSession,
        size: libc::winsize,
    ) -> io::Result<Self> {
        let shell = session.executable();
        let mut args = vec![OsString::from("-i"), OsString::from("-l")];
        // Bubblewrap creates a new session inside its PID namespace. Acquire
        // the terminal *there*, retaining the complete sandbox and its masks.
        let nested =
            cfg!(target_os = "linux") && context.local_access == LocalAccess::GuardedAccount;
        let executable = if nested {
            if crate::files::denied(&shell.canonicalize()?, context) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            args.splice(
                0..0,
                ["--ctty".into(), "--".into(), shell.as_os_str().to_owned()],
            );
            std::path::Path::new("/usr/bin/setsid")
        } else {
            shell
        };
        let (master, slave) = open_pair(size)?;
        let mut command =
            shell_scope::command_with_tty(executable, &args, context, &[], Some(&slave))
                .map_err(|_| io::ErrorKind::PermissionDenied)?;
        session.apply_environment(&mut command);
        let mut command = command.into_std();
        command
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave))
            .env("TERM", "xterm-256color")
            .env("HISTFILE", "/dev/null")
            .env("SHELL_SESSION_HISTORY", "0")
            .env("fish_history", "")
            .env_remove("LINES")
            .env_remove("COLUMNS");
        // SAFETY: only session setup syscalls run after fork. stdin is the
        // slave PTY, already duplicated by Command onto all three stdio FDs.
        unsafe {
            command.pre_exec(move || {
                if libc::setsid() == -1
                    || (!nested && libc::ioctl(libc::STDIN_FILENO, libc::TIOCSCTTY as _, 0) == -1)
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        Ok(Self {
            master,
            child: Some(child),
        })
    }

    fn run(mut self, state: &Mutex<State>, stop: &CancellationToken, mut size: (u16, u16)) {
        let fd = self.master.as_raw_fd();
        let mut buffer = [0_u8; 16 * 1024];
        while !stop.is_cancelled() {
            let mut poll = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            {
                let Ok(mut shared) = state.lock() else { break };
                if size != shared.size {
                    size = shared.size;
                    let Ok(window) = dimensions(size.0, size.1) else {
                        break;
                    };
                    // SAFETY: master is open and the winsize remains valid for the ioctl.
                    if unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &window) } == -1 {
                        break;
                    }
                }
                if !shared.input.is_empty() {
                    match self.master.write(shared.input.as_slices().0) {
                        Ok(count) => {
                            shared.input.drain(..count);
                        }
                        Err(e) if transient(&e) => {}
                        Err(_) => break,
                    }
                    if !shared.input.is_empty() {
                        poll.events |= libc::POLLOUT;
                    }
                }
            }
            // SAFETY: poll borrows one initialized descriptor, owned by this
            // worker. A short timeout bounds idle input and shutdown latency.
            if unsafe { libc::poll(&mut poll, 1, 25) } == -1 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if let Some(child) = &mut self.child {
                match child.try_wait() {
                    Ok(Some(_)) => self.child = None,
                    Ok(None) => {}
                    Err(_) => break,
                }
            }
            match self.master.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    let Ok(mut shared) = state.lock() else { break };
                    shared.append(&buffer[..n]);
                }
                Err(e) if transient(&e) && self.child.is_some() => {}
                // Linux reports EIO when the last slave closes. macOS returns EOF.
                Err(_) => break,
            }
        }
    }
}

fn transient(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

impl Drop for Pty {
    fn drop(&mut self) {
        // A foreground program can own a separate job-control process group.
        // Ask the live terminal for that group before closing the master.
        // SAFETY: the FD belongs to our private PTY; never target group 0/1
        // or the application group, and never reuse a reaped child's PID.
        unsafe {
            let foreground = libc::tcgetpgrp(self.master.as_raw_fd());
            if foreground > 1 && foreground != libc::getpgrp() {
                libc::killpg(foreground, libc::SIGKILL);
            }
            if let Some(child) = &mut self.child {
                libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{Duration, Instant},
    };

    fn context(root: &std::path::Path) -> ToolContext {
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).unwrap();
        ToolContext {
            local_access: LocalAccess::UserAccount,
            sprite_id: "fixture".into(),
            data_directory: root.into(),
            allowed_roots: vec![workspace.clone()],
            workspace,
            mounts: vec![],
            denied_roots: vec![],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        }
    }

    fn fixture(context: &ToolContext) -> Terminal {
        fixture_in_home(context, &context.data_directory)
    }

    fn fixture_in_home(context: &ToolContext, home: &std::path::Path) -> Terminal {
        // Wait for the actual login prompt and the post-interrupt status.
        // CI runners start the shell and activate job control at different speeds.
        fs::write(home.join(".bash_profile"), "PS1='fixture-ready-$? '\n").unwrap();
        let session = ShellSession::user_for_test(
            "/bin/bash",
            home,
            vec![("PATH".into(), "/usr/bin:/bin".into())],
        )
        .unwrap();
        let mut term = Terminal::launch(context, session, 80, 24).unwrap();
        read_until(&mut term, "fixture-ready-0", 80, 24);
        term
    }

    fn read_until(terminal: &mut Terminal, needle: &str, cols: u16, rows: u16) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let chunk = terminal.exchange(0, b"", cols, rows).unwrap();
            let text = String::from_utf8_lossy(&chunk.output);
            if text.contains(needle) {
                return text.into_owned();
            }
            assert!(
                !chunk.exited && Instant::now() < deadline,
                "Terminal fixture failed to reach expected output"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn rejects_missing_grant_and_inconsistent_policy() {
        fn send_sync<T: Send + Sync>() {}
        send_sync::<Terminal>();
        let root = tempfile::tempdir().unwrap();
        let mut ctx = context(root.path());
        ctx.allow_host_execution = false;
        assert!(Terminal::start(&ctx, 80, 24).is_err());
        ctx.allow_host_execution = true;
        ctx.denied_roots.push(root.path().join("excluded"));
        assert!(Terminal::start(&ctx, 80, 24).is_err());
        ctx.local_access = LocalAccess::Container;
        assert!(Terminal::start(&ctx, 80, 24).is_err());
        assert!(dimensions(0, 24).is_err());
    }

    #[test]
    fn bounded_scrollback_replays_partial_frames_and_drains_before_exit() {
        let mut state = State::default();
        for n in 0..=HISTORY / CHUNK {
            state.append(&vec![n as u8; CHUNK]);
        }
        state.exited = true;
        let first = state.chunk(0);
        assert!(first.truncated && !first.exited);
        assert_eq!(first.output, vec![1; CHUNK]);
        assert_eq!(first.cursor, 2 * CHUNK as u64);
        let final_part = state.chunk(state.end - 3);
        assert!(!final_part.truncated && final_part.exited);
        assert_eq!(final_part.output.len(), 3);
        assert_eq!(final_part.cursor, state.end);
        assert!(state.chunk(state.end).output.is_empty());
    }

    #[test]
    fn attached_login_shell_resizes_interrupts_and_exits() {
        check_interactive_session(LocalAccess::UserAccount);
    }

    #[test]
    fn guarded_login_shell_resizes_interrupts_and_exits() {
        check_interactive_session(LocalAccess::GuardedAccount);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn guarded_zsh_can_control_its_tty_but_cannot_open_another_session() {
        // Hold an unused PTY open so the probe targets only our own fixture.
        let (_master, slave) = open_pair(dimensions(80, 24).unwrap()).unwrap();
        let other = shell_scope::terminal_path(&slave).unwrap();
        let root = tempfile::tempdir().unwrap();
        let mut ctx = context(root.path());
        ctx.local_access = LocalAccess::GuardedAccount;
        fs::write(
            root.path().join(".zlogin"),
            "PROMPT='fixture-zsh-ready> '\n",
        )
        .unwrap();
        let session = ShellSession::user_for_test(
            "/bin/zsh",
            root.path(),
            vec![("PATH".into(), "/usr/bin:/bin".into())],
        )
        .unwrap();
        let mut term = Terminal::launch(&ctx, session, 80, 24).unwrap();
        read_until(&mut term, "fixture-zsh-ready", 80, 24);
        let command = format!(
            "[[ -o monitor ]] && stty size >/dev/null && ! ( : > '{}' ) 2>/dev/null && printf 'protected=%s\\n' \"$TERM\"\r",
            other.display()
        );
        term.exchange(0, command.as_bytes(), 80, 24).unwrap();
        read_until(&mut term, "protected=xterm-256color", 80, 24);
    }

    fn check_interactive_session(access: LocalAccess) {
        let root = tempfile::tempdir().unwrap();
        let mut ctx = context(root.path());
        ctx.local_access = access;
        let mut term = fixture(&ctx);
        assert!(term.exchange(0, &vec![b'x'; CHUNK + 1], 80, 24).is_err());
        term.exchange(0, b"test -o monitor && test -t 0 && test -t 1 && test -t 2 && printf 'terminal=%s\\n' \"$TERM\"; set -- $(stty size); printf 'size=%sx%s\\n' \"$1\" \"$2\"\r", 80, 24).unwrap();
        read_until(&mut term, "terminal=xterm-256color", 80, 24);
        read_until(&mut term, "size=24x80", 80, 24);
        // Check dimensions from inside the foreground job. Once the marker
        // arrives, Ctrl-C targets that job rather than the login shell.
        term.exchange(0, b"/bin/sh -c 'set -- $(stty size </dev/tty); printf \"job=%sx%s\\n\" \"$1\" \"$2\"; exec sleep 30'\r", 101, 37).unwrap();
        read_until(&mut term, "job=37x101", 101, 37);
        term.exchange(0, b"\x03", 101, 37).unwrap();
        read_until(&mut term, "fixture-ready-130", 101, 37);
        term.exchange(0, b"exit\r", 101, 37).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !term.exchange(0, b"", 101, 37).unwrap().exited {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!root.path().join(".bash_history").exists());
    }

    #[test]
    fn guarded_terminal_keeps_workspace_and_denies_project_and_vault() {
        let root = tempfile::tempdir().unwrap();
        let mut ctx = context(root.path());
        ctx.local_access = LocalAccess::GuardedAccount;
        for name in ["project", "vault"] {
            let path = root.path().join(name);
            fs::create_dir(&path).unwrap();
            fs::write(path.join("hidden"), "private-fixture-text").unwrap();
            ctx.denied_roots.push(path);
        }
        let mut term = fixture(&ctx);
        term.exchange(0, b"cat ../project/hidden ../vault/hidden 2>/dev/null; printf 'cwd=%s\\n' \"$PWD\" >/dev/tty; printf 'guarded=%s\\n' \"$TERM\"\r", 80, 24).unwrap();
        let text = read_until(&mut term, "guarded=xterm-256color", 80, 24);
        assert!(!text.contains("private-fixture-text"));
        assert!(text.contains(&format!(
            "cwd={}",
            ctx.workspace.canonicalize().unwrap().display()
        )));
        ctx.cancellation.cancel();
        assert!(term.exchange(0, b"", 80, 24).is_err());
    }

    #[test]
    fn guarded_account_home_is_separate_from_sprite_data_and_preserves_denials() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().canonicalize().unwrap().join("home");
        let mut ctx = context(&home.join("sprite-data"));
        ctx.workspace = home.clone();
        ctx.allowed_roots = vec![home.clone()];
        ctx.local_access = LocalAccess::GuardedAccount;
        let restricted = home.join("project");
        fs::create_dir(&restricted).unwrap();
        fs::write(restricted.join("private"), "fixture").unwrap();
        std::os::unix::fs::symlink(&restricted, home.join("link")).unwrap();
        ctx.denied_roots.push(restricted.clone());
        let mut term = fixture_in_home(&ctx, &home);
        term.exchange(
            0,
            b"test \"$PWD\" = \"$HOME\" && ! cat link/private 2>/dev/null && ! (echo changed > link/private) 2>/dev/null && printf 'home=%s\\n' \"$TERM\"\r",
            80,
            24,
        )
        .unwrap();
        read_until(&mut term, "home=xterm-256color", 80, 24);
        drop(term);
        assert_eq!(
            fs::read_to_string(restricted.join("private")).unwrap(),
            "fixture"
        );
        assert!(!home.join(".bash_history").exists());
        assert!(!home.join(".config").exists());
        ctx.workspace = restricted;
        assert!(Terminal::start(&ctx, 80, 24).is_err());
    }

    #[test]
    fn dropping_a_session_stops_its_foreground_job() {
        let root = tempfile::tempdir().unwrap();
        let ctx = context(root.path());
        let mut term = fixture(&ctx);
        term.exchange(
            0,
            b"/bin/sh -c 'trap \"\" HUP TERM; printf \"fore%s=%s\\n\" ground \"$$\"; exec sleep 30'\r",
            80,
            24,
        )
        .unwrap();
        let text = read_until(&mut term, "foreground=", 80, 24);
        let pid = text
            .split("foreground=")
            .nth(1)
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .trim()
            .parse::<u32>()
            .unwrap();
        drop(term);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let status = std::process::Command::new("/bin/ps")
                .args(["-p", &pid.to_string(), "-o", "stat="])
                .output()
                .unwrap();
            let state = String::from_utf8_lossy(&status.stdout);
            if state.trim().is_empty() || state.trim().starts_with('Z') {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Foreground job survived terminal shutdown"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
}
