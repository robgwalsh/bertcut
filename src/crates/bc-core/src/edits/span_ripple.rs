//! Applies a ripple delete to a collection of timeline-anchored spans.
//!
//! Both the crop list and the overlay list have to move identically when a range is cut
//! out of the base track, so the logic lives here once rather than being written twice and
//! drifting. This is the single most error-prone function in the codebase: it is the only
//! place where a span can be silently dropped, left behind at a stale position, or split
//! with the wrong source offset.
//!
//! The cases, for a cut `[cs, ce)` of length `L`:
//!
//! - entirely before `cs` — untouched
//! - entirely inside the cut — dropped
//! - entirely after `ce` — shifted left by `L`
//! - overhangs the start only — truncated to end at `cs`
//! - overhangs the end only — moved to start at `cs`, keeping its tail length, and its
//!   source offset advanced past the removed frames
//! - straddles the whole cut — split into a head ending at `cs` and a tail starting at
//!   `cs`, each keeping its own source offset
//!
//! The straddle case is why this cannot simply join the two halves: the tail resumes at a
//! later point in its source, so collapsing it into the head would slip the overlay's
//! content by the length of the cut.

use crate::time::FrameRange;

/// Rewrites `spans` for a cut of `cut` from the timeline.
///
/// `get_range` reads a span's timeline range. `reanchor` produces a span covering a new
/// timeline range, given the number of frames that were consumed from the original span's
/// start. Implementations advance any source-side offset by that amount; spans with no
/// source offset (crops) ignore it.
pub fn apply<T: Clone>(
    spans: &[T],
    cut: FrameRange,
    get_range: impl Fn(&T) -> FrameRange,
    reanchor: impl Fn(&T, FrameRange, i64) -> T,
) -> Vec<T> {
    if cut.is_empty() || spans.is_empty() {
        return spans.to_vec();
    }

    let length = cut.length();
    let mut result = Vec::with_capacity(spans.len());

    for span in spans {
        let r = get_range(span);

        // Entirely before the cut: nothing moves.
        if r.end <= cut.start {
            result.push(span.clone());
            continue;
        }

        // Entirely at or after the cut: slides left by the full cut length.
        if r.start >= cut.end {
            result.push(reanchor(span, r.shift(-length), 0));
            continue;
        }

        // Overlapping. The head is whatever precedes the cut, the tail whatever follows.
        let head_length = (cut.start - r.start).max(0);
        let tail_length = (r.end - cut.end).max(0);

        if head_length > 0 {
            result.push(reanchor(
                span,
                FrameRange::from_length(r.start, head_length),
                0,
            ));
        }

        if tail_length > 0 {
            // The tail originally sat at [cut.end, r.end) and everything at or past cut.end
            // slides left by the cut length, so it lands at cut.start — immediately after
            // the head, which ends there.
            //
            // Its source offset advances by every frame of the original span that now
            // precedes it: the head it kept, plus the portion the cut consumed.
            let consumed = head_length + (r.end.min(cut.end) - r.start.max(cut.start));
            result.push(reanchor(
                span,
                FrameRange::from_length(cut.start, tail_length),
                consumed,
            ));
        }

        // Both zero means the span was wholly inside the cut, so it is dropped.
    }

    result
}
