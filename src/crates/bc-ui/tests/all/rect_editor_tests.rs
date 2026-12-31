//! The box over the preview, pressed at points worked out from canvas pixels.

use bc_core::input::{EditorIntent as I, EditorMode};
use bc_core::model::RectI;
use bc_test_support::Rig;
use bc_ui::rect_editor::RectHover;
use bc_ui::{Point, Rect, RectEditor, Scene};

/// A 320x240 clip in a pane wider than it is: the picture is 640x480, letterboxed 80px in
/// from either side, so a canvas pixel is two on screen.
fn rig() -> Option<(Rig, RectEditor)> {
    let rig = Rig::with_clip(2)?;
    let mut editor = RectEditor::new();
    editor.set_size(800.0, 480.0);

    Some((rig, editor))
}

fn drag(rect: &mut RectEditor, rig: &mut Rig, from: Point, to: Point, shift: bool) {
    rect.pointer_down(&rig.editor, from);

    for step in 1..=6 {
        let along = f64::from(step) / 6.0;
        let at = Point::new(
            from.x + ((to.x - from.x) * along),
            from.y + ((to.y - from.y) * along),
        );
        rect.pointer_move(&mut rig.editor, at, shift);
    }

    rect.pointer_up();
    rig.settle();
}

#[test]
fn the_box_is_measured_in_the_canvas_and_drawn_where_the_picture_is() {
    let Some((mut rig, rect)) = rig() else { return };

    assert_eq!(
        rect.video_bounds(&rig.editor),
        Rect::new(80.0, 0.0, 640.0, 480.0)
    );
    assert_eq!(
        rect.point_for(&rig.editor, 160, 120),
        Point::new(400.0, 240.0)
    );

    let mut scene = Scene::new();
    rect.paint(&rig.editor, &mut scene);
    assert!(
        scene.draws.is_empty(),
        "nothing is drawn until something is being placed"
    );

    rig.key(I::BeginCrop);
    rect.paint(&rig.editor, &mut scene);
    assert!(!scene.draws.is_empty());
}

#[test]
fn a_drag_from_outside_the_box_draws_a_new_one_of_any_shape() {
    let Some((mut rig, mut rect)) = rig() else {
        return;
    };
    rig.key(I::BeginCrop);
    assert_eq!(rig.editor.pending_rect(), RectI::new(64, 48, 192, 144));

    let from = rect.point_for(&rig.editor, 10, 10);
    assert_eq!(rect.hover(&rig.editor, from), RectHover::Draw);

    // A press alone must not collapse the box that is already there.
    rect.pointer_down(&rig.editor, from);
    rect.pointer_move(
        &mut rig.editor,
        Point::new(from.x + 2.0, from.y + 2.0),
        false,
    );
    rect.pointer_up();
    assert_eq!(rig.editor.pending_rect(), RectI::new(64, 48, 192, 144));

    let to = rect.point_for(&rig.editor, 60, 210);
    drag(&mut rect, &mut rig, from, to, false);
    assert_eq!(rig.editor.pending_rect(), RectI::new(10, 10, 50, 200));

    rig.key(I::Commit);
    assert_eq!(rig.editor.mode(), EditorMode::Normal);
    assert_eq!(
        rig.editor.project().delivered_size(),
        (50, 200),
        "delivered at its own size"
    );
}

#[test]
fn shift_lends_a_free_crop_the_video_s_ratio_and_covers_what_was_dragged() {
    let Some((mut rig, mut rect)) = rig() else {
        return;
    };
    rig.key(I::BeginCrop);

    let from = rect.point_for(&rig.editor, 10, 10);
    let to = rect.point_for(&rig.editor, 60, 210);
    drag(&mut rect, &mut rig, from, to, true);

    let drawn = rig.editor.pending_rect();
    assert_eq!(drawn.w * 3, drawn.h * 4, "{drawn}");

    // Wide enough to take in everything the pointer crossed, and as tall as the ratio
    // allows on a whole number of even pixels: 264x198 is the 4:3 box nearest 200 high.
    assert!(
        drawn.x <= 10 && drawn.right() >= 60 && drawn.h >= 198,
        "nothing the pointer went over is given up: {drawn}"
    );
}

#[test]
fn a_corner_moves_two_edges_a_side_moves_one_and_the_inside_moves_the_box() {
    let Some((mut rig, mut rect)) = rig() else {
        return;
    };
    rig.key(I::BeginCrop);

    // The corner nearest the bottom right, pulled outwards: the top left stays put.
    let corner = rect.nearest_corner_point(&rig.editor, 300, 220);
    assert_eq!(corner, rect.point_for(&rig.editor, 256, 192));
    assert_eq!(rect.hover(&rig.editor, corner), RectHover::ResizeDown);
    let to = rect.point_for(&rig.editor, 300, 200);
    drag(&mut rect, &mut rig, corner, to, false);
    assert_eq!(rig.editor.pending_rect(), RectI::new(64, 48, 236, 152));

    // The left side, and nothing else.
    let side = rect.nearest_side_point(&rig.editor, 60, 120);
    assert_eq!(rect.hover(&rig.editor, side), RectHover::StretchHorizontal);
    let to = rect.point_for(&rig.editor, 20, 30);
    drag(&mut rect, &mut rig, side, to, false);
    assert_eq!(rig.editor.pending_rect(), RectI::new(20, 48, 280, 152));

    // The middle, which is clear of every handle.
    let inside = rect.point_for(&rig.editor, 160, 124);
    assert_eq!(rect.hover(&rig.editor, inside), RectHover::Move);
    let to = rect.point_for(&rig.editor, 170, 144);
    drag(&mut rect, &mut rig, inside, to, false);
    assert_eq!(rig.editor.pending_rect(), RectI::new(30, 68, 280, 152));
}

#[test]
fn an_overlay_s_box_has_no_sides_to_pull_and_keeps_its_picture_s_ratio() {
    let Some((mut rig, mut rect)) = rig() else {
        return;
    };

    rig.key(I::MarkIn);
    rig.goto(30);
    rig.key(I::MarkOut);
    rig.key(I::BeginOverlay);
    rig.key(I::ChooseOverlayMarkedRange);

    let placed = rig.editor.pending_rect();
    let side = rect.nearest_side_point(&rig.editor, placed.x, placed.y + (placed.h / 2));
    assert_eq!(
        rect.hover(&rig.editor, side),
        RectHover::Move,
        "a locked box cannot move one edge"
    );

    let corner = rect.nearest_corner_point(&rig.editor, placed.x, placed.y);
    let to = rect.point_for(&rig.editor, 100, 40);
    drag(&mut rect, &mut rig, corner, to, false);

    let resized = rig.editor.pending_rect();
    assert_eq!(resized.w * 3, resized.h * 4, "{resized}");
    assert_eq!(
        (resized.right(), resized.bottom()),
        (placed.right(), placed.bottom())
    );

    // Esc mid-drag must not leave the gesture behind for the next placement.
    rect.pointer_down(&rig.editor, corner);
    rig.key(I::Cancel);
    rect.sync(&rig.editor);
    assert!(!rect.is_dragging());
}
