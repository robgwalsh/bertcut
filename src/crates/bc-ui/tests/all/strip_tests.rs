//! The strip's lanes and gestures, pressed at points it works out from a frame number —
//! the way the harness drives it, and everything above the OS input layer.

use std::sync::Arc;

use bc_core::input::EditorIntent as I;
use bc_core::time::FrameRange;
use bc_test_support::Rig;
use bc_ui::strip::{HEIGHT, StripHover, WHEEL_NOTCH};
use bc_ui::{Draw, Point, Scene, TimelineStrip};

/// A ten-second clip and a strip a thousand pixels wide: 300 frames, so a frame is 3⅓ px.
fn rig() -> Option<(Rig, TimelineStrip)> {
    let rig = Rig::with_clip(10)?;
    let mut strip = TimelineStrip::new();
    strip.set_size(1000.0, HEIGHT);

    Some((rig, strip))
}

fn click(strip: &mut TimelineStrip, rig: &mut Rig, point: Point) {
    strip.pointer_down(&mut rig.editor, point);
    strip.pointer_up(&mut rig.editor);
    rig.settle();
}

fn drag(strip: &mut TimelineStrip, rig: &mut Rig, from: Point, to: Point) {
    strip.pointer_down(&mut rig.editor, from);

    for step in 1..=8 {
        let along = f64::from(step) / 8.0;
        strip.pointer_move(
            &mut rig.editor,
            Point::new(from.x + ((to.x - from.x) * along), from.y),
        );
    }

    strip.pointer_up(&mut rig.editor);
    rig.settle();
}

fn overlay_on(rig: &mut Rig, source: FrameRange, at: i64) {
    rig.goto(source.start);
    rig.key(I::MarkIn);
    rig.goto(source.end);
    rig.key(I::MarkOut);
    rig.key(I::BeginOverlay);
    rig.key(I::ChooseOverlayMarkedRange);
    rig.goto(at);
    rig.key(I::Commit);
    rig.key(I::ClearMarks);
}

fn polygon(scene: &Scene) -> Option<Arc<[Point]>> {
    scene.draws.iter().find_map(|draw| match draw {
        Draw::FillPolygon { points, .. } => Some(points.clone()),
        _ => None,
    })
}

#[test]
fn a_frame_s_position_and_the_frame_at_a_position_are_each_other_s_inverse() {
    let Some((mut rig, strip)) = rig() else {
        return;
    };

    for zoomed in [false, true] {
        if zoomed {
            rig.editor.zoom_by(4.0, Some(150));
        }

        let start = rig.editor.visible_start();
        for frame in (start..start + rig.editor.visible_length()).step_by(7) {
            let x = strip.x_of(&rig.editor, frame);

            // A hair inside the frame's own column, since a boundary belongs to the frame
            // in front of it.
            assert_eq!(
                strip.frame_at(&rig.editor, x + 0.01),
                frame,
                "zoomed: {zoomed}"
            );
        }
    }
}

#[test]
fn the_ruler_seeks_and_the_track_only_selects() {
    let Some((mut rig, mut strip)) = rig() else {
        return;
    };

    rig.goto(150);
    rig.key(I::SplitAtPlayhead);

    let ruler = strip.ruler_point(&rig.editor, 60);
    click(&mut strip, &mut rig, ruler);
    assert_eq!(rig.editor.playhead(), 60);

    let track = strip.segment_point(&rig.editor, 200);
    assert_eq!(strip.hover(&rig.editor, track), StripHover::Grab);
    click(&mut strip, &mut rig, track);
    assert_eq!(rig.editor.selected_segment(), Some(1));
    assert_eq!(
        rig.editor.playhead(),
        60,
        "picking a clip up never costs you your place"
    );

    // And a press on the ruler lets the selection go.
    click(&mut strip, &mut rig, ruler);
    assert_eq!(rig.editor.selected_segment(), None);
}

#[test]
fn a_press_on_the_ruler_hands_the_transport_back_when_it_lifts() {
    let Some((mut rig, mut strip)) = rig() else {
        return;
    };

    rig.editor.dispatch(I::PlayPause);
    let ruler = strip.ruler_point(&rig.editor, 90);

    strip.pointer_down(&mut rig.editor, ruler);
    assert!(rig.editor.is_stopped());
    assert!(strip.is_dragging());

    strip.pointer_up(&mut rig.editor);
    assert_eq!(rig.editor.shuttle_rate(), 1);
    rig.editor.dispatch(I::Stop);
}

#[test]
fn dragging_a_segment_past_the_middle_of_its_neighbour_reorders() {
    let Some((mut rig, mut strip)) = rig() else {
        return;
    };

    rig.goto(100);
    rig.key(I::SplitAtPlayhead);
    let first = rig.editor.project().base[0];

    // A shaky hand: three pixels is not a drag.
    let held = strip.segment_point(&rig.editor, 50);
    strip.pointer_down(&mut rig.editor, held);
    strip.pointer_move(&mut rig.editor, Point::new(held.x + 3.0, held.y));
    strip.pointer_up(&mut rig.editor);
    assert_eq!(rig.editor.project().base[0], first);

    let past = strip.segment_point(&rig.editor, 250);
    drag(&mut strip, &mut rig, held, past);

    assert_eq!(rig.editor.project().base[0].length_frames, 200);
    assert_eq!(rig.editor.selected_segment(), Some(1));

    rig.key(I::Undo);
    assert_eq!(
        rig.editor.project().base[0],
        first,
        "one drag is one undo step"
    );
}

