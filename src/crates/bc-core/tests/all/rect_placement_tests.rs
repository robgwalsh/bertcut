//! Placement geometry for crop and overlay rectangles.
//!
//! The aspect lock is not cosmetic, and it is the **overlay's**: a clip's box is held to
//! the ratio of the picture going into it, so what lands is never stretched. Approximating
//! the ratio is not enough — a rounded height leaves a sliver of stretch that a run of
//! resizes accumulates — so every locked operation here preserves it exactly. The tests that
//! pass the frame's own dimensions as the ratio are exercising that path.
//!
//! A crop asks for the free shape instead, and its rules are the frame, the minimum size and
//! an even edge. Both halves are held in place below.

use bc_core::edits::timeline_edits;
use bc_core::model::{Anchor, RectI, project_invariants, rect_placement};
use bc_core::time::FrameRange;

use crate::support;

const FRAME_W: i32 = 1280;
const FRAME_H: i32 = 768;

fn assert_matches_output_aspect(rect: RectI) {
    // The same cross-multiplied check ProjectInvariants applies.
    assert!(
        i64::from(rect.w) * i64::from(FRAME_H) == i64::from(rect.h) * i64::from(FRAME_W),
        "{rect} does not match the {FRAME_W}x{FRAME_H} aspect ratio"
    );
}

fn assert_inside_frame(rect: RectI) {
    assert!(
        rect.x >= 0 && rect.y >= 0,
        "{rect} starts outside the frame"
    );
    assert!(
        rect.right() <= FRAME_W && rect.bottom() <= FRAME_H,
        "{rect} extends past the frame"
    );
    assert!(rect.w > 0 && rect.h > 0, "{rect} is degenerate");
}

fn assert_in_range(actual: f64, low: f64, high: f64) {
    assert!(
        actual >= low && actual <= high,
        "{actual} is not in [{low}, {high}]"
    );
}

#[test]
fn an_initial_crop_matches_the_output_aspect_exactly() {
    let rect = rect_placement::initial(FRAME_W, FRAME_H, FRAME_W, FRAME_H, 0.6, Anchor::Centre);

    assert_matches_output_aspect(rect);
    assert_inside_frame(rect);
}

#[test]
fn a_crop_produced_by_placement_satisfies_the_project_invariant() {
    // The end-to-end check: geometry from this class must be acceptable to the model.
    let rect = rect_placement::initial(FRAME_W, FRAME_H, FRAME_W, FRAME_H, 0.45, Anchor::Centre);
    let p = support::single(300);

    let cropped = timeline_edits::set_crop(&p, FrameRange::new(0, 100), rect);

    assert_eq!(None, project_invariants::validate(&cropped));
}

#[test]
fn resizing_preserves_the_aspect_ratio() {
    for factor in [1.1, 1.5, 0.9, 0.5] {
        let rect = rect_placement::initial(FRAME_W, FRAME_H, FRAME_W, FRAME_H, 0.6, Anchor::Centre);

        let resized = rect_placement::resize(rect, factor, FRAME_W, FRAME_H, true);

        assert_matches_output_aspect(resized);
        assert_inside_frame(resized);
    }
}

#[test]
fn repeated_resizing_never_escapes_the_frame_or_collapses() {
    let mut rect = rect_placement::initial(FRAME_W, FRAME_H, FRAME_W, FRAME_H, 0.6, Anchor::Centre);

    // Holding Shift+Up is a real gesture; it must saturate rather than misbehave.
    for _ in 0..40 {
        rect = rect_placement::resize(rect, 1.1, FRAME_W, FRAME_H, true);
        assert_inside_frame(rect);
    }

    for _ in 0..40 {
        rect = rect_placement::resize(rect, 1.0 / 1.1, FRAME_W, FRAME_H, true);
        assert_inside_frame(rect);
        assert!(rect.w >= 2 && rect.h >= 2);
    }
}

