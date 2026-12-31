//! Appending a source that runs at a different rate from the project.
//!
//! A base segment's length is in *timeline* frames; the frames it reads are its source's,
//! counted at the source's own rate. `TimelineResolver` has always converted between the
//! two, and `timeline_edits::import_source` has always written the converted length — but
//! `project_invariants` compared the timeline length directly against the source's frame
//! count, so every mixed-rate append was rejected as reading past the end of its own source.
//! A 15 fps clip on a 30 fps timeline asks for twice as many timeline frames as it has frames,
//! which reads as corruption to a check that does not know the difference.

use bc_core::edits::timeline_edits;
use bc_core::model::{BaseSegment, project_invariants};
use bc_core::time::Rational;

use crate::support;

/// The case that failed: half the project's rate, so twice the timeline frames.
#[test]
fn a_half_rate_source_appends() {
    let project = timeline_edits::import_source(
        &support::single(120),
        support::source_sized(0, 45, 1280, 768, 15),
        true,
    );

    assert_eq!(None, project_invariants::validate(&project));
    assert_eq!(2, project.base.len());

    // 45 source frames at 15 fps is three seconds, which is 90 frames of a 30 fps timeline.
    assert_eq!(90, project.base[1].length_frames);
    assert_eq!(210, project.duration_frames());
}

/// And the other direction, where the source has more frames than the timeline needs.
#[test]
fn a_double_rate_source_appends() {
    let project = timeline_edits::import_source(
        &support::single(120),
        support::source_sized(0, 120, 1280, 768, 60),
        true,
    );

    assert_eq!(None, project_invariants::validate(&project));
    assert_eq!(60, project.base[1].length_frames);
}

/// A GIF's rate is rarely a whole number, and never the project's.
///
/// 36 frames at 12.5 fps is 2.88 seconds — 86.4 frames of a 30 fps timeline, floored to 86 so
/// the clip never claims a frame it does not have. This is the real shape of the fixture the
/// harness builds, and the one that first exposed the invariant.
#[test]
fn a_fractional_rate_source_appends() {
    let gif = bc_core::model::SourceMedia {
        frame_rate: Rational::new(25, 2),
        has_audio: false,
        video_codec: "gif".to_owned(),
        ..support::source_sized(0, 36, 320, 240, 30)
    };

    let project = timeline_edits::import_source(&support::single(120), gif, true);

    assert_eq!(None, project_invariants::validate(&project));
    assert_eq!(86, project.base[1].length_frames);
}

/// The check still has to catch a segment that genuinely runs off the end of its source.
#[test]
fn a_segment_reading_past_its_source_is_still_rejected() {
    let project = support::with_base(&support::single(120), &[BaseSegment::new(0, 200, 1, 0)]);

    let error = project_invariants::validate(&project);

    let error = error.expect("an invariant violation");
    assert!(error.contains("past the source's"), "{error}");
}

/// Same rate is the overwhelmingly common case and must not have moved.
#[test]
fn a_same_rate_source_is_unchanged() {
    let project =
        timeline_edits::import_source(&support::single(120), support::source(0, 60), true);

    assert_eq!(None, project_invariants::validate(&project));
    assert_eq!(60, project.base[1].length_frames);
    assert_eq!(180, project.duration_frames());
}
