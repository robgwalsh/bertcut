//! The driving use case, end to end: one recording holding the same event from two angles,
//! and an overlay of the second angle snapped onto the first by its sound.
//!
//! `AudioSyncTests` proves the correlation on planted offsets and `AudioPeaksTests` proves
//! the decode; this proves they compose — through a real file, a real probe, the real
//! timestamp table, and the same `overlay_sync::solve` the editor calls.

use std::collections::HashMap;
use std::sync::Arc;

use bc_core::audio::sync::find_offsets;
use bc_core::audio::{AudioPeaks, SyncRequest};
use bc_core::edits::timeline_edits;
use bc_core::media::SourceIndex;
use bc_core::model::{OutputFormat, Project};
use bc_core::time::{FrameRange, Rational};
use bc_media::CancelToken;
use bc_media::audio::overlay_sync::{
    self, MINIMUM_CONFIDENCE, SyncFailure, SyncOutcome, TimelineSyncOutcome,
};
use bc_media::audio::{AudioPeaksCache, TimelineAudioReader, peaks_builder};
use bc_media::decode::AudioDecoder;

use crate::support::Scratch;

const FPS: i32 = 30;
const SAMPLE_RATE: i32 = 48000;
const ANGLE_SECONDS: i32 = 6;

/// How long each of the two cameras rolls for.
const CAMERA_SECONDS: i32 = 12;

/// How much later the second camera started recording.
const CAMERA_OFFSET_SECONDS: i32 = 4;

type Indices = HashMap<i32, Arc<SourceIndex>>;

/// .NET's seeded `System.Random`, reproduced so the fixtures are the same samples the C#
/// tests' thresholds were measured on.
struct DotnetRandom {
    seed_array: [i32; 56],
    inext: usize,
    inextp: usize,
}

impl DotnetRandom {
    fn new(seed: i32) -> Self {
        let mut array = [0i32; 56];
        let subtraction = if seed == i32::MIN {
            i32::MAX
        } else {
            seed.abs()
        };
        let mut mj = 161_803_398 - subtraction;
        array[55] = mj;
        let mut mk = 1i32;

        for i in 1..55usize {
            let ii = (21 * i) % 55;
            array[ii] = mk;
            mk = mj.wrapping_sub(mk);
            if mk < 0 {
                mk = mk.wrapping_add(i32::MAX);
            }
            mj = array[ii];
        }

        for _ in 1..5 {
            for i in 1..56usize {
                array[i] = array[i].wrapping_sub(array[1 + (i + 30) % 55]);
                if array[i] < 0 {
                    array[i] = array[i].wrapping_add(i32::MAX);
                }
            }
        }

        Self {
            seed_array: array,
            inext: 0,
            inextp: 21,
        }
    }

    fn internal_sample(&mut self) -> i32 {
        self.inext += 1;
        if self.inext >= 56 {
            self.inext = 1;
        }
        self.inextp += 1;
        if self.inextp >= 56 {
            self.inextp = 1;
        }

        let mut value = self.seed_array[self.inext].wrapping_sub(self.seed_array[self.inextp]);
        if value == i32::MAX {
            value -= 1;
        }
        if value < 0 {
            value = value.wrapping_add(i32::MAX);
        }

        self.seed_array[self.inext] = value;
        value
    }

    fn next_double(&mut self) -> f64 {
        f64::from(self.internal_sample()) * (1.0 / f64::from(i32::MAX))
    }
}

fn output() -> OutputFormat {
    OutputFormat {
        width: 320,
        height: 240,
        frame_rate: Rational::from_int(FPS),
        sample_rate: SAMPLE_RATE,
    }
}

fn path_str(path: &std::path::Path) -> &str {
    path.to_str().expect("a UTF-8 temp path")
}

