// Port of the C# test classes `KeyBindingsTests` and `KeyBindingStoreTests`, which share a file.
use bc_core::input::gesture_text;
use bc_core::input::key_map;
use bc_core::input::{
    ControlEntry, EditorIntent, EditorKey, EditorMode, EditorModifiers, KeyBindings,
};
use bc_core::session::key_binding_store::{self, ControlDocument, ControlsDocument};

const NONE: EditorModifiers = EditorModifiers::NONE;

fn entry(bindings: &KeyBindings, intent: EditorIntent) -> ControlEntry {
    bindings
        .entries()
        .iter()
        .find(|e| e.intent() == intent)
        .expect("no entry for that intent")
        .clone()
}

#[test]
fn a_rebound_action_answers_to_the_new_key_and_not_the_old_one() {
    let defaults = KeyBindings::default();
    let bindings = defaults
        .rebind(
            &entry(&defaults, EditorIntent::BeginCrop),
            EditorKey::R,
            NONE,
        )
        .bindings;

    assert_eq!(
        EditorIntent::BeginCrop,
        bindings.resolve(EditorKey::R, NONE, EditorMode::Normal)
    );
    assert_eq!(
        EditorIntent::None,
        bindings.resolve(EditorKey::C, NONE, EditorMode::Normal)
    );

    // The defaults are a value, not a mutable global — customizing must not reach back
    // into what every other set is built from.
    assert_eq!(
        EditorIntent::BeginCrop,
        key_map::resolve(EditorKey::C, NONE, EditorMode::Normal)
    );
}

#[test]
fn taking_a_key_that_is_already_bound_unbinds_the_action_that_had_it() {
    // Two actions on one gesture would make dispatch depend on declaration order, which
    // is not a thing the user can see. The newer binding wins and the older is named.
    let defaults = KeyBindings::default();
    let result = defaults.rebind(
        &entry(&defaults, EditorIntent::SplitAtPlayhead),
        EditorKey::X,
        NONE,
    );

    assert_eq!(
        EditorIntent::SplitAtPlayhead,
        result
            .bindings
            .resolve(EditorKey::X, NONE, EditorMode::Normal)
    );

    assert!(
        result
            .displaced
            .iter()
            .any(|d| d == "Ripple delete the marked range")
    );
    assert!(entry(&result.bindings, EditorIntent::RippleDelete).is_unbound());
}

#[test]
fn the_other_way_of_reaching_a_displaced_action_is_left_alone() {
    // Ripple delete is bound twice. Taking X away from it must not take Shift+Del too.
    let defaults = KeyBindings::default();
    let bindings = defaults
        .rebind(
            &entry(&defaults, EditorIntent::SplitAtPlayhead),
            EditorKey::X,
            NONE,
        )
        .bindings;

    assert_eq!(
        EditorIntent::RippleDelete,
        bindings.resolve(
            EditorKey::Delete,
            EditorModifiers::SHIFT,
            EditorMode::Normal
        )
    );
}

#[test]
fn a_binding_in_another_mode_is_not_a_collision() {
    // Enter commits a placement and nothing in Normal mode wants it; binding Enter to a
    // Normal-mode action must not disturb the crop box.
    let defaults = KeyBindings::default();
    let bindings = defaults
        .rebind(
            &entry(&defaults, EditorIntent::MarkIn),
            EditorKey::Enter,
            NONE,
        )
        .bindings;

    assert_eq!(
        EditorIntent::MarkIn,
        bindings.resolve(EditorKey::Enter, NONE, EditorMode::Normal)
    );
    assert_eq!(
        EditorIntent::Commit,
        bindings.resolve(EditorKey::Enter, NONE, EditorMode::Crop)
    );
}

