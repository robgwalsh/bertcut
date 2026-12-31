use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use super::{
    EditorIntent, EditorKey, EditorMode, EditorModifiers, KeyBinding, gesture_text, key_map,
};

/// One binding from the key map, and the gesture it currently answers to.
///
/// A slot is the unit of customization: the user does not add or remove actions, they move
/// the ones that exist onto different keys. Keeping the default alongside the current
/// gesture is what makes "reset this one" a local operation and what lets the file on disk
/// record only what was actually changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingSlot {
    pub default: KeyBinding,
    pub key: EditorKey,
    pub modifiers: EditorModifiers,
}

impl BindingSlot {
    /// Stable identity for persistence.
    ///
    /// Built from what the binding does and where it started, never from its position in
    /// the list — inserting a new default binding must not silently reassign somebody's
    /// customizations to the wrong actions.
    pub fn id(&self) -> String {
        slot_id(&self.default)
    }

    pub fn mode(&self) -> EditorMode {
        self.default.mode
    }

    pub fn intent(&self) -> EditorIntent {
        self.default.intent
    }

    pub fn description(&self) -> &'static str {
        self.default.description
    }

    pub fn is_custom(&self) -> bool {
        self.key != self.default.key || self.modifiers != self.default.modifiers
    }

    /// True when the user has taken this action off the keyboard entirely.
    pub fn is_unbound(&self) -> bool {
        self.key == EditorKey::None
    }

    pub fn gesture(&self) -> String {
        gesture_text::format(self.key, self.modifiers)
    }

    pub fn default_gesture(&self) -> String {
        gesture_text::format(self.default.key, self.default.modifiers)
    }

    /// The binding as the dispatcher sees it.
    pub fn binding(&self) -> KeyBinding {
        KeyBinding {
            key: self.key,
            modifiers: self.modifiers,
            ..self.default
        }
    }
}

fn slot_id(default: &KeyBinding) -> String {
    format!(
        "{}.{}.{}.{}",
        default.mode,
        default.intent,
        default.key,
        default.modifiers.bits()
    )
}

/// One row on the Controls page.
///
/// Crop and overlay placement deliberately share their editing keys, so "Move left" is
/// several slots — one per mode — that are one control as far as the user is concerned. An
/// entry is that control: rebinding it moves every slot underneath it together, which is
/// the only way the modes can be guaranteed to stay in step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlEntry {
    pub category: &'static str,
    pub label: String,
    pub slots: Vec<BindingSlot>,
}

impl ControlEntry {
    pub fn primary(&self) -> &BindingSlot {
        &self.slots[0]
    }

    pub fn id(&self) -> String {
        self.primary().id()
    }

    pub fn intent(&self) -> EditorIntent {
        self.primary().intent()
    }

    pub fn key(&self) -> EditorKey {
        self.primary().key
    }

    pub fn modifiers(&self) -> EditorModifiers {
        self.primary().modifiers
    }

    pub fn gesture(&self) -> String {
        self.primary().gesture()
    }

    pub fn default_gesture(&self) -> String {
        self.primary().default_gesture()
    }

    pub fn is_custom(&self) -> bool {
        self.slots.iter().any(BindingSlot::is_custom)
    }

    pub fn is_unbound(&self) -> bool {
        self.primary().is_unbound()
    }
}

/// A rebind, and whatever it took the key away from.
///
/// A gesture answers to one action, so binding a key that is already spoken for has to
/// break something. It breaks the older binding rather than refusing the new one — refusing
/// leaves the user hunting for which of sixty rows is holding the key they want — and names
/// what it broke so the toolbar can say so.
#[derive(Debug, Clone)]
pub struct RebindResult {
    pub bindings: KeyBindings,
    pub displaced: Vec<String>,
}

type Overrides = BTreeMap<String, (EditorKey, EditorModifiers)>;

/// The key map the app actually dispatches against: the defaults plus the user's changes.
///
/// Immutable, and cheap enough to rebuild on every keystroke of a rebind — sixty-odd
/// bindings — which keeps every customization a plain value swap rather than mutation
/// visible to a half-finished dispatch.
#[derive(Debug, Clone)]
pub struct KeyBindings {
    overrides: Overrides,
    slots: Vec<BindingSlot>,
    effective: Vec<KeyBinding>,
    entries: Vec<ControlEntry>,
}

