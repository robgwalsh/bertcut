//! Loads the real libraries from `tools/ffmpeg` when they are there. Like the C# tests that
//! needed FFmpeg, these pass without it — and say so — because the directory is gitignored
//! and a fresh checkout has not fetched it yet. CI fetches it before the tests for exactly
//! that reason.

use std::path::PathBuf;

use bc_ffmpeg_sys::{AVCODEC_MAJOR, AVERROR_EOF, Ffmpeg, LoadError};

fn tools_ffmpeg() -> Option<PathBuf> {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tools/ffmpeg");
    if directory.join("avcodec-62.dll").is_file() {
        Some(directory)
    } else {
        eprintln!("skipped: tools/ffmpeg is absent; run tools/fetch-ffmpeg.ps1");
        None
    }
}

#[test]
fn the_libraries_load_from_the_directory_named() {
    let Some(directory) = tools_ffmpeg() else {
        return;
    };

    let ffmpeg = Ffmpeg::load(&directory).expect("tools/ffmpeg should load");

    assert!(ffmpeg.directory().is_absolute());
    assert_eq!(
        unsafe { ffmpeg.avcodec.avcodec_version() } >> 16,
        AVCODEC_MAJOR
    );
}

#[test]
fn an_error_code_is_described_in_ffmpegs_own_words() {
    let Some(directory) = tools_ffmpeg() else {
        return;
    };
    let ffmpeg = Ffmpeg::load(&directory).expect("tools/ffmpeg should load");

    assert_eq!(ffmpeg.describe(AVERROR_EOF), "End of file");
}

#[test]
fn a_directory_without_the_libraries_is_refused_by_name() {
    let empty = std::env::temp_dir().join(format!("bc-ffmpeg-sys-empty-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();

    let error = Ffmpeg::load(&empty)
        .err()
        .expect("an empty directory has nothing to load");
    std::fs::remove_dir_all(&empty).unwrap();

    // The first library asked for is the one named, with the directory it was looked for in.
    match error {
        LoadError::Library { path, .. } => {
            assert!(path.starts_with(&empty));
            assert!(path.ends_with("avutil-60.dll"));
        }
        other => panic!("expected a missing library, got {other}"),
    }
}
