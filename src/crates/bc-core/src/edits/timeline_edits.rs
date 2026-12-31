//! Every mutation of a [`Project`], as pure functions.
//!
//! Nothing here mutates its input, so undo is a snapshot stack rather than a set of
//! hand-written inverse operations. Ripple delete in particular has no cheap inverse —
//! undoing it means restoring split segments, dropped crops, split overlays, and every
//! downstream position — and a command pattern would mean writing that backwards and
//! exercising it only when a user presses Ctrl+Z.
//!
//! Each function takes the document and hands back a document. One that has nothing to do
//! hands back **the same `Arc`**, which is how `EditorDocument::apply` knows to leave no
//! undo step behind.

use std::sync::Arc;

use super::span_ripple;
use crate::model::{BaseSegment, CropSpan, OverlayClip, Project, RectI, SourceMedia};
use crate::time::{FrameRange, rational_math};

/// The shortest an overlay can be trimmed to.
///
/// One frame rather than nothing: a zero-length clip is not a clip, and an edge dragged
/// past its opposite number should stop rather than delete something the user was still
/// holding on to. The delete key is how a clip goes away.
pub const MINIMUM_OVERLAY_FRAMES: i64 = 1;

/// Adds a source to the project, assigning it the next free id.
pub fn import_source(p: &Arc<Project>, source: SourceMedia, append_to_base: bool) -> Arc<Project> {
    let id = p
        .sources
        .iter()
        .map(|s| s.id)
        .max()
        .map_or(1, |max| max + 1);
    let with_id = SourceMedia { id, ..source };

    let mut next = Project::clone(p);
    next.sources = p.sources.iter().cloned().chain([with_id.clone()]).collect();

    if !append_to_base || with_id.frame_count <= 0 {
        return Arc::new(next);
    }

    // A source's own frames are counted at its own rate; the base track counts output
    // frames. Floor so an imported clip never claims a frame it does not have.
    let length_in_output = to_output_frames(&next, &with_id, with_id.frame_count);
    if length_in_output <= 0 {
        return Arc::new(next);
    }

    let segment = BaseSegment::new(next.duration_frames(), length_in_output, id, 0);
    next.base = next.base.iter().copied().chain([segment]).collect();
    Arc::new(next)
}

/// Removes `cut` from the timeline; everything after it slides left.
pub fn ripple_delete(p: &Arc<Project>, cut: FrameRange) -> Arc<Project> {
    let cut = cut.clamp_to(p.duration_frames());
    if cut.is_empty() {
        return p.clone();
    }

    let base = ripple_base(&p.base, cut);

    let crops = span_ripple::apply(
        &p.crops,
        cut,
        |c| c.range,
        |c, range, _| CropSpan { range, ..*c },
    );

    let overlays = span_ripple::apply(
        &p.overlays,
        cut,
        |o| o.range,
        |o, range, consumed| OverlayClip {
            range,
            source_start_frame: o.source_start_frame + consumed,
            ..*o
        },
    );

    Arc::new(Project {
        base: base.into(),
        crops: coalesce(crops).into(),
        overlays: overlays.into(),
        ..Project::clone(p)
    })
}

/// Ripples one base segment out of the timeline.
///
/// A segment's range already lies on segment boundaries, so this is a ripple delete that
/// happens to split nothing — which is the point of expressing it as one. Deleting a
/// segment and marking its exact range and pressing X are then the same operation, and
/// there is no second implementation of "close the gap" to keep in step with the first.
pub fn remove_segment(p: &Arc<Project>, index: usize) -> Arc<Project> {
    match p.base.get(index) {
        Some(segment) => ripple_delete(p, segment.timeline()),
        None => p.clone(),
    }
}

