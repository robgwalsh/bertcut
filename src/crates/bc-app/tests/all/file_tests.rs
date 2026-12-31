//! The intents that start by asking for a file, answered by a picker the test holds.

use bc_core::input::EditorIntent as I;
use bc_core::picking::PickKind;

use bc_test_support::{Rig, ScriptedPicker};

fn rig_with_picker(seconds: u32) -> Option<(Rig, ScriptedPicker)> {
    let mut rig = Rig::with_clip(seconds)?;
    let picker = ScriptedPicker::default();
    rig.editor.set_picker(Box::new(picker.clone()));

    Some((rig, picker))
}

fn settle_export(rig: &mut Rig) {
    rig.wait_for("the export", |editor| {
        !editor.is_exporting() && !editor.is_picking()
    });
}

#[test]
fn opening_asks_for_a_video_and_backing_out_changes_nothing() {
    let Some(mut rig) = Rig::new() else { return };
    let picker = ScriptedPicker::default();
    rig.editor.set_picker(Box::new(picker.clone()));

    rig.editor.invoke(I::OpenFile);
    assert!(
        rig.editor.is_picking(),
        "the answer arrives as a task, never inside the call"
    );
    rig.settle();

    assert!(!rig.editor.is_picking());
    assert!(!rig.editor.has_media());
    assert_eq!(picker.last().title, "Open a video");
    assert_eq!(picker.last().kind, PickKind::Open);

    let clip = rig.clip("clip.mp4", 1);
    picker.will_answer(&clip);
    rig.editor.invoke(I::AppendSource);
    rig.settle();

    assert_eq!(
        picker.last().title,
        "Open a video",
        "the front door, on an empty editor"
    );
    assert!(rig.editor.has_media());

    rig.editor.invoke(I::AppendSource);
    rig.settle();
    assert_eq!(
        picker.last().title,
        "Add a video to the end of the timeline"
    );
    assert_eq!(
        picker.last().start_directory.as_deref(),
        clip.parent().map(|folder| folder.to_str().unwrap()),
        "beside what is already open"
    );
}

#[test]
fn one_question_is_out_at_a_time() {
    let Some((mut rig, picker)) = rig_with_picker(1) else {
        return;
    };

    rig.editor.invoke(I::OpenFile);
    rig.editor.invoke(I::ImportSource);
    rig.settle();

    assert_eq!(picker.asked.lock().unwrap().len(), 1);
}

#[test]
fn the_card_s_third_row_brings_a_file_in_and_takes_it_into_placement() {
    let Some((mut rig, picker)) = rig_with_picker(3) else {
        return;
    };
    let other = rig.clip("other.mp4", 1);

    rig.key(I::BeginOverlay);
    picker.will_answer(&other);
    rig.editor.invoke(I::ChooseOverlayFile);
    rig.settle();

    assert_eq!(picker.last().title, "Choose a video to overlay");
    assert_eq!(rig.editor.mode(), bc_core::input::EditorMode::Overlay);
    assert_eq!(rig.editor.pending_range().length(), 30);
    assert!(
        rig.editor.status().starts_with("Placing other.mp4 · "),
        "{}",
        rig.editor.status()
    );
}

#[test]
fn a_saved_frame_is_the_delivered_size_and_not_the_preview_s() {
    let Some((mut rig, picker)) = rig_with_picker(2) else {
        return;
    };
    let still = rig.path("still.png");

    // A preview a quarter the size, which is what a large project is shown at.
    rig.editor.set_render_size(160, 120);
    rig.goto(17);

    picker.will_answer(&still);
    rig.editor.invoke(I::SaveFrame);
    rig.wait_for("the still", |editor| editor.status().starts_with("Saved "));

    assert_eq!(picker.last().kind, PickKind::Save);
    assert_eq!(picker.last().default_name.as_deref(), Some("clip-17.png"));
    assert_eq!(
        rig.editor.status(),
        format!("Saved 320x240 frame to {}", still.display())
    );

    // Width and height sit big-endian straight after the IHDR tag.
    let png = std::fs::read(&still).unwrap();
    assert_eq!(&png[16..24], &[0, 0, 1, 64, 0, 0, 0, 240]);
}

#[test]
fn an_untouched_video_exports_by_copying_and_a_gif_by_naming_one() {
    let Some((mut rig, picker)) = rig_with_picker(2) else {
        return;
    };
    let movie = rig.path("out.mp4");

    picker.will_answer(&movie);
    rig.editor.invoke(I::Export);
    assert!(
        !rig.editor.is_exporting(),
        "not until the picker has answered"
    );
    rig.wait_for("the export to start", |editor| editor.is_exporting());
    assert!(
        rig.editor.status().starts_with("Exporting — lossless"),
        "{}",
        rig.editor.status()
    );
    settle_export(&mut rig);

    assert_eq!(picker.last().default_name.as_deref(), Some("clip-edit.mp4"));
    assert_eq!(
        rig.editor.status(),
        format!("Exported to {}", movie.display())
    );
    assert!(std::fs::metadata(&movie).unwrap().len() > 1000);

    let gif = rig.path("out.gif");
    rig.editor.export_to(&gif.to_string_lossy());
    assert_eq!(rig.editor.status(), "Exporting — GIF...");
    settle_export(&mut rig);

    assert_eq!(
        rig.editor.status(),
        format!("Exported to {}", gif.display())
    );
    assert_eq!(&std::fs::read(&gif).unwrap()[..4], b"GIF8");
}

#[test]
fn the_button_that_started_an_export_stops_it() {
    let Some((mut rig, picker)) = rig_with_picker(20) else {
        return;
    };
    let movie = rig.path("out.mp4");

    // A crop, so the export has pixels to re-encode and takes long enough to interrupt.
    rig.key(I::BeginCrop);
    rig.key(I::Commit);

    picker.will_answer(&movie);
    rig.editor.invoke(I::Export);
    rig.wait_for("the export to start", |editor| editor.is_exporting());
    assert!(
        rig.editor
            .status()
            .starts_with("Exporting — re-encoding (a crop changes the pixels)"),
        "{}",
        rig.editor.status()
    );

    rig.editor.invoke(I::Export);
    assert_eq!(rig.editor.status(), "Stopping the export...");
    settle_export(&mut rig);

    assert_eq!(rig.editor.status(), "Export cancelled.");
    assert_eq!(
        picker.asked.lock().unwrap().len(),
        1,
        "the second press asked for nothing"
    );
}

#[test]
fn a_gif_of_too_long_an_edit_is_refused_before_any_work() {
    let Some((mut rig, _)) = rig_with_picker(31) else {
        return;
    };

    rig.editor.export_to(&rig.path("out.gif").to_string_lossy());

    assert!(!rig.editor.is_exporting());
    assert_eq!(
        rig.editor.status(),
        "Cannot write a GIF: the edit is longer than the 30 seconds a GIF is good for."
    );
}
