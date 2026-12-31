//! Verifies that the preview composites the frame the timeline says it should.
//!
//! The preview and the export are two separate renderers, and the whole design rests on
//! them agreeing. These tests pin the preview side against sources built so a frame's
//! identity and a region's position can be read straight off the pixels.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use bc_core::edits::timeline_edits;
use bc_core::media::SourceIndex;
use bc_core::model::{OutputFormat, OverlayClip, Project, RectI};
use bc_core::time::{FrameRange, Rational};
use bc_core::timeline::TimelineResolver;
use bc_media::decode::DecodedFrame;
use bc_media::{PreviewEngine, png};

use crate::support::Scratch;

/// Left half red, right half blue — so a crop's horizontal position is readable.
fn make_split_source(scratch: &Scratch) -> PathBuf {
    scratch.filtered_source(
        "split.mp4",
        "geq=r='if(lt(X,W/2),255,0)':g='0':b='if(lt(X,W/2),0,255)'",
        4,
        "320x240",
    )
}

/// Flat green, used as an overlay so its footprint is unmistakable.
fn make_green_source(scratch: &Scratch) -> PathBuf {
    scratch.filtered_source("green.mp4", "geq=r='0':g='255':b='0'", 4, "320x240")
}

/// A 2:1 source — left half green, right half white — at a shape no output here has.
///
/// The shape is the whole point. Choosing a region out of a clip means seeing the clip's
/// own frame, and on a source that is already the output's shape a canvas that quietly
/// stayed the output's looks exactly like one that took the source's.
fn make_wide_source(scratch: &Scratch) -> PathBuf {
    scratch.filtered_source(
        "wide.mp4",
        "geq=r='if(lt(X,W/2),0,255)':g='255':b='if(lt(X,W/2),0,255)'",
        4,
        "400x200",
    )
}

fn pixel_at(frame: &DecodedFrame, x: usize, y: usize) -> (i32, i32, i32) {
    let offset = y * frame.stride() + x * 4;
    let p = frame.pixels();
    (
        i32::from(p[offset + 2]),
        i32::from(p[offset + 1]),
        i32::from(p[offset]),
    )
}

type Indices = HashMap<i32, Arc<SourceIndex>>;

fn engine_for(output: OutputFormat, project: &Project, indices: &Indices) -> PreviewEngine {
    let indices = indices.clone();
    let paths: HashMap<i32, PathBuf> = project
        .sources
        .iter()
        .map(|s| (s.id, PathBuf::from(&s.path)))
        .collect();

    PreviewEngine::new(
        output,
        Box::new(move |id| indices[&id].clone()),
        Box::new(move |id| paths[&id].clone()),
    )
}

fn set_up(scratch: &Scratch, paths: &[PathBuf]) -> (Arc<Project>, PreviewEngine, Indices) {
    let mut indices = Indices::new();

    let output = OutputFormat::new(320, 240, Rational::from_int(30));
    let mut project = Arc::new(Project::empty(output));

    for (i, path) in paths.iter().enumerate() {
        let probe = scratch.probe(path);
        project = timeline_edits::import_source(&project, probe.media, i == 0);
        indices.insert(i as i32 + 1, probe.index);
    }

    let engine = engine_for(output, &project, &indices);
    (project, engine, indices)
}

#[test]
fn an_uncropped_frame_is_the_source_frame() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let (project, mut engine, _) = set_up(&scratch, &[make_split_source(&scratch)]);

    assert!(
        engine
            .render(&mut TimelineResolver::new(project), 20)
            .unwrap()
    );

    let (lr, _, lb) = pixel_at(engine.canvas(), 40, 120);
    let (rr, _, rb) = pixel_at(engine.canvas(), 280, 120);

    assert!(
        lr > 180 && lb < 70,
        "left half should be red, was ({lr},_,{lb})"
    );
    assert!(
        rb > 180 && rr < 70,
        "right half should be blue, was ({rr},_,{rb})"
    );
}

#[test]
fn a_ripple_delete_makes_the_preview_show_the_later_source_frame() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    // The preview must follow the edited timeline, not the raw file — this is the
    // property that makes the timeline trustworthy.
    let (project, mut engine, _) = set_up(&scratch, &[make_split_source(&scratch)]);

    let cut = timeline_edits::ripple_delete(&project, FrameRange::new(0, 30));
    let mut resolver = TimelineResolver::new(cut);

    assert!(engine.render(&mut resolver, 0).unwrap());
    assert_eq!(Some(0), engine.canvas().frame_index());

    // Timeline frame 0 now maps to source frame 30.
    assert_eq!(30, resolver.resolve(0).unwrap().source_frame);
}

