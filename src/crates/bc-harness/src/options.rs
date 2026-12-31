//! How a run was asked for.

use std::path::{Path, PathBuf};

/// Exit codes, so a caller can tell a failed assertion from a broken environment.
pub mod exit {
    pub const OK: i32 = 0;
    pub const FAILED: i32 = 1;
    pub const ENVIRONMENT: i32 = 2;
    pub const TIMEOUT: i32 = 3;
    pub const USAGE: i32 = 64;
}

pub struct HarnessOptions {
    /// Commands to run, in order, already split into lines.
    pub commands: Vec<String>,

    /// Where captures and sample media land.
    pub output_dir: PathBuf,

    /// The state root this run gets to itself.
    pub state_dir: PathBuf,

    /// False when the state directory is scratch and should be deleted afterwards.
    pub keep_state: bool,

    /// Seconds before the watchdog gives up on the whole run.
    pub timeout_seconds: u64,

    /// How long a single open or import may take before it is called a hang.
    pub busy_timeout_ms: u64,

    /// Carry on after a failed command rather than stopping at the first one.
    pub keep_going: bool,

    /// Let preview audio reach the sound card.
    ///
    /// Off by default, and deliberately so. Having nothing on screen is only half of not
    /// interrupting someone; sound out of their speakers while they work is the same
    /// intrusion through a different sense. With this off the whole playback path still runs
    /// — decoders, segment boundaries, the clock the playhead follows — into a sink that
    /// discards it at real time, so timing assertions still mean what they say.
    pub audio: bool,

    pub verbose: bool,

    /// Physical pixels per unit of layout, which decides how much detail the preview is
    /// composited at. The system's own unless a run says otherwise.
    pub scale: Option<f64>,
}

pub const USAGE: &str = r#"BertCut UI harness — drives the real editor offscreen, where it cannot take
focus from you or appear over what you are doing.

  --script <path>     run the commands in a file
  -c "<commands>"     run commands given inline, separated by ';'
                      (with neither, commands are read from stdin)

  --out <dir>         where captures go        (default: %TEMP%\bertcut-harness\<time>)
  --state-dir <dir>   the app's state root      (default: a scratch dir, deleted after)
  --keep-state        keep the state directory, to test session restore across runs
  --timeout <sec>     watchdog, in seconds      (default: 120)
  --busy-timeout <ms> longest allowed open/import (default: 60000)
  --keep-going        do not stop at the first failure
  --audio             let preview audio reach the speakers (silent by default)
  --scale <n>         display scale the preview is sized for (default: the system's)
  --verbose
  --help

Every command echoes 'OK <command>'. Captures print 'SHOT <path>' on their own line.
"#;

/// What the command line came to, short of a run.
pub enum Parsed {
    Run(Box<HarnessOptions>),

    /// Nothing to run: this has been said, and the process should end with that code.
    Exit {
        message: String,
        code: i32,
    },
}

fn refuse(message: String, code: i32) -> Parsed {
    Parsed::Exit { message, code }
}

/// Reads the command line, or explains itself.
///
/// `stamp` names this run's default directories, and `stdin` is asked for the commands only
/// when neither a script nor an inline list was given.
pub fn parse(args: &[String], stamp: &str, temp: &Path, stdin: impl FnOnce() -> String) -> Parsed {
    let mut script: Option<String> = None;
    let mut inline: Option<String> = None;
    let mut output_dir: Option<String> = None;
    let mut state_dir: Option<String> = None;
    let mut keep_state = false;
    let mut timeout = 120u64;
    let mut busy_timeout = 60_000u64;
    let mut keep_going = false;
    let mut audio = false;
    let mut verbose = false;
    let mut scale = None;

    let mut rest = args.iter();

    while let Some(flag) = rest.next() {
        let mut value = || {
            rest.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value."))
        };
        let number = |text: String| {
            text.trim()
                .parse::<u64>()
                .map_err(|_| format!("{flag} needs a number, got '{text}'."))
        };

        let read = (|| -> Result<bool, String> {
            match flag.as_str() {
                "--script" => script = Some(value()?),
                "-c" | "--command" => inline = Some(value()?),
                "--out" => output_dir = Some(value()?),
                "--state-dir" => state_dir = Some(value()?),
                "--keep-state" => keep_state = true,
                "--timeout" => timeout = number(value()?)?,
                "--busy-timeout" => busy_timeout = number(value()?)?,
                "--keep-going" => keep_going = true,
                "--audio" => audio = true,
                "--verbose" => verbose = true,
                "--scale" => {
                    let text = value()?;
                    let parsed = text
                        .trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|scale| (0.5..=8.0).contains(scale));
                    scale = Some(parsed.ok_or_else(|| {
                        format!("--scale needs a number from 0.5 to 8, got '{text}'.")
                    })?);
                }
                _ => return Ok(false),
            }

            Ok(true)
        })();

        match read {
            Ok(true) => {}
            Ok(false) if matches!(flag.as_str(), "--help" | "-h" | "/?") => {
                return refuse(USAGE.to_owned(), exit::OK);
            }
            Ok(false) => {
                return refuse(
                    format!("Unrecognised argument '{flag}'.\n\n{USAGE}"),
                    exit::USAGE,
                );
            }
            Err(message) => return refuse(format!("{message}\n\n{USAGE}"), exit::USAGE),
        }
    }

    let commands: Vec<String> = if let Some(path) = &script {
        match std::fs::read_to_string(path) {
            Ok(text) => text.lines().map(str::to_owned).collect(),
            Err(_) => return refuse(format!("No script at '{path}'."), exit::ENVIRONMENT),
        }
    } else if let Some(inline) = &inline {
        inline
            .split(';')
            .map(str::trim)
            .filter(|command| !command.is_empty())
            .map(str::to_owned)
            .collect()
    } else {
        stdin().split('\n').map(str::to_owned).collect()
    };

    let scratch = temp.join("bertcut-harness").join(stamp);
    let full = |path: &str| std::path::absolute(path).unwrap_or_else(|_| PathBuf::from(path));

    Parsed::Run(Box::new(HarnessOptions {
        commands,
        output_dir: output_dir.as_deref().map_or_else(|| scratch.clone(), full),
        state_dir: state_dir
            .as_deref()
            .map_or_else(|| scratch.join("state"), full),
        keep_state: keep_state || state_dir.is_some(),
        timeout_seconds: timeout,
        busy_timeout_ms: busy_timeout,
        keep_going,
        audio,
        verbose,
        scale,
    }))
}
