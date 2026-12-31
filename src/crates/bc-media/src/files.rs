//! The one way a cache file is written.

use std::fs;
use std::path::{Path, PathBuf};

/// Writes `bytes` to `path` through a temporary beside it, so a reader never sees half a
/// file and a crash mid-write leaves the previous one in place.
pub fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)?;
    }

    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);

    fs::write(&temporary, bytes)?;
    fs::rename(&temporary, path)
}