fn peaks_of(
    scratch: &Scratch,
    project: &Arc<Project>,
) -> impl Fn(i32) -> Option<Arc<AudioPeaks>> + use<> {
    let cache = AudioPeaksCache::in_directory(&scratch.cache());
    let project = project.clone();

    move |id| {
        let source = project.find_source(id)?;
        cache
            .get_or_build(
                std::path::Path::new(&source.path),
                &source.content_key,
                SAMPLE_RATE,
                None,
                &CancelToken::new(),
            )
            .unwrap()
            .map(Arc::new)
    }
}

/// Builds a project over one file holding the same event twice.
fn two_angle_project(scratch: &Scratch, name: &str) -> (Arc<Project>, Indices) {
    let path = make_two_angle_clip(scratch, name);
    let probe = scratch.probe(&path);

    assert!(
        probe.media.has_audio,
        "the fixture should have an audio track"
    );

    let project =
        timeline_edits::import_source(&Arc::new(Project::empty(output())), probe.media, true);

    (project, HashMap::from([(1, probe.index)]))
}

/// Twelve seconds of video over an audio track that plays one event, then plays it again
/// quieter and noisier — a second camera's take of the same thing.
fn make_two_angle_clip(scratch: &Scratch, name: &str) -> std::path::PathBuf {
    let stem = name.trim_end_matches(".mp4");
    let wav = scratch.path(&format!("{stem}.wav"));
    write_two_angle_wav(&wav);

    let path = scratch.path(name);
    let video = format!(
        "testsrc2=size=320x240:rate={FPS}:duration={}",
        ANGLE_SECONDS * 2
    );

    scratch.ffmpeg(&[
        "-hide_banner",
        "-y",
        "-nostdin",
        "-f",
        "lavfi",
        "-i",
        &video,
        "-i",
        path_str(&wav),
        "-c:v",
        "libopenh264",
        "-b:v",
        "1M",
        "-g",
        "30",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-b:a",
        "128k",
        "-fps_mode",
        "cfr",
        "-r",
        &FPS.to_string(),
        "-shortest",
        path_str(&path),
    ]);

    path
}

/// Writes the fixture's audio: a 440 Hz carrier under an aperiodic amplitude envelope,
/// then the same envelope again at 60% with its own noise.
///
/// Generated here rather than with a lavfi expression so the envelope is exactly
/// reproducible and provably aperiodic. A repeating envelope would correlate equally
/// well at many offsets and every assertion above would be meaningless.
fn write_two_angle_wav(path: &std::path::Path) {
    let per_angle = (ANGLE_SECONDS * SAMPLE_RATE) as usize;
    let envelope = smooth_envelope(20260815, per_angle);

    let mut noise = DotnetRandom::new(4242);
    let mut samples = vec![0i16; per_angle * 2];

    for i in 0..per_angle {
        let carrier =
            (2.0 * std::f64::consts::PI * 440.0 * i as f64 / f64::from(SAMPLE_RATE)).sin();

        samples[i] = to_pcm(envelope[i] * carrier * 0.8);

        // The second angle: quieter, and with hiss of its own, so this is a match on the
        // shape of the sound rather than on identical samples.
        let second = (envelope[i] * carrier * 0.48) + ((noise.next_double() - 0.5) * 0.06);
        samples[per_angle + i] = to_pcm(second);
    }

    write_wav(path, &samples);
}

/// A slowly varying loudness curve that never repeats inside the clip.
fn smooth_envelope(seed: i32, samples: usize) -> Vec<f64> {
    // Control points a tenth of a second apart, linearly interpolated — enough structure
    // for correlation to lock onto, without step changes that would ring through AAC.
    let per_point = (SAMPLE_RATE / 10) as usize;

    let mut random = DotnetRandom::new(seed);
    let points: Vec<f64> = (0..(samples / per_point) + 2)
        .map(|_| 0.15 + (random.next_double() * 0.85))
        .collect();

    (0..samples)
        .map(|i| {
            let index = i / per_point;
            let t = (i % per_point) as f64 / per_point as f64;
            points[index] + ((points[index + 1] - points[index]) * t)
        })
        .collect()
}

