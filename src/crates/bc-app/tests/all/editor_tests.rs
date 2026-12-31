//! The editor's own rules, driven with no window. None of these had a test before the
//! editor could exist without one; each is a rule the project's notes state in words.

use std::time::Duration;

use bc_app::Changes;
use bc_core::input::{EditorIntent as I, EditorMode};
use bc_core::time::FrameRange;

use bc_test_support::{Rig, is_unlocked};

#[test]
fn opening_a_video_describes_it_and_shows_its_first_frame() {
    let Some(rig) = Rig::with_clip(3) else { return };
    let editor = &rig.editor;

    assert_eq!(editor.status(), "clip.mp4 — 320x240 30 fps, 90 frames");
    assert_eq!(editor.duration_frames(), 90);
    assert_eq!(editor.timecode_text(), "00:00:00:00  /  00:00:03:00");
    assert_eq!(
        editor.current_frame().map(|frame| frame.timeline_frame()),
        Some(0)
    );
    assert!(!editor.can_undo(), "opening is where the history starts");
}

#[test]
fn a_file_that_is_not_a_video_says_so_and_leaves_the_editor_empty() {
    let Some(mut rig) = Rig::new() else { return };
    let path = rig.path("notes.txt");
    std::fs::write(&path, "not a video").unwrap();

    rig.editor.open(&path.to_string_lossy());
    rig.settle();

    assert!(!rig.editor.has_media());
    assert!(
        rig.editor
            .status()
            .starts_with("Could not open notes.txt: "),
        "{}",
        rig.editor.status()
    );
}

#[test]
fn changes_are_handed_over_once() {
    let Some(mut rig) = Rig::with_clip(2) else {
        return;
    };
    rig.editor.take_changes();

    rig.goto(10);
    let changes = rig.editor.take_changes();

    assert!(changes.contains(Changes::PLAYHEAD));
    assert!(changes.contains(Changes::FRAME));
    assert!(!changes.contains(Changes::PROJECT));
    assert!(rig.editor.take_changes().is_empty());
}

#[test]
fn a_scrub_hands_the_transport_back() {
    let Some(mut rig) = Rig::with_clip(3) else {
        return;
    };

    rig.editor.dispatch(I::PlayPause);
    assert_eq!(rig.editor.shuttle_rate(), 1);

    rig.editor.begin_scrub();
    rig.editor.scrub_to(40);
    assert!(
        rig.editor.is_stopped(),
        "the playhead cannot be under the hand and on the clock"
    );

    rig.editor.end_scrub();
    assert_eq!(rig.editor.shuttle_rate(), 1);
    assert_eq!(rig.editor.playhead(), 40);

    rig.editor.dispatch(I::Stop);
}

#[test]
fn a_scrub_from_a_stopped_transport_leaves_it_stopped() {
    let Some(mut rig) = Rig::with_clip(3) else {
        return;
    };

    rig.editor.begin_scrub();
    rig.editor.scrub_to(40);
    rig.editor.end_scrub();

    assert!(rig.editor.is_stopped());
}

#[test]
fn the_window_moves_only_when_the_playhead_leaves_it() {
    let Some(mut rig) = Rig::with_clip(10) else {
        return;
    };

    rig.key(I::ZoomIn);
    rig.key(I::ZoomIn);
    assert_eq!(
        (rig.editor.visible_start(), rig.editor.visible_length()),
        (0, 75)
    );
    assert_eq!(
        rig.editor.status(),
        "Showing 00:00:00:00 to 00:00:02:15 of 00:00:10:00"
    );

    rig.goto(74);
    assert_eq!(
        rig.editor.visible_start(),
        0,
        "still inside, so nothing moves"
    );

    // Out of the far side: paged, keeping an eighth of a screen behind the direction of
    // travel.
    rig.goto(75);
    assert_eq!(rig.editor.visible_start(), 75 - 9);

    rig.goto(10);
    assert_eq!(rig.editor.visible_start(), 0, "clamped at the front");

    rig.goto(200);
    rig.goto(150);
    assert_eq!(rig.editor.visible_start(), 150 - 75 + 9);
}

