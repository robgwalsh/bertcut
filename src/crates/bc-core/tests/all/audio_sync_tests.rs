//! The correlation, tested on synthesised envelopes with no ffmpeg and no window.
//!
//! Every offset here is planted, so these tests say whether the algorithm finds a known
//! answer rather than whether two particular recordings happen to line up. The case that
//! matters most is `the_clip_matching_itself_is_refused_when_it_is_excluded` — the driving
//! use case has one file holding both angles, and the reference window matching its own
//! position is a perfect score that means nothing.

use bc_core::audio::sync::{self, DEFAULT_TAKE};
use bc_core::audio::{AudioPeaks, SyncRequest};

const RATE: usize = AudioPeaks::DEFAULT_RATE as usize;

const ANGLE_SECONDS: f64 = 6.0;

/// A small deterministic generator, in [0, 1). The C# `System.Random` has no Rust twin and
/// these tests only need *some* fixed sequence per seed.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(1));
        r.next();
        r
    }

    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn close(expected: f64, actual: f64, places: i32) {
    let tolerance = 0.5 * 10f64.powi(-places);
    assert!(
        (expected - actual).abs() <= tolerance,
        "expected {expected}, was {actual}"
    );
}

#[test]
fn an_offset_between_two_recordings_is_recovered() {
    let event = envelope(1, 6 * RATE);

    // The same event, sitting 12.5 s into a different camera's recording.
    let mut camera = silence(30 * RATE);
    place(&mut camera, (12.5 * RATE as f64) as usize, &event);

    let reference = peaks(&pad(&event, 0, 6 * RATE));
    let candidate = peaks(&camera);
    let request = SyncRequest::new(&reference, 0.0, 6.0, &candidate);

    let found = sync::find_offsets(&request, 1);
    assert_eq!(1, found.len());
    let best = found[0];

    close(12.5, best.offset_seconds, 1);
    assert!(
        best.confidence > 0.9,
        "confidence was {:.3}",
        best.confidence
    );
}

/// This documents the trap rather than the feature: with no exclusion the top answer is
/// the reference window's own position, which is a perfect match and a useless one. If
/// this test ever starts failing, the exclusion in the test below has stopped being
/// necessary and both should be revisited together.
#[test]
fn a_clip_matching_itself_outscores_the_real_second_angle() {
    let (file, angle_one, angle_two) = two_angles();

    let p = peaks(&file);
    let request = SyncRequest::new(&p, angle_one, ANGLE_SECONDS, &p);

    let best = sync::find_offsets(&request, DEFAULT_TAKE)[0];

    close(angle_one, best.offset_seconds, 1);
    assert!((angle_two - best.offset_seconds).abs() >= 0.05);
}

#[test]
fn the_clip_matching_itself_is_refused_when_it_is_excluded() {
    let (file, angle_one, angle_two) = two_angles();

    let p = peaks(&file);
    let mut request = SyncRequest::new(&p, angle_one, ANGLE_SECONDS, &p);
    request.exclude = Some((angle_one, angle_one + ANGLE_SECONDS));

    let best = sync::find_offsets(&request, DEFAULT_TAKE)[0];

    close(angle_two, best.offset_seconds, 1);
    assert!(
        best.confidence > 0.6,
        "confidence was {:.3}",
        best.confidence
    );
}

#[test]
fn a_quieter_and_noisier_second_angle_still_matches() {
    let event = envelope(3, 5 * RATE);

    let mut camera = silence(20 * RATE);

    // Half the level, a DC offset from a different room, and noise at 40% of the event's
    // own deviation. The coefficient is invariant to the first two by construction; the
    // third is the only part that actually degrades it.
    let mut muffled: Vec<f32> = event
        .iter()
        .map(|&v| (f64::from(v) * 0.5 + 0.2) as f32)
        .collect();
    add_noise(&mut muffled, 0.4, 99);

    place(&mut camera, 7 * RATE, &muffled);

    let reference = peaks(&event);
    let candidate = peaks(&camera);
    let request = SyncRequest::new(&reference, 0.0, 5.0, &candidate);

    let best = sync::find_offsets(&request, 1)[0];

    close(7.0, best.offset_seconds, 1);
    assert!(
        best.confidence > 0.7,
        "confidence was {:.3}",
        best.confidence
    );
}

