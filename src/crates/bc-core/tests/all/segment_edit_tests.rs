//! Rearranging and removing whole base segments — what the strip's pointer does to a piece
//! of the film itself.
//!
//! The base track is a gapless prefix sum, so a reorder is not a swap of two fields: every
//! position after the moved block changes, and everything addressed by timeline range —
//! crops, overlays — has to be carried across with the picture it was put on. These tests are
//! mostly about that second part, because it is the part that can be silently wrong: nothing
//! about a project with a crop in the wrong place fails to open, it just zooms into somebody
//! else's face.

use std::sync::Arc;

use bc_core::edits::timeline_edits;
use bc_core::model::{BaseSegment, OverlayClip, Project, RectI, project_invariants};
use bc_core::time::FrameRange;
use bc_core::timeline::TimelineResolver;

use crate::support;

/// Three 100-frame segments of one source, in order.
fn three_segments() -> Arc<Project> {
    let p = timeline_edits::import_source(&support::empty(), support::source(0, 300), true);

    support::with_base(
        &p,
        &[
            BaseSegment::new(0, 100, 1, 0),
            BaseSegment::new(100, 100, 1, 100),
            BaseSegment::new(200, 100, 1, 200),
        ],
    )
}

fn source_frame_at(p: &Arc<Project>, frame: i64) -> i64 {
    TimelineResolver::new(p.clone())
        .resolve(frame)
        .unwrap()
        .source_frame
}

#[test]
fn moving_a_segment_later_puts_the_others_in_front_of_it() {
    let after = timeline_edits::move_segment(&three_segments(), 0, 2);

    // The old middle and last segments now lead, and the old first one plays last.
    assert_eq!(100, source_frame_at(&after, 0));
    assert_eq!(200, source_frame_at(&after, 100));
    assert_eq!(0, source_frame_at(&after, 200));

    assert_eq!(300, after.duration_frames());
    project_invariants::check(&after);
}

#[test]
fn moving_a_segment_earlier_is_the_same_thing_backwards() {
    let after = timeline_edits::move_segment(&three_segments(), 2, 0);

    assert_eq!(200, source_frame_at(&after, 0));
    assert_eq!(0, source_frame_at(&after, 100));
    assert_eq!(100, source_frame_at(&after, 200));
    project_invariants::check(&after);
}

/// The defining property: a reorder is a permutation of the timeline, so every frame that
/// was somewhere before is somewhere now, and none of them changed what they show.
#[test]
fn every_frame_survives_a_reorder_and_shows_what_it_showed() {
    let before = three_segments();
    let after = timeline_edits::move_segment(&before, 1, 0);

    let mut was: Vec<i64> = (0..before.duration_frames())
        .map(|t| source_frame_at(&before, t))
        .collect();
    was.sort_unstable();

    let mut now: Vec<i64> = (0..after.duration_frames())
        .map(|t| source_frame_at(&after, t))
        .collect();
    now.sort_unstable();

    assert_eq!(was, now);
}

#[test]
fn an_overlay_travels_with_the_segment_it_sits_on() {
    let mut p = three_segments();
    p = timeline_edits::import_source(&p, support::source(0, 400), false);
    p = timeline_edits::add_overlay(
        &p,
        OverlayClip::new(FrameRange::new(120, 180), 2, 40, RectI::new(0, 0, 320, 192)),
    );

    // The middle segment goes to the front, so the overlay on it goes with it: 20 frames
    // in from the segment's start, wherever that start now is.
    let after = timeline_edits::move_segment(&p, 1, 0);

    assert_eq!(1, after.overlays.len());
    let moved = after.overlays[0];
    assert_eq!(FrameRange::new(20, 80), moved.range);
    assert_eq!(40, moved.source_start_frame);
    project_invariants::check(&after);
}

#[test]
fn a_crop_travels_with_the_segment_it_was_applied_to() {
    let p = timeline_edits::set_crop(
        &three_segments(),
        FrameRange::new(200, 300),
        support::half_crop(100, 60),
    );

    let after = timeline_edits::move_segment(&p, 2, 0);

    assert_eq!(1, after.crops.len());
    let crop = after.crops[0];
    assert_eq!(FrameRange::new(0, 100), crop.range);
    assert_eq!(support::half_crop(100, 60), crop.rect);
    project_invariants::check(&after);
}

