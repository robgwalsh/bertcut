//! The window's contents, driven with no window: where a key and a press go, and what the
//! layout promises the parts around it.

use bc_core::input::{EditorIntent as I, EditorKey as K, EditorMode, EditorModifiers, KeyBindings};
use bc_test_support::Rig;
use bc_ui::shell::{KeyPress, Prompt, Shell};
use bc_ui::{Draw, Font, Point, Scene, TextMeasurer};

/// Text measured by arithmetic: enough to pin the layout's rules without pinning a font.
struct Blocks;

impl TextMeasurer for Blocks {
    fn measure(
        &self,
        text: &str,
        font: Font,
        wrap: Option<f64>,
        line_height: Option<f64>,
    ) -> (f64, f64) {
        let line = line_height.unwrap_or(font.size * 1.33);
        let advance = font.size * 0.55;

        let mut lines = 0.0;
        let mut widest: f64 = 0.0;

        for paragraph in text.split('\n') {
            let width = paragraph.chars().count() as f64 * advance;

            match wrap {
                Some(limit) if width > limit && limit > 0.0 => {
                    lines += (width / limit).ceil();
                    widest = widest.max(limit);
                }
                _ => {
                    lines += 1.0;
                    widest = widest.max(width);
                }
            }
        }

        (widest, lines * line)
    }
}

const NONE: EditorModifiers = EditorModifiers::from_bits(0);

fn shell_at(rig: &mut Rig, width: f64, height: f64) -> Shell {
    let mut shell = Shell::new(KeyBindings::defaults().clone(), None);
    shell.set_size(&mut rig.editor, &Blocks, width, height, 1.0);
    shell.sync(&mut rig.editor);
    shell
}

fn rig() -> Option<(Rig, Shell)> {
    let mut rig = Rig::with_clip(10)?;
    let shell = shell_at(&mut rig, 1167.0, 725.0);

    Some((rig, shell))
}

fn settle(rig: &mut Rig, shell: &mut Shell) {
    rig.settle();
    shell.sync(&mut rig.editor);
    rig.settle();
}

fn press(rig: &mut Rig, shell: &mut Shell, key: K) -> bool {
    let meant = shell.key_down(&mut rig.editor, KeyPress::new(key, NONE));
    settle(rig, shell);
    meant
}

fn click(rig: &mut Rig, shell: &mut Shell, point: Point) {
    shell.pointer_down(&mut rig.editor, point);
    shell.pointer_up(&mut rig.editor, point);
    settle(rig, shell);
}

fn centre_of(rig: &Rig, shell: &Shell, name: &str) -> Point {
    shell
        .node(&rig.editor, name)
        .unwrap_or_else(|| panic!("no part called {name}"))
        .rect
        .centre()
}

fn visible(rig: &Rig, shell: &Shell, name: &str) -> bool {
    shell
        .node(&rig.editor, name)
        .unwrap_or_else(|| panic!("no part called {name}"))
        .visible
}

fn paint(rig: &Rig, shell: &mut Shell) -> Scene {
    let mut scene = Scene::new();
    shell.paint(&rig.editor, &Blocks, &mut scene);
    scene
}

#[test]
fn the_preview_is_composited_at_the_size_it_is_displayed_at() {
    let Some(mut rig) = Rig::with_clip(2) else {
        return;
    };

    // A pane with more pixels than the picture has: full size, never enlarged.
    let mut shell = shell_at(&mut rig, 1167.0, 725.0);
    assert_eq!(rig.editor.preview_render_size(), Some((320, 240)));

    // Half the picture's height to show it in: every second pixel is enough.
    let chrome = 725.0 - shell.node(&rig.editor, "PreviewPane").unwrap().rect.h;
    shell.set_size(&mut rig.editor, &Blocks, 1167.0, chrome + 130.0, 1.0);
    rig.wait_for("the preview to be 160 wide", |editor| {
        editor.preview_render_size() == Some((160, 120))
    });

    // The same pane on a display scaled to 200% really does have the pixels.
    shell.set_size(&mut rig.editor, &Blocks, 1167.0, chrome + 130.0, 2.0);
    rig.wait_for("the preview to be 320 wide", |editor| {
        editor.preview_render_size() == Some((320, 240))
    });

    // And however small the pane, a quarter is as far as it goes.
    shell.set_size(&mut rig.editor, &Blocks, 1167.0, chrome + 20.0, 1.0);
    rig.wait_for("the preview to be 80 wide", |editor| {
        editor.preview_render_size() == Some((80, 60))
    });
}

