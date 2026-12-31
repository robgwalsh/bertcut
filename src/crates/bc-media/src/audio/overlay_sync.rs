//! Lines an overlay's content up with the base track underneath it, by their sound.
//!
//! Two passes. The coarse one correlates the cached 100 Hz envelopes over the whole of both
//! sources, which finds the answer anywhere in the files — the two angles may be minutes
//! apart — and it is the one that judges: its score is the confidence reported. The fine one
//! decodes real audio around that answer and correlates it at [`FINE_RATE`], which is a
//! refinement and an independent check, and only confirms.
//!
//! See `bc_core::audio::sync` for why the overlay's own position in its source has to be
//! excluded when the overlay and the base share a file — which, for the case this feature
//! exists to serve, they usually do.

use std::path::Path;
use std::sync::Arc;

use bc_core::audio::sync::find_offsets;
use bc_core::audio::{AudioPeaks, SyncCandidate, SyncRequest};
use bc_core::media::SourceIndex;
use bc_core::model::{BaseSegment, Project};
use bc_core::time::FrameRange;
use bc_core::timeline::TimelineResolver;

use super::peaks_builder::build_range;
use crate::decode::{AudioDecoder, DecodeError};

/// Why a sync did not produce an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SyncFailure {
    #[default]
    None,

    /// One of the two sources has no audio track at all.
    NoAudio,

    /// The envelope for a source has not finished building yet.
    NotAnalysed,

    /// The marked range is too short to identify a moment in a recording.
    RangeTooShort,

    /// Nothing in the candidate correlates well enough to act on.
    NoConfidentMatch,

    /// The sound was found in the base recording, but at a moment that was cut out of the
    /// timeline.
    ///
    /// Only reachable in the direction that moves a clip along the timeline. Reported rather
    /// than rounded to the nearest surviving frame: the match is real, and the honest thing
    /// to say is that the footage it lines up with is no longer in the edit.
    MatchNotOnTimeline,
}

/// One place an overlay could go, and how well its sound fits there.
///
/// `frame` is measured in whichever space the outcome carrying it is measured in — a frame
/// of the overlay's source for [`SyncOutcome`], a frame of the timeline for
/// [`TimelineSyncOutcome`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SyncMatch {
    pub frame: i64,
    pub confidence: f64,
}

/// What a sync attempt concluded.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SyncOutcome {
    /// Where the overlay should start in its own source.
    pub source_start_frame: i64,

    /// The coarse coefficient, 0 to 1.
    pub confidence: f64,

    /// The next best offset's confidence, for judging decisiveness.
    pub runner: f64,
    pub failure: SyncFailure,

    /// Every offset worth offering, best first.
    ///
    /// Populated even when [`SyncFailure::NoConfidentMatch`] is reported: that failure means
    /// nothing was strong enough to move a clip on its own authority, not that nothing was
    /// found. A refusal with nothing behind it is what makes this feature feel broken when
    /// it is only being careful, so the best guess travels with it and the user can take it.
    pub matches: Vec<SyncMatch>,
}

impl SyncOutcome {
    pub fn succeeded(&self) -> bool {
        self.failure == SyncFailure::None
    }

    pub fn failed(failure: SyncFailure, matches: Vec<SyncMatch>) -> Self {
        Self {
            failure,
            matches,
            ..Self::default()
        }
    }
}

/// What a sync attempt concluded, when the clip is what moves.
///
/// Separate from [`SyncOutcome`] because the two directions answer different questions and a
/// single type would leave the caller to remember which of two frame numbers its answer was
/// in. See [`solve_timeline_position`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TimelineSyncOutcome {
    /// Where the overlay should start on the timeline.
    pub timeline_start_frame: i64,

    /// The coarse coefficient, 0 to 1.
    pub confidence: f64,

    /// The next best offset's confidence, for judging decisiveness.
    pub runner: f64,
    pub failure: SyncFailure,

    /// Every offset worth offering, best first. See [`SyncOutcome::matches`].
    pub matches: Vec<SyncMatch>,
}

