//! Reads a keystroke written the way a person would write it.
//!
//! The inverse of `gesture_text`, and deliberately generous about it: a script should be able
//! to say `Ctrl+Z`, `ctrl + z`, `Del` or `Delete` and mean the same key. It accepts every
//! label the Controls page prints, including the arrows and the `<`/`>` the frame-step keys
//! are shown as, so a gesture can be copied straight off a screenshot into a script.

use bc_core::input::{EditorKey, EditorModifiers};

pub fn parse(text: &str) -> Result<(EditorKey, EditorModifiers), String> {
    let parts: Vec<&str> = text
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    let Some((key, held)) = parts.split_last() else {
        return Err(format!("'{text}' is not a keystroke."));
    };

    let mut modifiers = 0u8;

    for part in held {
        modifiers |= match part.to_lowercase().as_str() {
            "ctrl" | "control" => EditorModifiers::CONTROL.bits(),
            "shift" => EditorModifiers::SHIFT.bits(),
            "alt" => EditorModifiers::ALT.bits(),
            _ => return Err(format!("'{part}' is not a modifier in '{text}'.")),
        };
    }

    Ok((parse_key(key, text)?, EditorModifiers::from_bits(modifiers)))
}

fn parse_key(name: &str, whole: &str) -> Result<EditorKey, String> {
    let known = match name {
        "←" => "Left",
        "→" => "Right",
        "↑" => "Up",
        "↓" => "Down",
        "<" | "," => "Comma",
        ">" | "." => "Period",
        "-" => "Minus",
        "=" => "Equals",
        "\\" => "Backslash",
        ";" => "Semicolon",
        "'" => "Quote",
        "[" => "LeftBracket",
        "]" => "RightBracket",
        "/" => "Slash",
        "`" => "Backtick",
        "0" => "D0",
        "1" => "D1",
        "2" => "D2",
        "3" => "D3",
        "4" => "D4",
        "5" => "D5",
        "6" => "D6",
        "7" => "D7",
        "8" => "D8",
        "9" => "D9",
        _ => match name.to_lowercase().as_str() {
            "pgup" => "PageUp",
            "pgdn" => "PageDown",
            "del" => "Delete",
            "ins" => "Insert",
            "esc" => "Escape",
            "return" => "Enter",
            "spacebar" => "Space",
            _ => name,
        },
    };

    EditorKey::ALL
        .iter()
        .copied()
        .find(|key| *key != EditorKey::None && key.name().eq_ignore_ascii_case(known))
        .ok_or_else(|| format!("'{name}' is not a key this editor knows, in '{whole}'."))
}