#[test]
fn unrelated_audio_produces_a_confidence_the_caller_can_refuse() {
    let reference = peaks(&envelope(11, 5 * RATE));
    let candidate = peaks(&envelope(12, 40 * RATE));
    let request = SyncRequest::new(&reference, 0.0, 5.0, &candidate);

    let best = sync::find_offsets(&request, 1)[0];

    // Well under the 0.6 the editor treats as a match — the point is the separation from
    // the >0.9 a genuine one scores, not this exact number.
    assert!(
        best.confidence < 0.5,
        "confidence was {:.3}",
        best.confidence
    );
}

#[test]
fn equally_good_offsets_break_toward_where_the_clip_already_sits() {
    let event = envelope(5, 3 * RATE);

    // The identical event twice, so both offsets correlate exactly as well.
    let mut file = silence(30 * RATE);
    place(&mut file, 5 * RATE, &event);
    place(&mut file, 20 * RATE, &event);

    let reference = peaks(&event);
    let candidate = peaks(&file);

    let mut near5_request = SyncRequest::new(&reference, 0.0, 3.0, &candidate);
    near5_request.prefer_near = Some(6.0);
    let near5 = sync::find_offsets(&near5_request, DEFAULT_TAKE)[0];

    let mut near20_request = SyncRequest::new(&reference, 0.0, 3.0, &candidate);
    near20_request.prefer_near = Some(19.0);
    let near20 = sync::find_offsets(&near20_request, DEFAULT_TAKE)[0];

    close(5.0, near5.offset_seconds, 1);
    close(20.0, near20.offset_seconds, 1);
}

#[test]
fn distinct_offsets_are_returned_rather_than_one_ridge_reported_five_times() {
    let event = envelope(8, 4 * RATE);

    let mut file = silence(40 * RATE);
    place(&mut file, 3 * RATE, &event);
    place(&mut file, 25 * RATE, &event);

    let reference = peaks(&event);
    let candidate = peaks(&file);
    let results = sync::find_offsets(&SyncRequest::new(&reference, 0.0, 4.0, &candidate), 4);

    assert!(
        results.len() >= 2,
        "expected at least two peaks, got {}",
        results.len()
    );

    let offsets: Vec<f64> = results.iter().map(|r| r.offset_seconds).collect();
    assert!(offsets.iter().any(|o| (o - 3.0).abs() < 0.2));
    assert!(offsets.iter().any(|o| (o - 25.0).abs() < 0.2));
}

#[test]
fn a_candidate_shorter_than_the_reference_window_yields_nothing() {
    let reference = peaks(&envelope(2, 10 * RATE));
    let candidate = peaks(&silence(2 * RATE));
    let request = SyncRequest::new(&reference, 0.0, 10.0, &candidate);

    assert!(sync::find_offsets(&request, DEFAULT_TAKE).is_empty());
}

#[test]
fn silence_yields_nothing_rather_than_an_arbitrary_offset() {
    let reference = peaks(&silence(5 * RATE));
    let candidate = peaks(&envelope(4, 30 * RATE));
    let request = SyncRequest::new(&reference, 0.0, 5.0, &candidate);

    assert!(sync::find_offsets(&request, DEFAULT_TAKE).is_empty());
}

#[test]
#[should_panic(expected = "bucket rate")]
fn mismatched_bucket_rates_are_rejected() {
    let reference = AudioPeaks::new(100, vec![0.0; 100], vec![0.0; 100]);
    let candidate = AudioPeaks::new(50, vec![0.0; 500], vec![0.0; 500]);
    let request = SyncRequest::new(&reference, 0.0, 1.0, &candidate);

    sync::find_offsets(&request, DEFAULT_TAKE);
}

