//! Chrome's private DevTools transport. Chrome reads NUL-terminated JSON from
//! descriptor 3 and replies on 4. Only Solar owns the other ends of the pipes.
use serde_json::Value;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::pipe::{Receiver, Sender};
use tokio::process::{Child, Command};

const CLOSED: &str = "Browser connection closed";
// Leave room for a 24 MB base64 screenshot and its CDP envelope.
const MAX_FRAME: usize = 25 * 1024 * 1024;

pub(super) struct BrowserPipe {
    writer: Option<Sender>,
    reader: BufReader<Receiver>,
    partial: Vec<u8>,
    delimiter: u8,
}

fn child_end(fd: &impl AsRawFd) -> io::Result<OwnedFd> {
    // Keep both sources above 4 so installing either cannot overwrite its peer.
    // SAFETY: fd stays open for fcntl. A successful call returns a fresh
    // descriptor, handed to exactly one owner and closed on exec.
    let copy = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 5) };
    if copy == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(copy) })
}

impl BrowserPipe {
    pub(super) fn spawn(mut command: Command) -> io::Result<(Child, Self)> {
        // Chrome uses blocking descriptors. Register only our ends with Tokio.
        let (input, writer) = io::pipe()?;
        let (reader, output) = io::pipe()?;
        let pipe = Self {
            writer: Some(Sender::from_owned_fd(writer.into())?),
            reader: BufReader::new(Receiver::from_owned_fd(reader.into())?),
            partial: Vec::new(),
            delimiter: 0,
        };
        let read = child_end(&input)?;
        let write = child_end(&output)?;
        // SAFETY: the closure owns both descriptors and runs only async-signal-
        // safe dup2 calls between fork and exec. The original pipes and the
        // Command (including this closure) drop in the parent on return, even
        // if spawn fails. Only the child inherits descriptors 3 and 4.
        unsafe {
            command.pre_exec(move || {
                if libc::dup2(read.as_raw_fd(), 3) == -1 || libc::dup2(write.as_raw_fd(), 4) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok((command.spawn()?, pipe))
    }

    // WebKit uses the bundled native helper's newline-framed, anonymous
    // standard I/O channels. No listening sockets or shared desktop bridge.
    #[cfg(any(target_os = "macos", test))]
    pub(super) fn webkit(mut command: Command) -> io::Result<(Child, Self)> {
        let (input, writer) = io::pipe()?;
        let (reader, output) = io::pipe()?;
        let pipe = Self {
            writer: Some(Sender::from_owned_fd(writer.into())?),
            reader: BufReader::new(Receiver::from_owned_fd(reader.into())?),
            partial: Vec::new(),
            delimiter: b'\n',
        };
        Ok((command.stdin(input).stdout(output).spawn()?, pipe))
    }

    pub(super) async fn send(&mut self, message: &Value) -> Result<(), String> {
        let mut bytes = serde_json::to_vec(message).map_err(|_| "Cannot encode browser request")?;
        if bytes.len() >= MAX_FRAME {
            return Err("Browser request too large".into());
        }
        bytes.push(self.delimiter);
        // A cancelled partial write must close this connection, or a later
        // command could be appended to the incomplete JSON document.
        let mut writer = self.writer.take().ok_or(CLOSED)?;
        writer.write_all(&bytes).await.map_err(|_| CLOSED)?;
        self.writer = Some(writer);
        Ok(())
    }

    pub(super) async fn receive(&mut self) -> Result<Value, String> {
        // read_until can be cancelled between chunks. Retain its progress
        // across calls, with the same hard cap on the entire message.
        let remaining = MAX_FRAME - self.partial.len();
        let read = (&mut self.reader)
            .take(remaining as u64)
            .read_until(self.delimiter, &mut self.partial)
            .await
            .map_err(|_| CLOSED)?;
        if read == 0 || self.partial.last() != Some(&self.delimiter) {
            self.writer.take();
            return Err(if self.partial.len() == MAX_FRAME {
                "Browser response too large"
            } else {
                CLOSED
            }
            .into());
        }
        let mut bytes = std::mem::take(&mut self.partial);
        bytes.pop();
        serde_json::from_slice(&bytes).map_err(|_| "Invalid browser response".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;
    use tokio::net::unix::pipe;
    use tokio::time::timeout;

    fn pair() -> (BrowserPipe, Receiver, Sender) {
        let (tx, input) = pipe::pipe().unwrap();
        let (output, rx) = pipe::pipe().unwrap();
        (
            BrowserPipe {
                writer: Some(tx),
                reader: BufReader::new(rx),
                partial: Vec::new(),
                delimiter: 0,
            },
            input,
            output,
        )
    }

    #[tokio::test]
    async fn webkit_private_pipe_preserves_quoted_lines_and_detects_shutdown() {
        let (mut child, mut pipe) = BrowserPipe::webkit(Command::new("/bin/cat")).unwrap();
        let message = json!({"id":1,"params":{"text":"first\nsecond"}});
        pipe.send(&message).await.unwrap();
        assert_eq!(pipe.receive().await.unwrap(), message);
        child.kill().await.unwrap();
        assert!(pipe.receive().await.is_err());
    }

    #[tokio::test]
    async fn spawned_child_gets_fd_three_and_four_and_exits_when_parent_drops() {
        let mut command = Command::new("/bin/sh");
        command
            .env_clear()
            .args(["-c", "exec /bin/cat <&3 >&4"])
            .kill_on_drop(true);
        let (mut child, mut pipe) = BrowserPipe::spawn(command).unwrap();
        timeout(Duration::from_secs(5), async {
            let message = json!({"method":"test","params":{"text":"hello\u{0}there"}});
            pipe.send(&message).await.unwrap();
            pipe.send(&json!({"id": 2})).await.unwrap();
            assert_eq!(pipe.receive().await.unwrap(), message);
            assert_eq!(pipe.receive().await.unwrap()["id"], 2);
            drop(pipe);
            assert!(child.wait().await.unwrap().success());
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn interrupted_reads_keep_partial_response_but_eof_never_completes_it() {
        let (mut pipe, _input, mut output) = pair();
        output.write_all(b"{\"id\":").await.unwrap();
        assert!(
            timeout(Duration::from_millis(10), pipe.receive())
                .await
                .is_err()
        );
        output.write_all(b"12}\0{}\0{}").await.unwrap();
        drop(output);
        assert_eq!(pipe.receive().await.unwrap(), json!({"id":12}));
        assert_eq!(pipe.receive().await.unwrap(), json!({}));
        assert_eq!(pipe.receive().await.unwrap_err(), CLOSED);
        assert_eq!(pipe.send(&json!({})).await.unwrap_err(), CLOSED);
    }

    #[tokio::test]
    async fn interrupted_write_cannot_append_the_next_command_to_a_partial_request() {
        let (mut pipe, _input, _output) = pair();
        // No reader is draining Chrome's end. Backpressure cancels the write.
        let large = json!({"text": "x".repeat(2 * 1024 * 1024)});
        assert!(
            timeout(Duration::from_millis(20), pipe.send(&large))
                .await
                .is_err()
        );
        assert_eq!(pipe.send(&json!({})).await.unwrap_err(), CLOSED);
    }

    #[tokio::test]
    async fn capped_response_closes_instead_of_treating_tail_as_another_frame() {
        let (mut pipe, _input, mut output) = pair();
        pipe.partial.resize(MAX_FRAME - 1, b' ');
        output.write_all(b" {}\0").await.unwrap();
        assert_eq!(
            pipe.receive().await.unwrap_err(),
            "Browser response too large"
        );
        assert_eq!(pipe.send(&json!({})).await.unwrap_err(), CLOSED);
    }
}