/// A span across two segments that are being pulled apart is cut in two, and each half
/// goes on showing what it showed.
#[test]
fn a_span_across_a_seam_is_split_and_both_halves_keep_their_content() {
    let mut p = three_segments();
    p = timeline_edits::import_source(&p, support::source(0, 400), false);
    p = timeline_edits::add_overlay(
        &p,
        OverlayClip::new(FrameRange::new(150, 250), 2, 0, RectI::new(0, 0, 320, 192)),
    );

    // Segment 1 carries frames 150-200 of the overlay's first 50 frames; segment 2 carries
    // the rest. Moving segment 1 to the front separates them.
    let after = timeline_edits::move_segment(&p, 1, 0);

    assert_eq!(2, after.overlays.len());

    // The half that travelled: the overlay's own first 50 frames, now at the front.
    assert_eq!(FrameRange::new(50, 100), after.overlays[0].range);
    assert_eq!(0, after.overlays[0].source_start_frame);

    // The half that stayed on segment 2: still the overlay's frames 50-100.
    assert_eq!(FrameRange::new(200, 250), after.overlays[1].range);
    assert_eq!(50, after.overlays[1].source_start_frame);

    project_invariants::check(&after);
}

/// Two halves of one crop brought back together are one crop again.
#[test]
fn crop_halves_that_meet_again_are_merged() {
    let p = timeline_edits::set_crop(
        &three_segments(),
        FrameRange::new(0, 200),
        support::half_crop(100, 60),
    );
    assert_eq!(1, p.crops.len());

    // Swapping the first two segments leaves the crop covering the same two, still whole.
    let after = timeline_edits::move_segment(&p, 0, 1);

    assert_eq!(1, after.crops.len());
    let crop = after.crops[0];
    assert_eq!(FrameRange::new(0, 200), crop.range);
    project_invariants::check(&after);
}

#[test]
fn an_impossible_move_changes_nothing() {
    // C# row (-1, 2): a negative index has no usize spelling; usize::MAX is out of range
    // in the same way.
    let rows: [(usize, usize); 4] = [(0, 0), (1, 1), (usize::MAX, 2), (3, 0)];

    for (index, destination) in rows {
        let p = three_segments();
        assert!(
            Arc::ptr_eq(&p, &timeline_edits::move_segment(&p, index, destination)),
            "row ({index}, {destination})"
        );
    }
}

#[test]
fn a_destination_past_the_end_lands_on_the_end() {
    let after = timeline_edits::move_segment(&three_segments(), 0, 99);

    assert_eq!(0, source_frame_at(&after, 200));
    project_invariants::check(&after);
}

// ---- removing ------------------------------------------------------------------

#[test]
fn removing_a_segment_closes_the_gap_behind_it() {
    let after = timeline_edits::remove_segment(&three_segments(), 1);

    assert_eq!(200, after.duration_frames());
    assert_eq!(0, source_frame_at(&after, 0));
    assert_eq!(200, source_frame_at(&after, 100));
    project_invariants::check(&after);
}

/// Removing a segment is a ripple delete of its range, so everything that follows one
/// follows the other — including what happens to the overlays on top.
#[test]
fn removing_a_segment_is_the_ripple_delete_of_its_range() {
    let mut p = three_segments();
    p = timeline_edits::import_source(&p, support::source(0, 400), false);
    p = timeline_edits::add_overlay(
        &p,
        OverlayClip::new(FrameRange::new(220, 260), 2, 0, RectI::new(0, 0, 320, 192)),
    );

    assert_eq!(
        timeline_edits::ripple_delete(&p, FrameRange::new(100, 200)),
        timeline_edits::remove_segment(&p, 1)
    );
}

#[test]
fn removing_the_only_segment_leaves_an_empty_but_valid_project() {
    let p = support::single(500);

    let after = timeline_edits::remove_segment(&p, 0);

    assert_eq!(0, after.duration_frames());
    assert!(after.base.is_empty());
    project_invariants::check(&after);
}

#[test]
fn removing_something_that_is_not_there_changes_nothing() {
    let p = three_segments();

    assert!(Arc::ptr_eq(&p, &timeline_edits::remove_segment(&p, 3)));
    // C# also passes -1; there is no negative usize, so usize::MAX stands for it.
    assert!(Arc::ptr_eq(
        &p,
        &timeline_edits::remove_segment(&p, usize::MAX)
    ));
}