fn to_pcm(value: f64) -> i16 {
    (value * f64::from(i16::MAX)).clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
}

fn write_wav(path: &std::path::Path, samples: &[i16]) {
    let data_bytes = (samples.len() * 2) as i32;
    let mut bytes = Vec::with_capacity(44 + samples.len() * 2);

    bytes.extend(b"RIFF");
    bytes.extend((36 + data_bytes).to_le_bytes());
    bytes.extend(b"WAVE");
    bytes.extend(b"fmt ");
    bytes.extend(16i32.to_le_bytes()); // PCM header length
    bytes.extend(1i16.to_le_bytes()); // PCM
    bytes.extend(1i16.to_le_bytes()); // mono
    bytes.extend(SAMPLE_RATE.to_le_bytes());
    bytes.extend((SAMPLE_RATE * 2).to_le_bytes()); // byte rate
    bytes.extend(2i16.to_le_bytes()); // block align
    bytes.extend(16i16.to_le_bytes()); // bits per sample
    bytes.extend(b"data");
    bytes.extend(data_bytes.to_le_bytes());

    for sample in samples {
        bytes.extend(sample.to_le_bytes());
    }

    std::fs::write(path, bytes).expect("the WAV should be written");
}

fn mean_level(buffer: &[f32], count: usize) -> f64 {
    let total: f64 = buffer[..count].iter().map(|s| f64::from(s.abs())).sum();
    if count == 0 {
        0.0
    } else {
        total / count as f64
    }
}

/// Builds a project over two cameras' recordings of one event.
///
/// The near camera is the base track; the far one is imported as a source to overlay from
/// rather than as another stretch of the programme, which is what `append_to_base: false`
/// says.
fn two_camera_project(scratch: &Scratch, name_a: &str, name_b: &str) -> (Arc<Project>, Indices) {
    let (path_a, path_b) = make_two_camera_clips(scratch, name_a, name_b);

    let prober = scratch.prober();
    let a = prober.probe(&path_a).expect("the fixture should probe");
    let b = prober.probe(&path_b).expect("the fixture should probe");

    assert!(
        a.media.has_audio && b.media.has_audio,
        "both fixtures should have audio"
    );

    let project = timeline_edits::import_source(&Arc::new(Project::empty(output())), a.media, true);
    let project = timeline_edits::import_source(&project, b.media, false);

    (project, HashMap::from([(1, a.index), (2, b.index)]))
}

/// One event, recorded by two cameras standing in different places and started
/// `CAMERA_OFFSET_SECONDS` apart.
fn make_two_camera_clips(
    scratch: &Scratch,
    name_a: &str,
    name_b: &str,
) -> (std::path::PathBuf, std::path::PathBuf) {
    let world = world_event();

    let wav_a = scratch.path(&format!("{}.wav", name_a.trim_end_matches(".mp4")));
    let wav_b = scratch.path(&format!("{}.wav", name_b.trim_end_matches(".mp4")));

    write_wav(&wav_a, &near_camera(&world));
    write_wav(
        &wav_b,
        &far_camera(&world, (CAMERA_OFFSET_SECONDS * SAMPLE_RATE) as usize),
    );

    // The far camera is also recording at a lower audio quality, which is ordinary and
    // which matters here: a perceptual codec is built to keep what the ear hears as
    // loudness and to spend its bits nowhere else, so it preserves what the coarse pass
    // measures and is free to rewrite what a 1 ms bucket measures.
    (
        encode_clip(scratch, name_a, &wav_a, CAMERA_SECONDS, "128k"),
        encode_clip(scratch, name_b, &wav_b, CAMERA_SECONDS, "40k"),
    )
}