#[test]
fn placement_keys_move_in_every_placement_mode_at_once() {
    // Cropping the video, aiming a clip and cropping what that clip shows all share their
    // keys deliberately. One row on the Controls page has to move all of them, or the
    // gesture for putting a box somewhere stops being one gesture.
    let defaults = KeyBindings::default();
    let e = defaults
        .entries()
        .iter()
        .find(|e| e.intent() == EditorIntent::NudgeLeft && e.category == "Place a box")
        .unwrap()
        .clone();

    assert_eq!(3, e.slots.len());

    let bindings = defaults.rebind(&e, EditorKey::H, NONE).bindings;

    assert_eq!(
        EditorIntent::NudgeLeft,
        bindings.resolve(EditorKey::H, NONE, EditorMode::Crop)
    );
    assert_eq!(
        EditorIntent::NudgeLeft,
        bindings.resolve(EditorKey::H, NONE, EditorMode::Overlay)
    );
    assert_eq!(
        EditorIntent::NudgeLeft,
        bindings.resolve(EditorKey::H, NONE, EditorMode::OverlayCrop)
    );
}

#[test]
fn an_unbound_action_cannot_be_reached_by_any_keystroke() {
    let defaults = KeyBindings::default();
    let bindings = defaults.unbind(&entry(&defaults, EditorIntent::ToggleMute));

    assert_eq!(
        EditorIntent::None,
        bindings.resolve(EditorKey::M, NONE, EditorMode::Normal)
    );
    assert_eq!(
        EditorIntent::None,
        bindings.resolve(EditorKey::None, NONE, EditorMode::Normal)
    );
    assert!(
        !bindings
            .effective()
            .iter()
            .any(|b| b.intent == EditorIntent::ToggleMute)
    );
}

/// The sync key is bound in both Normal and Overlay mode, because it means the same
/// thing whether the overlay has been committed or is still being positioned. Mode-scoped
/// resolution is what makes that one action rather than two.
#[test]
fn syncing_by_audio_is_reachable_while_placing_an_overlay_and_after() {
    assert_eq!(
        EditorIntent::SyncOverlayAudio,
        key_map::resolve(EditorKey::A, NONE, EditorMode::Normal)
    );

    assert_eq!(
        EditorIntent::SyncOverlayAudio,
        key_map::resolve(EditorKey::A, NONE, EditorMode::Overlay)
    );

    // Not while dragging a crop, which has no source to slide.
    assert_eq!(
        EditorIntent::None,
        key_map::resolve(EditorKey::A, NONE, EditorMode::Crop)
    );
}

/// Taking a match anyway shadows the sync key in both the modes the sync key works in, and
/// in neither of the ones it does not — the escape hatch has to be reachable from wherever
/// the refusal it answers can be produced, and nowhere else.
#[test]
fn taking_a_match_anyway_is_reachable_wherever_the_sync_key_is() {
    assert_eq!(
        EditorIntent::TakeNextAudioMatch,
        key_map::resolve(EditorKey::A, EditorModifiers::SHIFT, EditorMode::Normal)
    );

    assert_eq!(
        EditorIntent::TakeNextAudioMatch,
        key_map::resolve(EditorKey::A, EditorModifiers::SHIFT, EditorMode::Overlay)
    );

    assert_eq!(
        EditorIntent::None,
        key_map::resolve(EditorKey::A, EditorModifiers::SHIFT, EditorMode::Crop)
    );

    // Ctrl+A is still appending a video to the end of the timeline; the modifier is the
    // whole difference between the three things A does.
    assert_eq!(
        EditorIntent::AppendSource,
        key_map::resolve(EditorKey::A, EditorModifiers::CONTROL, EditorMode::Normal)
    );
}

/// M used to mute an overlay, which never affected anything. It now mutes the preview,
/// and the old intent is left unbound rather than removed.
#[test]
fn m_mutes_the_preview_and_no_key_reaches_the_old_overlay_mute() {
    assert_eq!(
        EditorIntent::ToggleMute,
        key_map::resolve(EditorKey::M, NONE, EditorMode::Normal)
    );

    assert!(
        !key_map::bindings()
            .iter()
            .any(|b| b.intent == EditorIntent::ToggleOverlayMute)
    );
}

