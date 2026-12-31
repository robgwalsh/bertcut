//! The session document round trip, and the default key map. Both live in
//! `SessionStoreTests.cs` in the C# suite (`SessionStoreTests` and `KeyMapTests`).

use std::collections::HashSet;
use std::sync::Arc;

use bc_core::edits::timeline_edits;
use bc_core::input::key_map;
use bc_core::input::{EditorIntent, EditorKey, EditorMode, EditorModifiers};
use bc_core::model::{OutputFormat, OverlayClip, Project, RectI, project_invariants};
use bc_core::session::session_store;
use bc_core::time::{FrameRange, Rational};

use crate::support;

fn sample() -> Arc<Project> {
    let mut p = support::two_sources(900, 300);
    p = timeline_edits::ripple_delete(&p, FrameRange::new(100, 250));
    p = timeline_edits::set_crop(&p, FrameRange::new(300, 500), support::half_crop(100, 60));
    timeline_edits::add_overlay(
        &p,
        OverlayClip::new(
            FrameRange::new(50, 200),
            2,
            30,
            RectI::new(900, 500, 320, 192),
        ),
    )
}

fn round_trip(p: &Project) -> Project {
    session_store::from_document(&session_store::to_document(p)).expect("version 1 reads")
}

#[test]
fn a_project_survives_a_serialization_round_trip_unchanged() {
    let original = sample();

    let restored = round_trip(&original);

    assert_eq!(*original, restored);
}

#[test]
fn a_cut_out_region_survives_the_round_trip() {
    let p = timeline_edits::add_overlay(
        &support::single(600),
        OverlayClip {
            src: Some(RectI::new(200, 100, 640, 384)),
            ..OverlayClip::new(FrameRange::new(50, 200), 1, 0, RectI::new(40, 40, 320, 192))
        },
    );

    let document = session_store::to_document(&p);
    let restored = session_store::from_document(&document).expect("version 1 reads");

    assert_eq!(13, document.overlays[0].len());
    assert_eq!(*p, restored);
}

#[test]
fn a_session_written_before_cut_outs_existed_still_loads() {
    // The four numbers are appended, and a row is read by its length, so the old shape
    // is still a whole-source clip rather than a file the editor refuses.
    let p = timeline_edits::add_overlay(
        &support::single(600),
        OverlayClip::new(FrameRange::new(50, 200), 1, 0, RectI::new(40, 40, 320, 192)),
    );

    let document = session_store::to_document(&p);

    assert_eq!(9, document.overlays[0].len());
    let restored = session_store::from_document(&document).expect("version 1 reads");
    assert!(restored.overlays[0].src.is_none());
}

#[test]
fn timeline_positions_are_recomputed_rather_than_stored() {
    // Segment starts are the running total of the lengths, so the file cannot contain
    // a position that disagrees with the segment before it.
    let original = sample();
    let document = session_store::to_document(&original);

    assert!(document.base.iter().all(|row| row.len() == 3));

    let restored = round_trip(&original);
    assert!(project_invariants::validate(&restored).is_none());
}

#[test]
fn frame_rates_round_trip_exactly_for_ntsc() {
    // A rate written as a float would come back as 29.97 and never match 30000/1001,
    // silently shifting every timestamp.
    let output = OutputFormat::new(1920, 1080, Rational::NTSC_30);
    let mut source = support::source(0, 500);
    source.frame_rate = Rational::NTSC_30;
    let p = timeline_edits::import_source(&Arc::new(Project::empty(output)), source, true);

    let restored = round_trip(&p);

    assert_eq!(Rational::NTSC_30, restored.output.frame_rate);
    assert_eq!(Rational::NTSC_30, restored.sources[0].frame_rate);
}

#[test]
fn an_unknown_schema_version_is_rejected_rather_than_misread() {
    let mut document = session_store::to_document(&sample());
    document.v = 99;

    // The C# threw; the Rust reader answers `None` and the caller starts fresh.
    assert!(session_store::from_document(&document).is_none());
}

#[test]
fn an_empty_project_round_trips() {
    let empty = Project::empty(OutputFormat::new(1280, 720, Rational::from_int(30)));

    assert_eq!(empty, round_trip(&empty));
}

// ---- KeyMapTests ---------------------------------------------------------------

fn resolve(key: EditorKey, modifiers: EditorModifiers, mode: EditorMode) -> EditorIntent {
    key_map::resolve(key, modifiers, mode)
}

#[test]
fn the_core_editing_loop_is_reachable_without_modifiers() {
    // Mark in, mark out, ripple delete — three keystrokes, no chords. This is the
    // single most-repeated sequence in the app.
    assert_eq!(
        EditorIntent::MarkIn,
        resolve(EditorKey::I, EditorModifiers::NONE, EditorMode::Normal)
    );
    assert_eq!(
        EditorIntent::MarkOut,
        resolve(EditorKey::O, EditorModifiers::NONE, EditorMode::Normal)
    );
    assert_eq!(
        EditorIntent::RippleDelete,
        resolve(EditorKey::X, EditorModifiers::NONE, EditorMode::Normal)
    );
}

