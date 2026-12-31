//! Running ffmpeg and ffprobe as child processes, without a console window and without
//! ever waiting on one that has stopped answering.

use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// `CREATE_NO_WINDOW`: a console child of a windowed app otherwise flashes a console.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// What a finished child left behind.
pub struct Captured {
    /// `None` when the child outlived its deadline and was killed.
    pub status: Option<ExitStatus>,
    pub stdout: String,
    pub stderr: String,
}

impl Captured {
    pub fn succeeded(&self) -> bool {
        self.status.is_some_and(|status| status.success())
    }
}

/// A command for one of FFmpeg's tools: no window, no stdin, both outputs piped.
pub fn command(exe: &Path, args: &[impl AsRef<std::ffi::OsStr>]) -> Command {
    let mut command = Command::new(exe);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    command
}

/// Runs a tool to completion, collecting what it wrote.
///
/// Both pipes are drained on threads of their own while the child runs: read one after the
/// other and a child that fills the second pipe blocks on it forever, with this side blocked
/// on the first.
pub fn run(
    exe: &Path,
    args: &[impl AsRef<std::ffi::OsStr>],
    timeout: Duration,
) -> std::io::Result<Captured> {
    let mut child = command(exe, args).spawn()?;

    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());

    let status = wait(&mut child, timeout)?;

    Ok(Captured {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// Waits for the child, killing it at the deadline. `None` means it was killed.
fn wait(child: &mut Child, timeout: Duration) -> std::io::Result<Option<ExitStatus>> {
    let deadline = Instant::now() + timeout;

    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }

        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }

        std::thread::sleep(Duration::from_millis(5));
    }
}