/// The sound in the room, before either camera hears it.
///
/// Broadband on purpose. A single tone passes through a room almost unchanged — every
/// reflection only shifts its phase — so two cameras would still see near enough the same
/// waveform and this fixture would prove nothing. A spread of inharmonic partials under a
/// wash of noise is what a room actually colours differently from two places, and that
/// difference is the whole point of the fixture.
fn world_event() -> Vec<f64> {
    let seconds = CAMERA_SECONDS + CAMERA_OFFSET_SECONDS;
    let count = (seconds * SAMPLE_RATE) as usize;

    let envelope = smooth_envelope(20260828, count);
    let mut random = DotnetRandom::new(1234);
    let tau = 2.0 * std::f64::consts::PI;

    (0..count)
        .map(|i| {
            let t = i as f64 / f64::from(SAMPLE_RATE);

            let content = (f64::sin(tau * 190.0 * t) * 0.30)
                + (f64::sin(tau * 437.0 * t) * 0.28)
                + (f64::sin(tau * 921.0 * t) * 0.22)
                + (f64::sin(tau * 1613.0 * t) * 0.16)
                + ((random.next_double() - 0.5) * 0.9);

            envelope[i] * content * 0.7
        })
        .collect()
}

/// The camera in the room: close, clean, one short reflection.
fn near_camera(world: &[f64]) -> Vec<i16> {
    let reflection = (SAMPLE_RATE * 13 / 1000) as usize;

    let mut hiss = DotnetRandom::new(77);
    let length = (CAMERA_SECONDS * SAMPLE_RATE) as usize;

    (0..length)
        .map(|i| {
            let wet = world[i]
                + if i >= reflection {
                    world[i - reflection] * 0.25
                } else {
                    0.0
                };
            to_pcm((wet * 0.85) + ((hiss.next_double() - 0.5) * 0.008))
        })
        .collect()
}

/// The camera across the room: a longer reverb, a duller microphone, its own noise floor
/// and its own automatic gain.
///
/// Every one of those is something a normalised correlation cannot simply divide out. The
/// reverb and the low-pass rewrite the waveform inside a bucket, which is what a fine pass
/// compares; the automatic gain rides the level up and down over seconds, which is what a
/// long window compares. Only the shape of the loudness in between survives both.
fn far_camera(world: &[f64], start: usize) -> Vec<i16> {
    // A room, as a handful of reflections. The early cluster is what matters: arriving
    // within a few milliseconds of the direct sound, it rewrites the waveform inside a
    // 1 ms bucket while leaving the loudness over 10 ms very nearly alone. That gap is
    // the whole difference between the two passes, and it is what a second camera
    // standing across a room really does to a sound.
    let rate = SAMPLE_RATE as usize;
    let room: [(usize, f64); 6] = [
        (rate * 3 / 1000, 0.55),
        (rate * 5 / 1000, 0.48),
        (rate * 8 / 1000, 0.40),
        (rate * 11 / 1000, 0.34),
        (rate * 31 / 1000, 0.26),
        (rate * 57 / 1000, 0.18),
    ];

    let length = (CAMERA_SECONDS * SAMPLE_RATE) as usize;
    let mut hiss = DotnetRandom::new(99);
    let gain = slow_gain(5150, length);
    let mut low = 0.0f64;

    (0..length)
        .map(|i| {
            let n = start + i;

            let mut wet = world[n];
            for &(delay, level) in &room {
                if n >= delay {
                    wet += world[n - delay] * level;
                }
            }

            // One pole, about 600 Hz — a duller microphone than the one in the room.
            low += 0.08 * (wet - low);

            to_pcm((low * 0.42 * gain[i]) + ((hiss.next_double() - 0.5) * 0.06))
        })
        .collect()
}

/// A camera's automatic gain: a level that wanders over seconds, not over frames.
fn slow_gain(seed: i32, samples: usize) -> Vec<f64> {
    let per_point = (SAMPLE_RATE * 3 / 2) as usize;

    let mut random = DotnetRandom::new(seed);
    let points: Vec<f64> = (0..(samples / per_point) + 2)
        .map(|_| 0.65 + (random.next_double() * 0.7))
        .collect();

    (0..samples)
        .map(|i| {
            let index = i / per_point;
            let t = (i % per_point) as f64 / per_point as f64;
            points[index] + ((points[index + 1] - points[index]) * t)
        })
        .collect()
}

