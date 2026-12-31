//! Works out what a chosen overlay shows, and where on the timeline it can go.
//!
//! In Core rather than in the editor so it can be tested without a window. Every question
//! here is arithmetic over an immutable [`Project`] — which segment a mark lands in, how a
//! source's frame count converts to timeline frames, what a clip bumps into — and none of
//! it needs a running editor to have an answer.

use super::timeline_edits::{to_output_frames, to_source_frames};
use crate::model::{BaseSegment, Project};
use crate::time::FrameRange;

/// What a pending overlay is going to show: a run of one source's frames, and how long that
/// run lasts on the timeline.
///
/// The three ways of choosing an overlay — a marked range, a base segment, a whole file —
/// differ only in how these numbers are worked out. Once they are, the kind stops
/// mattering: nothing downstream asks where a clip came from, only what it shows and for
/// how long.
///
/// `length_frames` is in **output** frames while `source_start_frame` is in the source's
/// own. They are the same count only when the source runs at the project's rate, which for
/// the second camera this feature exists for is exactly when it does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OverlayContent {
    pub source_id: i32,
    pub source_start_frame: i64,
    pub length_frames: i64,
}

impl OverlayContent {
    pub const fn new(source_id: i32, source_start_frame: i64, length_frames: i64) -> Self {
        Self {
            source_id,
            source_start_frame,
            length_frames,
        }
    }

    pub const fn is_empty(&self) -> bool {
        self.length_frames <= 0
    }
}

/// The content under a marked timeline range.
///
/// Capped at the end of the segment the range starts in. An overlay clip reads one
/// contiguous run of one source, so a range spanning a cut cannot be honoured as asked; the
/// choice is between the first part of it and refusing outright, and the first part is
/// what the user can see they are getting. The caller is expected to say so.
pub fn from_timeline_range(project: &Project, range: FrameRange) -> Option<OverlayContent> {
    if range.is_empty() {
        return None;
    }

    let seg = segment_at(project, range.start)?;

    let source = project.require_source(seg.source_id);
    let into = range.start - seg.timeline_start;
    let source_start = seg.source_start_frame + to_source_frames(project, source, into);

    // Two ceilings: the cut in front of it, and the frames the source has left.
    let length = range
        .length()
        .min(seg.timeline().end - range.start)
        .min(to_output_frames(
            project,
            source,
            source.frame_count - source_start,
        ));

    (length > 0).then_some(OverlayContent::new(seg.source_id, source_start, length))
}

/// The content of one piece of the base track.
///
/// The simplest of the three: a base segment already is a run of source frames with a
/// length in output frames, so there is nothing to convert and nothing to clamp.
pub fn from_segment(project: &Project, index: usize) -> Option<OverlayContent> {
    let seg = project.base.get(index)?;
    (seg.length_frames > 0).then_some(OverlayContent::new(
        seg.source_id,
        seg.source_start_frame,
        seg.length_frames,
    ))
}

/// The whole of an imported file.
///
/// The one kind where the rate conversion is load-bearing: a 60 fps webcam take's frame
/// count is not a count of timeline frames, and flooring is what stops the clip claiming a
/// frame it does not have.
pub fn from_whole_source(project: &Project, source_id: i32) -> Option<OverlayContent> {
    let source = project.find_source(source_id)?;
    let length = to_output_frames(project, source, source.frame_count);
    (length > 0).then_some(OverlayContent::new(source_id, 0, length))
}

/// Where a clip of this content goes if the user is asking for it at `playhead`.
///
/// **It stops against what is in the way rather than being cut down by it.** The length
/// was settled when the content was chosen, and a clip that quietly came out shorter
/// because the playhead happened to be near the end of the timeline would break the
/// promise the choice just made. This is the same rule a dragged clip already follows —
/// see `timeline_edits::set_overlay_start` — and it is the only feedback the strip can
/// give that something is there.
///
/// Truncation survives only for the case clamping cannot answer: a gap smaller than the
/// content, where there is no position that fits. Everywhere else the returned range is
/// exactly `length_frames` long, which is what lets the ghost band promise what `Enter`
/// will do — and it means this path never overlaps an existing clip, so
/// `timeline_edits::add_overlay`'s truncation of its neighbours can never fire from here.
///
/// Landing on top of an existing clip puts the new one *after* it. The playhead is inside
/// that clip, so both neighbours are equally close; going forward is the direction the
/// user was travelling, and it leaves the clip they were looking at intact.
pub fn range_at(project: &Project, content: OverlayContent, playhead: i64) -> FrameRange {
    if content.is_empty() || project.duration_frames() <= 0 {
        return FrameRange::EMPTY;
    }

    // The gap the playhead is in: past anything it has landed on, and up to whatever
    // comes next.
    let mut gap_start = 0i64;
    let mut gap_end = project.duration_frames();

    for clip in project.overlays.iter() {
        if clip.range.end <= playhead || clip.range.contains(playhead) {
            gap_start = gap_start.max(clip.range.end);
        } else {
            gap_end = gap_end.min(clip.range.start);
        }
    }

    if gap_end <= gap_start {
        return FrameRange::EMPTY;
    }

    let latest = gap_end - content.length_frames;
    let start = playhead.clamp(gap_start, gap_start.max(latest));
    let end = (start + content.length_frames).min(gap_end);

    FrameRange::new(start, end)
}

fn segment_at(project: &Project, frame: i64) -> Option<BaseSegment> {
    project
        .base
        .iter()
        .copied()
        .find(|segment| segment.timeline().contains(frame))
}
