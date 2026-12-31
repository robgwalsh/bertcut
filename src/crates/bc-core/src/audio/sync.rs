//! Finds where a stretch of one recording's audio occurs in another's.
//!
//! This is what turns "the same event filmed twice" into an edit. The caller hands over a
//! window of the base track's audio and a whole candidate source, and gets back the offsets
//! at which the candidate contains that same sound, best first.
//!
//! **The identity trap.** The overlay's source is very often the base's source — one
//! recording holding two angles played back to back, which is exactly the case this feature
//! exists for. Correlating the base window against that file finds two strong peaks: the
//! second angle, which is the answer, and the base window matching *itself*, which scores a
//! perfect 1.0 and is useless. Naively taking the highest peak returns the identity match
//! every time, and the feature looks like it silently does nothing.
//! [`SyncRequest::exclude`] is how the caller says which region is the reference's own, and
//! any candidate overlapping it by more than a tenth of the window is discarded before
//! ranking.
//!
//! Correlation is normalised, so a quiet passage and a loud one score comparably and the
//! result is a coefficient the UI can threshold on rather than an arbitrary magnitude. Only
//! full-overlap lags are considered, which keeps the ends of the candidate from scoring
//! highly on a short accidental match.

use super::{AudioPeaks, fft};

/// One place the reference audio could sit inside the candidate source.
///
/// `offset_seconds` is where in the candidate source the reference window begins.
/// `confidence` is the normalised correlation coefficient there, from 0 to 1. Above about
/// 0.6 means the same sound; below about 0.4 usually means the two recordings have nothing
/// in common and the offset is noise dressed up as an answer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SyncCandidate {
    pub offset_seconds: f64,
    pub confidence: f64,
}

/// What to line up, and what not to line it up with.
#[derive(Debug, Clone, Copy)]
pub struct SyncRequest<'a> {
    pub reference: &'a AudioPeaks,
    pub reference_start: f64,
    pub reference_length: f64,
    pub candidate: &'a AudioPeaks,

    /// A region of the candidate to refuse, as `(start, end)` in candidate seconds.
    ///
    /// Set this when the reference and the candidate are the same file — see the module
    /// remarks. `None` when they are different recordings, where every offset is admissible.
    pub exclude: Option<(f64, f64)>,

    /// Where the caller currently believes the answer is, in candidate seconds.
    ///
    /// Only breaks ties between offsets that correlate essentially as well as each other — a
    /// genuinely better match always wins. This is what makes the key idempotent: running it
    /// twice on an already-synced overlay does not walk it to an equally-good but different
    /// alignment.
    pub prefer_near: Option<f64>,
}

impl<'a> SyncRequest<'a> {
    pub fn new(
        reference: &'a AudioPeaks,
        reference_start: f64,
        reference_length: f64,
        candidate: &'a AudioPeaks,
    ) -> Self {
        Self {
            reference,
            reference_start,
            reference_length,
            candidate,
            exclude: None,
            prefer_near: None,
        }
    }
}

/// How much a candidate may overlap the excluded region before it is refused.
const MAXIMUM_EXCLUDED_OVERLAP: f64 = 0.1;

/// Confidence within which two offsets count as equally good, for `prefer_near`.
const TIE_BAND: f64 = 0.02;

/// How many offsets a caller usually asks for.
pub const DEFAULT_TAKE: usize = 5;

/// Finds the offsets at which the reference window occurs in the candidate, best first.
///
/// More than one is returned so a caller can tell a decisive match from a field of equally
/// plausible ones — the gap between the first and second is a better guide to "did this
/// work" than the first one's confidence alone.
///
/// Panics when `take` is zero or the two envelopes are at different bucket rates.
pub fn find_offsets(request: &SyncRequest, take: usize) -> Vec<SyncCandidate> {
    assert!(take >= 1, "take must be at least 1");
    assert!(
        request.reference.rate() == request.candidate.rate(),
        "Reference and candidate envelopes must share a bucket rate."
    );

    let rate = request.reference.rate();
    let pattern = request
        .reference
        .envelope_range(request.reference_start, request.reference_length);
    let signal = request.candidate.envelope();

    // Only lags where the whole window fits are scored, so every score compares the same
    // amount of audio and a sliver of overlap at the very end cannot win.
    if pattern.is_empty() || signal.len() < pattern.len() {
        return Vec::new();
    }
    let lag_count = signal.len() - pattern.len() + 1;

    let (pattern_mean, pattern_deviation) = mean_and_deviation(&pattern);
    if pattern_deviation <= f64::EPSILON_DENORMAL {
        return Vec::new();
    }

    // Centring the pattern makes the raw correlation the numerator of the normalised
    // coefficient outright: the cross terms involving the signal's own mean sum to zero
    // because the centred pattern does.
    let centred: Vec<f32> = pattern
        .iter()
        .map(|&value| (f64::from(value) - pattern_mean) as f32)
        .collect();

    let raw = fft::cross_correlate(&signal, &centred);
    let (sums, squares) = prefix_sums(&signal);

    let scores: Vec<f64> = (0..lag_count)
        .map(|lag| {
            let deviation = window_deviation(&sums, &squares, lag, pattern.len());
            if deviation <= f64::EPSILON_DENORMAL {
                0.0
            } else {
                raw[lag] / (pattern.len() as f64 * deviation * pattern_deviation)
            }
        })
        .collect();

    rank(&scores, request, rate, pattern.len(), take)
}