#[test]
fn restoring_one_binding_leaves_the_others_customized() {
    let defaults = KeyBindings::default();
    let moved = defaults
        .rebind(
            &entry(&defaults, EditorIntent::BeginCrop),
            EditorKey::R,
            NONE,
        )
        .bindings;
    let moved = moved
        .rebind(&entry(&defaults, EditorIntent::MarkIn), EditorKey::Q, NONE)
        .bindings;

    let restored = moved
        .restore(&entry(&moved, EditorIntent::BeginCrop))
        .bindings;

    assert!(!entry(&restored, EditorIntent::BeginCrop).is_custom());
    assert!(entry(&restored, EditorIntent::MarkIn).is_custom());
    assert_eq!(
        EditorIntent::BeginCrop,
        restored.resolve(EditorKey::C, NONE, EditorMode::Normal)
    );
}

#[test]
fn moving_a_binding_back_onto_its_default_stops_counting_as_a_customization() {
    let defaults = KeyBindings::default();
    let moved = defaults
        .rebind(
            &entry(&defaults, EditorIntent::BeginCrop),
            EditorKey::R,
            NONE,
        )
        .bindings;

    let back = moved
        .rebind(&entry(&moved, EditorIntent::BeginCrop), EditorKey::C, NONE)
        .bindings;

    assert!(!back.is_customized());
    assert_eq!(0, back.customized().count());
}

#[test]
fn every_action_appears_exactly_once_on_the_controls_page() {
    let defaults = KeyBindings::default();
    let entries = defaults.entries();

    assert_eq!(
        defaults.slots().len(),
        entries.iter().map(|e| e.slots.len()).sum::<usize>()
    );
    assert!(entries.iter().all(|e| !e.label.trim().is_empty()));

    let ids: std::collections::HashSet<String> = entries.iter().map(ControlEntry::id).collect();
    assert_eq!(entries.len(), ids.len());
}

#[test]
fn the_controls_page_shows_the_keys_the_user_chose() {
    let defaults = KeyBindings::default();
    let bindings = defaults
        .rebind(
            &entry(&defaults, EditorIntent::BeginCrop),
            EditorKey::R,
            NONE,
        )
        .bindings;

    let gestures: Vec<String> = bindings
        .for_settings()
        .iter()
        .flat_map(|(_, entries)| entries.iter().map(|e| e.gesture()))
        .collect();

    let gesture_for_begin_crop = bindings.gesture_for(EditorIntent::BeginCrop, EditorMode::Normal);

    assert!(gestures.iter().any(|g| g == "R"));
    assert_eq!("R", gesture_for_begin_crop);

    // The gesture it left behind is off *this* action, which is all a rebind promises.
    // C itself is still printed, because cropping what an overlay shows holds it in a
    // mode of its own — asking whether the page mentions a key at all would fail the
    // moment any two actions shared one, which several deliberately do.
    assert_ne!("C", gesture_for_begin_crop);
    assert_eq!(
        EditorIntent::None,
        bindings.resolve(EditorKey::C, NONE, EditorMode::Normal)
    );
}

#[test]
fn a_deliberate_shift_chord_on_the_comma_key_beats_the_shift_forgiveness() {
    // < is a shifted comma, so Shift is normally forgiven there. A user who binds
    // Shift+, to something must still get that something.
    let defaults = KeyBindings::default();
    let bindings = defaults
        .rebind(
            &entry(&defaults, EditorIntent::MarkOut),
            EditorKey::Comma,
            EditorModifiers::SHIFT,
        )
        .bindings;

    assert_eq!(
        EditorIntent::MarkOut,
        bindings.resolve(EditorKey::Comma, EditorModifiers::SHIFT, EditorMode::Normal)
    );
    assert_eq!(
        EditorIntent::StepBack,
        bindings.resolve(EditorKey::Comma, NONE, EditorMode::Normal)
    );
}