#[test]
fn zooming_the_strip_does_not_move_the_preview_pane() {
    let Some((mut rig, mut shell)) = rig() else {
        return;
    };

    let before = shell.node(&rig.editor, "PreviewPane").unwrap().rect;
    let strip = shell.node(&rig.editor, "Timeline").unwrap().rect;
    assert!(!visible(&rig, &shell, "TimelineScroll"));

    press(&mut rig, &mut shell, K::Equals);
    paint(&rig, &mut shell);

    // Hidden, not collapsed: its ten pixels were there all along.
    assert!(rig.editor.is_zoomed());
    assert!(visible(&rig, &shell, "TimelineScroll"));
    assert_eq!(shell.node(&rig.editor, "PreviewPane").unwrap().rect, before);
    assert_eq!(shell.node(&rig.editor, "Timeline").unwrap().rect, strip);
}

#[test]
fn the_groove_pages_the_window_without_moving_the_playhead() {
    let Some((mut rig, mut shell)) = rig() else {
        return;
    };

    for _ in 0..3 {
        press(&mut rig, &mut shell, K::Equals);
    }

    let playhead = rig.editor.playhead();
    let start = rig.editor.visible_start();
    let groove = shell.node(&rig.editor, "TimelineScroll").unwrap().rect;

    click(
        &mut rig,
        &mut shell,
        Point::new(groove.right() - 3.0, groove.centre().y),
    );

    assert!(rig.editor.visible_start() > start);
    assert_eq!(rig.editor.playhead(), playhead);
}

#[test]
fn a_toolbar_button_is_the_key_it_shares_an_intent_with() {
    let Some((mut rig, mut shell)) = rig() else {
        return;
    };

    assert!(visible(&rig, &shell, "PlayButton"));
    assert!(!visible(&rig, &shell, "StopButton"));

    let play = centre_of(&rig, &shell, "PlayButton");
    click(&mut rig, &mut shell, play);
    paint(&rig, &mut shell);

    // One slot, two buttons, and never both — in the same place, so the cluster does not
    // shift under the cursor.
    assert!(!rig.editor.is_stopped());
    assert!(visible(&rig, &shell, "StopButton"));
    assert_eq!(centre_of(&rig, &shell, "StopButton"), play);

    click(&mut rig, &mut shell, play);
    assert!(rig.editor.is_stopped());
}

#[test]
fn a_press_that_ends_off_the_button_is_not_a_press() {
    let Some((mut rig, mut shell)) = rig() else {
        return;
    };

    let play = centre_of(&rig, &shell, "PlayButton");
    shell.pointer_down(&mut rig.editor, play);
    shell.pointer_up(&mut rig.editor, Point::new(play.x, play.y - 200.0));
    settle(&mut rig, &mut shell);

    assert!(rig.editor.is_stopped());
}