impl TimelineSyncOutcome {
    pub fn succeeded(&self) -> bool {
        self.failure == SyncFailure::None
    }

    pub fn failed(failure: SyncFailure, matches: Vec<SyncMatch>) -> Self {
        Self {
            failure,
            matches,
            ..Self::default()
        }
    }
}

/// Bucket rate for the verification pass.
///
/// 4 ms buckets — an eighth of a frame at 30 fps, and still a measure of *loudness*. It was
/// 1000 Hz, which at 48 kHz is 48 samples: about one cycle of a 1 kHz tone, at which point
/// peak-to-peak stops being a level and becomes waveform detail. Two microphones standing in
/// different places disagree about waveform detail however well they agree about the sound —
/// which is the reason `AudioPeaks` correlates an envelope in the first place, thrown away
/// by measuring one this finely. On the two-camera fixture in `overlay_sync_tests` a single
/// correct alignment scores 0.87 at 100 Hz, 0.83 at 250 Hz, 0.62 at 500 Hz and 0.59 at
/// 1000 Hz. Resolution above 250 Hz was never the scarce thing here; agreement was.
const FINE_RATE: i32 = 250;

/// How far either side of the coarse answer the fine pass looks.
const FINE_WINDOW_SECONDS: f64 = 0.5;

/// Below this the answer is not offered at all.
///
/// Read against the *coarse* pass. That is the one that answers "is this the same sound", it
/// is the one whose score `SyncCandidate` describes, and it is the one computed over the
/// whole of both recordings rather than over a second either side of a guess.
pub const MINIMUM_CONFIDENCE: f64 = 0.55;

/// How well the fine pass must agree before a coarse answer is acted on.
///
/// Deliberately looser than [`MINIMUM_CONFIDENCE`], because it is a different question. The
/// fine pass is not asked whether the two recordings hold the same sound — the coarse pass
/// settled that over the whole file. It is asked whether this particular alignment survives
/// a closer look. A confirmation made to clear the same bar as the judgement is just the
/// judgement again, taken on less evidence, and gating on it is what used to refuse
/// two-camera footage that the coarse pass had identified outright.
const MINIMUM_FINE_CONFIDENCE: f64 = 0.35;

/// A range shorter than this rarely identifies a unique moment, and short windows are where
/// confident-looking wrong answers come from.
pub const MINIMUM_REFERENCE_SECONDS: f64 = 0.75;

/// The longest reference window used; more audio buys nothing and costs time.
const MAXIMUM_REFERENCE_SECONDS: f64 = 20.0;

/// How much of the reference the fine pass looks at.
///
/// The coarse pass has already said where to look, so this only has to confirm it and
/// sharpen it — and it is decoded audio rather than a cached envelope, so it is the
/// expensive half.
const FINE_REFERENCE_SECONDS: f64 = 4.0;

/// How many of the coarse pass's offsets are looked at closely.
///
/// `find_offsets` returns a ranked field precisely so the best of them is not the only one
/// considered, and this used to check the first and discard the rest — so a true match that
/// ranked second, behind an artifact of the envelope's resolution or a passage the recording
/// happens to repeat, failed the whole operation while sitting unexamined in the list.
const CONSIDERING: usize = 5;

/// Supplies a source's timestamp index.
pub type IndexLookup<'a> = &'a dyn Fn(i32) -> Arc<SourceIndex>;

/// Supplies a source's cached envelope, or `None` when it has none yet. Taking this as a
/// function keeps the decision about building and caching with the caller, who knows whether
/// it is allowed to block.
pub type PeaksLookup<'a> = &'a dyn Fn(i32) -> Option<Arc<AudioPeaks>>;

fn last_frame(index: &SourceIndex) -> i64 {
    (index.frame_count() as i64 - 1).max(0)
}