#[test]
fn resizing_keeps_the_rectangle_centred_on_its_region() {
    // Growing about the centre is what makes repeated presses read as zooming rather
    // than as dragging the box toward a corner.
    let rect = RectI::new(400, 240, 320, 192);
    let centre_x = rect.x + (rect.w / 2);
    let centre_y = rect.y + (rect.h / 2);

    let grown = rect_placement::resize(rect, 1.2, FRAME_W, FRAME_H, true);

    assert!((centre_x - 2..=centre_x + 2).contains(&(grown.x + (grown.w / 2))));
    assert!((centre_y - 2..=centre_y + 2).contains(&(grown.y + (grown.h / 2))));
}

#[test]
fn moving_clamps_at_the_frame_edges() {
    let rect = RectI::new(0, 0, 320, 192);

    assert_eq!(
        0,
        rect_placement::move_by(rect, -100, -100, FRAME_W, FRAME_H).x
    );
    assert_eq!(
        0,
        rect_placement::move_by(rect, -100, -100, FRAME_W, FRAME_H).y
    );

    let pushed_right = rect_placement::move_by(rect, 10_000, 10_000, FRAME_W, FRAME_H);
    assert_eq!(FRAME_W - rect.w, pushed_right.x);
    assert_eq!(FRAME_H - rect.h, pushed_right.y);
}

#[test]
fn snapping_lands_inside_the_frame() {
    for anchor in [
        Anchor::TopLeft,
        Anchor::TopRight,
        Anchor::BottomLeft,
        Anchor::BottomRight,
        Anchor::Centre,
    ] {
        let rect = RectI::new(500, 300, 320, 192);

        let snapped = rect_placement::snap(rect, FRAME_W, FRAME_H, anchor, 24);

        assert_inside_frame(snapped);
        assert_eq!(rect.w, snapped.w, "row {anchor:?}");
        assert_eq!(rect.h, snapped.h, "row {anchor:?}");
    }
}

#[test]
fn snapping_to_opposite_corners_produces_opposite_positions() {
    let rect = RectI::new(0, 0, 320, 192);

    let top_left = rect_placement::snap(rect, FRAME_W, FRAME_H, Anchor::TopLeft, 24);
    let bottom_right = rect_placement::snap(rect, FRAME_W, FRAME_H, Anchor::BottomRight, 24);

    assert_eq!(24, top_left.x);
    assert_eq!(24, top_left.y);
    assert_eq!(FRAME_W - 320 - 24, bottom_right.x);
    assert_eq!(FRAME_H - 192 - 24, bottom_right.y);
}

#[test]
fn a_freehand_drag_is_corrected_to_the_locked_aspect() {
    // A drag describes a region of interest; the ratio is not negotiable.
    let rect = rect_placement::from_drag(200, 100, 700, 200, FRAME_W, FRAME_H, FRAME_W, FRAME_H);

    assert_matches_output_aspect(rect);
    assert_inside_frame(rect);
}

#[test]
fn a_backwards_drag_produces_the_same_rectangle_as_a_forwards_one() {
    let forwards =
        rect_placement::from_drag(200, 100, 700, 400, FRAME_W, FRAME_H, FRAME_W, FRAME_H);
    let backwards =
        rect_placement::from_drag(700, 400, 200, 100, FRAME_W, FRAME_H, FRAME_W, FRAME_H);

    assert_eq!(forwards, backwards);
}

#[test]
fn a_degenerate_drag_still_yields_a_usable_rectangle() {
    // A stray click during placement must not produce a zero-sized crop.
    let rect = rect_placement::from_drag(640, 384, 640, 384, FRAME_W, FRAME_H, FRAME_W, FRAME_H);

    assert_inside_frame(rect);
    assert!(rect.w >= rect_placement::MINIMUM_SIZE - 2);
}