// ---- fixtures -----------------------------------------------------------------

/// One recording holding the same event twice — the shape the driving use case has.
fn two_angles() -> (Vec<f32>, f64, f64) {
    const ONE: f64 = 4.0;
    const TWO: f64 = 26.0;

    let event = envelope(42, (ANGLE_SECONDS * RATE as f64) as usize);

    // The second angle is the same event heard from somewhere else: quieter, with its
    // own noise, which is what stops this being a trivially exact match.
    let mut second: Vec<f32> = event.iter().map(|&v| v * 0.7).collect();
    add_noise(&mut second, 0.35, 43);

    let mut file = silence(40 * RATE);
    place(&mut file, (ONE * RATE as f64) as usize, &event);
    place(&mut file, (TWO * RATE as f64) as usize, &second);

    (file, ONE, TWO)
}

/// A plausible loudness curve: a smoothed random walk, so it has the slow structure real
/// audio has and never repeats itself inside a clip.
///
/// A periodic envelope would autocorrelate to many equally good peaks and make every
/// assertion here meaningless, which is the same reason the harness's synthesised clip
/// uses an aperiodic modulation.
fn envelope(seed: u64, buckets: usize) -> Vec<f32> {
    let mut random = Rng::new(seed);
    let raw: Vec<f32> = (0..buckets).map(|_| random.next() as f32).collect();

    const WINDOW: i64 = 5;

    (0..buckets as i64)
        .map(|i| {
            let mut sum = 0f32;
            let mut count = 0;

            for k in -WINDOW..=WINDOW {
                let j = i + k;
                if j < 0 || j >= buckets as i64 {
                    continue;
                }
                sum += raw[j as usize];
                count += 1;
            }

            sum / count as f32
        })
        .collect()
}

fn silence(buckets: usize) -> Vec<f32> {
    vec![0.0; buckets]
}

/// Adds white noise scaled to a fraction of the signal's own standard deviation.
///
/// Scaled rather than absolute, so "40% noise" means 40% of what there is to hear. An
/// absolute amplitude looks reasonable and can easily be several times the deviation of
/// a smooth envelope, which turns a robustness test into a test that the algorithm can
/// find a signal buried under louder noise — a different and much harder question.
fn add_noise(signal: &mut [f32], relative_to_deviation: f64, seed: u64) {
    let mut sum = 0f64;
    let mut squares = 0f64;

    for &value in signal.iter() {
        sum += f64::from(value);
        squares += f64::from(value) * f64::from(value);
    }

    let count = signal.len() as f64;
    let mean = sum / count;
    let deviation = (squares / count - mean * mean).max(0.0).sqrt();

    // Uniform noise on [-a, a] has deviation a/sqrt(3).
    let amplitude = deviation * relative_to_deviation * 3f64.sqrt();

    let mut random = Rng::new(seed);
    for value in signal.iter_mut() {
        *value += ((random.next() - 0.5) * 2.0 * amplitude) as f32;
    }
}

fn place(target: &mut [f32], at: usize, what: &[f32]) {
    for (i, &value) in what.iter().enumerate() {
        if at + i >= target.len() {
            break;
        }
        target[at + i] = value;
    }
}

fn pad(values: &[f32], before: usize, total: usize) -> Vec<f32> {
    let mut padded = vec![0.0; total];
    place(&mut padded, before, values);
    padded
}

/// Wraps an envelope as symmetric min/max peaks, the way a real source reads.
fn peaks(envelope: &[f32]) -> AudioPeaks {
    let min = envelope.iter().map(|v| -v / 2.0).collect();
    let max = envelope.iter().map(|v| v / 2.0).collect();

    AudioPeaks::new(AudioPeaks::DEFAULT_RATE, min, max)
}