#[test]
fn zooming_holds_the_anchor_at_the_same_fraction_of_the_strip() {
    let Some(mut rig) = Rig::with_clip(10) else {
        return;
    };

    // A third of the way across the whole timeline, and still a third across half of it.
    rig.editor.zoom_by(2.0, Some(100));
    assert_eq!(
        (rig.editor.visible_start(), rig.editor.visible_length()),
        (50, 150)
    );

    rig.editor.scroll_to(120);
    assert_eq!(rig.editor.visible_start(), 120);
    assert_eq!(
        rig.editor.playhead(),
        0,
        "the thumb moves the window and not the playhead"
    );

    rig.key(I::ZoomToFit);
    assert!(!rig.editor.is_zoomed());
    assert_eq!(rig.editor.status(), "Showing the whole timeline");

    rig.key(I::ZoomOut);
    assert_eq!(rig.editor.status(), "Already showing the whole timeline");
}

#[test]
fn a_pending_overlay_follows_the_playhead_and_its_content_does_not_change() {
    let Some(mut rig) = Rig::with_clip(6) else {
        return;
    };

    rig.goto(30);
    rig.key(I::MarkIn);
    rig.goto(60);
    rig.key(I::MarkOut);

    rig.key(I::BeginOverlay);
    assert_eq!(rig.editor.mode(), EditorMode::OverlaySource);
    assert!(
        !rig.editor.is_placing(),
        "the card asks what, before there is a box to put anywhere"
    );

    rig.key(I::ChooseOverlayMarkedRange);
    assert_eq!(rig.editor.mode(), EditorMode::Overlay);
    assert_eq!(rig.editor.pending_range(), FrameRange::new(60, 90));
    assert_eq!(rig.editor.pending_overlay_source_start(), 30);

    rig.goto(100);
    assert_eq!(rig.editor.pending_range(), FrameRange::new(100, 130));
    assert_eq!(rig.editor.pending_overlay_source_start(), 30);

    // Stopped against the end of the timeline rather than cut down by it.
    rig.goto(175);
    assert_eq!(rig.editor.pending_range(), FrameRange::new(150, 180));

    rig.key(I::Commit);
    assert_eq!(rig.editor.mode(), EditorMode::Normal);
    assert_eq!(rig.editor.project().overlays.len(), 1);
    assert_eq!(rig.editor.status(), "Place overlay");
    assert_eq!(
        (rig.editor.mark_in(), rig.editor.mark_out()),
        (Some(30), Some(60)),
        "an overlay borrows the marks without spending them"
    );
}

#[test]
fn cropping_a_pending_overlay_holds_its_range_and_the_playhead_inside_it() {
    let Some(mut rig) = Rig::with_clip(6) else {
        return;
    };

    rig.key(I::MarkIn);
    rig.goto(30);
    rig.key(I::MarkOut);
    rig.key(I::BeginOverlay);
    rig.key(I::ChooseOverlayMarkedRange);
    let aimed = rig.editor.pending_rect();

    rig.key(I::CropOverlayContent);
    assert_eq!(rig.editor.mode(), EditorMode::OverlayCrop);
    assert_eq!(rig.editor.canvas_size(), (320, 240));

    rig.goto(170);
    assert_eq!(
        rig.editor.playhead(),
        59,
        "held inside the clip whose picture is on screen"
    );
    assert_eq!(rig.editor.pending_range(), FrameRange::new(30, 60));

    rig.editor.drag_pending_rect(40, 40, 140, 140, false);
    rig.key(I::Commit);

    assert_eq!(
        rig.editor.mode(),
        EditorMode::Overlay,
        "a region is content; nothing is committed"
    );
    assert_eq!(
        rig.editor.pending_overlay_src().map(|src| (src.w, src.h)),
        Some((100, 100))
    );
    assert!(rig.editor.project().overlays.is_empty());

    let reshaped = rig.editor.pending_rect();
    assert_eq!(
        reshaped.w, reshaped.h,
        "laid over the video at the region's own shape"
    );
    assert_eq!(reshaped.w, aimed.w, "at the width the aim already had");
}