#[test]
fn dragging_a_corner_keeps_the_opposite_one_where_it_was() {
    // The whole point of a corner handle: the corner you are not holding stays put.
    let rect = RectI::new(200, 120, 640, 384);

    let resized = rect_placement::from_corner(
        rect.right(),
        rect.bottom(),
        400,
        240,
        FRAME_W,
        FRAME_H,
        FRAME_W,
        FRAME_H,
    );

    assert_eq!(rect.right(), resized.right());
    assert_eq!(rect.bottom(), resized.bottom());
    assert_matches_output_aspect(resized);
    assert_inside_frame(resized);
}

#[test]
fn dragging_a_corner_past_its_anchor_flips_the_rectangle_rather_than_inverting_it() {
    let resized =
        rect_placement::from_corner(640, 384, 200, 100, FRAME_W, FRAME_H, FRAME_W, FRAME_H);

    assert!(resized.w > 0 && resized.h > 0);
    assert_eq!(640, resized.right());
    assert_eq!(384, resized.bottom());
    assert_matches_output_aspect(resized);
}

#[test]
fn a_corner_drag_stays_inside_the_frame_and_keeps_the_ratio() {
    for (x, y) in [(0, 0), (1279, 767), (2000, 2000), (-500, -500)] {
        let resized =
            rect_placement::from_corner(400, 240, x, y, FRAME_W, FRAME_H, FRAME_W, FRAME_H);

        assert_inside_frame(resized);
        assert_matches_output_aspect(resized);
    }
}

#[test]
fn dimensions_are_always_even_for_chroma_subsampling() {
    // ffmpeg's crop filter fails outright on an odd dimension with yuv420p.
    let mut target = 33;
    while target < 1200 {
        let (w, h) = rect_placement::fit_aspect(target, FRAME_W, FRAME_H, FRAME_W, FRAME_H);
        assert_eq!(0, w % 2);
        assert_eq!(0, h % 2);
        target += 37;
    }
}

#[test]
fn an_overlay_rectangle_follows_its_own_source_aspect_not_the_output() {
    // A 16:9 webcam over a 5:3 screen recording must not be stretched.
    let rect = rect_placement::initial(FRAME_W, FRAME_H, 1920, 1080, 0.3, Anchor::BottomRight);

    assert_inside_frame(rect);
    assert_in_range(
        f64::from(rect.w) / f64::from(rect.h),
        16.0 / 9.0 - 0.03,
        (16.0 / 9.0) + 0.03,
    );
}

#[test]
fn a_rectangle_larger_than_the_frame_is_fitted_rather_than_clipped() {
    let (w, h) = rect_placement::fit_aspect(99_999, FRAME_W, FRAME_H, FRAME_W, FRAME_H);

    assert!(w <= FRAME_W && h <= FRAME_H);
    assert_matches_output_aspect(RectI::new(0, 0, w, h));
}

// ---- the free shape a crop asks for --------------------------------------------

#[test]
fn a_free_drag_keeps_both_of_the_edges_that_were_drawn() {
    // The locked path answers a 500x100 drag with a 5:3 rectangle. Free, the drag is
    // the answer, which is the whole of the feature.
    let rect = rect_placement::from_drag(200, 100, 700, 200, 0, 0, FRAME_W, FRAME_H);

    assert_eq!(RectI::new(200, 100, 500, 100), rect);
    assert_inside_frame(rect);
}

