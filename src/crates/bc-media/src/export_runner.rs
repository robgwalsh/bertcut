use std::collections::VecDeque;
use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use bc_core::export::{ExportPlan, ExportProgress, FfmpegStep, ProgressParser, ffmpeg_args};

use crate::cancel::CancelToken;
use crate::runtime::FfmpegRuntime;

/// Progress of a running export.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportStatus {
    pub fraction: f64,
    pub description: String,
    pub speed_multiple: Option<f64>,
}

/// Why an export did not finish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportRunError {
    /// It was asked to stop, and did.
    Cancelled,

    /// ffmpeg could not be started, or exited non-zero. The message ends with the last of
    /// what it wrote to stderr.
    Ffmpeg(String),

    /// The working directory or the concat list could not be written.
    Io(String),
}

impl fmt::Display for ExportRunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExportRunError::Cancelled => f.write_str("The export was cancelled."),
            ExportRunError::Ffmpeg(message) | ExportRunError::Io(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ExportRunError {}

/// How many stderr lines to keep for the failure message.
const STDERR_TAIL_LINES: usize = 50;

/// How long ffmpeg is given to finalize its container after being asked to stop.
const GRACE: Duration = Duration::from_secs(2);

/// How often a quiet ffmpeg is looked away from to see whether a stop was asked for.
const POLL: Duration = Duration::from_millis(50);

/// Executes an [`ExportPlan`] by running its ffmpeg steps in order.
pub struct ExportRunner {
    ffmpeg_path: PathBuf,
}

impl ExportRunner {
    pub fn new(runtime: &FfmpegRuntime) -> Self {
        Self {
            ffmpeg_path: runtime.ffmpeg_path().to_owned(),
        }
    }

    /// Runs every step, blocking until the last one exits. The plan's temporary files are
    /// removed however it ends.
    ///
    /// Meant for a thread of its own: `progress` is called on the calling thread, and
    /// `cancel` is looked at between lines of ffmpeg's progress and at least every
    /// [`POLL`] while it is quiet.
    pub fn run(
        &self,
        plan: &ExportPlan,
        temp_directory: &Path,
        mut progress: Option<&mut dyn FnMut(ExportStatus)>,
        cancel: &CancelToken,
    ) -> Result<(), ExportRunError> {
        std::fs::create_dir_all(temp_directory).map_err(|e| ExportRunError::Io(e.to_string()))?;

        let weights = plan
            .steps
            .iter()
            .map(|step| step.duration_seconds.max(0.001))
            .collect();
        let mut aggregate = ExportProgress::new(weights);

        let outcome = (|| {
            for step in &plan.steps {
                if cancel.is_cancelled() {
                    return Err(ExportRunError::Cancelled);
                }

                // The concat demuxer reads a list file that only exists once the segments
                // it names have been produced, so it is written just before its step runs.
                write_concat_list_if_needed(step, plan)?;

                self.run_step(step, &mut aggregate, &mut progress, cancel)?;

                aggregate.complete_step();
                report(&mut progress, &aggregate, step, None);
            }

            Ok(())
        })();

        clean_up(plan);
        outcome
    }

    fn run_step(
        &self,
        step: &FfmpegStep,
        aggregate: &mut ExportProgress,
        progress: &mut Option<&mut dyn FnMut(ExportStatus)>,
        cancel: &CancelToken,
    ) -> Result<(), ExportRunError> {
        // `Command` applies the Windows quoting rules itself. Filter graphs contain
        // ':' ',' ';' '[' ']' and drive colons, so hand-built command lines misquote them.
        let mut command = crate::process::command(&self.ffmpeg_path, &step.arguments);

        // Piped so cancellation can request a graceful stop by writing "q".
        command.stdin(Stdio::piped());
        if let Some(directory) = self.ffmpeg_path.parent() {
            command.current_dir(directory);
        }

        let mut child = command.spawn().map_err(|e| {
            ExportRunError::Ffmpeg(format!(
                "Failed to start ffmpeg for: {} ({e})",
                step.description
            ))
        })?;

        let stderr = child.stderr.take();
        let stderr_tail = std::thread::spawn(move || {
            let mut tail = VecDeque::with_capacity(STDERR_TAIL_LINES);

            for line in stderr
                .into_iter()
                .flat_map(|pipe| lines_of(BufReader::new(pipe)))
            {
                if tail.len() == STDERR_TAIL_LINES {
                    tail.pop_front();
                }
                tail.push_back(line);
            }

            tail
        });

        // Read on a thread of its own and handed over a channel, so a stop can be noticed
        // while ffmpeg is saying nothing — which it does for seconds at a time while it
        // opens a hardware encoder or builds a palette.
        let (send, lines) = mpsc::channel();
        let stdout = child.stdout.take();
        std::thread::spawn(move || {
            for line in stdout
                .into_iter()
                .flat_map(|pipe| lines_of(BufReader::new(pipe)))
            {
                if send.send(line).is_err() {
                    break;
                }
            }
        });

        let mut parser = ProgressParser::new();

        loop {
            if cancel.is_cancelled() {
                stop_gracefully(&mut child);
                return Err(ExportRunError::Cancelled);
            }

            match lines.recv_timeout(POLL) {
                Ok(line) => {
                    if let Some(update) = parser.feed(&line) {
                        aggregate.report(update.out_time().as_secs_f64(), step.duration_seconds);
                        report(progress, aggregate, step, update.speed_multiple);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}

                // Stdout closed, which is ffmpeg on its way out.
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }

        let status = loop {
            if cancel.is_cancelled() {
                stop_gracefully(&mut child);
                return Err(ExportRunError::Cancelled);
            }

            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                Err(e) => return Err(ExportRunError::Ffmpeg(e.to_string())),
            }
        };

        let tail = stderr_tail.join().unwrap_or_default();

        if !status.success() {
            let code = status
                .code()
                .map_or("unknown".to_owned(), |code| code.to_string());
            let mut message = format!("{} failed (exit code {code}).", step.description);

            for line in tail {
                message.push_str("\r\n");
                message.push_str(&line);
            }

            return Err(ExportRunError::Ffmpeg(message));
        }

        Ok(())
    }
}

/// A pipe's lines, tolerating bytes that are not UTF-8: ffmpeg echoes file names and
/// metadata in whatever encoding it found them.
fn lines_of(mut reader: impl BufRead) -> impl Iterator<Item = String> {
    let mut bytes = Vec::new();

    std::iter::from_fn(move || {
        bytes.clear();

        match reader.read_until(b'\n', &mut bytes) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(
                String::from_utf8_lossy(&bytes)
                    .trim_end_matches(['\r', '\n'])
                    .to_owned(),
            ),
        }
    })
}

fn report(
    progress: &mut Option<&mut dyn FnMut(ExportStatus)>,
    aggregate: &ExportProgress,
    step: &FfmpegStep,
    speed_multiple: Option<f64>,
) {
    if let Some(progress) = progress {
        progress(ExportStatus {
            fraction: aggregate.fraction(),
            description: step.description.clone(),
            speed_multiple,
        });
    }
}

/// Asks ffmpeg to stop cleanly before killing it, so it finalizes the container it is
/// writing rather than leaving a truncated file behind.
fn stop_gracefully(child: &mut Child) {
    if let Some(mut stdin) = child.stdin.take() {
        // Dropping the pipe afterwards closes it, which ffmpeg also reads as "stop".
        let _ = stdin.write_all(b"q\n");
        let _ = stdin.flush();
    }

    let deadline = Instant::now() + GRACE;

    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    // Graceful stop declined.
    let _ = child.kill();
    let _ = child.wait();
}

fn write_concat_list_if_needed(step: &FfmpegStep, plan: &ExportPlan) -> Result<(), ExportRunError> {
    let list = step
        .arguments
        .windows(2)
        .filter(|pair| pair[0] == "-i" && pair[1].ends_with("segments.txt"))
        .map(|pair| &pair[1])
        .next_back();

    let Some(list) = list else { return Ok(()) };

    let segments = plan
        .steps
        .iter()
        .filter_map(|s| s.writes_file.as_deref())
        .filter(|file| {
            Path::new(file)
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("seg"))
        });

    std::fs::write(list, ffmpeg_args::concat_list_file(segments))
        .map_err(|e| ExportRunError::Io(format!("{list}: {e}")))
}

fn clean_up(plan: &ExportPlan) {
    for file in &plan.temp_files {
        // A leftover temp file is not worth failing an otherwise finished export.
        let _ = std::fs::remove_file(file);
    }
}