/// Moves one base segment to another position in the running order.
///
/// The crops and overlays ride along. They are addressed by timeline range rather than
/// attached to a segment, so left alone they would stay where they are on the clock while
/// the picture moved out from under them — a crop framing a face would end up zooming into
/// whatever took that stretch of time instead. What the user placed it on is what it
/// belongs to.
///
/// A span covering two segments that are being separated is cut in two, each half
/// travelling with the segment beneath it. For an overlay that means its source in-point
/// moves with the second half, exactly as it does when a ripple delete cuts through one.
/// Adjacent crop halves that end up touching again are merged back by `coalesce`.
pub fn move_segment(p: &Arc<Project>, index: usize, destination: usize) -> Arc<Project> {
    if index >= p.base.len() {
        return p.clone();
    }

    let destination = destination.min(p.base.len() - 1);
    if index == destination {
        return p.clone();
    }

    let mut order = p.base.to_vec();
    let moved = order.remove(index);
    order.insert(destination, moved);

    // Re-run the prefix sum, keeping each block's old range beside its new start — that
    // pairing is the whole map from the old timeline to the new one.
    let mut segments = Vec::with_capacity(order.len());
    let mut blocks = Vec::with_capacity(order.len());
    let mut start = 0i64;

    for segment in order {
        blocks.push((segment.timeline(), start));
        segments.push(BaseSegment {
            timeline_start: start,
            ..segment
        });
        start += segment.length_frames;
    }

    let crops = remap(
        &p.crops,
        &blocks,
        |c| c.range,
        |c, range, _| CropSpan { range, ..*c },
    );

    let overlays = remap(
        &p.overlays,
        &blocks,
        |o| o.range,
        |o, range, consumed| OverlayClip {
            range,
            source_start_frame: o.source_start_frame
                + to_source_frames(p, p.require_source(o.source_id), consumed),
            ..*o
        },
    );

    Arc::new(Project {
        base: segments.into(),
        crops: coalesce(crops).into(),
        overlays: overlays.into(),
        ..Project::clone(p)
    })
}

/// Splits the base segment containing `frame` at that frame.
///
/// Splitting is the primitive that crop reuses: applying a crop to a range is a split at
/// each end followed by setting the rect on the segments between. One operation serves two
/// features, so there is no separate crop-range entity to keep consistent with the base
/// track.
pub fn split_at(p: &Arc<Project>, frame: i64) -> Arc<Project> {
    match split_base(&p.base, frame) {
        Some(base) => Arc::new(Project {
            base: base.into(),
            ..Project::clone(p)
        }),
        None => p.clone(),
    }
}

/// Applies a crop rect over `range`, replacing any crop there.
pub fn set_crop(p: &Arc<Project>, range: FrameRange, rect: RectI) -> Arc<Project> {
    let range = range.clamp_to(p.duration_frames());
    if range.is_empty() {
        return p.clone();
    }

    let crops = remove_span_range(
        &p.crops,
        range,
        |c| c.range,
        |c, r| CropSpan { range: r, ..*c },
    );
    let crops = insert(crops, CropSpan::new(range, rect), |c| c.range);

    // The base track is split at the crop edges so every FlatSegment has one constant
    // crop, which is what lets each export segment carry a single crop filter.
    let base = split_base(&p.base, range.start).unwrap_or_else(|| p.base.to_vec());
    let base = split_base(&base, range.end).unwrap_or(base);

    Arc::new(Project {
        base: base.into(),
        crops: coalesce(crops).into(),
        ..Project::clone(p)
    })
}

/// Removes any crop covering `range`.
pub fn clear_crop(p: &Arc<Project>, range: FrameRange) -> Arc<Project> {
    let range = range.clamp_to(p.duration_frames());
    if range.is_empty() {
        return p.clone();
    }

    let crops = remove_span_range(
        &p.crops,
        range,
        |c| c.range,
        |c, r| CropSpan { range: r, ..*c },
    );
    Arc::new(Project {
        crops: coalesce(crops).into(),
        ..Project::clone(p)
    })
}

/// Places a picture-in-picture clip, replacing any overlay in the same range.
pub fn add_overlay(p: &Arc<Project>, clip: OverlayClip) -> Arc<Project> {
    let range = clip.range.clamp_to(p.duration_frames());
    if range.is_empty() {
        return p.clone();
    }

    let clip = OverlayClip { range, ..clip };

    let overlays = remove_span_range(
        &p.overlays,
        range,
        |o| o.range,
        |o, r| OverlayClip {
            // A truncated overlay keeps its content aligned: trimming frames from the
            // front must advance its source offset by the same amount.
            source_start_frame: o.source_start_frame + (r.start - o.range.start),
            range: r,
            ..*o
        },
    );

    let overlays = insert(overlays, clip, |o| o.range);
    Arc::new(Project {
        overlays: overlays.into(),
        ..Project::clone(p)
    })
}

