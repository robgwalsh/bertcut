//! The window procedure, sent messages while its window stays hidden. Nothing here is ever
//! shown: the point is only that a message reaches the shell as the call it stands for.

use bc_core::input::{EditorKey as K, KeyBindings};
use bc_test_support::Rig;
use bc_ui::shell::Shell;
use bc_ui::window::{AppWindow, translate};

const WM_PAINT: u32 = 0x000F;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_MOUSEWHEEL: u32 = 0x020A;

#[test]
fn a_virtual_key_is_the_key_the_map_knows_it_by() {
    assert_eq!(translate(0x49), K::I);
    assert_eq!(translate(0x5A), K::Z);
    assert_eq!(translate(0x31), K::D1);
    assert_eq!(translate(0x61), K::D1, "the number pad is the same digits");
    assert_eq!(translate(0x7B), K::F12);
    assert_eq!(translate(0xBC), K::Comma);
    assert_eq!(translate(0xBE), K::Period);
    assert_eq!(translate(0xBB), K::Equals);
    assert_eq!(translate(0x6B), K::Equals, "and its plus is the plus");
    assert_eq!(translate(0xDC), K::Backslash);
    assert_eq!(translate(0x20), K::Space);

    // Backspace has no name on purpose: it is how a key is taken away.
    assert_eq!(translate(0x08), K::None);
    assert_eq!(translate(0x11), K::None);
}

#[test]
fn messages_reach_the_shell_while_the_window_stays_hidden() {
    let Some(rig) = Rig::with_clip(4) else { return };
    let (editor, remains) = rig.into_editor();

    let window = AppWindow::create("BertCut test", None).unwrap();
    window
        .attach(editor, Shell::new(KeyBindings::defaults().clone(), None))
        .unwrap();

    let at = |x: f64, y: f64, scale: f64| {
        let (x, y) = ((x * scale) as isize, (y * scale) as isize);
        (y << 16) | (x & 0xFFFF)
    };

    // The window laid itself out at its own size and on its own display's scale, so the
    // press goes wherever that put the button.
    let (play, strip, scale) = window
        .with(|editor, shell| {
            (
                shell.node(editor, "PlayButton").unwrap().rect.centre(),
                shell.node(editor, "Timeline").unwrap().rect.centre(),
                shell.scale(),
            )
        })
        .unwrap();

    assert_eq!(window.send(WM_LBUTTONDOWN, 1, at(play.x, play.y, scale)), 0);
    assert_eq!(window.send(WM_LBUTTONUP, 0, at(play.x, play.y, scale)), 0);
    assert_eq!(window.with(|editor, _| editor.is_stopped()), Some(false));

    assert_eq!(window.send(WM_LBUTTONDOWN, 1, at(play.x, play.y, scale)), 0);
    assert_eq!(window.send(WM_LBUTTONUP, 0, at(play.x, play.y, scale)), 0);
    assert_eq!(window.with(|editor, _| editor.is_stopped()), Some(true));

    // Painting a window nobody can see is still painting it.
    window.with(|editor, _| remains.queue.run_pending(editor));
    assert_eq!(window.send(WM_PAINT, 0, 0), 0);

    // A wheel message is the one that arrives in screen coordinates; wherever that lands,
    // it must not be taken for a press.
    window.send(WM_MOUSEWHEEL, (120usize) << 16, at(strip.x, strip.y, scale));
    assert_eq!(window.with(|editor, _| editor.is_stopped()), Some(true));

    // The window first, and with it the editor; then the files it was holding.
    drop(window);
    drop(remains);
}
