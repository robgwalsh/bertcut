//! The two caches share a directory per content key, so neither may delete one wholesale.
//!
//! The first test here is a regression. `purge_thumbnails` (then `FilmstripCache.Trim` with
//! a zero budget) ran on every startup and deleted each `cache/<contentKey>` directory
//! recursively, which took `peaks.bin` with it — so the audio envelope never survived a
//! restart and the first open after every launch paid a full audio decode to rebuild it.
//! Nothing pointed at the cause, because the cost landed on the next thing the user did.

use std::fs::{self, File, FileTimes};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use bc_media::audio::AudioPeaksCache;

/// Writes one cache directory holding an envelope and some thumbnails.
fn write_entry(cache: &Path, content_key: &str, thumbnails: usize, peaks_bytes: usize) -> PathBuf {
    let directory = cache.join(content_key);
    fs::create_dir_all(&directory).unwrap();

    for i in 0..thumbnails {
        fs::write(directory.join(format!("t{i:06}.jpg")), [0u8; 64]).unwrap();
    }

    let peaks = AudioPeaksCache::in_directory(cache).path_for(content_key);
    fs::write(&peaks, vec![0u8; peaks_bytes]).unwrap();

    peaks
}

fn set_used(path: &Path, when: SystemTime) {
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(FileTimes::new().set_accessed(when).set_modified(when))
        .unwrap();
}

#[test]
fn purging_thumbnails_leaves_the_audio_envelope() {
    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join("cache");
    let peaks = write_entry(&cache, "aaaa", 3, 2048);

    bc_media::purge_thumbnails(&cache);

    assert!(
        peaks.exists(),
        "the envelope was deleted by a thumbnail purge"
    );

    let remaining = fs::read_dir(peaks.parent().unwrap())
        .unwrap()
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            name.starts_with('t') && name.ends_with(".jpg")
        })
        .count();
    assert_eq!(0, remaining);
}

#[test]
fn purging_thumbnails_removes_a_directory_it_emptied() {
    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join("cache");
    let directory = cache.join("bbbb");
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join("t000001.jpg"), [0u8; 16]).unwrap();
    fs::write(directory.join(".complete"), []).unwrap();

    bc_media::purge_thumbnails(&cache);

    assert!(!directory.exists());
}

#[test]
fn trimming_envelopes_keeps_the_most_recently_used() {
    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join("cache");
    let older = write_entry(&cache, "cccc", 0, 4096);
    let newer = write_entry(&cache, "dddd", 0, 4096);

    let now = SystemTime::now();
    set_used(&older, now - Duration::from_secs(2 * 24 * 60 * 60));
    set_used(&newer, now);

    // A budget that fits exactly one of them.
    AudioPeaksCache::in_directory(&cache).trim(4096);

    assert!(
        newer.exists(),
        "the most recently used envelope was evicted"
    );
    assert!(!older.exists(), "the least recently used envelope was kept");
}

#[test]
fn trimming_envelopes_keeps_everything_inside_the_budget() {
    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join("cache");
    let kept = write_entry(&cache, "eeee", 0, 1024);

    AudioPeaksCache::in_directory(&cache).trim(512 * 1024 * 1024);

    assert!(kept.exists());
}