#[test]
fn a_loop_wraps_instead_of_stopping_at_the_end_of_the_timeline() {
    let Some(mut rig) = Rig::with_clip(3) else {
        return;
    };

    rig.goto(80);
    rig.key(I::MarkIn);
    rig.goto(89);
    rig.key(I::MarkOut);
    rig.goto(0);

    rig.editor.dispatch(I::ToggleLoop);
    assert_eq!(rig.editor.status(), "Looping 00:00:02:20 to 00:00:02:29");
    assert_eq!(rig.editor.playhead(), 80, "a first pass is a whole one");
    assert_eq!(rig.editor.transport_text(), "Playing · Loop");

    // Long enough for the clock to have run past the out point and the end of the video.
    std::thread::sleep(Duration::from_millis(700));
    rig.editor.tick();

    assert_eq!(
        rig.editor.shuttle_rate(),
        1,
        "rounding, not stopped on the last frame"
    );
    assert!(
        (80..89).contains(&rig.editor.playhead()),
        "at {}",
        rig.editor.playhead()
    );

    rig.editor.dispatch(I::ToggleLoop);
    assert_eq!(rig.editor.status(), "Loop off");
    rig.editor.dispatch(I::Stop);
}

#[test]
fn playback_without_a_loop_stops_on_the_last_frame() {
    let Some(mut rig) = Rig::with_clip(3) else {
        return;
    };

    rig.goto(80);
    rig.editor.dispatch(I::PlayPause);
    std::thread::sleep(Duration::from_millis(700));
    rig.editor.tick();

    assert!(rig.editor.is_stopped());
    assert_eq!(rig.editor.playhead(), 89);
}

#[test]
fn a_ripple_delete_says_how_the_edit_will_export_and_undo_brings_it_back() {
    let Some(mut rig) = Rig::with_clip(3) else {
        return;
    };

    // Out on a keyframe: the fixture has one every 30 frames.
    rig.goto(10);
    rig.key(I::MarkIn);
    rig.goto(30);
    rig.key(I::MarkOut);
    rig.key(I::RippleDelete);

    assert_eq!(
        rig.editor.status(),
        "Ripple delete 00:00:00:20 — exports by copying — Ctrl+Z to undo"
    );
    assert_eq!(rig.editor.duration_frames(), 70);
    assert_eq!(rig.editor.playhead(), 10);
    assert_eq!(rig.editor.selection_text(), "No selection");

    rig.key(I::Undo);
    assert_eq!(rig.editor.duration_frames(), 90);

    // Off one, and Shift+K walks the out point forward to the next.
    rig.goto(10);
    rig.key(I::MarkIn);
    rig.goto(40);
    rig.key(I::MarkOut);
    rig.key(I::SnapMarksToKeyframes);

    assert_eq!(rig.editor.mark_out(), Some(60));
    assert_eq!(
        rig.editor.status(),
        "Out point moved 20 frames to a keyframe — 00:00:00:10 to 00:00:02:00"
    );
}

#[test]
fn an_edit_drops_the_selection_it_would_have_renumbered() {
    let Some(mut rig) = Rig::with_clip(3) else {
        return;
    };

    rig.goto(45);
    rig.key(I::SplitAtPlayhead);
    assert_eq!(rig.editor.project().base.len(), 2);

    rig.editor.select_segment(1);
    assert_eq!(rig.editor.selected_segment(), Some(1));
    assert_eq!(
        rig.editor.status(),
        "clip.mp4 · 00:00:01:15 to 00:00:03:00 · segment 2 of 2 · \
         drag it to move it in the running order"
    );

    assert!(rig.editor.begin_segment_reorder());
    rig.editor.drag_segment_to(0);
    assert_eq!(
        rig.editor.selected_segment(),
        Some(0),
        "a drag keeps its own index in step"
    );
    rig.editor.end_segment_drag();

    rig.key(I::Undo);
    assert_eq!(rig.editor.selected_segment(), None);
    assert_eq!(rig.editor.project().base[0].length_frames, 45);
}

#[test]
fn a_sync_with_nothing_to_line_up_says_so_and_caches_nothing() {
    let Some(mut rig) = Rig::with_clip(3) else {
        return;
    };

    assert!(!rig.editor.can_sync_overlay_audio());

    rig.key(I::SyncOverlayAudio);
    assert_eq!(
        rig.editor.status(),
        "No overlay under the playhead to sync."
    );

    rig.key(I::TakeNextAudioMatch);
    assert_eq!(
        rig.editor.status(),
        "No overlay under the playhead to sync."
    );
}