/// Removes the overlay containing `frame`, if any.
pub fn remove_overlay_at(p: &Arc<Project>, frame: i64) -> Arc<Project> {
    match p.overlays.iter().position(|o| o.range.contains(frame)) {
        Some(index) => remove_overlay(p, index),
        None => p.clone(),
    }
}

/// Removes one overlay by position in the list.
///
/// What the delete key uses once a clip has been picked out on the strip: the selection is
/// an index, and asking for "the overlay at frame n" to find it again would go looking for
/// a clip the user has already pointed at.
pub fn remove_overlay(p: &Arc<Project>, index: usize) -> Arc<Project> {
    let mut overlays = p.overlays.to_vec();
    overlays.remove(index);
    Arc::new(Project {
        overlays: overlays.into(),
        ..Project::clone(p)
    })
}

/// Repositions or resizes an overlay.
pub fn move_overlay(p: &Arc<Project>, index: usize, dest: RectI) -> Arc<Project> {
    with_overlay(
        p,
        index,
        OverlayClip {
            dest,
            ..p.overlays[index]
        },
    )
}

/// Slides an overlay along the timeline, keeping its length and what it shows.
///
/// Clamped into the gap between its neighbours and the ends of the timeline rather than
/// allowed to overwrite anything. [`add_overlay`] truncates whatever it lands on, which is
/// right for a placement committed once; it is wrong for a drag, where every mouse-move is
/// an edit and a clip pushed across its neighbour would eat it a few frames at a time. A
/// clip that will not go where the pointer is stops against what is in the way, which is
/// also the only feedback the strip can give that something is there.
///
/// `source_start_frame` deliberately does not follow. Moving a clip changes when it plays,
/// not what it shows; sliding its content against the base track is what
/// [`set_overlay_source_start`] is for.
pub fn set_overlay_start(p: &Arc<Project>, index: usize, timeline_start: i64) -> Arc<Project> {
    let clip = p.overlays[index];
    let length = clip.range.length();

    let earliest = if index > 0 {
        p.overlays[index - 1].range.end
    } else {
        0
    };
    let latest = p
        .overlays
        .get(index + 1)
        .map_or(p.duration_frames(), |next| next.range.start)
        - length;

    // Nowhere to go: the clip already fills the gap it is in, to the frame.
    if latest < earliest {
        return p.clone();
    }

    let start = timeline_start.clamp(earliest, latest);
    if start == clip.range.start {
        return p.clone();
    }

    with_overlay(
        p,
        index,
        OverlayClip {
            range: FrameRange::from_length(start, length),
            ..clip
        },
    )
}

/// Moves an overlay's in-point on the timeline, keeping what it shows where it is.
///
/// The other half of [`set_overlay_start`]: that one slides the whole clip, this one pulls
/// its front edge, so the frames the clip still covers must go on showing exactly what
/// they showed before — which means the source in-point travels with the edge. Bounded by
/// the neighbour behind it and by how much of the source sits in front of the in-point,
/// because a clip cannot start before its own footage does.
pub fn trim_overlay_start(p: &Arc<Project>, index: usize, timeline_start: i64) -> Arc<Project> {
    let clip = p.overlays[index];
    let source = p.require_source(clip.source_id);

    let earliest = (if index > 0 {
        p.overlays[index - 1].range.end
    } else {
        0
    })
    .max(clip.range.start - to_output_frames(p, source, clip.source_start_frame));

    let latest = clip.range.end - MINIMUM_OVERLAY_FRAMES;
    if latest < earliest {
        return p.clone();
    }

    let start = timeline_start.clamp(earliest, latest);
    if start == clip.range.start {
        return p.clone();
    }

    let source_start =
        clip.source_start_frame + to_source_frames(p, source, start - clip.range.start);

    with_overlay(
        p,
        index,
        OverlayClip {
            range: FrameRange::new(start, clip.range.end),
            source_start_frame: source_start.max(0),
            ..clip
        },
    )
}

