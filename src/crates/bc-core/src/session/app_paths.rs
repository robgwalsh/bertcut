//! Where BertCut keeps its per-user state.
//!
//! One place decides this so that an automated run can move all of it at once. Sessions
//! restore by content key, so a test that opened a video and cut it would otherwise be
//! restored into the next run — and into the user's real editor the next time they opened
//! the same file. The override exists to make that impossible.
//!
//! **State lives in the profile, never in `%LOCALAPPDATA%\BertCut`.** That is where Velopack
//! installs the app, and the installer *deletes that directory* on install and on every
//! update — so anything kept there survives exactly until the first update lands. It used
//! to be the state root, which is what [`migrate_legacy_data`] is for.
//!
//! FFmpeg deliberately does not come through here. It is an installed tool rather than
//! state, and the runtime probes fixed locations — pointing those at a scratch directory
//! would break discovery for anyone who installed it there.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

/// Environment variable that relocates [`root`].
pub const OVERRIDE_VARIABLE: &str = "BERTCUT_STATE_DIR";

/// The state directory, honouring the override.
///
/// Read on every access rather than cached, so a harness can set the variable in-process
/// before the first store call and still be obeyed.
pub fn root() -> PathBuf {
    root_for(env::var_os(OVERRIDE_VARIABLE).as_deref(), &profile())
}

/// [`root`] with its two inputs as arguments — the override variable's value and the
/// user's profile — so the rule is tested without a test having to set a variable the
/// whole process reads.
pub fn root_for(override_value: Option<&OsStr>, profile: &Path) -> PathBuf {
    match override_value {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => profile.join(".bertcut"),
    }
}

fn profile() -> PathBuf {
    PathBuf::from(env::var_os("USERPROFILE").unwrap_or_default())
}

pub fn sessions() -> PathBuf {
    root().join("sessions")
}

pub fn controls() -> PathBuf {
    root().join("controls.json")
}

pub fn cache() -> PathBuf {
    root().join("cache")
}

/// Where state lives when nothing has overridden it: `%USERPROFILE%\.bertcut`.
fn default_root() -> PathBuf {
    profile().join(".bertcut")
}

/// Where state used to live, and where Velopack now installs the app.
fn legacy_root() -> PathBuf {
    PathBuf::from(env::var_os("LOCALAPPDATA").unwrap_or_default()).join("BertCut")
}

/// Moves state left behind by builds that kept it in `%LOCALAPPDATA%\BertCut`, once.
///
/// Called before anything reads a session. It is a move rather than a copy, so a downgrade
/// to a pre-Velopack build finds nothing — which is correct, because the next installer run
/// would delete what it found there anyway.
///
/// Every failure is swallowed. A first launch that fails because a stale lock is held on
/// one cache file is a far worse outcome than a lost envelope, and the caches regenerate on
/// demand.
pub fn migrate_legacy_data() {
    // A harness run points the root at a scratch directory and must never touch the real
    // profile, in either direction.
    migrate_unless_overridden(
        env::var_os(OVERRIDE_VARIABLE).as_deref(),
        &legacy_root(),
        &default_root(),
    );
}

/// [`migrate_legacy_data`] with the override's value and both roots as arguments.
pub fn migrate_unless_overridden(override_value: Option<&OsStr>, legacy: &Path, default: &Path) {
    if override_value.is_some_and(|dir| !dir.is_empty()) {
        return;
    }

    migrate(legacy, default);
}

/// [`migrate_legacy_data`] against explicit roots, so it can be tested without the two real
/// profile directories being involved.
pub fn migrate(source: &Path, destination: &Path) {
    if destination.is_dir() || !source.is_dir() {
        return;
    }

    // A destination that cannot be made means the next launch sees one that does not exist
    // and tries again. Once it exists the attempt is over, which is the right answer: a
    // half-moved state directory is still a usable one.
    if fs::create_dir_all(destination).is_err() {
        return;
    }

    for name in ["sessions", "cache"] {
        move_directory(&source.join(name), &destination.join(name));
    }

    move_file(
        &source.join("controls.json"),
        &destination.join("controls.json"),
    );
}

fn move_directory(from: &Path, to: &Path) {
    if !from.is_dir() || to.is_dir() {
        return;
    }

    match fs::rename(from, to) {
        Ok(()) => return,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return,
        Err(_) => {
            // Both roots are normally under the user's profile and so on one volume, but a
            // redirected LocalAppData is not, and a rename refuses to cross volumes. There
            // is no second attempt after this launch — the destination exists from here on
            // — so the copy has to happen now or the sessions are gone.
        }
    }

    copy_directory(from, to);

    // Copied is enough. A leftover original costs disk until the next installer run clears
    // the whole directory.
    let _ = fs::remove_dir_all(from);
}

fn copy_directory(from: &Path, to: &Path) {
    if fs::create_dir_all(to).is_err() {
        return;
    }

    let Ok(entries) = fs::read_dir(from) else {
        return;
    };

    for entry in entries.flatten() {
        let target = to.join(entry.file_name());
        let path = entry.path();

        if path.is_dir() {
            copy_directory(&path, &target);
        } else if !target.exists() {
            // One unreadable file must not cost the rest of them.
            let _ = fs::copy(&path, &target);
        }
    }
}

fn move_file(from: &Path, to: &Path) {
    if !from.is_file() || to.exists() {
        return;
    }

    // The key map regenerates from its defaults; losing it costs custom bindings, and
    // failing the launch over it would cost everything.
    let _ = fs::rename(from, to);
}

/// Writes `text` to `path` so that a crash mid-write cannot leave a torn file: the bytes go
/// to a temporary beside it and are swapped in. With `keep_backup`, the file being replaced
/// survives as `path` + `.bak`.
pub(crate) fn write_atomically(path: &Path, text: &str, keep_backup: bool) -> std::io::Result<()> {
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)?;
    }

    let temp = with_suffix(path, ".tmp");
    fs::write(&temp, text)?;

    if keep_backup && path.exists() {
        // Between these two renames there is a backup and no file, which is a state the
        // loader already reads: it falls back to the backup.
        let backup = with_suffix(path, ".bak");
        let _ = fs::remove_file(&backup);
        fs::rename(path, &backup)?;
    }

    fs::rename(&temp, path)
}

pub(crate) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}