#[test]
fn a_free_rectangle_always_has_even_edges() {
    for (x0, y0, x1, y1) in [
        (201, 101, 703, 205),
        (0, 0, 1279, 767),
        (640, 384, 641, 385),
    ] {
        // ffmpeg's crop filter fails outright on an odd dimension with yuv420p, and a
        // whole-timeline crop's size goes on to be the delivered one.
        let dragged = rect_placement::from_drag(x0, y0, x1, y1, 0, 0, FRAME_W, FRAME_H);
        let cornered = rect_placement::from_corner(x0, y0, x1, y1, 0, 0, FRAME_W, FRAME_H);

        assert_eq!(0, dragged.w % 2, "row ({x0}, {y0}, {x1}, {y1})");
        assert_eq!(0, dragged.h % 2, "row ({x0}, {y0}, {x1}, {y1})");
        assert_eq!(0, cornered.w % 2, "row ({x0}, {y0}, {x1}, {y1})");
        assert_eq!(0, cornered.h % 2, "row ({x0}, {y0}, {x1}, {y1})");
        assert_inside_frame(dragged);
        assert_inside_frame(cornered);
    }
}

#[test]
fn a_free_corner_drag_reshapes_one_edge_without_touching_the_other() {
    // The one gesture that can change a crop's ratio at all: the keyboard has grow and
    // shrink, which move both edges together.
    let cornered = rect_placement::from_corner(200, 120, 900, 200, 0, 0, FRAME_W, FRAME_H);

    assert_eq!(RectI::new(200, 120, 700, 80), cornered);
}

#[test]
fn a_free_rectangle_produced_by_placement_satisfies_the_project_invariant() {
    // The end-to-end check: a shape the output is not must still be acceptable to the
    // model, which is what the aspect lock used to prevent.
    let rect = rect_placement::from_drag(100, 50, 420, 700, 0, 0, FRAME_W, FRAME_H);
    let p = support::single(300);

    let cropped = timeline_edits::set_crop(&p, FrameRange::new(0, 100), rect);

    assert_eq!(None, project_invariants::validate(&cropped));
    assert!(
        rect.h > rect.w,
        "a portrait crop of a landscape frame is the point"
    );
}

#[test]
fn resizing_a_free_rectangle_scales_both_edges_and_keeps_it_usable() {
    for factor in [1.1, 1.5, 0.9, 0.5] {
        // Locked, one press changes one dimension and the other follows the ratio. Free,
        // both are scaled — and the shape has to be roughly kept, or grow and shrink would
        // walk a tall crop back towards the output's own shape. Small enough that the
        // largest factor here still fits the frame, since the frame wins over the shape.
        let rect = RectI::new(300, 100, 200, 300);

        let resized = rect_placement::resize(rect, factor, FRAME_W, FRAME_H, false);

        assert_inside_frame(resized);
        assert_eq!(0, resized.w % 2, "row {factor}");
        assert_eq!(0, resized.h % 2, "row {factor}");
        assert_in_range(
            f64::from(resized.w) / f64::from(resized.h),
            (200.0 / 300.0) - 0.02,
            (200.0 / 300.0) + 0.02,
        );
    }
}

#[test]
fn resizing_a_free_rectangle_actually_moves_on_every_press() {
    // The reason free resizing does not go through FitAspect: 400x798 reduces to
    // 400:798, which fits inside the frame exactly once, so every press would clamp to
    // that single step and the key would silently do nothing.
    let rect = RectI::new(400, 100, 400, 598);

    let grown = rect_placement::resize(rect, 1.1, FRAME_W, FRAME_H, false);
    let shrunk = rect_placement::resize(rect, 1.0 / 1.1, FRAME_W, FRAME_H, false);

    assert!(grown.w > rect.w, "grow left {rect} at {grown}");
    assert!(shrunk.w < rect.w, "shrink left {rect} at {shrunk}");
}

#[test]
fn repeated_free_resizing_never_escapes_the_frame_or_collapses() {
    let mut rect = RectI::new(300, 100, 400, 600);

    for _ in 0..40 {
        rect = rect_placement::resize(rect, 1.1, FRAME_W, FRAME_H, false);
        assert_inside_frame(rect);
    }

    for _ in 0..40 {
        rect = rect_placement::resize(rect, 1.0 / 1.1, FRAME_W, FRAME_H, false);
        assert_inside_frame(rect);
        assert!(rect.w >= 2 && rect.h >= 2);
    }
}