/// Finds where `overlay_source_id` should start so its content matches the base track over
/// `range`.
pub fn solve(
    project: &Arc<Project>,
    range: FrameRange,
    overlay_source_id: i32,
    current_source_start_frame: i64,
    index_of: IndexLookup,
    peaks_of: PeaksLookup,
) -> SyncOutcome {
    let fail = |failure| SyncOutcome::failed(failure, Vec::new());

    if project.base.is_empty() {
        return fail(SyncFailure::NoAudio);
    }

    let base_segment = segment_at(project, range.start);
    let base_source = project.require_source(base_segment.source_id);

    let Some(overlay_source) = project.find_source(overlay_source_id) else {
        return fail(SyncFailure::NoAudio);
    };
    if !base_source.has_audio || !overlay_source.has_audio {
        return fail(SyncFailure::NoAudio);
    }

    let (Some(base_peaks), Some(overlay_peaks)) =
        (peaks_of(base_source.id), peaks_of(overlay_source.id))
    else {
        return fail(SyncFailure::NotAnalysed);
    };

    let base_index = index_of(base_source.id);
    let overlay_index = index_of(overlay_source.id);

    // The reference is the base track's own audio under the overlay, in base source seconds
    // — read from the timestamp table, so this is right under variable rate.
    let into = range.start - base_segment.timeline_start;
    let reference_start_frame = base_segment.source_start_frame + into;
    let reference_start =
        base_index.seconds_of(reference_start_frame.clamp(0, last_frame(&base_index)));

    let length_frames = range.end - range.start;
    let reference_length =
        (length_frames as f64 / project.output.frame_rate.approx()).min(MAXIMUM_REFERENCE_SECONDS);

    if reference_length < MINIMUM_REFERENCE_SECONDS {
        return fail(SyncFailure::RangeTooShort);
    }

    let current =
        overlay_index.seconds_of(current_source_start_frame.clamp(0, last_frame(&overlay_index)));

    let considered = correlate(&Correlation {
        reference_peaks: &base_peaks,
        reference_path: &base_source.path,
        reference_start,
        reference_length,
        candidate_peaks: &overlay_peaks,
        candidate_path: &overlay_source.path,
        same_file: base_source.id == overlay_source.id,
        prefer_near: current,
        sample_rate: project.output.sample_rate,
    });

    let Some(best) = considered.first().copied() else {
        return fail(SyncFailure::NoConfidentMatch);
    };

    let limit = (overlay_source.frame_count - length_frames).max(0);
    let time_base = overlay_index.time_base().approx();

    let matches: Vec<SyncMatch> = considered
        .iter()
        .map(|candidate| {
            let pts = (candidate.offset_seconds / time_base).round_ties_even() as i64;
            let at = overlay_index.frame_of(pts);

            SyncMatch {
                frame: at.clamp(0, limit),
                confidence: candidate.confidence,
            }
        })
        .collect();

    if !best.trusted() {
        return SyncOutcome::failed(SyncFailure::NoConfidentMatch, matches);
    }

    SyncOutcome {
        source_start_frame: matches[0].frame,
        confidence: best.confidence,
        runner: considered.get(1).map_or(0.0, |runner| runner.confidence),
        failure: SyncFailure::None,
        matches,
    }
}