/// Moves an overlay's out-point on the timeline.
///
/// Nothing about the content moves — the clip still starts where it started and still
/// reads from the same place — so this is the simpler edge. It stops against the neighbour
/// ahead of it and against the end of its own source, which is the frame after which
/// extending it would show a still.
pub fn trim_overlay_end(p: &Arc<Project>, index: usize, timeline_end: i64) -> Arc<Project> {
    let clip = p.overlays[index];
    let source = p.require_source(clip.source_id);

    let earliest = clip.range.start + MINIMUM_OVERLAY_FRAMES;

    let room = p
        .overlays
        .get(index + 1)
        .map_or(p.duration_frames(), |next| next.range.start)
        .min(
            clip.range.start
                + to_output_frames(
                    p,
                    source,
                    (source.frame_count - clip.source_start_frame).max(0),
                ),
        );

    // Never shorter than it already is: a clip that somehow outruns its source can still
    // be pulled in, which is the only way out of that state.
    let latest = clip.range.end.max(room);
    if latest < earliest {
        return p.clone();
    }

    let end = timeline_end.clamp(earliest, latest);
    if end == clip.range.end {
        return p.clone();
    }

    with_overlay(
        p,
        index,
        OverlayClip {
            range: FrameRange::new(clip.range.start, end),
            ..clip
        },
    )
}

/// Converts a count of a source's own frames into output frames.
///
/// An overlay's source is frequently not the base video — the case the feature exists for
/// is a second camera — so it is frequently not at the project's rate either. The resolver
/// already rescales when it reads a clip; this and [`to_source_frames`] exist so the
/// limits on trimming one agree with what it will actually be able to show. Both floor, so
/// neither can claim a frame that is not there.
///
/// Public because the same question is asked one step earlier, when an overlay is being
/// placed: "how long is this clip going to be on the timeline?" is the source's frame
/// count through this conversion, and answering it with raw arithmetic would put the ghost
/// band and the trim limits on different rates.
pub fn to_output_frames(p: &Project, source: &SourceMedia, frames: i64) -> i64 {
    if source.frame_rate.equivalent_to(p.output.frame_rate) {
        frames
    } else {
        rational_math::rescale_floor(
            frames,
            source.frame_rate.inverse(),
            p.output.frame_rate.inverse(),
        )
    }
}

/// Converts a count of output frames into a source's own frames. See [`to_output_frames`].
pub fn to_source_frames(p: &Project, source: &SourceMedia, frames: i64) -> i64 {
    if source.frame_rate.equivalent_to(p.output.frame_rate) {
        frames
    } else {
        rational_math::rescale_floor(
            frames,
            p.output.frame_rate.inverse(),
            source.frame_rate.inverse(),
        )
    }
}

/// Toggles an overlay clip's audio.
///
/// Retained because the flag is part of a clip, but nothing reads it: the export mixes the
/// base track's audio and only that, deliberately — two angles of one event carry
/// near-identical sound, and summing them combs rather than enriches. The `M` key mutes
/// preview monitoring instead, which does not belong in the document at all.
pub fn toggle_overlay_mute(p: &Arc<Project>, index: usize) -> Arc<Project> {
    let clip = p.overlays[index];
    with_overlay(
        p,
        index,
        OverlayClip {
            muted: !clip.muted,
            ..clip
        },
    )
}

/// Slides where an overlay reads from in its own source, without moving it on the timeline.
///
/// What the audio sync writes when it finds the alignment in one go. Clamped so the
/// overlay cannot be pushed past the end of its source and start showing nothing.
pub fn set_overlay_source_start(
    p: &Arc<Project>,
    index: usize,
    source_start_frame: i64,
) -> Arc<Project> {
    let clip = p.overlays[index];
    let source = p.require_source(clip.source_id);
    let limit = (source.frame_count - clip.range.length()).max(0);

    let clamped = source_start_frame.clamp(0, limit);
    if clamped == clip.source_start_frame {
        return p.clone();
    }

    with_overlay(
        p,
        index,
        OverlayClip {
            source_start_frame: clamped,
            ..clip
        },
    )
}

fn with_overlay(p: &Arc<Project>, index: usize, clip: OverlayClip) -> Arc<Project> {
    let mut overlays = p.overlays.to_vec();
    overlays[index] = clip;
    Arc::new(Project {
        overlays: overlays.into(),
        ..Project::clone(p)
    })
}

// ---- base track helpers -------------------------------------------------------

fn ripple_base(segments: &[BaseSegment], cut: FrameRange) -> Vec<BaseSegment> {
    let split = split_base(segments, cut.start).unwrap_or_else(|| segments.to_vec());
    let split = split_base(&split, cut.end).unwrap_or(split);

    let mut result = Vec::with_capacity(split.len());
    let mut start = 0i64;

    for seg in split {
        // After the two splits above, every segment lies wholly inside or wholly outside
        // the cut, so this is a straight filter with a re-run prefix sum.
        if seg.timeline_start >= cut.start && seg.timeline_start + seg.length_frames <= cut.end {
            continue;
        }

        result.push(BaseSegment {
            timeline_start: start,
            ..seg
        });
        start += seg.length_frames;
    }

    result
}

