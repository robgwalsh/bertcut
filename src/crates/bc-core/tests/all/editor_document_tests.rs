use bc_core::edits::timeline_edits;
use bc_core::model::{EditorDocument, OverlayClip, RectI};
use bc_core::time::FrameRange;

use crate::support;

fn new_doc(frames: i64) -> EditorDocument {
    EditorDocument::new(support::single(frames))
}

#[test]
fn undo_restores_the_previous_project_exactly() {
    let mut doc = new_doc(1000);
    let original = doc.current().clone();

    doc.apply(
        "Ripple delete",
        |p| timeline_edits::ripple_delete(p, FrameRange::new(100, 300)),
        None,
    );
    assert_eq!(800, doc.current().duration_frames());

    assert!(doc.undo());
    assert_eq!(&original, doc.current());
}

#[test]
fn undo_and_redo_walk_the_history_in_both_directions() {
    let mut doc = new_doc(1000);

    doc.apply(
        "cut 1",
        |p| timeline_edits::ripple_delete(p, FrameRange::new(0, 100)),
        None,
    );
    doc.apply(
        "cut 2",
        |p| timeline_edits::ripple_delete(p, FrameRange::new(0, 100)),
        None,
    );
    assert_eq!(800, doc.current().duration_frames());

    doc.undo();
    assert_eq!(900, doc.current().duration_frames());
    doc.undo();
    assert_eq!(1000, doc.current().duration_frames());

    assert!(!doc.can_undo());
    assert!(!doc.undo());

    doc.redo();
    assert_eq!(900, doc.current().duration_frames());
    doc.redo();
    assert_eq!(800, doc.current().duration_frames());
    assert!(!doc.can_redo());
}

#[test]
fn a_new_edit_discards_the_redo_tail() {
    let mut doc = new_doc(1000);

    doc.apply(
        "cut 1",
        |p| timeline_edits::ripple_delete(p, FrameRange::new(0, 100)),
        None,
    );
    doc.apply(
        "cut 2",
        |p| timeline_edits::ripple_delete(p, FrameRange::new(0, 100)),
        None,
    );
    doc.undo();
    doc.undo();

    doc.apply(
        "different cut",
        |p| timeline_edits::ripple_delete(p, FrameRange::new(0, 500)),
        None,
    );

    assert_eq!(500, doc.current().duration_frames());
    assert!(!doc.can_redo());
}

#[test]
fn repeated_cut_and_undo_round_trips_to_an_identical_project() {
    let mut doc = new_doc(1000);
    let original = doc.current().clone();

    // Ripple delete rewrites positions across the whole document, so a snapshot that
    // failed to capture some part of it would show up here.
    for _ in 0..25 {
        doc.apply(
            "cut",
            |p| timeline_edits::ripple_delete(p, FrameRange::new(10, 60)),
            None,
        );
        doc.undo();
    }

    assert_eq!(&original, doc.current());
}

#[test]
fn an_edit_that_changes_nothing_does_not_push_history() {
    let mut doc = new_doc(1000);

    doc.apply(
        "no-op",
        |p| timeline_edits::ripple_delete(p, FrameRange::new(50, 50)),
        None,
    );

    assert!(!doc.can_undo());
}

#[test]
fn a_gesture_collapses_into_a_single_undo_step() {
    let mut doc = EditorDocument::new(support::two_sources(1000, 400));
    doc.apply(
        "Add overlay",
        |p| {
            timeline_edits::add_overlay(
                p,
                OverlayClip::new(FrameRange::new(0, 100), 2, 0, RectI::new(0, 0, 320, 192)),
            )
        },
        None,
    );

    let before_drag = doc.current().clone();

    // Dragging an overlay fires an apply per mouse-move; the user expects one Ctrl+Z.
    for x in 0..20 {
        doc.apply(
            "Move overlay",
            |p| timeline_edits::move_overlay(p, 0, RectI::new(x, 0, 320, 192)),
            Some("drag-1"),
        );
    }

    doc.end_gesture();

    assert_eq!(19, doc.current().overlays[0].dest.x);
    doc.undo();
    assert_eq!(&before_drag, doc.current());
}

#[test]
fn history_is_capped_and_drops_the_oldest_entries() {
    let mut doc = new_doc(100_000);

    for i in 0..EditorDocument::MAX_HISTORY + 50 {
        doc.apply(
            &format!("cut {i}"),
            |p| timeline_edits::ripple_delete(p, FrameRange::new(0, 1)),
            None,
        );
    }

    let (entries, index) = doc.snapshot();

    assert_eq!(EditorDocument::MAX_HISTORY, entries.len());
    assert_eq!(entries.len() - 1, index);
    assert_eq!(doc.current(), &entries[index].project);
}

#[test]
fn undo_label_names_the_edit_that_would_be_reversed() {
    let mut doc = new_doc(1000);
    assert_eq!(None, doc.undo_label());

    doc.apply(
        "Ripple delete 00:00:04:12",
        |p| timeline_edits::ripple_delete(p, FrameRange::new(0, 100)),
        None,
    );

    assert_eq!(Some("Ripple delete 00:00:04:12"), doc.undo_label());
}

#[test]
fn restoring_a_session_is_itself_undoable() {
    // This is what lets a restored autosave need no modal prompt: Ctrl+Z discards it.
    let mut doc = new_doc(1000);
    let fresh = doc.current().clone();

    let restored = timeline_edits::ripple_delete(&fresh, FrameRange::new(0, 400));
    doc.replace("Restored session", restored);
    assert_eq!(600, doc.current().duration_frames());

    doc.undo();
    assert_eq!(&fresh, doc.current());
}