#[test]
fn an_overlay_s_body_moves_it_and_its_ends_trim_it() {
    let Some((mut rig, mut strip)) = rig() else {
        return;
    };
    overlay_on(&mut rig, FrameRange::new(0, 60), 90);
    assert_eq!(
        rig.editor.project().overlays[0].range,
        FrameRange::new(90, 150)
    );

    // The band takes the press before the segment under it, and the grabbed point stays
    // under the pointer rather than the clip's start snapping to it.
    let body = strip.overlay_band_point(&rig.editor, 120);
    assert_eq!(strip.hover(&rig.editor, body), StripHover::Grab);
    let to = strip.overlay_band_point(&rig.editor, 180);
    drag(&mut strip, &mut rig, body, to);

    assert_eq!(
        rig.editor.project().overlays[0].range,
        FrameRange::new(150, 210)
    );
    assert_eq!(rig.editor.selected_overlay(), Some(0));
    assert_eq!(rig.editor.selected_segment(), None);

    // The last pixel column of a clip belongs to a frame the clip does not contain, and
    // that column is exactly where its out-point is grabbed.
    let end = strip.overlay_band_point(&rig.editor, 210);
    assert_eq!(strip.hover(&rig.editor, end), StripHover::Trim);
    let to = strip.overlay_band_point(&rig.editor, 180);
    drag(&mut strip, &mut rig, end, to);

    assert_eq!(
        rig.editor.project().overlays[0].range,
        FrameRange::new(150, 180)
    );
    assert_eq!(rig.editor.project().overlays[0].source_start_frame, 0);
}

#[test]
fn the_wheel_zooms_about_the_frame_under_the_pointer() {
    let Some((mut rig, mut strip)) = rig() else {
        return;
    };

    let at = Point::new(250.0, 40.0);
    let frame = strip.frame_at(&rig.editor, at.x);
    assert_eq!(frame, 75);

    strip.wheel(&mut rig.editor, at, 2 * WHEEL_NOTCH);
    assert_eq!(rig.editor.timeline_zoom(), 4.0);
    assert_eq!(
        strip.frame_at(&rig.editor, at.x),
        frame,
        "still under the pointer"
    );
    assert_eq!(rig.editor.playhead(), 0, "and the playhead was not asked");

    strip.wheel(&mut rig.editor, at, -2 * WHEEL_NOTCH);
    assert!(!rig.editor.is_zoomed());
}

#[test]
fn the_waveform_is_built_once_and_not_again_when_the_playhead_moves() {
    let Some((mut rig, mut strip)) = rig() else {
        return;
    };
    rig.wait_for("the envelope", |editor| editor.peaks_for(1).is_some());
    strip.forget_waveform();

    let mut first = Scene::new();
    strip.paint(&rig.editor, &mut first);
    let built = polygon(&first).expect("a waveform");
    assert_eq!(
        built.len(),
        2000,
        "a top and a bottom for each pixel column"
    );

    rig.goto(120);
    let mut second = Scene::new();
    strip.paint(&rig.editor, &mut second);
    assert!(Arc::ptr_eq(&built, &polygon(&second).unwrap()));
    assert_ne!(first, second, "though the playhead itself was repainted");

    // A cut changes which source frame a column shows, so it is a different shape.
    rig.key(I::SplitAtPlayhead);
    let mut third = Scene::new();
    strip.paint(&rig.editor, &mut third);
    assert!(!Arc::ptr_eq(&built, &polygon(&third).unwrap()));
}

#[test]
fn keyframe_marks_are_drawn_in_the_ruler_for_a_window_short_enough_to_aim_at() {
    let Some((rig, mut strip)) = rig() else {
        return;
    };

    let mut scene = Scene::new();
    strip.paint(&rig.editor, &mut scene);

    let ticks = scene
        .draws
        .iter()
        .find_map(|draw| match draw {
            Draw::FillRects { rects, .. } => Some(rects.clone()),
            _ => None,
        })
        .expect("keyframe marks");

    // The fixture has a keyframe every 30 frames.
    assert_eq!(ticks.len(), 10);
    assert_eq!(ticks[1].x, strip.x_of(&rig.editor, 30));
}

#[test]
fn an_empty_editor_paints_a_background_and_takes_no_press() {
    let Some(mut rig) = Rig::new() else { return };
    let mut strip = TimelineStrip::new();
    strip.set_size(600.0, HEIGHT);

    let mut scene = Scene::new();
    strip.paint(&rig.editor, &mut scene);
    assert_eq!(scene.draws.len(), 1);

    strip.pointer_down(&mut rig.editor, Point::new(300.0, 8.0));
    assert!(!strip.is_dragging());
}
