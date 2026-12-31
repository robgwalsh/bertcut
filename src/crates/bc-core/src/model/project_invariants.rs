//! The structural rules every [`Project`] must satisfy.
//!
//! Called after every edit in debug builds and from one test per edit operation. Ripple
//! delete rewrites positions across the whole document, so a violated invariant is the
//! earliest and cheapest signal that an edit is wrong — far cheaper than noticing a
//! misplaced cut in an exported file.

use std::collections::HashSet;

use super::{OutputFormat, Project, SourceMedia};
use crate::time::{FrameRange, rational_math};

/// Panics with the first violated invariant.
pub fn check(p: &Project) {
    if let Some(error) = validate(p) {
        panic!("Project invariant violated: {error}");
    }
}

/// Returns a description of the first violated invariant, or `None` when valid.
pub fn validate(p: &Project) -> Option<String> {
    let out = &p.output;
    if out.width <= 0 || out.height <= 0 {
        return Some(format!(
            "output size must be positive, was {}x{}",
            out.width, out.height
        ));
    }
    if out.frame_rate.num <= 0 || out.frame_rate.den <= 0 {
        return Some(format!(
            "output frame rate must be positive, was {}",
            out.frame_rate
        ));
    }

    let mut source_ids = HashSet::new();
    for s in p.sources.iter() {
        if !source_ids.insert(s.id) {
            return Some(format!("duplicate source id {}", s.id));
        }
    }

    // The base track is gapless and contiguous. Everything downstream — the prefix-sum
    // mapping, ripple delete, the render plan — assumes this holds.
    let mut expected_start = 0i64;
    for (i, seg) in p.base.iter().enumerate() {
        if seg.length_frames <= 0 {
            return Some(format!(
                "base[{i}] has non-positive length {}",
                seg.length_frames
            ));
        }
        if seg.timeline_start != expected_start {
            return Some(format!(
                "base[{i}] starts at {}, expected {expected_start} (gap or overlap)",
                seg.timeline_start
            ));
        }
        if seg.source_start_frame < 0 {
            return Some(format!(
                "base[{i}] has negative source start {}",
                seg.source_start_frame
            ));
        }
        if !source_ids.contains(&seg.source_id) {
            return Some(format!(
                "base[{i}] references unknown source id {}",
                seg.source_id
            ));
        }

        // A segment's length is in *timeline* frames; the frames it reads are its source's,
        // counted at the source's own rate. The two are only the same number when the rates
        // match, which is why this converts before comparing — appending a 15 fps clip to a
        // 30 fps project asks for twice as many timeline frames as it has source frames, and
        // comparing them directly rejected every mixed-rate import the resolver handles
        // perfectly well. The frame actually read for the last timeline frame is what has to
        // exist, so the conversion floors the last offset rather than the length.
        let src = p.require_source(seg.source_id);
        let last_source_offset = to_source_frames(seg.length_frames - 1, src, out);

        if seg.source_start_frame + last_source_offset >= src.frame_count {
            return Some(format!(
                "base[{i}] reads source frame {} past the source's {} frames",
                seg.source_start_frame + last_source_offset,
                src.frame_count
            ));
        }

        expected_start += seg.length_frames;
    }

    let duration = p.duration_frames();

    let crop_ranges: Vec<FrameRange> = p.crops.iter().map(|c| c.range).collect();
    if let Some(error) = validate_spans(&crop_ranges, duration, "Crops") {
        return Some(error);
    }

    for (i, crop) in p.crops.iter().enumerate() {
        let rect = crop.rect;
        if rect.w <= 0 || rect.h <= 0 {
            return Some(format!("crops[{i}] has non-positive size {rect}"));
        }
        if rect.x < 0 || rect.y < 0 || rect.right() > out.width || rect.bottom() > out.height {
            return Some(format!(
                "crops[{i}] rect {rect} falls outside the {}x{} output",
                out.width, out.height
            ));
        }

        // A crop may be any shape, but not any size: ffmpeg's crop filter fails outright
        // on an odd dimension with yuv420p, and a whole-timeline crop's size becomes the
        // delivered one, where an odd dimension fails again in the encoder.
        if rect.w % 2 != 0 || rect.h % 2 != 0 {
            return Some(format!("crops[{i}] rect {rect} has an odd dimension"));
        }
    }

    let overlay_ranges: Vec<FrameRange> = p.overlays.iter().map(|o| o.range).collect();
    if let Some(error) = validate_spans(&overlay_ranges, duration, "Overlays") {
        return Some(error);
    }

    for (i, clip) in p.overlays.iter().enumerate() {
        if !source_ids.contains(&clip.source_id) {
            return Some(format!(
                "overlays[{i}] references unknown source id {}",
                clip.source_id
            ));
        }
        if clip.source_start_frame < 0 {
            return Some(format!(
                "overlays[{i}] has negative source start {}",
                clip.source_start_frame
            ));
        }
        if clip.dest.w <= 0 || clip.dest.h <= 0 {
            return Some(format!(
                "overlays[{i}] has non-positive destination size {}",
                clip.dest
            ));
        }

        // A cut-out region is in the source's own pixels, so this is the one rectangle
        // checked against the footage rather than against the frame it lands on.
        if let Some(src) = clip.src {
            let media = p.require_source(clip.source_id);

            if src.w <= 0 || src.h <= 0 {
                return Some(format!(
                    "overlays[{i}] has non-positive source region {src}"
                ));
            }
            if src.w % 2 != 0 || src.h % 2 != 0 {
                return Some(format!(
                    "overlays[{i}] source region {src} has an odd dimension"
                ));
            }
            if src.x < 0 || src.y < 0 || src.right() > media.width || src.bottom() > media.height {
                return Some(format!(
                    "overlays[{i}] source region {src} falls outside the {}x{} source",
                    media.width, media.height
                ));
            }
        }
    }

    None
}

/// Converts an offset in timeline frames to an offset in the source's own frames.
///
/// The same mapping `timeline_resolver` reads through, and deliberately the same floor:
/// this must agree with what will actually be decoded, or it rejects documents that work
/// and accepts documents that do not.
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

fn validate_spans(ranges: &[FrameRange], duration: i64, name: &str) -> Option<String> {
    for (i, r) in ranges.iter().enumerate() {
        if r.is_empty() {
            return Some(format!("{name}[{i}] is empty {r}"));
        }
        if r.start < 0 || r.end > duration {
            return Some(format!(
                "{name}[{i}] {r} falls outside the timeline [0, {duration})"
            ));
        }
        if i > 0 && r.start < ranges[i - 1].end {
            return Some(format!(
                "{name}[{i}] {r} overlaps or precedes {name}[{}] {}",
                i - 1,
                ranges[i - 1]
            ));
        }
    }

    None
}
