//! Ripple delete is the operation the whole editor is built around and the one that
//! rewrites the most state, so it gets the heaviest coverage.

use bc_core::edits::timeline_edits;
use bc_core::model::project_invariants;
use bc_core::time::FrameRange;
use bc_core::timeline::TimelineResolver;

use crate::support;

#[test]
fn duration_shrinks_by_exactly_the_cut_length() {
    let rows: [(i64, i64); 4] = [
        (0, 100),    // from the very start
        (100, 300),  // from the middle
        (900, 1000), // to the very end
        (0, 1000),   // everything
    ];

    for (start, end) in rows {
        let p = support::single(1000);
        let before = p.duration_frames();

        let after = timeline_edits::ripple_delete(&p, FrameRange::new(start, end));

        assert_eq!(
            before - (end - start),
            after.duration_frames(),
            "row ({start}, {end})"
        );
        project_invariants::check(&after);
    }
}

/// The defining property: after removing [a,b), everything that used to be at p+(b-a)
/// is now at p. If this holds for every frame, the cut landed in exactly the right
/// place and nothing downstream slipped.
#[test]
fn frames_after_the_cut_shift_left_by_the_cut_length() {
    let p = support::single(1000);
    let cut = FrameRange::new(250, 400);

    let mut before_resolver = TimelineResolver::new(p.clone());
    let after = timeline_edits::ripple_delete(&p, cut);
    let mut after_resolver = TimelineResolver::new(after.clone());

    for t in 0..after.duration_frames() {
        let expected_original = if t < cut.start { t } else { t + cut.length() };

        let actual = after_resolver.resolve(t);
        let expected = before_resolver.resolve(expected_original);

        let actual = actual.expect("resolved after");
        let expected = expected.expect("resolved before");
        assert_eq!(expected.source_frame, actual.source_frame);
        assert_eq!(expected.source_id, actual.source_id);
    }
}

#[test]
fn cutting_everything_leaves_an_empty_but_valid_project() {
    let p = support::single(500);

    let after = timeline_edits::ripple_delete(&p, FrameRange::new(0, 500));

    assert_eq!(0, after.duration_frames());
    assert!(after.base.is_empty());
    project_invariants::check(&after);
}

#[test]
fn an_empty_cut_returns_the_project_unchanged() {
    let p = support::single(500);

    assert_eq!(
        p,
        timeline_edits::ripple_delete(&p, FrameRange::new(200, 200))
    );
    assert_eq!(
        p,
        timeline_edits::ripple_delete(&p, FrameRange::new(600, 900))
    );
}

#[test]
fn a_cut_past_the_end_is_clamped_to_the_timeline() {
    let p = support::single(500);

    let after = timeline_edits::ripple_delete(&p, FrameRange::new(400, 9999));

    assert_eq!(400, after.duration_frames());
    project_invariants::check(&after);
}

#[test]
fn successive_cuts_compose() {
    let p = support::single(1000);

    // Each cut is expressed against the timeline as it stands after the previous one,
    // which is what the UI does — the user marks in/out on what they can see.
    let mut after = timeline_edits::ripple_delete(&p, FrameRange::new(100, 200)); // 1000 -> 900
    after = timeline_edits::ripple_delete(&after, FrameRange::new(100, 200)); // 900  -> 800
    after = timeline_edits::ripple_delete(&after, FrameRange::new(0, 50)); // 800  -> 750

    assert_eq!(750, after.duration_frames());
    project_invariants::check(&after);

    let mut resolver = TimelineResolver::new(after);

    // The final cut took the first 50 frames of the timeline, which were still source
    // frames 0-49 — the two earlier cuts only removed content further along. So frame
    // 0 now shows source frame 50.
    assert_eq!(50, resolver.resolve(0).unwrap().source_frame);

    // Frame 50 sits just past where the two earlier cuts landed (old timeline 100,
    // which had already lost source frames 100-299), so it shows source frame 300.
    assert_eq!(300, resolver.resolve(50).unwrap().source_frame);
}

#[test]
fn base_track_stays_gapless_across_many_cuts() {
    let mut p = support::single(2000);

    for _ in 0..20 {
        p = timeline_edits::ripple_delete(&p, FrameRange::new(10, 40));
        project_invariants::check(&p);
    }

    assert_eq!(2000 - (20 * 30), p.duration_frames());
}