#[test]
fn the_conventional_ripple_delete_chord_also_works() {
    assert_eq!(
        EditorIntent::RippleDelete,
        resolve(
            EditorKey::Delete,
            EditorModifiers::SHIFT,
            EditorMode::Normal
        )
    );
}

#[test]
fn shift_changes_what_a_key_means() {
    assert_eq!(
        EditorIntent::BeginCrop,
        resolve(EditorKey::C, EditorModifiers::NONE, EditorMode::Normal)
    );
    assert_eq!(
        EditorIntent::ClearCropAtPlayhead,
        resolve(EditorKey::C, EditorModifiers::SHIFT, EditorMode::Normal)
    );

    assert_eq!(
        EditorIntent::StepForward,
        resolve(EditorKey::Right, EditorModifiers::NONE, EditorMode::Normal)
    );
    assert_eq!(
        EditorIntent::StepForwardSecond,
        resolve(EditorKey::Right, EditorModifiers::SHIFT, EditorMode::Normal)
    );
}

#[test]
fn arrow_keys_nudge_while_a_crop_is_being_positioned() {
    assert_eq!(
        EditorIntent::NudgeLeft,
        resolve(EditorKey::Left, EditorModifiers::NONE, EditorMode::Crop)
    );
    assert_eq!(
        EditorIntent::Commit,
        resolve(EditorKey::Enter, EditorModifiers::NONE, EditorMode::Crop)
    );
    assert_eq!(
        EditorIntent::Cancel,
        resolve(EditorKey::Escape, EditorModifiers::NONE, EditorMode::Crop)
    );
}

#[test]
fn undo_still_works_while_in_a_placement_mode() {
    // Being mid-crop must not trap the user without an escape from a prior mistake.
    assert_eq!(
        EditorIntent::Undo,
        resolve(EditorKey::Z, EditorModifiers::CONTROL, EditorMode::Crop)
    );
    assert_eq!(
        EditorIntent::Undo,
        resolve(EditorKey::Z, EditorModifiers::CONTROL, EditorMode::Overlay)
    );
}

#[test]
fn both_redo_conventions_are_bound() {
    assert_eq!(
        EditorIntent::Redo,
        resolve(
            EditorKey::Z,
            EditorModifiers::CONTROL | EditorModifiers::SHIFT,
            EditorMode::Normal
        )
    );
    assert_eq!(
        EditorIntent::Redo,
        resolve(EditorKey::Y, EditorModifiers::CONTROL, EditorMode::Normal)
    );
}

/// The frame-step keys are the one place resolution is not a plain match.
///
/// `<` and `>` *are* shifted commas and periods, so on those two keys the modifier is how
/// the character is typed rather than part of the gesture. Matching shift strictly would
/// mean the keys the user was told to press do nothing.
#[test]
fn the_frame_step_keys_ignore_shift() {
    for modifiers in [EditorModifiers::NONE, EditorModifiers::SHIFT] {
        assert_eq!(
            EditorIntent::StepBack,
            resolve(EditorKey::Comma, modifiers, EditorMode::Normal)
        );
        assert_eq!(
            EditorIntent::StepForward,
            resolve(EditorKey::Period, modifiers, EditorMode::Normal)
        );
    }
}

#[test]
fn only_shift_is_forgiven_on_the_frame_step_keys() {
    // Dropping every modifier would let Ctrl+, resolve to a frame step, and Ctrl+, is
    // the settings chord — the one place the comma key means something else entirely.
    assert_eq!(
        EditorIntent::ToggleSettings,
        resolve(
            EditorKey::Comma,
            EditorModifiers::CONTROL,
            EditorMode::Normal
        )
    );
}

#[test]
fn the_frame_step_keys_are_inert_while_a_crop_is_being_placed() {
    // A crop covers the range the marks named, and the playhead has nothing to do with
    // it — stepping there would move the picture out from under a box that was not going
    // to follow it.
    assert_eq!(
        EditorIntent::None,
        resolve(EditorKey::Comma, EditorModifiers::NONE, EditorMode::Crop)
    );
    assert_eq!(
        EditorIntent::None,
        resolve(EditorKey::Period, EditorModifiers::NONE, EditorMode::Crop)
    );
}

#[test]
fn the_frame_step_keys_aim_the_clip_while_an_overlay_is_being_placed() {
    // The opposite of the crop case, and for the opposite reason: an overlay being placed
    // starts at the playhead and follows it, so these are the keys that move the clip.
    assert_eq!(
        EditorIntent::StepBack,
        resolve(EditorKey::Comma, EditorModifiers::NONE, EditorMode::Overlay)
    );
    assert_eq!(
        EditorIntent::StepForward,
        resolve(
            EditorKey::Period,
            EditorModifiers::NONE,
            EditorMode::Overlay
        )
    );
}

