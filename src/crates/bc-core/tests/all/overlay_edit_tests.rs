//! Moving, trimming and removing an overlay — what the strip's pointer does to a clip.
//!
//! The interesting half of these operations is what they refuse. Every mouse-move during a
//! drag is an edit, so an overlay that could push into its neighbour would consume it a few
//! frames at a time on the way past, and by the time the user let go there would be nothing
//! left to undo back to. Stopping against what is in the way — a neighbour, the ends of the
//! timeline, the end of the clip's own footage — is both the safe behaviour and the only
//! feedback the strip can give that something is there.

use std::sync::Arc;

use bc_core::edits::timeline_edits;
use bc_core::model::{EditorDocument, OverlayClip, Project, RectI, project_invariants};
use bc_core::time::FrameRange;

use crate::support;

fn with_overlays(clips: &[OverlayClip]) -> Arc<Project> {
    let p = support::two_sources(1000, 400);
    Arc::new(Project {
        overlays: clips.into(),
        ..Project::clone(&p)
    })
}

fn clip(start: i64, end: i64, source_start: i64) -> OverlayClip {
    OverlayClip::new(
        FrameRange::new(start, end),
        2,
        source_start,
        RectI::new(0, 0, 320, 192),
    )
}

#[test]
fn moving_shifts_the_clip_and_keeps_its_length() {
    let p = with_overlays(&[clip(100, 200, 0)]);

    let after = timeline_edits::set_overlay_start(&p, 0, 500);

    assert_eq!(FrameRange::new(500, 600), after.overlays[0].range);
    project_invariants::check(&after);
}

/// Moving a clip changes when it plays, not what it shows.
///
/// The counterpart to `set_overlay_source_start`, which changes what it shows and not
/// when. Dragging a synced overlay somewhere else must not desync it against its own
/// source — lining it up again is the expensive part of the job.
#[test]
fn moving_does_not_disturb_where_the_clip_reads_from() {
    let p = with_overlays(&[clip(100, 200, 137)]);

    let after = timeline_edits::set_overlay_start(&p, 0, 600);

    assert_eq!(137, after.overlays[0].source_start_frame);
    assert_eq!(2, after.overlays[0].source_id);
    assert_eq!(p.overlays[0].dest, after.overlays[0].dest);
}

#[test]
fn a_clip_cannot_be_dragged_off_the_front_of_the_timeline() {
    let p = with_overlays(&[clip(100, 200, 0)]);

    let after = timeline_edits::set_overlay_start(&p, 0, -400);

    assert_eq!(FrameRange::new(0, 100), after.overlays[0].range);
    project_invariants::check(&after);
}

#[test]
fn a_clip_cannot_be_dragged_off_the_end_of_the_timeline() {
    let p = with_overlays(&[clip(100, 200, 0)]);

    let after = timeline_edits::set_overlay_start(&p, 0, 5000);

    assert_eq!(FrameRange::new(900, 1000), after.overlays[0].range);
    assert_eq!(1000, after.duration_frames());
    project_invariants::check(&after);
}

#[test]
fn a_clip_stops_against_the_neighbour_ahead_of_it_rather_than_overwriting_it() {
    let p = with_overlays(&[clip(100, 200, 0), clip(400, 500, 0)]);

    let after = timeline_edits::set_overlay_start(&p, 0, 450);

    assert_eq!(FrameRange::new(300, 400), after.overlays[0].range);
    assert_eq!(FrameRange::new(400, 500), after.overlays[1].range);
    project_invariants::check(&after);
}

#[test]
fn a_clip_stops_against_the_neighbour_behind_it() {
    let p = with_overlays(&[clip(100, 200, 0), clip(400, 500, 0)]);

    let after = timeline_edits::set_overlay_start(&p, 1, 50);

    assert_eq!(FrameRange::new(100, 200), after.overlays[0].range);
    assert_eq!(FrameRange::new(200, 300), after.overlays[1].range);
    project_invariants::check(&after);
}

/// Neither the order of the list nor the count changes, so an index stays valid.
#[test]
fn moving_keeps_the_overlay_list_sorted_and_the_same_length() {
    let p = with_overlays(&[clip(100, 200, 0), clip(400, 500, 0), clip(700, 800, 0)]);

    let after = timeline_edits::set_overlay_start(&p, 1, 690);

    assert_eq!(3, after.overlays.len());
    assert_eq!(FrameRange::new(600, 700), after.overlays[1].range);
    project_invariants::check(&after);
}

#[test]
fn a_clip_wedged_between_two_others_does_not_move() {
    let p = with_overlays(&[clip(0, 100, 0), clip(100, 200, 0), clip(200, 300, 0)]);

    let after = timeline_edits::set_overlay_start(&p, 1, 250);

    assert!(Arc::ptr_eq(&p, &after));
}

#[test]
fn asking_for_where_it_already_is_changes_nothing() {
    let p = with_overlays(&[clip(100, 200, 0)]);

    assert!(Arc::ptr_eq(
        &p,
        &timeline_edits::set_overlay_start(&p, 0, 100)
    ));
}

// ---- trimming ------------------------------------------------------------------

#[test]
fn trimming_the_front_moves_the_in_point_and_the_content_with_it() {
    let p = with_overlays(&[clip(100, 200, 40)]);

    let after = timeline_edits::trim_overlay_start(&p, 0, 130);

    assert_eq!(FrameRange::new(130, 200), after.overlays[0].range);

    // The 30 frames taken off the front are 30 frames further into the source, so every
    // frame the clip still covers shows exactly what it showed before.
    assert_eq!(70, after.overlays[0].source_start_frame);
    project_invariants::check(&after);
}