/// The smallest positive double, which is what the C# reference's `double.Epsilon` is: the
/// test is "exactly flat", not "nearly flat".
trait Denormal {
    const EPSILON_DENORMAL: f64;
}

impl Denormal for f64 {
    const EPSILON_DENORMAL: f64 = 5e-324;
}

/// Picks the well-separated peaks, drops any that overlap the excluded region, and orders
/// what is left.
///
/// Peaks are suppressed within half a window of an already-taken one, because a real match
/// produces a broad ridge rather than a spike — without that, the top five results would
/// all describe the same alignment a bucket apart from each other.
fn rank(
    scores: &[f64],
    request: &SyncRequest,
    rate: i32,
    window_buckets: usize,
    take: usize,
) -> Vec<SyncCandidate> {
    let guard = (window_buckets / 2).max(1);

    let mut order: Vec<usize> = (0..scores.len()).collect();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));

    let window_seconds = window_buckets as f64 / f64::from(rate);
    let mut chosen: Vec<SyncCandidate> = Vec::with_capacity(take);
    let mut taken: Vec<usize> = Vec::with_capacity(take);

    for lag in order {
        if chosen.len() == take || scores[lag] <= 0.0 {
            break;
        }

        if taken.iter().any(|&already| already.abs_diff(lag) < guard) {
            continue;
        }

        let offset = lag as f64 / f64::from(rate);
        if is_excluded(request.exclude, offset, window_seconds) {
            continue;
        }

        taken.push(lag);
        chosen.push(SyncCandidate {
            offset_seconds: offset,
            confidence: scores[lag],
        });
    }

    let Some(near) = request.prefer_near else {
        return chosen;
    };
    if chosen.len() < 2 {
        return chosen;
    }

    // Within the tie band the offsets are indistinguishable on the audio alone, so the one
    // nearest where the caller already put the clip wins and the operation is idempotent.
    let best = chosen[0].confidence;
    chosen.sort_by(|a, b| {
        let a_tied = best - a.confidence <= TIE_BAND;
        let b_tied = best - b.confidence <= TIE_BAND;

        if a_tied && b_tied {
            (a.offset_seconds - near)
                .abs()
                .total_cmp(&(b.offset_seconds - near).abs())
        } else {
            b.confidence.total_cmp(&a.confidence)
        }
    });

    chosen
}

fn is_excluded(exclude: Option<(f64, f64)>, offset: f64, length: f64) -> bool {
    let Some((start, end)) = exclude else {
        return false;
    };

    let overlap = (offset + length).min(end) - offset.max(start);
    overlap > length * MAXIMUM_EXCLUDED_OVERLAP
}

fn mean_and_deviation(values: &[f32]) -> (f64, f64) {
    if values.is_empty() {
        return (0.0, 0.0);
    }

    let mut sum = 0.0f64;
    let mut squares = 0.0f64;

    for &value in values {
        let value = f64::from(value);
        sum += value;
        squares += value * value;
    }

    let count = values.len() as f64;
    let mean = sum / count;
    let variance = squares / count - mean * mean;

    (mean, variance.max(0.0).sqrt())
}

/// Running totals, so any window's mean and deviation cost two subtractions.
fn prefix_sums(values: &[f32]) -> (Vec<f64>, Vec<f64>) {
    let mut sums = Vec::with_capacity(values.len() + 1);
    let mut squares = Vec::with_capacity(values.len() + 1);
    sums.push(0.0);
    squares.push(0.0);

    let (mut sum, mut square) = (0.0f64, 0.0f64);
    for &value in values {
        let value = f64::from(value);
        sum += value;
        square += value * value;
        sums.push(sum);
        squares.push(square);
    }

    (sums, squares)
}

fn window_deviation(sums: &[f64], squares: &[f64], start: usize, length: usize) -> f64 {
    let count = length as f64;
    let mean = (sums[start + length] - sums[start]) / count;
    let variance = (squares[start + length] - squares[start]) / count - mean * mean;

    variance.max(0.0).sqrt()
}
