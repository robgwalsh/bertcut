//! The names two copies of BertCut find each other by, and the one line they exchange.
//!
//! **The names come from the state root, not from the user.** Two copies are a problem
//! because they share a state directory — sessions restore by content key and autosave
//! every 750 ms, so two editors on one root write over each other. That makes the root the
//! thing to be single about. It also means a run pointed at a scratch root through
//! `BERTCUT_STATE_DIR` can never find, or be found by, the user's own editor.
//!
//! The wire format is one UTF-8 line: the path to open, or an empty line for "just come
//! forward". Nothing else is ever sent, so there is nothing to version.

use std::path::Path;

use super::launch_args::{LaunchArgs, is_acceptable_path};

/// The mutex whose owner is the running copy.
pub fn mutex(state_root: &str) -> String {
    format!(r"Local\BertCut.{}", key(state_root))
}

/// The pipe the running copy listens on. A bare name, without `\\.\pipe\`.
pub fn pipe(state_root: &str) -> String {
    format!("BertCut.instance.{}", key(state_root))
}

/// What a second launch sends: its path, or an empty line.
pub fn format(args: &LaunchArgs) -> String {
    format!("{}\n", args.path.as_deref().unwrap_or(""))
}

/// Reads what a second launch sent.
///
/// `None` when the line is not one this app would have written — in which case nothing
/// happens at all, not even coming forward. `Some(None)` for the empty line, which asks
/// only for that.
pub fn try_parse(line: Option<&str>) -> Option<Option<String>> {
    let text = line?.trim_end_matches(['\r', '\n']);
    if text.is_empty() {
        return Some(None);
    }

    is_acceptable_path(text).then(|| Some(text.to_owned()))
}

/// A short stable name for a directory, the same however it was spelled.
fn key(state_root: &str) -> String {
    let full = std::path::absolute(Path::new(state_root))
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| state_root.to_owned());

    let trimmed = full.trim_end_matches(['\\', '/']);
    // A drive root keeps its separator: `C:` alone names the drive's current directory.
    let canonical = if trimmed.ends_with(':') {
        full.as_str()
    } else {
        trimmed
    }
    .to_uppercase();

    // FNV-1a. Nothing here is a secret — the name only has to be the same for the same root
    // and different for different ones.
    let hash = canonical
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });

    format!("{hash:016X}")
}