#[test]
fn the_two_buttons_that_throw_work_away_ask_first() {
    let Some((mut rig, mut shell)) = rig() else {
        return;
    };

    rig.goto(30);
    rig.key(I::SplitAtPlayhead);
    settle(&mut rig, &mut shell);
    assert_eq!(rig.editor.project().base.len(), 2);

    let reset = centre_of(&rig, &shell, "ResetButton");
    click(&mut rig, &mut shell, reset);

    // Nothing has happened yet: the question is the window's to put.
    assert_eq!(rig.editor.project().base.len(), 2);
    assert_eq!(shell.take_prompt(), Some(Prompt::Reset));
    assert_eq!(shell.take_prompt(), None);

    shell.answer(&mut rig.editor, Prompt::Reset, false);
    assert_eq!(rig.editor.project().base.len(), 2);

    shell.answer(&mut rig.editor, Prompt::Reset, true);
    settle(&mut rig, &mut shell);
    assert_eq!(rig.editor.project().base.len(), 1);

    let clear = centre_of(&rig, &shell, "ClearButton");
    click(&mut rig, &mut shell, clear);
    assert_eq!(shell.take_prompt(), Some(Prompt::Clear));

    shell.answer(&mut rig.editor, Prompt::Clear, true);
    settle(&mut rig, &mut shell);

    assert!(!rig.editor.has_media());
    assert!(visible(&rig, &shell, "EmptyHint"));

    // With nothing open there is nothing to ask about, and it says so instead.
    click(&mut rig, &mut shell, reset);
    assert_eq!(shell.take_prompt(), None);
    assert_eq!(
        shell.status_text(&rig.editor),
        "Nothing to reset — Ctrl+O to open a video."
    );

    click(&mut rig, &mut shell, clear);
    assert_eq!(shell.status_text(&rig.editor), "Nothing open.");
}

#[test]
fn the_settings_screen_swallows_the_keyboard_whole() {
    let Some((mut rig, mut shell)) = rig() else {
        return;
    };

    shell.invoke(&mut rig.editor, I::ToggleSettings);
    assert!(visible(&rig, &shell, "SettingsOverlay"));

    // A key that would cut the video behind the screen does nothing to it.
    rig.goto(30);
    assert!(press(&mut rig, &mut shell, K::S));
    assert!(press(&mut rig, &mut shell, K::Space));
    assert_eq!(rig.editor.project().base.len(), 1);
    assert!(rig.editor.is_stopped());

    assert!(press(&mut rig, &mut shell, K::Escape));
    assert!(!visible(&rig, &shell, "SettingsOverlay"));

    // And the dimmed area around it closes it; the screen itself does not.
    shell.invoke(&mut rig.editor, I::ToggleSettings);
    paint(&rig, &mut shell);

    let panel = centre_of(&rig, &shell, "Settings");
    click(&mut rig, &mut shell, panel);
    assert!(visible(&rig, &shell, "SettingsOverlay"));

    click(&mut rig, &mut shell, Point::new(4.0, 4.0));
    assert!(!visible(&rig, &shell, "SettingsOverlay"));
}

#[test]
fn the_card_follows_the_mode_and_says_what_each_row_would_take() {
    let Some((mut rig, mut shell)) = rig() else {
        return;
    };

    assert!(!visible(&rig, &shell, "OverlaySourceOverlay"));

    rig.goto(30);
    rig.key(I::MarkIn);
    rig.goto(90);
    rig.key(I::MarkOut);
    assert!(press(&mut rig, &mut shell, K::P));

    assert_eq!(rig.editor.mode(), EditorMode::OverlaySource);
    assert!(visible(&rig, &shell, "OverlaySourceOverlay"));

    let scene = paint(&rig, &mut shell);
    let says = |wanted: &str| {
        scene
            .draws
            .iter()
            .any(|draw| matches!(draw, Draw::Text { text, .. } if text == wanted))
    };

    assert!(says(
        "60 frames of the base video, from where it is marked."
    ));
    assert!(says("No segment selected — click one on the track first."));

    // A row that cannot be taken does not answer a press.
    let segment = centre_of(&rig, &shell, "OverlaySourceSegment");
    click(&mut rig, &mut shell, segment);
    assert_eq!(rig.editor.mode(), EditorMode::OverlaySource);

    // One that can is the digit printed on it.
    let range = centre_of(&rig, &shell, "OverlaySourceRange");
    click(&mut rig, &mut shell, range);
    assert_eq!(rig.editor.mode(), EditorMode::Overlay);
    assert!(!visible(&rig, &shell, "OverlaySourceOverlay"));

    // Backing out by clicking the dimmed area, as the settings screen does.
    press(&mut rig, &mut shell, K::Escape);
    press(&mut rig, &mut shell, K::P);
    paint(&rig, &mut shell);
    click(&mut rig, &mut shell, Point::new(4.0, 4.0));

    assert_eq!(rig.editor.mode(), EditorMode::Normal);
    assert!(!visible(&rig, &shell, "OverlaySourceOverlay"));
}

