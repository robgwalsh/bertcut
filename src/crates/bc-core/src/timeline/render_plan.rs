//! Flattens a [`Project`] into spans the export pipeline can turn into one ffmpeg
//! invocation each.
//!
//! This is the other half of the preview/export contract: `TimelineResolver` answers per
//! frame for the compositor, this answers per span for the argument builder, and a
//! property test asserts they agree for every frame of a generated project. Two
//! independent implementations of crop and overlay geometry would eventually disagree at
//! some rounding boundary; deriving both from one place is what prevents that.
//!
//! Because each segment carries exactly one crop and at most one overlay, an exported
//! segment needs only a single `crop`/`scale`/`overlay` chain with no per-frame
//! expressions in the geometry.

use std::collections::BTreeSet;
use std::sync::Arc;

use super::TimelineResolver;
use crate::model::{OverlayClip, Project, RectI};
use crate::time::FrameRange;

/// A stretch of timeline over which source, crop, and overlay are all constant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlatSegment {
    pub timeline: FrameRange,
    pub source_id: i32,
    pub source_start_frame: i64,
    pub crop: Option<RectI>,
    pub overlay: Option<OverlayClip>,
    pub overlay_source_start_frame: i64,
}

pub fn build(p: &Arc<Project>) -> Vec<FlatSegment> {
    if p.base.is_empty() {
        return Vec::new();
    }

    let cuts = collect_boundaries(p);
    let mut result = Vec::with_capacity(cuts.len());
    let mut resolver = TimelineResolver::new(p.clone());

    for pair in cuts.windows(2) {
        let range = FrameRange::new(pair[0], pair[1]);
        if range.is_empty() {
            continue;
        }

        // Every frame in the span resolves identically by construction, so the first
        // frame describes the whole span.
        let Some(head) = resolver.resolve(range.start) else {
            continue;
        };

        result.push(FlatSegment {
            timeline: range,
            source_id: head.source_id,
            source_start_frame: head.source_frame,
            crop: head.crop,
            overlay: head.overlay,
            overlay_source_start_frame: head.overlay_source_frame,
        });
    }

    result
}

/// Every frame at which the output's description can change: base segment edges and both
/// ends of each crop and overlay span.
fn collect_boundaries(p: &Project) -> Vec<i64> {
    let duration = p.duration_frames();
    let mut set = BTreeSet::from([0, duration]);

    set.extend(p.base.iter().map(|seg| seg.timeline_start));
    set.extend(
        p.crops
            .iter()
            .flat_map(|crop| [crop.range.start, crop.range.end]),
    );
    set.extend(
        p.overlays
            .iter()
            .flat_map(|overlay| [overlay.range.start, overlay.range.end]),
    );

    set.into_iter()
        .filter(|f| (0..=duration).contains(f))
        .collect()
}
