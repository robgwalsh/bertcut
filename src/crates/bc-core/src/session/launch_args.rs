use std::path::Path;

/// What a launch asked for: at most, one file to open — fully qualified, or nothing.
///
/// Parsed here rather than in the application so it can be tested, and because two
/// processes read it: the copy that starts, and the copy already running that a second
/// launch hands its request to. The second has a different working directory, so a relative
/// path is resolved before it leaves the process that was given it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LaunchArgs {
    pub path: Option<String>,
}

impl LaunchArgs {
    /// Longer than any path Windows will open, and short enough to refuse a flood.
    pub const MAX_PATH_LENGTH: usize = 4096;

    pub const NONE: LaunchArgs = LaunchArgs { path: None };

    /// Reads a command line: the arguments without the program name, and what a relative
    /// path is relative to.
    ///
    /// Only the first argument is read, as it always was. One that cannot be a path — empty,
    /// or with characters no path holds — is nothing to open rather than an error: the app
    /// still starts, which is what the person who double-clicked it wanted.
    pub fn parse<S: AsRef<str>>(args: &[S], working_directory: &str) -> LaunchArgs {
        let Some(first) = args
            .first()
            .map(AsRef::as_ref)
            .filter(|a| !a.trim().is_empty())
        else {
            return Self::NONE;
        };

        // Joining first makes this independent of the process's own working directory, and
        // `absolute` then folds `.` and `..` away without touching the disk.
        let Ok(full) = std::path::absolute(Path::new(working_directory).join(first)) else {
            return Self::NONE;
        };

        match full.to_str() {
            Some(full) if is_acceptable_path(full) => LaunchArgs {
                path: Some(full.to_owned()),
            },
            _ => Self::NONE,
        }
    }
}

/// Whether a path that arrived from another process may be opened.
///
/// The hand-off pipe is reachable by anything running as this user, and what arrives on it
/// is about to be handed to a decoder. So: fully qualified, no control characters, no
/// wildcards, and no device namespace — `\\.\` and `\\?\` name things that are not files. A
/// UNC share is fine; recordings live on those.
pub fn is_acceptable_path(path: &str) -> bool {
    if path.is_empty() || path.encode_utf16().count() > LaunchArgs::MAX_PATH_LENGTH {
        return false;
    }
    if [r"\\.\", r"\\?\", r"\??\"]
        .iter()
        .any(|device| path.starts_with(device))
    {
        return false;
    }
    if path
        .chars()
        .any(|c| c.is_control() || matches!(c, '*' | '?' | '"' | '<' | '>' | '|'))
    {
        return false;
    }

    Path::new(path).is_absolute()
}