#[test]
fn trimming_the_back_moves_only_the_out_point() {
    let p = with_overlays(&[clip(100, 200, 40)]);

    let after = timeline_edits::trim_overlay_end(&p, 0, 160);

    assert_eq!(FrameRange::new(100, 160), after.overlays[0].range);
    assert_eq!(40, after.overlays[0].source_start_frame);
    project_invariants::check(&after);
}

/// Dragging the front edge backwards lengthens the clip, up to its own footage.
#[test]
fn the_front_can_be_pulled_back_no_further_than_the_source_reaches() {
    let p = with_overlays(&[clip(100, 200, 25)]);

    let after = timeline_edits::trim_overlay_start(&p, 0, 0);

    assert_eq!(FrameRange::new(75, 200), after.overlays[0].range);
    assert_eq!(0, after.overlays[0].source_start_frame);
    project_invariants::check(&after);
}

/// The back stops where the source runs out — 400 frames of it, read from frame 40.
#[test]
fn the_back_can_be_pulled_out_no_further_than_the_source_reaches() {
    let p = with_overlays(&[clip(100, 200, 40)]);

    let after = timeline_edits::trim_overlay_end(&p, 0, 900);

    assert_eq!(FrameRange::new(100, 460), after.overlays[0].range);
    project_invariants::check(&after);
}

/// With footage to spare at both ends, so it is the neighbours doing the stopping.
#[test]
fn trimming_stops_against_the_neighbours() {
    let p = with_overlays(&[clip(100, 200, 0), clip(400, 500, 300)]);

    let back = timeline_edits::trim_overlay_start(&p, 1, 0);
    assert_eq!(FrameRange::new(200, 500), back.overlays[1].range);
    project_invariants::check(&back);

    let forward = timeline_edits::trim_overlay_end(&p, 0, 900);
    assert_eq!(FrameRange::new(100, 400), forward.overlays[0].range);
    project_invariants::check(&forward);
}

#[test]
fn an_edge_cannot_be_dragged_through_the_other_one() {
    let p = with_overlays(&[clip(100, 200, 0)]);

    let front = timeline_edits::trim_overlay_start(&p, 0, 900);
    assert_eq!(FrameRange::new(199, 200), front.overlays[0].range);
    project_invariants::check(&front);

    let back = timeline_edits::trim_overlay_end(&p, 0, -900);
    assert_eq!(FrameRange::new(100, 101), back.overlays[0].range);
    project_invariants::check(&back);
}

#[test]
fn the_back_cannot_be_pulled_past_the_end_of_the_timeline() {
    let p = with_overlays(&[clip(900, 950, 0)]);

    let after = timeline_edits::trim_overlay_end(&p, 0, 1200);

    assert_eq!(FrameRange::new(900, 1000), after.overlays[0].range);
    assert_eq!(1000, after.duration_frames());
    project_invariants::check(&after);
}

/// A 60 fps overlay on a 30 fps project spends two of its own frames per timeline frame,
/// so its limits are half what a naive count would give.
///
/// The overlay source is usually a second camera, so a source at a different rate from
/// the project is the ordinary case rather than the exotic one. The resolver already
/// rescales when it reads the clip; if the trim did not, the last stretch of a clip
/// pulled to its "limit" would sit past the end of its own footage.
#[test]
fn a_source_at_another_rate_is_counted_in_its_own_frames() {
    let p = timeline_edits::import_source(
        &support::single(1000),
        support::source_sized(0, 400, 1280, 768, 60),
        false,
    );

    let p = Arc::new(Project {
        overlays: [clip(100, 200, 0)].as_slice().into(),
        ..Project::clone(&p)
    });

    // 400 source frames at 60 fps is 200 output frames at 30.
    let after = timeline_edits::trim_overlay_end(&p, 0, 900);

    assert_eq!(FrameRange::new(100, 300), after.overlays[0].range);
    project_invariants::check(&after);
}

// ---- removing ------------------------------------------------------------------

#[test]
fn removing_takes_out_the_clip_at_that_index_and_leaves_the_rest() {
    let p = with_overlays(&[clip(100, 200, 0), clip(400, 500, 0), clip(700, 800, 0)]);

    let after = timeline_edits::remove_overlay(&p, 1);

    assert_eq!(2, after.overlays.len());
    assert_eq!(FrameRange::new(100, 200), after.overlays[0].range);
    assert_eq!(FrameRange::new(700, 800), after.overlays[1].range);
    project_invariants::check(&after);
}

/// A drag is hundreds of applies and must leave one undo step.
///
/// The gesture id is what does it — see `EditorDocument::apply`. Without it, undoing a
/// drag would walk the clip back across the timeline one mouse-move at a time.
#[test]
fn a_whole_drag_undoes_in_one_step() {
    let mut document = EditorDocument::new(with_overlays(&[clip(100, 200, 0)]));

    let mut frame = 110;
    while frame <= 400 {
        let target = frame;
        document.apply(
            "Move overlay",
            |p| timeline_edits::set_overlay_start(p, 0, target),
            Some("overlay-drag-1"),
        );
        frame += 10;
    }

    assert_eq!(
        FrameRange::new(400, 500),
        document.current().overlays[0].range
    );

    document.undo();

    assert_eq!(
        FrameRange::new(100, 200),
        document.current().overlays[0].range
    );
    assert!(!document.can_undo());
}
