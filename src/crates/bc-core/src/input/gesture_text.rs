//! Renders a keystroke the way the user thinks of it.
//!
//! This lives in Core rather than in the shell because three surfaces have to agree on it —
//! the Controls page, the restore notice, and every toolbar tooltip — and a keycap that
//! says something different from the key the dispatcher answers to is worse than no keycap.

use super::{EditorKey, EditorModifiers, KeyBinding};

/// The gesture as a single string, or empty when the action is unbound.
pub fn format(key: EditorKey, modifiers: EditorModifiers) -> String {
    if key == EditorKey::None {
        return String::new();
    }

    let mut parts = Vec::with_capacity(4);

    // Ctrl, Shift, Alt regardless of the flag order, because that is the order every
    // Windows application prints them in.
    if modifiers.contains(EditorModifiers::CONTROL) {
        parts.push("Ctrl");
    }
    if modifiers.contains(EditorModifiers::SHIFT) {
        parts.push("Shift");
    }
    if modifiers.contains(EditorModifiers::ALT) {
        parts.push("Alt");
    }

    parts.push(name(key));
    parts.join(" + ")
}

pub fn format_binding(binding: &KeyBinding) -> String {
    format(binding.key, binding.modifiers)
}

/// The label printed on the keycap.
pub fn name(key: EditorKey) -> &'static str {
    use EditorKey as K;

    match key {
        K::None => "",

        K::Left => "←",
        K::Right => "→",
        K::Up => "↑",
        K::Down => "↓",
        K::PageUp => "PgUp",
        K::PageDown => "PgDn",
        K::Delete => "Del",
        K::Insert => "Ins",
        K::Escape => "Esc",

        K::Minus => "-",
        K::Equals => "=",
        K::Backslash => "\\",
        K::Semicolon => ";",
        K::Quote => "'",
        K::LeftBracket => "[",
        K::RightBracket => "]",
        K::Slash => "/",
        K::Backtick => "`",

        // Bound shift-agnostically, so the sheet shows the character people reach for
        // rather than the unshifted one they never think about.
        K::Comma => "<",
        K::Period => ">",

        K::D0 => "0",
        K::D1 => "1",
        K::D2 => "2",
        K::D3 => "3",
        K::D4 => "4",
        K::D5 => "5",
        K::D6 => "6",
        K::D7 => "7",
        K::D8 => "8",
        K::D9 => "9",

        other => other.name(),
    }
}