#[test]
fn holding_a_frame_step_key_runs_and_letting_go_stops() {
    let Some((mut rig, mut shell)) = rig() else {
        return;
    };

    rig.goto(30);
    press(&mut rig, &mut shell, K::Period);
    assert_eq!(rig.editor.playhead(), 31);
    assert!(rig.editor.is_stopped());

    // The keyboard's own repeat is what says the key is being held.
    let held = KeyPress {
        is_repeat: true,
        ..KeyPress::new(K::Period, NONE)
    };
    shell.key_down(&mut rig.editor, held);
    assert!(!rig.editor.is_stopped());

    assert!(shell.key_up(&mut rig.editor, K::Period));
    assert!(rig.editor.is_stopped());

    // Any other key coming up is nobody's business.
    assert!(!shell.key_up(&mut rig.editor, K::S));
}

#[test]
fn a_restored_video_says_so_over_the_picture_until_anything_is_clicked() {
    let Some((mut rig, mut shell)) = rig() else {
        return;
    };
    let path = rig.path("clip.mp4");

    assert!(!visible(&rig, &shell, "RestoreToast"));

    rig.goto(30);
    rig.key(I::SplitAtPlayhead);
    rig.editor.close_all();
    settle(&mut rig, &mut shell);

    rig.editor.open(path.to_str().unwrap());
    rig.wait_for("the video to come back", |editor| {
        editor.has_media() && !editor.is_busy()
    });
    shell.sync(&mut rig.editor);

    assert_eq!(rig.editor.project().base.len(), 2);
    assert!(visible(&rig, &shell, "RestoreToast"));

    let scene = paint(&rig, &mut shell);
    assert!(scene.draws.iter().any(
        |draw| matches!(draw, Draw::Text { text, .. } if text == "Restored your previous edits to clip.mp4")
    ));

    // A dismissal riding along on whatever the click was actually for.
    let pane = centre_of(&rig, &shell, "PreviewPane");
    click(&mut rig, &mut shell, pane);
    shell.settle_animations();

    assert!(!visible(&rig, &shell, "RestoreToast"));
}

#[test]
fn every_part_a_script_names_is_somewhere_in_the_window() {
    let Some((rig, mut shell)) = rig() else {
        return;
    };
    paint(&rig, &mut shell);

    let window = shell.node(&rig.editor, "SettingsOverlay").unwrap().rect;

    for name in [
        "Toolbar",
        "ExportButton",
        "ClearButton",
        "SyncOverlayButton",
        "ResetButton",
        "PreviewPane",
        "PreviewImage",
        "EmptyHint",
        "Placement",
        "RestoreToast",
        "TransportRow",
        "ZoomControls",
        "TransportControls",
        "ShuttleReverseButton",
        "PlayButton",
        "StopButton",
        "ShuttleForwardButton",
        "MuteButton",
        "Timeline",
        "TimelineScroll",
        "PickCancelButton",
        "StatusLabel",
    ] {
        let node = shell
            .node(&rig.editor, name)
            .unwrap_or_else(|| panic!("no part called {name}"));

        assert!(node.rect.w > 0.0 && node.rect.h > 0.0, "{name} has no size");
        assert!(
            node.rect.x >= 0.0 && node.rect.right() <= window.w && node.rect.bottom() <= window.h,
            "{name} is outside the window: {:?}",
            node.rect
        );
    }

    assert!(shell.node(&rig.editor, "Nonsense").is_none());
}
