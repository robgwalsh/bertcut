//! The display list, turned into pixels with no window anywhere.

use bc_core::input::{EditorIntent as I, KeyBindings};
use bc_test_support::Rig;
use bc_ui::d2d::{Graphics, ensure_com};
use bc_ui::shell::Shell;
use bc_ui::{Point, Scene, TextMeasurer, theme};

fn pixel(frame: &bc_media::decode::DecodedFrame, x: f64, y: f64) -> (u8, u8, u8) {
    let at = (y as usize * frame.stride()) + (x as usize * 4);
    let p = &frame.pixels()[at..at + 4];

    (p[2], p[1], p[0])
}

/// Where a capture is left to be looked at, when one is asked for.
fn keep(frame: &bc_media::decode::DecodedFrame, name: &str) {
    if let Ok(directory) = std::env::var("BERTCUT_TEST_SHOTS") {
        bc_media::png::save_frame(frame, &std::path::Path::new(&directory).join(name)).unwrap();
    }
}

#[test]
fn text_is_measured_by_the_fonts_that_will_draw_it() {
    let graphics = Graphics::new().unwrap();

    let (short, height) = graphics.measure("Add video", theme::ui(12.0), None, None);
    let (long, _) = graphics.measure("Add video to the end", theme::ui(12.0), None, None);
    assert!(short > 30.0 && short < 80.0, "{short}");
    assert!(long > short);
    assert!(height > 12.0 && height < 22.0, "{height}");

    // Wrapped text is as wide as it is allowed and as tall as its lines.
    let (wide, tall) = graphics.measure(
        "Add video to the end of the timeline",
        theme::ui(12.0),
        Some(60.0),
        Some(18.0),
    );
    assert!(wide <= 60.5, "{wide}");
    assert!(tall >= 54.0 && (tall / 18.0).fract() < 0.01, "{tall}");
}

#[test]
fn the_window_is_painted_into_memory_with_the_picture_in_it() {
    let Some(mut rig) = Rig::with_clip(4) else {
        return;
    };
    ensure_com();

    let graphics = Graphics::new().unwrap();
    let mut shell = Shell::new(KeyBindings::defaults().clone(), None);
    shell.set_size(&mut rig.editor, &graphics, 1167.0, 725.0, 1.0);
    shell.sync(&mut rig.editor);

    rig.goto(30);
    rig.key(I::MarkIn);
    rig.goto(75);
    rig.key(I::MarkOut);
    rig.settle();
    shell.sync(&mut rig.editor);
    rig.settle();

    let mut scene = Scene::new();
    shell.paint(&rig.editor, &graphics, &mut scene);

    let video = rig.editor.current_frame().map(|lease| &**lease);
    assert!(
        video.is_some(),
        "a frame is on screen once the editor settles"
    );

    let frame = graphics.capture(&scene, video, 1167, 725).unwrap();
    keep(&frame, "window.png");

    assert_eq!((frame.width(), frame.height()), (1167, 725));

    // The toolbar's ground, the window's ground, and something that is neither where the
    // picture is.
    assert_eq!(pixel(&frame, 600.0, 3.0), (0x1A, 0x1E, 0x24));
    assert_eq!(pixel(&frame, 5.0, 300.0), (0x14, 0x17, 0x1B));

    let picture = shell
        .node(&rig.editor, "PreviewImage")
        .unwrap()
        .rect
        .centre();
    assert_ne!(pixel(&frame, picture.x, picture.y), (0x0B, 0x0D, 0x10));

    // The same scene twice is the same bytes: nothing in a capture depends on when.
    let again = graphics.capture(&scene, video, 1167, 725).unwrap();
    assert!(frame.pixels() == again.pixels());

    // And the card, with the settings screen after it, each over the editor.
    rig.key(I::BeginOverlay);
    shell.sync(&mut rig.editor);
    shell.settle_animations();

    let mut scene = Scene::new();
    shell.paint(&rig.editor, &graphics, &mut scene);
    let card = graphics
        .capture(
            &scene,
            rig.editor.current_frame().map(|lease| &**lease),
            1167,
            725,
        )
        .unwrap();
    keep(&card, "card.png");
    assert!(card.pixels() != frame.pixels());

    rig.key(I::Cancel);
    shell.sync(&mut rig.editor);
    shell.invoke(&mut rig.editor, I::ToggleSettings);
    shell.settle_animations();
    shell.pointer_move(&mut rig.editor, Point::new(-1.0, -1.0), false);

    let mut scene = Scene::new();
    shell.paint(&rig.editor, &graphics, &mut scene);
    let settings = graphics
        .capture(
            &scene,
            rig.editor.current_frame().map(|lease| &**lease),
            1167,
            725,
        )
        .unwrap();
    keep(&settings, "settings.png");
    assert!(settings.pixels() != card.pixels());
}