/// Finds where on the timeline a clip belongs, so its content lines up with the base track's
/// sound.
///
/// The other direction from [`solve`], and the one an overlay being placed wants. There the
/// timeline range was fixed and the question was where in the source to read; here the
/// content is what the user chose and must not change, so what moves is the clip. Reference
/// and candidate simply swap: the pattern is the overlay's own audio, and it is hunted for
/// in the base recording.
///
/// The identity trap is unchanged and still has to be refused. When the overlay's source
/// *is* the base's — one recording holding two angles, the case this feature exists for —
/// the overlay's audio matches itself perfectly wherever it already sits, and taking the
/// highest peak would answer "leave it exactly where it is" every time.
///
/// `length_frames` is the clip's length on the timeline, in output frames.
/// `current_timeline_start` is where the clip sits now, used to break ties toward staying
/// put, so running this twice does not walk a clip that is already right.
pub fn solve_timeline_position(
    project: &Arc<Project>,
    overlay_source_id: i32,
    overlay_source_start_frame: i64,
    length_frames: i64,
    current_timeline_start: i64,
    index_of: IndexLookup,
    peaks_of: PeaksLookup,
) -> TimelineSyncOutcome {
    let fail = |failure| TimelineSyncOutcome::failed(failure, Vec::new());

    if project.base.is_empty() {
        return fail(SyncFailure::NoAudio);
    }

    let base_segment = segment_at(project, current_timeline_start);
    let base_source = project.require_source(base_segment.source_id);

    let Some(overlay_source) = project.find_source(overlay_source_id) else {
        return fail(SyncFailure::NoAudio);
    };
    if !base_source.has_audio || !overlay_source.has_audio {
        return fail(SyncFailure::NoAudio);
    }

    let (Some(base_peaks), Some(overlay_peaks)) =
        (peaks_of(base_source.id), peaks_of(overlay_source.id))
    else {
        return fail(SyncFailure::NotAnalysed);
    };

    let base_index = index_of(base_source.id);
    let overlay_index = index_of(overlay_source.id);

    // The reference is the clip's own audio, in the overlay source's seconds.
    let reference_start =
        overlay_index.seconds_of(overlay_source_start_frame.clamp(0, last_frame(&overlay_index)));

    let reference_length =
        (length_frames as f64 / project.output.frame_rate.approx()).min(MAXIMUM_REFERENCE_SECONDS);

    if reference_length < MINIMUM_REFERENCE_SECONDS {
        return fail(SyncFailure::RangeTooShort);
    }

    // Ties break toward where the clip already is, expressed in the candidate's seconds —
    // which for the base track means reading the timeline position back through the segment
    // it lands in.
    let into = current_timeline_start - base_segment.timeline_start;
    let prefer_near = base_index
        .seconds_of((base_segment.source_start_frame + into).clamp(0, last_frame(&base_index)));

    let considered = correlate(&Correlation {
        reference_peaks: &overlay_peaks,
        reference_path: &overlay_source.path,
        reference_start,
        reference_length,
        candidate_peaks: &base_peaks,
        candidate_path: &base_source.path,
        same_file: base_source.id == overlay_source.id,
        prefer_near,
        sample_rate: project.output.sample_rate,
    });

    let Some(best) = considered.first().copied() else {
        return fail(SyncFailure::NoConfidentMatch);
    };

    let limit = (project.duration_frames() - length_frames).max(0);
    let resolver = TimelineResolver::new(project.clone());
    let time_base = base_index.time_base().approx();

    // The answer is a moment in the recording; the timeline is only what survived the
    // cutting, so it may not be on it at all — and if the edit shows it twice, the one
    // nearest where the clip already sits is the one that moves it least.
    let place = |candidate: &Considered| -> Option<i64> {
        let pts = (candidate.offset_seconds / time_base).round_ties_even() as i64;
        let base_frame = base_index.frame_of(pts);

        resolver
            .timeline_frame_of(base_source.id, base_frame, current_timeline_start)
            .map(|at| at.clamp(0, limit))
    };

    let matches: Vec<SyncMatch> = considered
        .iter()
        .filter_map(|candidate| {
            place(candidate).map(|frame| SyncMatch {
                frame,
                confidence: candidate.confidence,
            })
        })
        .collect();

    if !best.trusted() {
        return TimelineSyncOutcome::failed(SyncFailure::NoConfidentMatch, matches);
    }

    // Reported rather than rounded to the nearest surviving frame: the match is real, and
    // the honest thing to say is that the footage it lines up with is no longer in the edit.
    // Asked of the answer itself, not of the field — a weaker offset that happens to survive
    // the cut is not what was found.
    let Some(start) = place(&best) else {
        return TimelineSyncOutcome::failed(SyncFailure::MatchNotOnTimeline, matches);
    };

    TimelineSyncOutcome {
        timeline_start_frame: start,
        confidence: best.confidence,
        runner: considered.get(1).map_or(0.0, |runner| runner.confidence),
        failure: SyncFailure::None,
        matches,
    }
}