#[test]
fn the_overlay_source_card_binds_its_own_digits_and_nothing_else() {
    let card = EditorMode::OverlaySource;

    assert_eq!(
        EditorIntent::ChooseOverlayMarkedRange,
        resolve(EditorKey::D1, EditorModifiers::NONE, card)
    );
    assert_eq!(
        EditorIntent::ChooseOverlaySegment,
        resolve(EditorKey::D2, EditorModifiers::NONE, card)
    );
    assert_eq!(
        EditorIntent::ChooseOverlayFile,
        resolve(EditorKey::D3, EditorModifiers::NONE, card)
    );
    assert_eq!(
        EditorIntent::Cancel,
        resolve(EditorKey::Escape, EditorModifiers::NONE, card)
    );

    // Nothing that edits the document reaches through the card. A ripple delete fired at
    // a question about which clip to overlay would be answering something else entirely.
    assert_eq!(
        EditorIntent::None,
        resolve(EditorKey::X, EditorModifiers::NONE, card)
    );
    assert_eq!(
        EditorIntent::None,
        resolve(EditorKey::Space, EditorModifiers::NONE, card)
    );
}

#[test]
fn the_cards_keys_are_filed_apart_from_the_ones_that_move_a_box() {
    // They choose a clip rather than move anything, and listing them under a heading
    // about rectangles would file them where nobody looking for them would read.
    let card: Vec<_> = key_map::bindings()
        .iter()
        .filter(|b| b.mode == EditorMode::OverlaySource)
        .collect();

    assert!(!card.is_empty());
    for b in &card {
        assert_eq!("Overlay what", key_map::category(b));
    }

    for b in key_map::bindings().iter().filter(|b| {
        matches!(
            b.mode,
            EditorMode::Crop | EditorMode::Overlay | EditorMode::OverlayCrop
        )
    }) {
        assert_eq!("Place a box", key_map::category(b));
    }
}

#[test]
fn c_crops_the_video_in_normal_mode_and_the_clip_while_one_is_being_placed() {
    // The same mnemonic against the two pictures a box can be drawn on. Which one it
    // means is the mode, which is the only thing that distinguishes them.
    assert_eq!(
        EditorIntent::BeginCrop,
        resolve(EditorKey::C, EditorModifiers::NONE, EditorMode::Normal)
    );

    assert_eq!(
        EditorIntent::CropOverlayContent,
        resolve(EditorKey::C, EditorModifiers::NONE, EditorMode::Overlay)
    );
}

#[test]
fn cropping_a_clips_content_steps_through_it_but_never_moves_it() {
    // The playhead there runs through the clip's own picture to find a frame worth
    // drawing on. Home and End move the clip in Overlay mode, and where it goes is the
    // question this mode is deliberately not asking.
    assert_eq!(
        EditorIntent::StepForward,
        resolve(
            EditorKey::Period,
            EditorModifiers::NONE,
            EditorMode::OverlayCrop
        )
    );

    assert_eq!(
        EditorIntent::None,
        resolve(
            EditorKey::Home,
            EditorModifiers::NONE,
            EditorMode::OverlayCrop
        )
    );

    assert_eq!(
        EditorIntent::None,
        resolve(EditorKey::A, EditorModifiers::NONE, EditorMode::OverlayCrop)
    );
}

#[test]
fn sliding_a_pending_overlays_content_is_no_longer_bound() {
    // Its content is what the user chose on the card, and aiming the clip must not
    // quietly change what is in it.
    assert_eq!(
        EditorIntent::None,
        resolve(EditorKey::Left, EditorModifiers::ALT, EditorMode::Overlay)
    );
    assert_eq!(
        EditorIntent::None,
        resolve(EditorKey::Right, EditorModifiers::ALT, EditorMode::Overlay)
    );
}

#[test]
fn no_two_bindings_collide() {
    let mut seen = HashSet::new();

    for binding in key_map::bindings() {
        assert!(
            seen.insert((binding.key, binding.modifiers, binding.mode)),
            "{}+{:?} is bound twice in {} mode",
            binding.key,
            binding.modifiers,
            binding.mode
        );
    }
}

#[test]
fn every_binding_carries_a_description_for_the_controls_page() {
    for b in key_map::bindings() {
        assert!(!b.description.trim().is_empty());
    }
}

#[test]
fn unbound_keys_resolve_to_nothing() {
    assert_eq!(
        EditorIntent::None,
        resolve(EditorKey::Q, EditorModifiers::NONE, EditorMode::Normal)
    );
    assert_eq!(
        EditorIntent::None,
        resolve(EditorKey::None, EditorModifiers::NONE, EditorMode::Normal)
    );
}