/// Correlates decoded audio at one resolution, around an alignment already known to be
/// right — so what it returns is how well that resolution can see a match, not whether
/// there is one.
fn confidence_at(
    reference_path: &std::path::Path,
    candidate_path: &std::path::Path,
    reference_start: f64,
    length: f64,
    answer: f64,
    rate: i32,
) -> f64 {
    let mut reference = AudioDecoder::open(reference_path, SAMPLE_RATE, 2).unwrap();
    let mut candidate = AudioDecoder::open(candidate_path, SAMPLE_RATE, 2).unwrap();

    let pattern =
        peaks_builder::build_range(&mut reference, reference_start, length, rate).unwrap();

    let search_start = (answer - 0.5).max(0.0);
    let signal =
        peaks_builder::build_range(&mut candidate, search_start, length + 1.0, rate).unwrap();

    let found = find_offsets(&SyncRequest::new(&pattern, 0.0, length, &signal), 1);

    found.first().map_or(0.0, |f| f.confidence)
}

/// Muxes one of the fixture's WAVs under a test pattern.
fn encode_clip(
    scratch: &Scratch,
    name: &str,
    wav: &std::path::Path,
    seconds: i32,
    audio_bitrate: &str,
) -> std::path::PathBuf {
    let path = scratch.path(name);
    let video = format!("testsrc2=size=320x240:rate={FPS}:duration={seconds}");

    scratch.ffmpeg(&[
        "-hide_banner",
        "-y",
        "-nostdin",
        "-f",
        "lavfi",
        "-i",
        &video,
        "-i",
        path_str(wav),
        "-c:v",
        "libopenh264",
        "-b:v",
        "1M",
        "-g",
        "30",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-b:a",
        audio_bitrate,
        "-fps_mode",
        "cfr",
        "-r",
        &FPS.to_string(),
        "-shortest",
        path_str(&path),
    ]);

    path
}

#[test]
fn an_overlay_of_the_second_angle_snaps_onto_the_first() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let (project, indices) = two_angle_project(&scratch, "angles.mp4");
    let peaks = peaks_of(&scratch, &project);

    // Overlay a slice of the timeline that sits inside the first angle, taking its
    // content from the same file — which is where the identity trap lives.
    let range = FrameRange::new(15, 165);
    let wrong_start = 0;

    let outcome = overlay_sync::solve(
        &project,
        range,
        1,
        wrong_start,
        &|id| indices[&id].clone(),
        &peaks,
    );

    assert!(outcome.succeeded(), "sync failed: {:?}", outcome.failure);

    // Frame 15 of the first angle is 0.5 s in; the same instant of the second angle is
    // 6.5 s in, which is frame 195.
    assert!(
        (195 - 1..=195 + 1).contains(&outcome.source_start_frame),
        "source start was {}",
        outcome.source_start_frame
    );
    assert!(
        outcome.confidence > MINIMUM_CONFIDENCE,
        "confidence was {:.3}",
        outcome.confidence
    );
}

#[test]
fn syncing_an_already_synced_overlay_leaves_it_where_it_is() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let (project, indices) = two_angle_project(&scratch, "idempotent.mp4");
    let peaks = peaks_of(&scratch, &project);
    let range = FrameRange::new(15, 165);

    let first = overlay_sync::solve(&project, range, 1, 0, &|id| indices[&id].clone(), &peaks);

    assert!(first.succeeded(), "first sync failed: {:?}", first.failure);

    let second = overlay_sync::solve(
        &project,
        range,
        1,
        first.source_start_frame,
        &|id| indices[&id].clone(),
        &peaks,
    );

    assert!(
        second.succeeded(),
        "second sync failed: {:?}",
        second.failure
    );
    assert_eq!(first.source_start_frame, second.source_start_frame);
}