#[test]
fn a_crop_zooms_its_region_to_fill_the_output() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let (project, mut engine, _) = set_up(&scratch, &[make_split_source(&scratch)]);

    // Crop the left half only. 320x240 is 4:3, so 160x120 keeps the aspect lock.
    // Zoomed to fill, the whole output should now be red.
    let cropped = timeline_edits::set_crop(
        &project,
        FrameRange::new(0, 60),
        RectI::new(0, 60, 160, 120),
    );

    assert!(
        engine
            .render(&mut TimelineResolver::new(cropped), 10)
            .unwrap()
    );

    for x in [20, 160, 300] {
        let (r, _, b) = pixel_at(engine.canvas(), x, 120);
        assert!(
            r > 150 && b < 90,
            "x={x} should be red after cropping the left half, was ({r},_,{b})"
        );
    }
}

#[test]
fn a_whole_timeline_crop_is_composited_at_the_delivered_size() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let (project, mut engine, _) = set_up(&scratch, &[make_split_source(&scratch)]);

    // A tall strip out of the red half. The delivered size is the crop's own, so the
    // shell composites at that shape rather than at the output's.
    let crop = RectI::new(0, 0, 80, 240);
    let cropped = timeline_edits::set_crop(
        &project,
        FrameRange::new(0, project.duration_frames()),
        crop,
    );

    assert_eq!((80, 240), cropped.delivered_size());
    engine.set_render_size(crop.w, crop.h);

    assert!(
        engine
            .render(&mut TimelineResolver::new(cropped), 10)
            .unwrap()
    );

    // Every column is red. Mapping the crop through the canvas rather than through the
    // output would read the ratio off the crop's own effect: 80 canvas columns stepping
    // by source/canvas would sweep the whole 320-pixel frame and bring the blue half in
    // at the right-hand edge.
    for x in [2, 40, 78] {
        let (r, _, b) = pixel_at(engine.canvas(), x, 120);
        assert!(r > 150 && b < 90, "x={x} should be red, was ({r},_,{b})");
    }
}

#[test]
fn an_overlay_of_a_region_shows_that_region_rather_than_the_whole_source() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    // A piece of the base laid back over the base — the same source on both layers,
    // which is the case a cut-out region exists for.
    let (project, mut engine, _) = set_up(&scratch, &[make_split_source(&scratch)]);

    let mut clip = OverlayClip::new(FrameRange::new(0, 60), 1, 0, RectI::new(20, 20, 100, 60));
    clip.src = Some(RectI::new(200, 0, 100, 240));
    let with_region = timeline_edits::add_overlay(&project, clip);

    assert!(
        engine
            .render(&mut TimelineResolver::new(with_region), 10)
            .unwrap()
    );

    // The region came out of the blue half, and it landed over the red one.
    let (ir, _, ib) = pixel_at(engine.canvas(), 70, 50);
    assert!(
        ib > 150 && ir < 90,
        "inside the clip should be the blue region, was ({ir},_,{ib})"
    );

    // Immediately below it, the base is untouched — a cut-out is laid over the picture,
    // not taken out of it.
    let (br, _, bb) = pixel_at(engine.canvas(), 70, 120);
    assert!(
        br > 150 && bb < 90,
        "below the clip should still be red, was ({br},_,{bb})"
    );
}

/// The document the preview stages while a clip's own picture is being cropped.
///
/// Built here the way `EditorViewModel.ContentOnlyProject` builds it, because this is
/// the half of that mode with any risk in it: a region names a piece of footage, so the
/// footage has to be on screen at its own shape to choose one out of. The 2:1 source in a
/// 4:3 project is what makes the difference visible — a canvas that stayed the output's
/// shape would squeeze the picture, and a clip laid out against the output's delivered
/// size would leave the base showing round it.
///
/// The document's own delivered size is asserted unchanged either side. Only the preview's
/// staged copy moves; a cut-out is laid over the picture, never taken out of it.
#[test]
fn a_clip_being_cropped_is_staged_at_its_own_shape_and_covers_the_frame() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let (project, mut engine, _) = set_up(
        &scratch,
        &[make_split_source(&scratch), make_wide_source(&scratch)],
    );

    assert_eq!((320, 240), project.delivered_size());

    let content = project.require_source(2).clone();
    let staged = Arc::new(Project {
        output: OutputFormat {
            width: content.width,
            height: content.height,
            ..project.output
        },
        crops: Arc::from([]),
        overlays: Arc::from([OverlayClip::new(
            FrameRange::new(0, 60),
            content.id,
            0,
            RectI::new(0, 0, content.width, content.height),
        )]),
        ..(*project).clone()
    });

    assert_eq!((400, 200), staged.delivered_size());

    engine.set_render_size(400, 200);
    assert!(
        engine
            .render(&mut TimelineResolver::new(staged), 10)
            .unwrap()
    );

    // The clip's own split lands halfway across, which it only can if the canvas is its
    // own frame rather than the output's stretched to hold it.
    let (lr, lg, lb) = pixel_at(engine.canvas(), 100, 100);
    assert!(
        lr < 90 && lg > 150 && lb < 90,
        "the left half should be green, was ({lr},{lg},{lb})"
    );

    let (rr, rg, rb) = pixel_at(engine.canvas(), 300, 100);
    assert!(
        rr > 150 && rg > 150 && rb > 150,
        "the right half should be white, was ({rr},{rg},{rb})"
    );

    // And the base is nowhere: there is no corner of the frame to draw a region out of
    // that is not the clip's own picture.
    // Both halves of the clip are fully green; neither half of the base has any green in
    // it at all, so one channel answers the whole question.
    for (x, y) in [(4, 4), (396, 4), (4, 196), (396, 196), (210, 100)] {
        let (r, g, b) = pixel_at(engine.canvas(), x, y);
        assert!(
            g > 150,
            "({x},{y}) should be the clip, not the base underneath, was ({r},{g},{b})"
        );
    }

    // The edit itself is untouched.
    assert_eq!((320, 240), project.delivered_size());
    assert!(project.overlays.is_empty());
}