/// What one correlation is asked: which recording is the pattern, and where to hunt for it.
struct Correlation<'a> {
    reference_peaks: &'a AudioPeaks,
    reference_path: &'a str,
    reference_start: f64,
    reference_length: f64,
    candidate_peaks: &'a AudioPeaks,
    candidate_path: &'a str,
    same_file: bool,
    prefer_near: f64,
    sample_rate: i32,
}

/// One offset the coarse pass proposed, and what a closer look made of it.
#[derive(Debug, Clone, Copy)]
struct Considered {
    offset_seconds: f64,

    /// The coarse coefficient — the number that means "the same sound", and the one reported.
    confidence: f64,

    /// How well the fine pass corroborated it, 0 when it could not.
    agreement: f64,
}

impl Considered {
    /// Whether this offset may be acted on by itself.
    fn confirmed(&self) -> bool {
        self.agreement >= MINIMUM_FINE_CONFIDENCE
    }

    /// Whether it is strong enough to apply without the user insisting.
    fn trusted(&self) -> bool {
        self.confirmed() && self.confidence >= MINIMUM_CONFIDENCE
    }
}

/// The two passes, in whichever direction the caller is asking.
///
/// Both entry points want the same thing — a coarse answer over the cached envelopes,
/// independently re-checked against real audio — and differ only in which recording plays
/// the part of the pattern. Keeping one copy is what stops the identity exclusion from being
/// fixed in one direction and forgotten in the other.
fn correlate(asked: &Correlation) -> Vec<Considered> {
    let (start, length) = (asked.reference_start, asked.reference_length);

    let mut request = SyncRequest::new(asked.reference_peaks, start, length, asked.candidate_peaks);

    // Only when they are the same file: otherwise every offset is admissible.
    request.exclude = asked.same_file.then_some((start, start + length));
    request.prefer_near = Some(asked.prefer_near);

    let coarse = find_offsets(&request, CONSIDERING);
    if coarse.is_empty() {
        return Vec::new();
    }

    // Which stretch of the reference the fine pass looks at does not depend on the
    // candidate, so it is chosen once.
    let fine_length = length.min(FINE_REFERENCE_SECONDS);
    let fine_start = informative_start(asked.reference_peaks, start, length, fine_length);

    let mut considered = Vec::with_capacity(coarse.len());

    let checked = (|| -> Result<(), DecodeError> {
        let mut reference =
            AudioDecoder::open(Path::new(asked.reference_path), asked.sample_rate, 2)?;
        let mut candidates =
            AudioDecoder::open(Path::new(asked.candidate_path), asked.sample_rate, 2)?;

        let pattern = build_range(&mut reference, fine_start, fine_length, FINE_RATE)?;

        // The reference window is read once and correlated against each candidate's
        // neighbourhood in turn. Decoding it per candidate would be the same answer at four
        // times the cost.
        for candidate in &coarse {
            let refined = refine(
                &pattern,
                fine_start - start,
                fine_length,
                &mut candidates,
                candidate.offset_seconds,
            )?;

            considered.push(match refined {
                Some(fine) => Considered {
                    offset_seconds: fine.offset_seconds,
                    confidence: candidate.confidence,
                    agreement: fine.confidence,
                },
                None => unconfirmed(candidate),
            });
        }

        Ok(())
    })();

    if checked.is_err() {
        // An answer that could not be checked is still an answer worth offering; it is only
        // barred from being applied on its own, which `confirmed` already says.
        let done = considered.len();
        considered.extend(coarse[done..].iter().map(unconfirmed));
    }

    // A confirmed alignment beats an unconfirmed one however well the coarse pass liked it.
    // The sort is stable, so within each group the coarse ranking survives — and with it
    // `prefer_near`'s tie-break toward leaving things where they are.
    considered.sort_by_key(|candidate| !candidate.confirmed());
    considered
}