#[test]
fn a_range_too_short_to_identify_a_moment_is_refused() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let (project, indices) = two_angle_project(&scratch, "short.mp4");
    let peaks = peaks_of(&scratch, &project);

    let outcome = overlay_sync::solve(
        &project,
        FrameRange::new(15, 25),
        1,
        0,
        &|id| indices[&id].clone(),
        &peaks,
    );

    assert!(!outcome.succeeded());
    assert_eq!(SyncFailure::RangeTooShort, outcome.failure);
}

#[test]
fn a_source_with_no_audio_is_reported_rather_than_guessed_at() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let path = scratch.path("silent.mp4");
    let video = format!("testsrc2=size=320x240:rate={FPS}:duration=6");

    scratch.ffmpeg(&[
        "-hide_banner",
        "-y",
        "-nostdin",
        "-f",
        "lavfi",
        "-i",
        &video,
        "-c:v",
        "libopenh264",
        "-b:v",
        "1M",
        "-g",
        "30",
        "-pix_fmt",
        "yuv420p",
        "-fps_mode",
        "cfr",
        "-r",
        &FPS.to_string(),
        path_str(&path),
    ]);

    let probe = scratch.probe(&path);
    let project =
        timeline_edits::import_source(&Arc::new(Project::empty(output())), probe.media, true);

    let index = probe.index;
    let outcome = overlay_sync::solve(
        &project,
        FrameRange::new(0, 100),
        1,
        0,
        &|_| index.clone(),
        &|_| None,
    );

    assert!(!outcome.succeeded());
    assert_eq!(SyncFailure::NoAudio, outcome.failure);
}

#[test]
fn the_timeline_reader_plays_the_cut_timeline_and_not_the_source() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let (project, indices) = two_angle_project(&scratch, "reader.mp4");

    // Drop the first angle. Timeline frame 0 must now be the second angle's audio, which
    // is the same test the preview compositor makes for pixels.
    let cut =
        timeline_edits::ripple_delete(&project, FrameRange::new(0, i64::from(ANGLE_SECONDS * FPS)));

    let mut reader = TimelineAudioReader::new(cut, Box::new(move |id| indices[&id].clone()));
    reader.seek_to_frame(0).unwrap();
    assert_eq!(0, reader.position_frames());

    let frames = (SAMPLE_RATE / 2) as usize;
    let channels = reader.channels() as usize;
    let mut buffer = vec![0f32; frames * channels];
    let read = reader.read(&mut buffer).unwrap();

    assert!(read > 0, "the reader produced no audio");

    // The second angle is the quieter one, and the first half second of the first angle
    // is loud, so a level well under the original proves the cut was honoured.
    let level = mean_level(&buffer, read * channels);
    assert!((0.001..=0.35).contains(&level), "level was {level}");

    // Half a second of audio is half a second of timeline: this is the mapping the
    // playback clock inverts, so it has to hold exactly.
    assert_eq!(i64::from(FPS / 2), reader.position_frames());
}

// ---- the other direction: the content is fixed, and the clip is what moves ----

#[test]
fn a_clip_of_the_second_angle_is_placed_over_the_first() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let (project, indices) = two_angle_project(&scratch, "place.mp4");
    let peaks = peaks_of(&scratch, &project);

    // Five seconds of the second angle, taken from source frame 195 — the same instant
    // frame 15 of the first angle shows. Asked for from entirely the wrong place.
    let outcome = overlay_sync::solve_timeline_position(
        &project,
        1,
        195,
        150,
        250,
        &|id| indices[&id].clone(),
        &peaks,
    );

    assert!(
        outcome.succeeded(),
        "placement failed: {:?}",
        outcome.failure
    );

    // The base is uncut, so the timeline frame is the source frame.
    assert!(
        (15 - 2..=15 + 2).contains(&outcome.timeline_start_frame),
        "timeline start was {}",
        outcome.timeline_start_frame
    );
    assert!(
        outcome.confidence > MINIMUM_CONFIDENCE,
        "confidence was {:.3}",
        outcome.confidence
    );
}

