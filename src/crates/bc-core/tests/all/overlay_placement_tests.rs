//! Choosing what an overlay shows, and working out where it can go.
//!
//! The arithmetic behind the three ways of starting an overlay. All of it is pure, so none of
//! it needs the window the interface tests drive — see `tools/ui/overlay-place.bcs` for
//! the questions that genuinely are about the strip.

use std::sync::Arc;

use bc_core::edits::{OverlayContent, overlay_placement, timeline_edits};
use bc_core::model::{BaseSegment, OverlayClip, Project, RectI};
use bc_core::time::FrameRange;
use bc_core::timeline::TimelineResolver;

use crate::support;

/// The id the fixtures' first source gets: `timeline_edits::import_source` assigns ids,
/// starting at 1, rather than taking the one the builder was handed.
const SRC: i32 = 1;

fn with_overlays(p: &Arc<Project>, clips: &[OverlayClip]) -> Arc<Project> {
    Arc::new(Project {
        overlays: clips.into(),
        ..Project::clone(p)
    })
}

// ---- what the three choices show ----

#[test]
fn a_marked_range_reads_the_source_frames_underneath_it() {
    let p = support::single(300);

    let content = overlay_placement::from_timeline_range(&p, FrameRange::new(40, 100));

    let content = content.expect("content");
    assert_eq!(SRC, content.source_id);
    assert_eq!(40, content.source_start_frame);
    assert_eq!(60, content.length_frames);
}

#[test]
fn a_marked_range_reads_through_the_cut_it_lands_in_rather_than_from_the_front() {
    // The back half of the source moved to the front: timeline 0 now shows source 150.
    let p = support::with_base(
        &support::single(300),
        &[
            BaseSegment::new(0, 150, SRC, 150),
            BaseSegment::new(150, 150, SRC, 0),
        ],
    );

    let content = overlay_placement::from_timeline_range(&p, FrameRange::new(10, 40)).unwrap();

    assert_eq!(160, content.source_start_frame);
    assert_eq!(30, content.length_frames);
}

#[test]
fn a_marked_range_spanning_a_cut_stops_at_the_cut() {
    // An overlay clip reads one contiguous run of one source. A range crossing a join
    // cannot be honoured as asked, and the half the user can see is the first one.
    let p = support::with_base(
        &support::single(300),
        &[
            BaseSegment::new(0, 100, SRC, 200),
            BaseSegment::new(100, 100, SRC, 0),
        ],
    );

    let content = overlay_placement::from_timeline_range(&p, FrameRange::new(60, 160)).unwrap();

    assert_eq!(260, content.source_start_frame);
    assert_eq!(40, content.length_frames);
}

#[test]
fn a_marked_range_cannot_promise_more_frames_than_the_source_has_left() {
    // Reading from source frame 280 of a 300-frame file leaves 20, however long the mark is.
    let p = support::with_base(&support::single(300), &[BaseSegment::new(0, 300, SRC, 280)]);

    let content = overlay_placement::from_timeline_range(&p, FrameRange::new(0, 200)).unwrap();

    assert_eq!(280, content.source_start_frame);
    assert_eq!(20, content.length_frames);
}

#[test]
fn a_segment_is_taken_whole_and_needs_no_conversion() {
    let p = support::with_base(
        &support::single(300),
        &[
            BaseSegment::new(0, 100, SRC, 0),
            BaseSegment::new(100, 80, SRC, 220),
        ],
    );

    let content = overlay_placement::from_segment(&p, 1).unwrap();

    assert_eq!(220, content.source_start_frame);
    assert_eq!(80, content.length_frames);
}

#[test]
fn a_segment_index_that_no_longer_exists_is_refused_rather_than_thrown() {
    let p = support::single(300);

    assert_eq!(None, overlay_placement::from_segment(&p, 7));
    // C# also passes -1; there is no negative usize, so usize::MAX stands for it.
    assert_eq!(None, overlay_placement::from_segment(&p, usize::MAX));
}

#[test]
fn a_whole_file_is_measured_in_timeline_frames_not_its_own() {
    // A 60 fps take on a 30 fps timeline: 400 of its frames occupy 200 of the output's.
    let p = timeline_edits::import_source(
        &support::single(300),
        support::source_sized(1, 400, 1280, 768, 60),
        false,
    );

    let content = overlay_placement::from_whole_source(&p, p.sources.last().unwrap().id).unwrap();

    assert_eq!(0, content.source_start_frame);
    assert_eq!(200, content.length_frames);
}

// ---- where it lands ----

#[test]
fn a_clip_starts_at_the_playhead_and_keeps_the_length_that_was_chosen() {
    let p = support::single(300);
    let content = OverlayContent::new(SRC, 0, 60);

    assert_eq!(
        FrameRange::new(40, 100),
        overlay_placement::range_at(&p, content, 40)
    );
}