fn unconfirmed(candidate: &SyncCandidate) -> Considered {
    Considered {
        offset_seconds: candidate.offset_seconds,
        confidence: candidate.confidence,
        agreement: 0.0,
    }
}

/// Re-correlates real audio around one coarse answer, at a finer resolution.
///
/// `None` when the peak lands against the edge of the search band — a match pinned to the
/// edge has not been localised, it has run out of room, and treating it as a confirmation
/// would launder a coarse answer that a closer look actually disagreed with.
fn refine(
    pattern: &AudioPeaks,
    pattern_into_reference: f64,
    length: f64,
    candidate_decoder: &mut AudioDecoder,
    coarse_offset: f64,
) -> Result<Option<SyncCandidate>, DecodeError> {
    // The pattern may have been taken from part-way into the reference, so the offset being
    // checked is that much further into the candidate.
    let expected = coarse_offset + pattern_into_reference;
    let search_start = (expected - FINE_WINDOW_SECONDS).max(0.0);

    let candidate = build_range(
        candidate_decoder,
        search_start,
        length + (2.0 * FINE_WINDOW_SECONDS),
        FINE_RATE,
    )?;

    let refined = find_offsets(&SyncRequest::new(pattern, 0.0, length, &candidate), 1);
    let Some(found) = refined.first() else {
        return Ok(None);
    };

    let at = search_start + found.offset_seconds;
    let edge = 1.0 / f64::from(FINE_RATE);

    // The start of the file is not one of those edges: nothing is being cut off there, so a
    // peak against it is where the sound really is rather than a search that ran out.
    let pinned_low = search_start > 0.0 && at <= search_start + edge;
    let pinned_high = at >= search_start + (2.0 * FINE_WINDOW_SECONDS) - edge;

    if pinned_low || pinned_high {
        return Ok(None);
    }

    Ok(Some(SyncCandidate {
        offset_seconds: at - pattern_into_reference,
        ..*found
    }))
}

/// Picks which stretch of the reference the fine pass should look at.
///
/// The fine pass only needs a few seconds of the reference, and which few matters. Taking
/// the first of them — which is what this used to do — confirms a twenty-second match
/// against whatever happens to sit at its front, and if that is room tone the confirmation
/// is worthless; if it is flat outright there is no confirmation at all, because a pattern
/// with no deviation correlates with nothing. The cached envelope is already in hand, so the
/// stretch that varies most is nearly free to find, and variation is the only thing a
/// correlation has to work with.
fn informative_start(peaks: &AudioPeaks, start: f64, length: f64, window: f64) -> f64 {
    if window >= length {
        return start;
    }

    let rate = f64::from(peaks.rate());
    let buckets = ((window * rate).round_ties_even() as usize).max(1);
    let envelope = peaks.envelope_range(start, length);
    if envelope.len() <= buckets {
        return start;
    }

    // A quarter of a window at a time: fine enough to find the interesting part, coarse
    // enough that this stays a few passes over a few seconds of envelope.
    let step = (buckets / 4).max(1);

    let mut best = 0;
    let mut best_deviation = -1.0;

    for offset in (0..=envelope.len() - buckets).step_by(step) {
        let deviation = deviation(&envelope[offset..offset + buckets]);
        if deviation > best_deviation {
            best_deviation = deviation;
            best = offset;
        }
    }

    start + (best as f64 / rate)
}

fn deviation(values: &[f32]) -> f64 {
    let count = values.len() as f64;
    let sum: f64 = values.iter().map(|&value| f64::from(value)).sum();
    let squares: f64 = values
        .iter()
        .map(|&value| f64::from(value) * f64::from(value))
        .sum();

    let mean = sum / count;
    ((squares / count) - (mean * mean)).max(0.0).sqrt()
}

fn segment_at(project: &Project, frame: i64) -> BaseSegment {
    project
        .base
        .iter()
        .copied()
        .find(|s| frame >= s.timeline_start && frame < s.timeline_start + s.length_frames)
        .unwrap_or(project.base[0])
}