/// Splits the segment containing `frame` in two. Returns `None` when the frame already
/// falls on a boundary or outside the track, so callers can skip a pointless rebuild.
fn split_base(segments: &[BaseSegment], frame: i64) -> Option<Vec<BaseSegment>> {
    let index = index_of_segment(segments, frame)?;

    let seg = segments[index];
    let offset = frame - seg.timeline_start;
    if offset <= 0 {
        return None; // already a boundary
    }

    let head = BaseSegment {
        length_frames: offset,
        ..seg
    };
    let tail = BaseSegment::new(
        frame,
        seg.length_frames - offset,
        seg.source_id,
        seg.source_start_frame + offset,
    );

    let mut result = segments.to_vec();
    result[index] = head;
    result.insert(index + 1, tail);
    Some(result)
}

fn index_of_segment(segments: &[BaseSegment], frame: i64) -> Option<usize> {
    segments
        .binary_search_by(|seg| {
            if frame < seg.timeline_start {
                std::cmp::Ordering::Greater
            } else if frame >= seg.timeline_start + seg.length_frames {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .ok()
}

// ---- span list helpers --------------------------------------------------------

/// Carves `range` out of a sorted, non-overlapping span list.
fn remove_span_range<T: Clone>(
    spans: &[T],
    range: FrameRange,
    get_range: impl Fn(&T) -> FrameRange,
    with_range: impl Fn(&T, FrameRange) -> T,
) -> Vec<T> {
    let mut result = Vec::with_capacity(spans.len() + 1);

    for span in spans {
        let r = get_range(span);
        if !r.overlaps(range) {
            result.push(span.clone());
            continue;
        }

        if r.start < range.start {
            result.push(with_range(span, FrameRange::new(r.start, range.start)));
        }
        if r.end > range.end {
            result.push(with_range(span, FrameRange::new(range.end, r.end)));
        }
    }

    result
}

/// Rewrites a span list through a rearrangement of the base track.
///
/// `blocks` is each moved block's old range, and where it now starts. `with_range`
/// rebuilds a span at its new range; its third argument is how far into the original span
/// the piece begins, which is what an overlay's source in-point has to advance by.
///
/// The blocks partition the timeline and only change order, so this is a permutation of
/// frames: every span comes out with the same total length it went in with, and the result
/// cannot overlap. Sorted on the way out because a span cut in two lands in two places
/// that need not be in the order the pieces were produced.
fn remap<T>(
    spans: &[T],
    blocks: &[(FrameRange, i64)],
    get_range: impl Fn(&T) -> FrameRange,
    with_range: impl Fn(&T, FrameRange, i64) -> T,
) -> Vec<T> {
    let mut result = Vec::with_capacity(spans.len());

    for span in spans {
        let range = get_range(span);

        for &(from, to) in blocks {
            let Some(piece) = range.intersect(from) else {
                continue;
            };

            let shift = to - from.start;
            result.push(with_range(
                span,
                piece.shift(shift),
                piece.start - range.start,
            ));
        }
    }

    result.sort_by_key(|span| get_range(span).start);
    result
}

fn insert<T>(mut spans: Vec<T>, span: T, get_range: impl Fn(&T) -> FrameRange) -> Vec<T> {
    let start = get_range(&span).start;
    let at = spans
        .iter()
        .position(|s| get_range(s).start >= start)
        .unwrap_or(spans.len());
    spans.insert(at, span);
    spans
}

/// Merges adjacent crop spans carrying the same rect.
///
/// A ripple delete through the middle of a crop leaves its head and tail touching with an
/// identical rect. Left alone, that redundant boundary would split the render plan and
/// cost an extra encode segment on export for no visible difference.
fn coalesce(crops: Vec<CropSpan>) -> Vec<CropSpan> {
    let mut result: Vec<CropSpan> = Vec::with_capacity(crops.len());

    for next in crops {
        match result.last_mut() {
            Some(current) if next.range.start == current.range.end && next.rect == current.rect => {
                current.range = FrameRange::new(current.range.start, next.range.end);
            }
            _ => result.push(next),
        }
    }

    result
}
