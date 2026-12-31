//! The audio decoder and the envelope it produces, against real files.
//!
//! `AudioSyncTests` proves the correlation against planted offsets with no ffmpeg at all.
//! These prove the other half: that what comes out of a real file is the envelope the
//! correlation assumes it is getting, at the right rate and the right position.

use std::fs;

use bc_core::audio::AudioPeaks;
use bc_media::CancelToken;
use bc_media::audio::{AudioPeaksCache, peaks_builder};
use bc_media::decode::AudioDecoder;

use crate::support::Scratch;

/// Six seconds of silence with a 440 Hz tone burst between two and four seconds.
///
/// A gated tone rather than a continuous one, so there is an unambiguous "where is the
/// sound" the peaks can be checked against by position, not just by level.
fn make_burst(scratch: &Scratch, name: &str) -> std::path::PathBuf {
    let path = scratch.path(name);

    scratch.ffmpeg(&[
        "-hide_banner",
        "-y",
        "-nostdin",
        "-f",
        "lavfi",
        "-i",
        "aevalsrc=0.8*sin(440*2*PI*t)*between(t\\,2\\,4):d=6:s=48000",
        "-c:a",
        "aac",
        "-b:a",
        "128k",
        path.to_str().expect("a UTF-8 temp path"),
    ]);

    path
}

#[test]
fn peaks_land_where_the_sound_is() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let mut decoder = AudioDecoder::open(&make_burst(&scratch, "burst.m4a"), 48000, 2).unwrap();
    let peaks = peaks_builder::build(
        &mut decoder,
        AudioPeaks::DEFAULT_RATE,
        None,
        &CancelToken::new(),
    )
    .unwrap();

    assert_eq!(AudioPeaks::DEFAULT_RATE, peaks.rate());
    assert!(
        (5.5..=6.5).contains(&peaks.duration_seconds()),
        "duration was {}",
        peaks.duration_seconds()
    );

    // Loud inside the burst, quiet either side. AAC rings a little at the edges, so the
    // samples are taken well inside each region rather than on the boundaries.
    let at = |seconds: f64| peaks.envelope_at(peaks.bucket_of(seconds) as i64);

    assert!(
        at(3.0) > 1.0,
        "the burst should be loud, was {:.3}",
        at(3.0)
    );
    assert!(
        at(1.0) < 0.1,
        "before the burst should be quiet, was {:.3}",
        at(1.0)
    );
    assert!(
        at(5.0) < 0.1,
        "after the burst should be quiet, was {:.3}",
        at(5.0)
    );
}

#[test]
fn the_decoder_resamples_to_the_rate_and_channel_count_it_was_asked_for() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    // The file is 48 kHz; ask for 44.1 kHz mono and count what comes out.
    let mut decoder = AudioDecoder::open(&make_burst(&scratch, "rate.m4a"), 44100, 1).unwrap();

    assert_eq!(44100, decoder.sample_rate());
    assert_eq!(1, decoder.channels());

    let mut buffer = vec![0f32; 4096];
    let mut frames = 0usize;

    loop {
        let read = decoder.read(&mut buffer).unwrap();
        if read == 0 {
            break;
        }
        frames += read;
    }

    // Six seconds at 44.1 kHz, allowing for the encoder's priming samples.
    assert!(
        (44100.0 * 5.5..=44100.0 * 6.5).contains(&(frames as f64)),
        "frames was {frames}"
    );
}

#[test]
fn seeking_lands_on_the_second_it_was_given() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let mut decoder = AudioDecoder::open(&make_burst(&scratch, "seek.m4a"), 48000, 2).unwrap();

    assert!(
        loudness(&mut decoder, 3.0) > 0.3,
        "inside the burst should be loud"
    );
    assert!(
        loudness(&mut decoder, 0.5) < 0.05,
        "before the burst should be quiet"
    );

    // Seeking backwards then forwards again exercises the flush, which is where a decoder
    // most often starts returning stale samples.
    assert!(
        loudness(&mut decoder, 3.5) > 0.3,
        "inside the burst again should be loud"
    );
    assert!(
        loudness(&mut decoder, 5.0) < 0.05,
        "after the burst should be quiet"
    );
}

#[test]
fn a_built_envelope_is_cached_and_reloaded_unchanged() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let path = make_burst(&scratch, "cached.m4a");
    let key = "test-content-key";
    let cache = AudioPeaksCache::in_directory(&scratch.cache());

    let built = cache
        .get_or_build(&path, key, 48000, None, &CancelToken::new())
        .unwrap()
        .expect("the burst has audio");
    assert!(cache.is_built(key));

    let loaded = cache.try_load(key).expect("the saved envelope loads");

    assert_eq!(built.rate(), loaded.rate());
    assert_eq!(built.min(), loaded.min());
    assert_eq!(built.max(), loaded.max());
}

#[test]
fn a_file_with_no_audio_yields_no_envelope_rather_than_throwing() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let silent = scratch.path("silent.mp4");
    scratch.ffmpeg(&[
        "-hide_banner",
        "-y",
        "-nostdin",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=160x120:rate=30:duration=1",
        "-c:v",
        "libopenh264",
        "-b:v",
        "500k",
        "-pix_fmt",
        "yuv420p",
        silent.to_str().expect("a UTF-8 temp path"),
    ]);

    assert!(!AudioDecoder::has_audio_stream(&silent));

    let cache = AudioPeaksCache::in_directory(&scratch.cache());
    let result = cache
        .get_or_build(&silent, "silent-key", 48000, None, &CancelToken::new())
        .unwrap();
    assert!(result.is_none());
}

#[test]
fn a_truncated_cache_file_is_ignored_rather_than_loaded() {
    let directory = tempfile::tempdir().unwrap();
    let cache = AudioPeaksCache::in_directory(directory.path());
    let key = "truncated-key";

    cache
        .save(key, &AudioPeaks::new(100, vec![0.0; 50], vec![0.0; 50]))
        .unwrap();

    let path = cache.path_for(key);
    let bytes = fs::read(&path).unwrap();
    fs::write(&path, &bytes[..bytes.len() - 8]).unwrap();

    assert!(cache.try_load(key).is_none());
}

/// Mean absolute level of a tenth of a second starting at `at`.
fn loudness(decoder: &mut AudioDecoder, at: f64) -> f64 {
    decoder.seek_to(at).unwrap();

    let frames = (decoder.sample_rate() / 10) as usize;
    let channels = decoder.channels() as usize;
    let mut buffer = vec![0f32; frames * channels];
    let read = decoder.read(&mut buffer).unwrap();

    if read == 0 {
        return 0.0;
    }

    let samples = read * channels;
    let total: f64 = buffer[..samples].iter().map(|s| f64::from(s.abs())).sum();

    total / samples as f64
}