#[test]
fn closing_lets_go_of_the_file_and_keeps_the_session() {
    let Some(mut rig) = Rig::with_clip(3) else {
        return;
    };
    let clip = rig.path("clip.mp4");

    rig.goto(30);
    rig.key(I::SplitAtPlayhead);
    rig.wait_for("the envelope", |editor| editor.peaks_for(1).is_some());
    assert!(
        !is_unlocked(&clip),
        "a decoder holds its video open for as long as it lives"
    );

    rig.editor.close_all();
    rig.settle();

    assert!(!rig.editor.has_media());
    assert_eq!(
        rig.editor.status(),
        "Closed — press Ctrl+O to open a video."
    );
    assert!(is_unlocked(&clip));

    rig.editor.open(&clip.to_string_lossy());
    rig.settle();

    assert_eq!(
        rig.editor.status(),
        "clip.mp4 — restored your previous edits (Ctrl+Z to discard)"
    );
    assert_eq!(
        rig.editor.take_session_restored().as_deref(),
        Some("clip.mp4")
    );
    assert_eq!(rig.editor.project().base.len(), 2);

    rig.key(I::Undo);
    assert_eq!(
        rig.editor.project().base.len(),
        1,
        "the restore is one undo step"
    );
}

#[test]
fn appending_lands_on_the_join_and_importing_does_not_lengthen_the_timeline() {
    let Some(mut rig) = Rig::with_clip(2) else {
        return;
    };
    let second = rig.clip("second.mp4", 1);

    rig.editor.import(&second.to_string_lossy());
    rig.settle();
    assert_eq!(
        rig.editor.status(),
        "second.mp4 imported — press P to overlay it"
    );
    assert_eq!(rig.editor.duration_frames(), 60);

    rig.editor.append(&second.to_string_lossy());
    rig.settle();
    assert_eq!(
        rig.editor.status(),
        "second.mp4 added to the end — Ctrl+Z to undo"
    );
    assert_eq!(rig.editor.duration_frames(), 90);
    assert_eq!(rig.editor.playhead(), 60);

    rig.editor.reset_all();
    rig.settle();
    assert_eq!(
        rig.editor.status(),
        "Reset to the original video — Ctrl+Z to undo"
    );
    assert_eq!(rig.editor.duration_frames(), 60);
    assert_eq!(rig.editor.project().sources.len(), 1);
}

#[test]
fn a_field_of_matches_is_walked_until_the_question_changes() {
    let Some(mut rig) = Rig::new() else { return };
    let clip = rig.two_angle_clip("angles.mp4");
    rig.editor.open(&clip.to_string_lossy());
    rig.settle();

    // The second angle, laid over the video somewhere it does not belong.
    rig.goto(210);
    rig.key(I::MarkIn);
    rig.goto(330);
    rig.key(I::MarkOut);
    rig.key(I::BeginOverlay);
    rig.key(I::ChooseOverlayMarkedRange);
    rig.goto(100);
    assert!(rig.editor.can_sync_overlay_audio());

    // Placing: the content is fixed, so the clip moves — onto the first angle, never onto
    // itself.
    rig.key(I::SyncOverlayAudio);
    assert!(
        rig.editor
            .status()
            .starts_with("Synced — moved 70 frames earlier"),
        "{}",
        rig.editor.status()
    );
    assert_eq!(rig.editor.pending_range(), FrameRange::new(30, 150));
    assert_eq!(rig.editor.pending_overlay_source_start(), 210);

    // The field that sync found is still an answer to this question wherever the playhead
    // goes, so Shift+A walks it rather than asking again.
    rig.goto(90);
    rig.editor.dispatch(I::TakeNextAudioMatch);
    assert!(
        !rig.editor.is_busy(),
        "walked from the cache, with nothing to wait for"
    );
    assert!(
        rig.editor.status().starts_with("Took the match at "),
        "{}",
        rig.editor.status()
    );

    // Committing changes the document, and a list of frame numbers means nothing against a
    // document that has been renumbered: the same key now has to ask.
    rig.goto(30);
    rig.key(I::Commit);
    rig.editor.dispatch(I::TakeNextAudioMatch);
    assert!(rig.editor.is_busy(), "a fresh question, so a fresh sync");
    rig.settle();

    // A take rewrites the very clip its field describes, and the field survives that.
    let reading = rig.editor.project().overlays[0].source_start_frame;
    rig.editor.dispatch(I::TakeNextAudioMatch);
    assert!(!rig.editor.is_busy());
    assert!(
        rig.editor
            .status()
            .starts_with("Took the match, reading from "),
        "{}",
        rig.editor.status()
    );
    assert_ne!(rig.editor.project().overlays[0].source_start_frame, reading);
}
