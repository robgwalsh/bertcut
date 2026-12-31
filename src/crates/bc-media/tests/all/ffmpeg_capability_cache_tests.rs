//! The memo that keeps ffmpeg off the path between the process starting and the window
//! existing.
//!
//! Locating ffmpeg used to launch five to eight child processes on the UI thread before
//! `MainWindow` was constructed, each mapping ~139 MB of shared libraries and each measured
//! at 150-300 ms. None of it changes between launches on a machine nobody has touched.
//! These count launches rather than timing them, for the reason `VideoDecoder::seek_count`
//! gives: the cost is real, but a stopwatch in a test fails on a busy machine.

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use bc_core::export::EncoderCapabilities;
use bc_media::{CapabilityCache, FfmpegRuntime};

use crate::support::Scratch;

/// A stand-in binary: the fingerprint reads its length and write time, never its contents.
fn fake_exe(directory: &tempfile::TempDir) -> PathBuf {
    let exe = directory.path().join("ffmpeg.exe");
    fs::write(&exe, [0u8; 64]).unwrap();
    exe
}

#[test]
fn a_saved_answer_comes_back_for_the_same_binary() {
    let directory = tempfile::tempdir().unwrap();
    let cache = CapabilityCache::in_directory(&directory.path().join("cache"));
    let exe = fake_exe(&directory);
    let capabilities = EncoderCapabilities::new(["h264_nvenc", "aac"], ["crop", "overlay"], true);

    cache.save(&exe, "ffmpeg version 8.1", &capabilities);

    let (version, loaded) = cache.load(&exe).expect("the answer should come back");

    assert_eq!("ffmpeg version 8.1", version);
    assert!(loaded.has("h264_nvenc"));
    assert!(loaded.has_cuda_hwaccel);
    assert!(loaded.filters.contains("overlay"));
}

/// An update replaces the binaries, and an old answer must not describe a new build.
#[test]
fn a_changed_binary_is_not_described_by_the_old_answer() {
    let directory = tempfile::tempdir().unwrap();
    let cache = CapabilityCache::in_directory(&directory.path().join("cache"));
    let exe = fake_exe(&directory);
    cache.save(&exe, "old", &EncoderCapabilities::nvenc_only());

    // Same path, different contents and timestamp — which is what an update looks like.
    fs::write(&exe, vec![0u8; 4096]).unwrap();
    let file = fs::OpenOptions::new().write(true).open(&exe).unwrap();
    file.set_modified(SystemTime::now() + Duration::from_secs(300))
        .unwrap();
    drop(file);

    assert!(cache.load(&exe).is_none());
}

#[test]
fn invalidating_forgets_the_answer() {
    let directory = tempfile::tempdir().unwrap();
    let cache = CapabilityCache::in_directory(&directory.path().join("cache"));
    let exe = fake_exe(&directory);
    cache.save(&exe, "v", &EncoderCapabilities::nvenc_only());
    assert!(cache.load(&exe).is_some());

    cache.invalidate();

    assert!(cache.load(&exe).is_none());
}

/// The rule the whole thing exists for: the second launch launches nothing.
#[test]
fn a_second_locate_launches_no_processes() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    // This test's own cache, so the first locate really is cold.
    let cache = CapabilityCache::in_directory(&scratch.cache());
    let directory = scratch.runtime.directory();

    let cold = FfmpegRuntime::locate(Some(directory), &cache).expect("ffmpeg should locate");

    // The first call populated the cache; count only what a subsequent one costs.
    let warm = FfmpegRuntime::locate(Some(directory), &cache).expect("ffmpeg should locate");

    assert_eq!(0, warm.probe_launches());
    assert_eq!(cold.version(), warm.version());
    assert_eq!(cold.directory(), warm.directory());
    assert_eq!(
        cold.capabilities().select_video_encoder().unwrap(),
        warm.capabilities().select_video_encoder().unwrap()
    );
}