#[test]
fn an_overlay_is_drawn_only_inside_its_destination_rectangle() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let (project, mut engine, _) = set_up(
        &scratch,
        &[make_split_source(&scratch), make_green_source(&scratch)],
    );

    let dest = RectI::new(200, 20, 100, 60);
    let with_overlay = timeline_edits::add_overlay(
        &project,
        OverlayClip::new(FrameRange::new(0, 60), 2, 0, dest),
    );

    assert!(
        engine
            .render(&mut TimelineResolver::new(with_overlay), 10)
            .unwrap()
    );

    // Inside the rectangle: the green overlay.
    let (ir, ig, ib) = pixel_at(engine.canvas(), 250, 50);
    assert!(
        ig > 150 && ir < 90 && ib < 90,
        "inside the overlay should be green, was ({ir},{ig},{ib})"
    );

    // Just outside it: the untouched base layer.
    let (or_, og, ob) = pixel_at(engine.canvas(), 250, 120);
    assert!(
        og < 120,
        "below the overlay should be base footage, was ({or_},{og},{ob})"
    );

    // And the far left is still the base layer's red half.
    let (lr, _, lb) = pixel_at(engine.canvas(), 30, 50);
    assert!(
        lr > 150 && lb < 90,
        "left of the overlay should stay red, was ({lr},_,{lb})"
    );
}

#[test]
fn rendering_past_the_end_of_the_timeline_reports_no_frame() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let (project, mut engine, _) = set_up(&scratch, &[make_split_source(&scratch)]);

    let past = project.duration_frames() + 5;
    assert!(
        !engine
            .render(&mut TimelineResolver::new(project), past)
            .unwrap()
    );
    assert!(!engine.has_frame());
}

/// A still is written at the delivered size, not at whatever the preview happens to show.
///
/// This is the whole of the save-a-frame feature. The pump composites at the size the preview
/// is *displayed* at — the delivered size over an integer divisor up to four — so saving
/// the buffer that is on screen would hand back a quarter-resolution still of a 4K recording
/// and say nothing about it. `MainWindow.SaveFrameAsync` renders again through
/// `PreviewEngine::for_still` for exactly this reason, which is the path here.
#[test]
fn a_saved_frame_is_written_at_the_delivered_size() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let (project, _engine, indices) = set_up(&scratch, &[make_split_source(&scratch)]);

    // A crop over the whole timeline makes the delivered size the crop's own, so the
    // delivered size and the project output are deliberately different numbers here.
    let project = timeline_edits::set_crop(
        &project,
        FrameRange::new(0, project.duration_frames()),
        RectI::new(20, 10, 200, 120),
    );

    let (width, height) = project.delivered_size();
    assert_eq!((200, 120), (width, height));

    let paths: HashMap<i32, PathBuf> = project
        .sources
        .iter()
        .map(|s| (s.id, PathBuf::from(&s.path)))
        .collect();
    let mut still = PreviewEngine::for_still(
        &project,
        Box::new(move |id| indices[&id].clone()),
        Box::new(move |id| paths[&id].clone()),
    );

    assert!(
        still
            .render(&mut TimelineResolver::new(project.clone()), 10)
            .unwrap()
    );
    assert_eq!(width, still.canvas().width());
    assert_eq!(height, still.canvas().height());

    // The crop straddles the split at x=160: 140 source columns of red, then 60 of blue.
    // Measuring it against the delivered size instead of the output pushes the whole
    // window off to the right, and the red goes with it.
    let (lr, _, lb) = pixel_at(still.canvas(), 100, 60);
    assert!(
        lr > 150 && lb < 90,
        "x=100 should be red, was ({lr},_,{lb})"
    );

    let (rr, _, rb) = pixel_at(still.canvas(), 180, 60);
    assert!(
        rb > 150 && rr < 90,
        "x=180 should be blue, was ({rr},_,{rb})"
    );

    let path = scratch.path("still.png");
    png::save_frame(still.canvas(), &path).unwrap();

    // The PNG says the same size it was rendered at: IHDR carries width and height first.
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(width, i32::from_be_bytes(bytes[16..20].try_into().unwrap()));
    assert_eq!(
        height,
        i32::from_be_bytes(bytes[20..24].try_into().unwrap())
    );
}
