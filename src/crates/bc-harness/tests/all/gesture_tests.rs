//! A keystroke, written the way a person would write it.

use bc_core::input::{EditorKey as K, EditorModifiers as M};
use bc_harness::gesture::parse;

#[test]
fn a_gesture_reads_however_it_is_written() {
    assert_eq!(parse("I").unwrap(), (K::I, M::from_bits(0)));
    assert_eq!(parse("Ctrl+Z").unwrap(), (K::Z, M::CONTROL));
    assert_eq!(parse("ctrl + z").unwrap(), (K::Z, M::CONTROL));
    assert_eq!(
        parse("Control+Shift+z").unwrap(),
        (K::Z, M::from_bits(M::CONTROL.bits() | M::SHIFT.bits()))
    );
    assert_eq!(parse("Del").unwrap().0, K::Delete);
    assert_eq!(parse("delete").unwrap().0, K::Delete);
    assert_eq!(parse("Esc").unwrap().0, K::Escape);
    assert_eq!(parse("Shift+Space").unwrap(), (K::Space, M::SHIFT));
}

#[test]
fn every_label_the_controls_page_prints_is_a_key() {
    assert_eq!(parse(">").unwrap().0, K::Period);
    assert_eq!(parse("<").unwrap().0, K::Comma);
    assert_eq!(parse("Alt+←").unwrap(), (K::Left, M::ALT));
    assert_eq!(parse("Shift+↑").unwrap(), (K::Up, M::SHIFT));
    assert_eq!(parse("=").unwrap().0, K::Equals);
    assert_eq!(parse("-").unwrap().0, K::Minus);
    assert_eq!(parse("\\").unwrap().0, K::Backslash);
    assert_eq!(parse("1").unwrap().0, K::D1);
}

#[test]
fn what_is_not_a_keystroke_says_which_part_was_wrong() {
    assert_eq!(parse("").unwrap_err(), "'' is not a keystroke.");
    assert_eq!(
        parse("Hyper+Z").unwrap_err(),
        "'Hyper' is not a modifier in 'Hyper+Z'."
    );
    assert_eq!(
        parse("Ctrl+Nope").unwrap_err(),
        "'Nope' is not a key this editor knows, in 'Ctrl+Nope'."
    );
    assert!(parse("None").is_err());
}