#[test]
fn gestures_read_the_way_the_key_is_labelled() {
    assert_eq!(
        "Ctrl + Shift + Z",
        gesture_text::format(
            EditorKey::Z,
            EditorModifiers::CONTROL | EditorModifiers::SHIFT
        )
    );
    assert_eq!(
        "Shift + ↑",
        gesture_text::format(EditorKey::Up, EditorModifiers::SHIFT)
    );
    assert_eq!("<", gesture_text::format(EditorKey::Comma, NONE));
    assert_eq!("5", gesture_text::format(EditorKey::D5, NONE));
    assert_eq!(
        "",
        gesture_text::format(EditorKey::None, EditorModifiers::CONTROL)
    );
}

// ---- KeyBindingStoreTests -------------------------------------------------------

fn customized() -> KeyBindings {
    let defaults = KeyBindings::default();
    defaults
        .rebind(
            &entry(&defaults, EditorIntent::BeginCrop),
            EditorKey::R,
            EditorModifiers::CONTROL,
        )
        .bindings
}

fn restore_document(document: &ControlsDocument) -> KeyBindings {
    key_binding_store::from_document(document).expect("the document was rejected")
}

#[test]
fn customizations_survive_a_round_trip() {
    let original = customized();

    let restored = restore_document(&key_binding_store::to_document(&original));

    assert_eq!(
        EditorIntent::BeginCrop,
        restored.resolve(EditorKey::R, EditorModifiers::CONTROL, EditorMode::Normal)
    );
    assert_eq!(1, restored.customized().count());
}

#[test]
fn only_what_was_changed_is_written() {
    // A file that pinned all sixty bindings would freeze today's defaults into every
    // profile, and a retuned default would never reach anyone.
    let document = key_binding_store::to_document(&customized());

    assert_eq!(1, document.bindings.len());
    assert_eq!("R", document.bindings[0].key);
    assert_eq!("Control", document.bindings[0].modifiers);
}

#[test]
fn an_unbound_action_round_trips_as_unbound() {
    let defaults = KeyBindings::default();
    let original = defaults.unbind(&entry(&defaults, EditorIntent::SplitAtPlayhead));

    let restored = restore_document(&key_binding_store::to_document(&original));

    assert!(entry(&restored, EditorIntent::SplitAtPlayhead).is_unbound());
    assert_eq!(
        EditorIntent::None,
        restored.resolve(EditorKey::S, NONE, EditorMode::Normal)
    );
}

#[test]
fn rows_this_build_does_not_understand_are_dropped_rather_than_believed() {
    let row = |slot: &str, key: &str| ControlDocument {
        slot: slot.to_owned(),
        key: key.to_owned(),
        modifiers: "None".to_owned(),
    };
    let document = ControlsDocument {
        bindings: vec![
            row("Normal.SomethingRemoved.Q.0", "Q"),
            row("Normal.BeginCrop.C.0", "NotAKey"),
            row("Normal.BeginCrop.C.0", "R"),
        ],
        ..ControlsDocument::default()
    };

    let restored = restore_document(&document);

    assert_eq!(1, restored.customized().count());
    assert_eq!(
        EditorIntent::BeginCrop,
        restored.resolve(EditorKey::R, NONE, EditorMode::Normal)
    );
}

#[test]
fn an_unknown_schema_version_is_rejected_rather_than_misread() {
    let document = ControlsDocument {
        v: 99,
        ..key_binding_store::to_document(&customized())
    };

    // The C# throws InvalidOperationException; the Rust port returns None for the same case.
    assert!(key_binding_store::from_document(&document).is_none());
}

#[test]
fn nothing_customized_round_trips_to_the_defaults() {
    let restored = restore_document(&key_binding_store::to_document(&KeyBindings::default()));

    assert!(!restored.is_customized());
}