#[test]
fn a_clip_stops_against_the_end_of_the_timeline_rather_than_being_cut_short() {
    // The length was settled when the content was chosen. Coming out shorter because the
    // playhead was near the end would break the promise the choice just made.
    let p = support::single(300);
    let content = OverlayContent::new(SRC, 0, 60);

    assert_eq!(
        FrameRange::new(240, 300),
        overlay_placement::range_at(&p, content, 280)
    );
}

#[test]
fn a_clip_stops_against_the_one_in_front_of_it() {
    let p = with_overlays(
        &support::single(300),
        &[OverlayClip::new(
            FrameRange::new(200, 260),
            SRC,
            0,
            RectI::default(),
        )],
    );

    let content = OverlayContent::new(SRC, 0, 60);

    assert_eq!(
        FrameRange::new(140, 200),
        overlay_placement::range_at(&p, content, 180)
    );
}

#[test]
fn landing_on_a_clip_puts_the_new_one_after_it() {
    let p = with_overlays(
        &support::single(300),
        &[OverlayClip::new(
            FrameRange::new(100, 160),
            SRC,
            0,
            RectI::default(),
        )],
    );

    let content = OverlayContent::new(SRC, 0, 60);

    assert_eq!(
        FrameRange::new(160, 220),
        overlay_placement::range_at(&p, content, 130)
    );
}

#[test]
fn a_gap_too_small_to_hold_the_clip_is_the_one_case_that_truncates() {
    // Clamping has no answer here — no position fits — so the range is short, and the
    // faint band saying so is the only warning there is.
    let p = with_overlays(
        &support::single(300),
        &[
            OverlayClip::new(FrameRange::new(0, 100), SRC, 0, RectI::default()),
            OverlayClip::new(FrameRange::new(130, 300), SRC, 0, RectI::default()),
        ],
    );

    let content = OverlayContent::new(SRC, 0, 60);

    assert_eq!(
        FrameRange::new(100, 130),
        overlay_placement::range_at(&p, content, 110)
    );
}

#[test]
fn placing_never_overlaps_an_existing_clip_so_adding_one_never_truncates_a_neighbour() {
    // The property the clamping exists for. AddOverlay truncates whatever it lands on, and
    // that is exactly what a full-length source dropped near an existing clip used to do —
    // eating it on one keypress with nothing on screen beforehand.
    let p = with_overlays(
        &support::single(300),
        &[OverlayClip::new(
            FrameRange::new(150, 210),
            SRC,
            0,
            RectI::default(),
        )],
    );

    let content = OverlayContent::new(SRC, 0, 80);

    for playhead in 0..300 {
        let range = overlay_placement::range_at(&p, content, playhead);
        if range.is_empty() {
            continue;
        }

        let next =
            timeline_edits::add_overlay(&p, OverlayClip::new(range, SRC, 0, RectI::default()));

        assert_eq!(2, next.overlays.len());
        assert!(
            next.overlays
                .iter()
                .any(|o| o.range == FrameRange::new(150, 210))
        );
    }
}

#[test]
fn where_it_reads_from_is_settled_by_the_choice_and_never_by_where_it_lands() {
    // The whole point of choosing the content first: moving the playhead moves the clip,
    // it does not slide what the clip is showing.
    let p = support::single(300);
    let content = OverlayContent::new(SRC, 120, 60);

    for playhead in 0..300 {
        let range = overlay_placement::range_at(&p, content, playhead);
        if range.is_empty() {
            continue;
        }

        assert_eq!(60, range.length());
    }
}

// ---- the inverse mapping the audio sync needs ----

#[test]
fn a_source_frame_that_was_cut_out_of_the_timeline_shows_nowhere() {
    // Not an error: the base track is what survived the cutting, and a sync that snapped
    // to the nearest surviving frame instead would be confidently wrong.
    let p = support::with_base(&support::single(300), &[BaseSegment::new(0, 100, SRC, 0)]);

    assert_eq!(
        None,
        TimelineResolver::new(p).timeline_frame_of(SRC, 200, 0)
    );
}

#[test]
fn a_source_frame_is_found_through_the_segment_that_holds_it() {
    let p = support::with_base(
        &support::single(300),
        &[
            BaseSegment::new(0, 100, SRC, 200),
            BaseSegment::new(100, 100, SRC, 0),
        ],
    );

    assert_eq!(
        Some(30),
        TimelineResolver::new(p.clone()).timeline_frame_of(SRC, 230, 0)
    );
    assert_eq!(
        Some(140),
        TimelineResolver::new(p).timeline_frame_of(SRC, 40, 0)
    );
}

#[test]
fn a_frame_the_edit_shows_twice_answers_with_the_one_nearest_where_we_are() {
    let p = support::with_base(
        &support::single(300),
        &[
            BaseSegment::new(0, 50, SRC, 0),
            BaseSegment::new(50, 50, SRC, 0),
        ],
    );

    let resolver = TimelineResolver::new(p);

    assert_eq!(Some(10), resolver.timeline_frame_of(SRC, 10, 0));
    assert_eq!(Some(60), resolver.timeline_frame_of(SRC, 10, 90));
}
