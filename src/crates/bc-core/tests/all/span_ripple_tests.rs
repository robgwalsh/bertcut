//! The exhaustive case table for span rippling. Every way a crop or overlay can sit
//! relative to a cut gets an explicit assertion, because a span that is silently dropped,
//! left at a stale position, or split with the wrong source offset produces a defect that
//! only shows up in an exported file.

use bc_core::edits::span_ripple;
use bc_core::model::{CropSpan, OverlayClip, RectI};
use bc_core::time::FrameRange;

use crate::support;

/// The cut is [200, 300) throughout, so it removes 100 frames.
const CUT: FrameRange = FrameRange::new(200, 300);

fn ripple_crops(ranges: &[FrameRange]) -> Vec<FrameRange> {
    let crops: Vec<CropSpan> = ranges
        .iter()
        .map(|&r| CropSpan::new(r, support::half_crop(100, 60)))
        .collect();
    let result = span_ripple::apply(
        &crops,
        CUT,
        |c| c.range,
        |c, r, _| CropSpan { range: r, ..*c },
    );
    result.iter().map(|c| c.range).collect()
}

fn ripple_overlays(clip: OverlayClip) -> Vec<OverlayClip> {
    span_ripple::apply(
        &[clip],
        CUT,
        |o| o.range,
        |o, r, consumed| OverlayClip {
            range: r,
            source_start_frame: o.source_start_frame + consumed,
            ..*o
        },
    )
}

#[test]
fn span_entirely_before_the_cut_is_untouched() {
    let result = ripple_crops(&[FrameRange::new(50, 150)]);
    assert_eq!(vec![FrameRange::new(50, 150)], result);
}

#[test]
fn span_ending_exactly_at_the_cut_start_is_untouched() {
    let result = ripple_crops(&[FrameRange::new(50, 200)]);
    assert_eq!(vec![FrameRange::new(50, 200)], result);
}

#[test]
fn span_entirely_inside_the_cut_is_dropped() {
    let result = ripple_crops(&[FrameRange::new(220, 280)]);
    assert!(result.is_empty());
}

#[test]
fn span_exactly_matching_the_cut_is_dropped() {
    let result = ripple_crops(&[CUT]);
    assert!(result.is_empty());
}

#[test]
fn span_entirely_after_the_cut_shifts_left_by_the_cut_length() {
    let result = ripple_crops(&[FrameRange::new(400, 500)]);
    assert_eq!(vec![FrameRange::new(300, 400)], result);
}

#[test]
fn span_starting_exactly_at_the_cut_end_shifts_left() {
    let result = ripple_crops(&[FrameRange::new(300, 400)]);
    assert_eq!(vec![FrameRange::new(200, 300)], result);
}

#[test]
fn span_overhanging_the_cut_start_is_truncated_at_the_cut() {
    let result = ripple_crops(&[FrameRange::new(150, 250)]);
    assert_eq!(vec![FrameRange::new(150, 200)], result);
}

#[test]
fn span_overhanging_the_cut_end_moves_to_the_cut_start() {
    let result = ripple_crops(&[FrameRange::new(250, 400)]);
    assert_eq!(vec![FrameRange::new(200, 300)], result);
}

#[test]
fn span_straddling_the_whole_cut_splits_into_adjacent_head_and_tail() {
    // The span keeps [150,200) and [300,400); the latter slides left onto the former's
    // end, so 250 frames of span become 150 covering [150,300).
    let result = ripple_crops(&[FrameRange::new(150, 400)]);
    assert_eq!(
        vec![FrameRange::new(150, 200), FrameRange::new(200, 300)],
        result
    );
}

/// An overlay straddling a cut must split rather than join: its tail resumes at a
/// later point in its own source, so collapsing the halves would slide the overlaid
/// footage by the length of the cut.
#[test]
fn straddling_overlay_splits_and_its_tail_advances_its_source_offset() {
    let clip = OverlayClip {
        source_start_frame: 1000,
        ..OverlayClip::new(
            FrameRange::new(150, 400),
            2,
            1000,
            RectI::new(0, 0, 320, 192),
        )
    };

    let result = ripple_overlays(clip);

    assert_eq!(2, result.len());

    // Head keeps the original source offset.
    assert_eq!(FrameRange::new(150, 200), result[0].range);
    assert_eq!(1000, result[0].source_start_frame);

    // Tail sits immediately after the head. It originally began at timeline 300, which
    // was 150 frames into the clip, so its source offset advances by 150 — and this is
    // exactly why the halves cannot be joined: the tail shows different footage.
    assert_eq!(FrameRange::new(200, 300), result[1].range);
    assert_eq!(1150, result[1].source_start_frame);
}

#[test]
fn overlay_overhanging_the_cut_end_advances_its_source_offset() {
    let clip = OverlayClip::new(
        FrameRange::new(250, 400),
        2,
        500,
        RectI::new(0, 0, 320, 192),
    );

    let result = ripple_overlays(clip);

    assert_eq!(1, result.len());
    let only = result[0];
    assert_eq!(FrameRange::new(200, 300), only.range);

    // The clip lost its first 50 frames (timeline 250-300 fell inside the cut).
    assert_eq!(550, only.source_start_frame);
}

#[test]
fn overlay_entirely_after_the_cut_keeps_its_source_offset() {
    let clip = OverlayClip::new(
        FrameRange::new(400, 500),
        2,
        500,
        RectI::new(0, 0, 320, 192),
    );

    let result = ripple_overlays(clip);

    assert_eq!(1, result.len());
    let only = result[0];
    assert_eq!(FrameRange::new(300, 400), only.range);
    assert_eq!(500, only.source_start_frame); // shifted in time, same content
}

#[test]
fn multiple_spans_are_all_handled_in_one_pass() {
    let result = ripple_crops(&[
        FrameRange::new(0, 100),   // before  -> unchanged
        FrameRange::new(220, 260), // inside  -> dropped
        FrameRange::new(350, 400), // after   -> shifted
    ]);

    assert_eq!(
        vec![FrameRange::new(0, 100), FrameRange::new(250, 300)],
        result
    );
}
