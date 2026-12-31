//! Reads and writes the user's key bindings.
//!
//! One file for the machine, not one per video: which key crops is a property of the person
//! editing, not of the recording. Like the session store it never fails on the way in — a
//! controls file that cannot be read has to degrade into the shipped defaults, because the
//! alternative is an editor whose keyboard does nothing.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::app_paths;
use crate::input::{EditorKey, EditorModifiers, KeyBindings};

/// One customized binding, as it appears on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ControlDocument {
    /// Which binding this is, by what it does and the key it shipped on.
    pub slot: String,

    /// The key it now answers to, or `None` when the user unbound it.
    pub key: String,

    /// `None`, or the held modifiers by name, comma-separated: `Shift, Control`.
    pub modifiers: String,
}

impl Default for ControlDocument {
    fn default() -> Self {
        Self {
            slot: String::new(),
            key: String::new(),
            modifiers: "None".to_owned(),
        }
    }
}

/// Serialized form of the Controls page.
///
/// Only what was actually changed is written. That keeps the file readable, and it means a
/// later version that retunes a default gets to apply it to everyone who never touched that
/// key — rather than freezing the old default into every profile ever saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ControlsDocument {
    /// Schema version. The loader switches on this.
    pub v: i32,
    pub bindings: Vec<ControlDocument>,
}

impl Default for ControlsDocument {
    fn default() -> Self {
        Self {
            v: 1,
            bindings: Vec::new(),
        }
    }
}

pub fn file_path() -> PathBuf {
    app_paths::controls()
}

/// Loads the saved bindings, or the defaults when there are none.
pub fn load() -> KeyBindings {
    load_from(&file_path())
}

pub fn load_from(path: &Path) -> KeyBindings {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<ControlsDocument>(&text).ok())
        .and_then(|document| from_document(&document))
        .unwrap_or_default()
}

/// Writes the bindings, atomically.
///
/// The Controls page saves on every change rather than behind an OK button, matching the
/// rest of the app — so this runs often enough that a torn write has to be impossible
/// rather than unlikely.
pub fn save(bindings: &KeyBindings) -> std::io::Result<()> {
    save_to(&file_path(), bindings)
}

pub fn save_to(path: &Path, bindings: &KeyBindings) -> std::io::Result<()> {
    // Nothing customized means nothing to remember: delete rather than leave an empty file
    // that looks like a profile.
    if !bindings.is_customized() {
        return match fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }

    let json =
        serde_json::to_string_pretty(&to_document(bindings)).map_err(std::io::Error::other)?;
    app_paths::write_atomically(path, &json, false)
}

pub fn to_document(bindings: &KeyBindings) -> ControlsDocument {
    ControlsDocument {
        v: 1,
        bindings: bindings
            .customized()
            .map(|slot| ControlDocument {
                slot: slot.id(),
                key: slot.key.name().to_owned(),
                modifiers: modifiers_text(slot.modifiers),
            })
            .collect(),
    }
}

/// The bindings a document describes, or `None` for a version this build does not read.
///
/// Rows a hand-edited file could contain are read leniently: only the ones that name a key
/// this build has are kept.
pub fn from_document(document: &ControlsDocument) -> Option<KeyBindings> {
    if document.v != 1 {
        return None;
    }

    Some(KeyBindings::from_overrides(
        document.bindings.iter().filter_map(|row| {
            Some((
                row.slot.as_str(),
                EditorKey::parse(&row.key)?,
                parse_modifiers(&row.modifiers)?,
            ))
        }),
    ))
}

const MODIFIER_NAMES: [(EditorModifiers, &str); 3] = [
    (EditorModifiers::SHIFT, "Shift"),
    (EditorModifiers::CONTROL, "Control"),
    (EditorModifiers::ALT, "Alt"),
];

fn modifiers_text(modifiers: EditorModifiers) -> String {
    let held: Vec<&str> = MODIFIER_NAMES
        .iter()
        .filter(|(flag, _)| modifiers.contains(*flag))
        .map(|&(_, name)| name)
        .collect();

    if held.is_empty() {
        "None".to_owned()
    } else {
        held.join(", ")
    }
}

fn parse_modifiers(text: &str) -> Option<EditorModifiers> {
    // A bare number is the flags themselves, which is what a hand-edited file might hold.
    if let Ok(bits) = text.trim().parse::<u8>() {
        return Some(EditorModifiers::from_bits(bits));
    }

    text.split(',')
        .map(str::trim)
        .try_fold(EditorModifiers::NONE, |held, name| {
            if name == "None" {
                return Some(held);
            }
            MODIFIER_NAMES
                .iter()
                .find(|(_, known)| *known == name)
                .map(|&(flag, _)| held | flag)
        })
}