#[test]
fn placing_an_already_placed_clip_leaves_it_where_it_is() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let (project, indices) = two_angle_project(&scratch, "place-again.mp4");
    let peaks = peaks_of(&scratch, &project);

    let first = overlay_sync::solve_timeline_position(
        &project,
        1,
        195,
        150,
        250,
        &|id| indices[&id].clone(),
        &peaks,
    );

    assert!(
        first.succeeded(),
        "first placement failed: {:?}",
        first.failure
    );

    let second = overlay_sync::solve_timeline_position(
        &project,
        1,
        195,
        150,
        first.timeline_start_frame,
        &|id| indices[&id].clone(),
        &peaks,
    );

    assert!(
        second.succeeded(),
        "second placement failed: {:?}",
        second.failure
    );
    assert_eq!(first.timeline_start_frame, second.timeline_start_frame);
}

#[test]
fn a_match_on_footage_that_was_cut_away_is_reported_rather_than_rounded() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let (project, indices) = two_angle_project(&scratch, "cut-away.mp4");

    // Ripple the first angle out of the timeline. The second angle's content still matches
    // it in the *file*, but there is nowhere on the timeline left to put the clip — and
    // snapping to the nearest surviving frame would be confidently wrong by six seconds.
    let cut =
        timeline_edits::ripple_delete(&project, FrameRange::new(0, i64::from(ANGLE_SECONDS * FPS)));
    let peaks = peaks_of(&scratch, &cut);

    let outcome = overlay_sync::solve_timeline_position(
        &cut,
        1,
        195,
        150,
        0,
        &|id| indices[&id].clone(),
        &peaks,
    );

    assert!(!outcome.succeeded());
    assert_eq!(SyncFailure::MatchNotOnTimeline, outcome.failure);
}

/// Two cameras of one event agree about loudness and disagree about waveform.
///
/// This is the measurement the two-pass split rests on, and it is here because it is easy
/// to build a fixture that hides it. The other fixture in this file makes its second angle
/// by scaling the first one's samples, so the two agree at every resolution and a
/// correlation run at 1 ms buckets sails through. A real second camera stands somewhere
/// else: it hears its own room, through its own microphone, riding its own automatic gain.
///
/// So the coarse pass over the 100 Hz envelopes still recognises the event, and correlating
/// near-waveform detail at 1 kHz scores far lower on the very same alignment. Gating on the
/// second number is what used to refuse footage the first number had already identified.
#[test]
fn two_cameras_agree_on_loudness_far_better_than_on_waveform() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let (project, _) = two_camera_project(&scratch, "loud-a.mp4", "loud-b.mp4");

    let near = project.require_source(1);
    let far = project.require_source(2);

    let cache = AudioPeaksCache::in_directory(&scratch.cache());
    let build = |source: &bc_core::model::SourceMedia| {
        cache
            .get_or_build(
                std::path::Path::new(&source.path),
                &source.content_key,
                SAMPLE_RATE,
                None,
                &CancelToken::new(),
            )
            .unwrap()
            .expect("the fixture has audio")
    };
    let near_peaks = build(near);
    let far_peaks = build(far);

    // The same five seconds of the event: six seconds into the near camera, and two into
    // the far one, which started rolling four seconds later.
    let reference_start = 6.0;
    let reference_length = 5.0;
    let answer = reference_start - f64::from(CAMERA_OFFSET_SECONDS);

    let coarse = find_offsets(
        &SyncRequest::new(&near_peaks, reference_start, reference_length, &far_peaks),
        5,
    );

    assert!(!coarse.is_empty());
    assert!(
        (answer - 0.05..=answer + 0.05).contains(&coarse[0].offset_seconds),
        "coarse offset was {}",
        coarse[0].offset_seconds
    );

    let fine = confidence_at(
        std::path::Path::new(&near.path),
        std::path::Path::new(&far.path),
        reference_start,
        4.0,
        answer,
        1000,
    );

    assert!(
        coarse[0].confidence > MINIMUM_CONFIDENCE,
        "the loudness shape survives a second microphone, but scored {:.3}",
        coarse[0].confidence
    );

    assert!(
        fine < coarse[0].confidence - 0.1,
        "waveform detail should be much the weaker signal, but coarse scored {:.3} and fine {:.3}",
        coarse[0].confidence,
        fine
    );
}

