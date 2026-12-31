use std::fs;
use std::path::Path;

/// Deletes the thumbnails earlier versions wrote, leaving everything else alone.
///
/// Nothing reads or writes a filmstrip any more — the timeline draws segment fills and a
/// waveform instead — but earlier versions could have left gigabytes of JPEGs behind, so the
/// reclaim still has to happen once on each machine.
///
/// **It removes files, never directories.** The filmstrip shared a cache root with the audio
/// envelope, and the two wrote into the *same* `cache/<contentKey>` directory — so a
/// whole-directory delete here takes the envelope with it. It did: this ran at every startup
/// with a zero budget, which made every directory over budget, so `peaks.bin` was deleted on
/// every launch and the envelope was rebuilt by a full audio decode on the first open after
/// each one. Nothing said so, because the cost landed on the next thing the user did rather
/// than here.
pub fn purge_thumbnails(cache_directory: &Path) {
    let Ok(entries) = fs::read_dir(cache_directory) else {
        return;
    };

    for directory in entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
    {
        let Ok(files) = fs::read_dir(&directory) else {
            continue;
        };

        for file in files.flatten() {
            let name = file.file_name().to_string_lossy().to_ascii_lowercase();
            let is_thumbnail = name.starts_with('t') && name.ends_with(".jpg");

            // A file in use stays; the next launch tries again.
            if is_thumbnail || name == ".complete" {
                let _ = fs::remove_file(file.path());
            }
        }

        // Only when the filmstrip was the sole occupant: removing a directory that still
        // holds an envelope fails, which is exactly the rule.
        let _ = fs::remove_dir(&directory);
    }
}