static DEFAULTS: LazyLock<KeyBindings> = LazyLock::new(|| KeyBindings::build(Overrides::new()));

impl Default for KeyBindings {
    fn default() -> Self {
        DEFAULTS.clone()
    }
}

impl KeyBindings {
    /// The shipped bindings, with nothing customized.
    pub fn defaults() -> &'static KeyBindings {
        &DEFAULTS
    }

    fn build(overrides: Overrides) -> Self {
        let slots: Vec<BindingSlot> = key_map::bindings()
            .iter()
            .map(|binding| {
                let (key, modifiers) = overrides
                    .get(&slot_id(binding))
                    .copied()
                    .unwrap_or((binding.key, binding.modifiers));
                BindingSlot {
                    default: *binding,
                    key,
                    modifiers,
                }
            })
            .collect();

        let effective = slots
            .iter()
            .filter(|s| !s.is_unbound())
            .map(BindingSlot::binding)
            .collect();

        // Grouped by what the action is and where it started, so the placement modes
        // collapse into one row while the two ways to ripple delete stay two.
        let mut groups: Vec<Vec<BindingSlot>> = Vec::new();
        for slot in &slots {
            let key = (slot.intent(), slot.default.key, slot.default.modifiers);
            let same = |group: &&mut Vec<BindingSlot>| {
                let first = &group[0];
                (first.intent(), first.default.key, first.default.modifiers) == key
            };

            match groups.iter_mut().find(same) {
                Some(group) => group.push(slot.clone()),
                None => groups.push(vec![slot.clone()]),
            }
        }

        let entries = groups
            .into_iter()
            .map(|group| {
                let mut descriptions: Vec<&str> = Vec::new();
                for slot in &group {
                    if !descriptions.contains(&slot.description()) {
                        descriptions.push(slot.description());
                    }
                }

                ControlEntry {
                    category: key_map::category(&group[0].default),
                    label: descriptions.join(" · "),
                    slots: group,
                }
            })
            .collect();

        Self {
            overrides,
            slots,
            effective,
            entries,
        }
    }

    /// Every binding, default or moved, including the ones left unbound.
    pub fn slots(&self) -> &[BindingSlot] {
        &self.slots
    }

    /// What the dispatcher matches against — unbound slots are simply absent.
    pub fn effective(&self) -> &[KeyBinding] {
        &self.effective
    }

    /// The Controls page, in presentation order.
    pub fn entries(&self) -> &[ControlEntry] {
        &self.entries
    }

    pub fn is_customized(&self) -> bool {
        !self.overrides.is_empty()
    }

    /// The slots the user has moved or unbound, for persistence.
    pub fn customized(&self) -> impl Iterator<Item = &BindingSlot> {
        self.slots.iter().filter(|s| s.is_custom())
    }

    /// Rebuilds a set from stored customizations.
    ///
    /// Entries naming a slot that no longer exists, or naming the default gesture, are
    /// dropped rather than kept: a customization file written by an older version has to
    /// degrade into "these bindings are standard", never into a binding nothing can reach.
    pub fn from_overrides<S: AsRef<str>>(
        overrides: impl IntoIterator<Item = (S, EditorKey, EditorModifiers)>,
    ) -> Self {
        let mut kept = Overrides::new();

        for (id, key, modifiers) in overrides {
            let id = id.as_ref();
            let Some(slot) = DEFAULTS.slots.iter().find(|s| s.id() == id) else {
                continue;
            };
            if slot.default.key == key && slot.default.modifiers == modifiers {
                continue;
            }

            kept.insert(id.to_owned(), (key, modifiers));
        }

        Self::build(kept)
    }

    /// Resolves a keystroke, preferring a binding for the current mode over the Normal one.
    pub fn resolve(
        &self,
        key: EditorKey,
        modifiers: EditorModifiers,
        mode: EditorMode,
    ) -> EditorIntent {
        if key == EditorKey::None {
            return EditorIntent::None;
        }

        let mut intent = self.match_binding(key, modifiers, mode);

        // < and > are typed as Shift + comma and Shift + period, so on these two keys the
        // shift is how you produce the character rather than part of the gesture. Retrying
        // without it — rather than stripping it up front — means a chord the user has
        // deliberately bound to Shift+, still wins on the way past.
        if intent == EditorIntent::None
            && matches!(key, EditorKey::Comma | EditorKey::Period)
            && modifiers.contains(EditorModifiers::SHIFT)
        {
            intent = self.match_binding(key, modifiers & !EditorModifiers::SHIFT, mode);
        }

        if intent != EditorIntent::None {
            return intent;
        }

        // Ctrl+Z and friends should still work while a crop is being positioned.
        if mode != EditorMode::Normal {
            let global = self.match_binding(key, modifiers, EditorMode::Normal);
            if matches!(
                global,
                EditorIntent::Undo | EditorIntent::Redo | EditorIntent::ToggleSettings
            ) {
                return global;
            }
        }

        EditorIntent::None
    }

    fn match_binding(
        &self,
        key: EditorKey,
        modifiers: EditorModifiers,
        mode: EditorMode,
    ) -> EditorIntent {
        self.effective
            .iter()
            .find(|b| b.key == key && b.modifiers == modifiers && b.mode == mode)
            .map_or(EditorIntent::None, |b| b.intent)
    }

    /// The gesture to print against an action, or empty when it has none.
    pub fn gesture_for(&self, intent: EditorIntent, mode: EditorMode) -> String {
        self.effective
            .iter()
            .find(|b| b.intent == intent && b.mode == mode)
            .map(gesture_text::format_binding)
            .unwrap_or_default()
    }

    /// The Controls page, grouped into its sections, each in order of first appearance.
    pub fn for_settings(&self) -> Vec<(&'static str, Vec<&ControlEntry>)> {
        let mut sections: Vec<(&'static str, Vec<&ControlEntry>)> = Vec::new();

        for entry in &self.entries {
            match sections
                .iter_mut()
                .find(|(category, _)| *category == entry.category)
            {
                Some((_, entries)) => entries.push(entry),
                None => sections.push((entry.category, vec![entry])),
            }
        }

        sections
    }

    /// Moves an action onto a gesture, taking that gesture off whatever else held it.
    ///
    /// A collision only counts within the same mode, because that is the only place two
    /// bindings can both be candidates for one keystroke — `Enter` committing a crop has
    /// never been in the way of anything Normal mode does with it.
    pub fn rebind(
        &self,
        entry: &ControlEntry,
        key: EditorKey,
        modifiers: EditorModifiers,
    ) -> RebindResult {
        let moving: HashSet<String> = entry.slots.iter().map(BindingSlot::id).collect();
        let modes: HashSet<EditorMode> = entry.slots.iter().map(BindingSlot::mode).collect();

        let mut overrides = self.overrides.clone();
        let mut displaced: Vec<String> = Vec::new();

        if key != EditorKey::None {
            for slot in &self.slots {
                let id = slot.id();
                if moving.contains(&id) || slot.is_unbound() {
                    continue;
                }
                if slot.key != key || slot.modifiers != modifiers || !modes.contains(&slot.mode()) {
                    continue;
                }

                overrides.insert(id, (EditorKey::None, EditorModifiers::NONE));
                if !displaced.iter().any(|d| d == slot.description()) {
                    displaced.push(slot.description().to_owned());
                }
            }
        }

        for slot in &entry.slots {
            if slot.default.key == key && slot.default.modifiers == modifiers {
                overrides.remove(&slot.id());
            } else {
                overrides.insert(slot.id(), (key, modifiers));
            }
        }

        RebindResult {
            bindings: Self::build(overrides),
            displaced,
        }
    }

    /// Takes an action off the keyboard without touching anything else.
    pub fn unbind(&self, entry: &ControlEntry) -> KeyBindings {
        self.rebind(entry, EditorKey::None, EditorModifiers::NONE)
            .bindings
    }

    /// Puts one action back on its shipped gesture.
    ///
    /// Restoring can collide just as rebinding can — the key it is going back to may have
    /// been given away in the meantime — so it goes through the same path.
    pub fn restore(&self, entry: &ControlEntry) -> RebindResult {
        let default = entry.primary().default;
        self.rebind(entry, default.key, default.modifiers)
    }

    /// Throws every customization away.
    pub fn restore_all(&self) -> KeyBindings {
        DEFAULTS.clone()
    }
}
