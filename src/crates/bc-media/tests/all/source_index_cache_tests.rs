//! The timestamp index survives a restart, so a file is only ever indexed once.
//!
//! Building one is three ffprobe launches, the last of which walks every packet in the
//! container. It was paid again on every open, append and session restore of a file already
//! indexed — and `SourceIndex`'s own remarks had claimed it was cached on disk since before
//! anything wrote it. Launches are counted rather than timed, for the reason
//! `VideoDecoder::seek_count` gives.

use std::fs;

use crate::support::Scratch;

/// The rule the cache exists for: a second probe of the same file launches nothing.
#[test]
fn a_second_probe_launches_no_ffprobe() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let path = scratch.counting_source(60);
    let prober = scratch.prober();

    let cold = prober.probe(&path).unwrap();

    let before = prober.probe_launches();
    let warm = prober.probe(&path).unwrap();
    let launched = prober.probe_launches() - before;

    assert_eq!(0, launched);

    // And the answer is the same one, not merely a cheap one.
    assert_eq!(cold.media.content_key, warm.media.content_key);
    assert_eq!(cold.media.frame_count, warm.media.frame_count);
    assert_eq!(cold.media.width, warm.media.width);
    assert_eq!(cold.media.height, warm.media.height);
    assert_eq!(cold.media.frame_rate, warm.media.frame_rate);
    assert_eq!(cold.media.has_audio, warm.media.has_audio);
    assert_eq!(cold.media.video_codec, warm.media.video_codec);
    assert_eq!(cold.index.time_base(), warm.index.time_base());
    assert_eq!(cold.index.pts(), warm.index.pts());
    assert_eq!(cold.index.key_frames(), warm.index.key_frames());
}

/// Keyed by content, not by path — so reorganising a recordings folder does not throw the
/// index away.
#[test]
fn a_renamed_file_still_hits_the_cache() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let path = scratch.counting_source(60);
    let prober = scratch.prober();
    prober.probe(&path).unwrap();

    let moved = scratch.path("renamed.mp4");
    fs::rename(&path, &moved).unwrap();

    let before = prober.probe_launches();
    let result = prober.probe(&moved).unwrap();

    assert_eq!(0, prober.probe_launches() - before);

    // The path is stamped from the caller, so the result describes where the file is now.
    assert_eq!(moved.to_str().unwrap(), result.media.path);
}
