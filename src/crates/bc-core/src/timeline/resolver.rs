use std::sync::Arc;

use crate::model::{OutputFormat, OverlayClip, Project, RectI, SourceMedia};
use crate::time::{FrameRange, rational_math};

/// What the output shows at one timeline frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameResolution {
    pub source_id: i32,
    pub source_frame: i64,
    pub crop: Option<RectI>,
    pub overlay: Option<OverlayClip>,
    pub overlay_source_frame: i64,
}

/// Answers "what does timeline frame `t` show?" for the preview compositor.
///
/// This runs once per displayed frame and again on every scrub tick, so it carries a hint
/// cache: the last matched index, then the one after it, are checked before falling back
/// to a binary search. During playback and slow scrubbing that hits essentially always,
/// turning the hot path into two comparisons.
///
/// The hint makes instances stateful, so **each thread constructs its own** — the render,
/// audio, and UI threads never share one. The [`Project`] itself is immutable and safe to
/// share; only the hint is not.
pub struct TimelineResolver {
    project: Arc<Project>,
    base_hint: usize,
    crop_hint: usize,
    overlay_hint: usize,
}

impl TimelineResolver {
    pub fn new(project: Arc<Project>) -> Self {
        Self {
            project,
            base_hint: 0,
            crop_hint: 0,
            overlay_hint: 0,
        }
    }

    pub fn project(&self) -> &Arc<Project> {
        &self.project
    }

    pub fn duration_frames(&self) -> i64 {
        self.project.duration_frames()
    }

    /// Resolves `frame`, or `None` when it falls outside the timeline.
    pub fn resolve(&mut self, frame: i64) -> Option<FrameResolution> {
        let p = &*self.project;
        if frame < 0 || frame >= p.duration_frames() {
            return None;
        }

        let seg = p.base[find_span(&p.base, frame, &mut self.base_hint, |s| s.timeline())?];
        let offset = frame - seg.timeline_start;
        let source = p.require_source(seg.source_id);

        let source_frame = seg.source_start_frame + to_source_frames(offset, source, &p.output);

        let crop = find_span(&p.crops, frame, &mut self.crop_hint, |c| c.range)
            .map(|index| p.crops[index].rect);

        let overlay = find_span(&p.overlays, frame, &mut self.overlay_hint, |o| o.range)
            .map(|index| p.overlays[index]);

        let overlay_source_frame = overlay.map_or(0, |clip| {
            let clip_offset = frame - clip.range.start;
            let overlay_source = p.require_source(clip.source_id);
            clip.source_start_frame + to_source_frames(clip_offset, overlay_source, &p.output)
        });

        Some(FrameResolution {
            source_id: seg.source_id,
            source_frame,
            crop,
            overlay,
            overlay_source_frame,
        })
    }

    /// Where a source frame shows on the timeline, or `None` when it shows nowhere.
    ///
    /// The inverse of [`resolve`](Self::resolve), and the only question the audio sync asks
    /// in this direction: the correlation answers "this moment of the base recording", and
    /// what the caller needs is the timeline frame sitting on it.
    ///
    /// **`None` is an answer, not a failure.** The base track is what survived the cutting,
    /// so a source frame the user rippled away is genuinely not on the timeline — and a
    /// sync that snapped to the nearest surviving frame instead would be confidently wrong
    /// at a position nothing was ever matched against.
    ///
    /// A moment can also show *more than once* — a run duplicated on the track, or one
    /// simply reordered — so the caller says where it believes the answer is (`near`) and
    /// gets the nearest of them. That is the same tie-break `audio_sync`'s near-preference
    /// applies one level down, for the same reason: of two answers that are equally true,
    /// the one that moves things least is the one the user meant.
    ///
    /// A linear scan, and deliberately not hint-cached: this runs once when a key is
    /// pressed, never once per displayed frame.
    pub fn timeline_frame_of(&self, source_id: i32, source_frame: i64, near: i64) -> Option<i64> {
        let p = &*self.project;
        let mut best: Option<i64> = None;

        for seg in p.base.iter().filter(|seg| seg.source_id == source_id) {
            let source = p.require_source(seg.source_id);
            let into = source_frame - seg.source_start_frame;
            if into < 0 {
                continue;
            }

            // How much of the source this segment actually covers, in the source's own
            // frames — a 60 fps clip on a 30 fps timeline spends two of its frames per
            // output frame.
            if into >= to_source_frames(seg.length_frames, source, &p.output) {
                continue;
            }

            let at = seg.timeline_start + to_output_frames(into, source, &p.output);

            if best.is_none_or(|b| (at - near).abs() < (b - near).abs()) {
                best = Some(at);
            }
        }

        best
    }
}

/// Converts an offset in output frames to an offset in source frames.
///
/// The common case by far is that every source came off the same recorder at the
/// project's own rate, so the fast path is an equality check and no arithmetic at all.
/// This and its inverse both floor, so neither can claim a frame that is not there.
fn to_source_frames(offset: i64, source: &SourceMedia, output: &OutputFormat) -> i64 {
    if source.frame_rate.equivalent_to(output.frame_rate) {
        offset
    } else {
        rational_math::rescale_floor(
            offset,
            output.frame_rate.inverse(),
            source.frame_rate.inverse(),
        )
    }
}

fn to_output_frames(offset: i64, source: &SourceMedia, output: &OutputFormat) -> i64 {
    if source.frame_rate.equivalent_to(output.frame_rate) {
        offset
    } else {
        rational_math::rescale_floor(
            offset,
            source.frame_rate.inverse(),
            output.frame_rate.inverse(),
        )
    }
}

fn find_span<T>(
    spans: &[T],
    frame: i64,
    hint: &mut usize,
    get_range: impl Fn(&T) -> FrameRange,
) -> Option<usize> {
    // Hint: the span resolved last, then its successor — playback advances one of these
    // two almost every time.
    if spans
        .get(*hint)
        .is_some_and(|s| get_range(s).contains(frame))
    {
        return Some(*hint);
    }

    let next = *hint + 1;
    if spans
        .get(next)
        .is_some_and(|s| get_range(s).contains(frame))
    {
        *hint = next;
        return Some(next);
    }

    let found = spans
        .binary_search_by(|span| {
            let r = get_range(span);
            if frame < r.start {
                std::cmp::Ordering::Greater
            } else if frame >= r.end {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .ok()?;

    *hint = found;
    Some(found)
}