/// A clip from a second camera lands on the base track, which is the case this whole
/// feature exists for and the one nothing in this file used to cover.
///
/// Two files, so `same_file` is false, nothing is excluded and every offset in the
/// candidate is admissible — a different path through `overlay_sync` from the
/// one-recording-two-angles tests above.
#[test]
fn an_overlay_from_a_second_camera_snaps_onto_the_base() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let (project, indices) = two_camera_project(&scratch, "cam-a.mp4", "cam-b.mp4");
    let peaks = peaks_of(&scratch, &project);

    // Five seconds of the programme starting six seconds in. The far camera started four
    // seconds later, so the same moment is two seconds into its own recording.
    let range = FrameRange::new(i64::from(6 * FPS), i64::from(11 * FPS));
    let expected = i64::from((6 - CAMERA_OFFSET_SECONDS) * FPS);

    let outcome = overlay_sync::solve(&project, range, 2, 0, &|id| indices[&id].clone(), &peaks);

    assert!(outcome.succeeded(), "sync failed: {:?}", outcome.failure);
    assert!(
        (expected - 1..=expected + 1).contains(&outcome.source_start_frame),
        "source start was {}",
        outcome.source_start_frame
    );
}

/// The field of offers leads with the one that was applied, and the rest are behind it.
///
/// This is the contract the "take it anyway" key rests on. The solver ranks what it found
/// and hands the whole field back, so a caller can apply the best of it without asking
/// again and can walk past it when the best was the wrong one — including on the refusals,
/// where the field is the only thing standing between the user and a flat no.
#[test]
fn the_offers_lead_with_the_one_that_was_applied() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let (project, indices) = two_camera_project(&scratch, "offers-a.mp4", "offers-b.mp4");
    let peaks = peaks_of(&scratch, &project);

    let outcome = overlay_sync::solve(
        &project,
        FrameRange::new(i64::from(6 * FPS), i64::from(11 * FPS)),
        2,
        0,
        &|id| indices[&id].clone(),
        &peaks,
    );

    assert!(outcome.succeeded(), "sync failed: {:?}", outcome.failure);
    assert!(!outcome.matches.is_empty());
    assert_eq!(outcome.source_start_frame, outcome.matches[0].frame);
    assert_eq!(outcome.confidence, outcome.matches[0].confidence);

    // Ranked, so walking down the field only ever gives up confidence.
    for i in 1..outcome.matches.len() {
        assert!(
            outcome.matches[i].confidence <= outcome.matches[i - 1].confidence,
            "offer {i} scored {:.3}, above the one before it",
            outcome.matches[i].confidence
        );
    }
}

/// A default outcome answers an empty field rather than a null one.
///
/// `matches` is backed by a nullable field precisely so that `default` — which a struct can
/// always be made — does not hand a caller a null list to walk.
#[test]
fn a_refusal_carrying_nothing_still_answers_an_empty_field() {
    assert!(SyncOutcome::default().matches.is_empty());
    assert!(TimelineSyncOutcome::default().matches.is_empty());
    assert!(
        SyncOutcome::failed(SyncFailure::NoAudio, Vec::new())
            .matches
            .is_empty()
    );
    assert!(
        TimelineSyncOutcome::failed(SyncFailure::NoAudio, Vec::new())
            .matches
            .is_empty()
    );
}
