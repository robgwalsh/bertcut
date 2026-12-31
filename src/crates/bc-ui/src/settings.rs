//! The settings screen: a list of pages on the left, one of them open on the right.
//!
//! Controls is the only page today. It is a list rather than a single pane because the
//! second page should be an entry in that list rather than a redesign of this one.
//!
//! While this screen is up the window hands it every keystroke: it is the one place where a
//! key is being chosen rather than obeyed, and an editor that also acted on it would ripple
//! a cut away while you were binding the key that does it.

use bc_core::input::{
    ControlEntry, EditorIntent, EditorKey, EditorMode, EditorModifiers, KeyBindings, RebindResult,
    gesture_text,
};

use crate::chrome::{Button, CARD_ICON, ShortcutTip, Style, centred, line};
use crate::geometry::{Color, Point, Rect};
use crate::scene::{Align, Fill, Scene, Stroke, TextMeasurer};
use crate::theme;

/// What the screen asks of the window that hosts it.
#[derive(Debug, Clone)]
pub enum SettingsOutcome {
    /// Nothing the window needs to know about.
    Handled,

    /// Esc, the cross, or the settings key.
    Close,

    /// The keys changed, and are to be used and saved from now on.
    Changed(KeyBindings),

    /// Every key is about to go back to its default, which is asked about first: there is
    /// no undo stack for settings, so this is the place to ask rather than to apologise
    /// afterwards. Answered through [`SettingsView::reset_all`].
    ConfirmResetAll,
}

/// What to ask before every key goes back.
pub const RESET_ALL_PROMPT: &str = "Reset every key?\n\nEvery change you have made on this page \
                                    goes back to the key BertCut ships with.";

const NAV_WIDTH: f64 = 204.0;
const ROW_HEIGHT: f64 = 26.0;
const CAP_MIN_WIDTH: f64 = 132.0;
const WHEEL_STEP: f64 = 48.0;

const NAV_GROUND: Color = Color::hex(0x141920);
const RULE: Color = Color::hex(0x242C36);
const NAV_SELECTED: Color = Color::hex(0x212A36);
const NAV_ICON: Color = Color::hex(0x8FA1B5);
const ROW_LABEL: Color = Color::hex(0xB4C0CE);
const FOOT_HINT: Color = Color::hex(0x4E5B6B);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Target {
    Close,
    ResetAll,
    Capture(usize),
    Revert(usize),
}

struct Row {
    entry: ControlEntry,
    section: usize,
    cap: Rect,
    revert: Rect,
}

#[derive(Default)]
pub struct SettingsView {
    bindings: Option<KeyBindings>,
    sections: Vec<&'static str>,
    rows: Vec<Row>,

    /// The row waiting for a keystroke, by its place in `rows`.
    capturing: Option<usize>,
    message: String,
    scroll: f64,
    content_height: f64,
    panel: Rect,
    viewport: Rect,
    close: Rect,
    reset_all: Rect,
    pointer: Point,
}

impl SettingsView {
    pub fn new() -> Self {
        Self::default()
    }

    fn bindings(&self) -> &KeyBindings {
        self.bindings
            .as_ref()
            .unwrap_or_else(|| KeyBindings::defaults())
    }

    /// Fills the page from the bindings in force.
    pub fn open(&mut self, bindings: &KeyBindings) {
        self.bindings = Some(bindings.clone());
        self.capturing = None;
        self.scroll = 0.0;
        self.build();

        self.message = if bindings.is_customized() {
            String::new()
        } else {
            "These are the keys BertCut ships with.".to_owned()
        };
    }

    /// Stands the page down, so it is never still waiting for a key next time.
    pub fn close(&mut self) {
        self.capturing = None;
    }

    /// What the footer is saying.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// True while a row is waiting for a keystroke.
    pub fn is_capturing(&self) -> bool {
        self.capturing.is_some()
    }

    /// Where the panel sits, once painted.
    pub fn panel(&self) -> Rect {
        self.panel
    }

    fn build(&mut self) {
        let bindings = self.bindings().clone();
        self.sections.clear();
        self.rows.clear();

        for (index, (name, entries)) in bindings.for_settings().into_iter().enumerate() {
            self.sections.push(name);

            for entry in entries {
                self.rows.push(Row {
                    entry: entry.clone(),
                    section: index,
                    cap: Rect::default(),
                    revert: Rect::default(),
                });
            }
        }
    }

    /// Pushes changed bindings into the rows already on screen.
    ///
    /// In place rather than rebuilt: a rebind can move a second row too — the one that lost
    /// the key — and replacing the list under a user who has scrolled to the bottom of it
    /// would throw their place away for a change they can see from where they are.
    fn apply(&mut self, bindings: KeyBindings, message: String) -> SettingsOutcome {
        for row in &mut self.rows {
            let id = row.entry.id();

            if let Some(entry) = bindings.entries().iter().find(|entry| entry.id() == id) {
                row.entry = entry.clone();
            }
        }

        self.bindings = Some(bindings.clone());
        self.message = message;

        SettingsOutcome::Changed(bindings)
    }

    // ---- the keyboard ------------------------------------------------------------------

    /// Handles a keystroke while the screen is open.
    ///
    /// This page swallows the keyboard whole. A keystroke that fell through to the editor
    /// would edit the video behind a screen the user is reading, and while a row is armed
    /// every key — including the ones that normally cut — is data rather than a command.
    ///
    /// `key` is `None` for a key BertCut has no name for. `backspace` is how you say "no
    /// key at all", so it is the one key that cannot be bound.
    pub fn handle_key(
        &mut self,
        key: Option<EditorKey>,
        modifiers: EditorModifiers,
        is_modifier: bool,
        backspace: bool,
    ) -> SettingsOutcome {
        // Ctrl on its own is the first half of Ctrl+E, not a binding. Acting on it would
        // make every chord impossible to type.
        if is_modifier {
            return SettingsOutcome::Handled;
        }

        let Some(row) = self.capturing else {
            let closes = key.is_some_and(|key| {
                key == EditorKey::Escape
                    || self.bindings().resolve(key, modifiers, EditorMode::Normal)
                        == EditorIntent::ToggleSettings
            });

            return if closes {
                SettingsOutcome::Close
            } else {
                SettingsOutcome::Handled
            };
        };

        let entry = self.rows[row].entry.clone();

        if key == Some(EditorKey::Escape) {
            self.capturing = None;
            self.message = format!("{} is still {}.", entry.label, entry.gesture());
            return SettingsOutcome::Handled;
        }

        if backspace {
            self.capturing = None;
            let unbound = self.bindings().unbind(&entry);
            return self.apply(unbound, format!("{} has no key now.", entry.label));
        }

        let Some(key) = key else {
            self.message =
                "BertCut does not have a name for that key — try another one.".to_owned();
            return SettingsOutcome::Handled;
        };

        self.capturing = None;

        if entry.key() == key && entry.modifiers() == modifiers {
            self.message = format!("{} was already {}.", entry.label, entry.gesture());
            return SettingsOutcome::Handled;
        }

        let result = self.bindings().rebind(&entry, key, modifiers);
        let message = format!(
            "{} is now {}.{}",
            entry.label,
            gesture_text::format(key, modifiers),
            lost(&result)
        );

        self.apply(result.bindings, message)
    }

    // ---- the pointer -------------------------------------------------------------------

    fn target_at(&self, point: Point) -> Option<Target> {
        if self.close.contains(point) {
            return Some(Target::Close);
        }
        if self.reset_all.contains(point) {
            return Some(Target::ResetAll);
        }
        if !self.viewport.contains(point) {
            return None;
        }

        self.rows.iter().enumerate().find_map(|(index, row)| {
            if row.cap.contains(point) {
                Some(Target::Capture(index))
            } else if row.entry.is_custom() && row.revert.contains(point) {
                Some(Target::Revert(index))
            } else {
                None
            }
        })
    }

    pub fn pointer_move(&mut self, point: Point) {
        self.pointer = point;
    }

    /// True when the pointer is over something that can be pressed.
    pub fn is_over_control(&self, point: Point) -> bool {
        self.target_at(point).is_some()
    }

    pub fn pointer_down(&mut self, point: Point) -> SettingsOutcome {
        self.pointer = point;

        match self.target_at(point) {
            None => SettingsOutcome::Handled,
            Some(Target::Close) => SettingsOutcome::Close,

            Some(Target::ResetAll) => {
                self.capturing = None;

                if self.bindings().is_customized() {
                    SettingsOutcome::ConfirmResetAll
                } else {
                    self.message = "Nothing to put back — every key is already the one BertCut \
                                    ships with."
                        .to_owned();
                    SettingsOutcome::Handled
                }
            }

            Some(Target::Capture(row)) => {
                let entry = &self.rows[row].entry;

                // Clicking the armed row again is the way out for someone who reached for
                // the mouse rather than for Esc.
                if self.capturing == Some(row) {
                    self.capturing = None;
                    self.message = format!("{} is still {}.", entry.label, entry.gesture());
                } else {
                    self.message = format!(
                        "Press the key for {} · Backspace for no key at all · Esc to leave it alone",
                        entry.label
                    );
                    self.capturing = Some(row);
                }

                SettingsOutcome::Handled
            }

            Some(Target::Revert(row)) => {
                let entry = self.rows[row].entry.clone();
                let result = self.bindings().restore(&entry);
                let message = format!(
                    "{} is back on {}.{}",
                    entry.label,
                    entry.default_gesture(),
                    lost(&result)
                );

                self.capturing = None;
                self.apply(result.bindings, message)
            }
        }
    }

    /// Puts every key back, once the window has asked and been told yes.
    pub fn reset_all(&mut self) -> SettingsOutcome {
        let restored = self.bindings().restore_all();
        self.apply(
            restored,
            "Every key is back to the way BertCut ships.".to_owned(),
        )
    }

    pub fn wheel(&mut self, delta: i32) {
        let notches = f64::from(delta) / 120.0;
        self.scroll = (self.scroll - (notches * WHEEL_STEP)).clamp(0.0, self.max_scroll());
    }

    fn max_scroll(&self) -> f64 {
        (self.content_height - self.viewport.h).max(0.0)
    }

    // ---- painting ----------------------------------------------------------------------

    /// Lays the screen out inside `window` and paints it. `lift` is how far the entrance
    /// has still to rise.
    pub fn paint(
        &mut self,
        scene: &mut Scene,
        measurer: &dyn TextMeasurer,
        window: Rect,
        lift: f64,
    ) {
        // Held to a size rather than let loose across the window, with room around it for
        // the dimmed area that closes it.
        let width = (window.w - 56.0).clamp(0.0, 1000.0);
        let height = (window.h - 56.0).clamp(0.0, 740.0);
        let panel = Rect::new(
            window.x + ((window.w - width) / 2.0),
            window.y + ((window.h - height) / 2.0) + lift,
            width,
            height,
        );
        self.panel = panel;

        scene.round_rect(
            panel,
            14.0,
            Some(Fill::Sheen {
                from: theme::PANEL_TOP,
                to: theme::PANEL_BOTTOM,
            }),
            Some(Stroke {
                color: theme::PANEL_EDGE,
                width: 1.0,
            }),
        );

        // Header.
        let title = theme::ui_bold(27.0);
        let (_, title_h) = measurer.measure("Settings", title, None, None);
        let header_h = 26.0 + title_h.ceil() + 18.0;

        scene.text(
            "Settings",
            title,
            theme::HEADLINE_TEXT,
            Rect::new(panel.x + 31.0, panel.y + 27.0, panel.w - 80.0, title_h),
            Align::Start,
        );

        self.close = Rect::new(
            panel.right() - 1.0 - 22.0 - 26.0,
            panel.y + 27.0,
            26.0,
            26.0,
        );
        self.quiet_button(scene, self.close, theme::icon::CLOSE);

        // Footer. The left half is where a rebind says what it did, including what it had
        // to take a key away from.
        let reset = Button::new(
            Style::Plain,
            "",
            crate::chrome::Action::Reset,
            "Reset every key",
        );
        let (reset_w, reset_h) = reset.size(measurer);
        let footer_h = 1.0 + 28.0 + reset_h;
        let footer = Rect::new(
            panel.x + 1.0,
            panel.bottom() - 1.0 - footer_h,
            panel.w - 2.0,
            footer_h,
        );

        scene.fill_rect(Rect::new(footer.x, footer.y, footer.w, 1.0), RULE);

        let foot_font = theme::ui(12.0);
        let (hint_w, _) = measurer.measure("Esc to close", foot_font, None, None);
        let foot_line = Rect::new(footer.x + 30.0, footer.y + 15.0, footer.w - 60.0, reset_h);
        let hint = Rect::new(
            foot_line.right() - hint_w.ceil(),
            foot_line.y,
            hint_w.ceil(),
            reset_h,
        );

        line(
            scene,
            measurer,
            "Esc to close",
            foot_font,
            FOOT_HINT,
            hint,
            Align::Start,
        );

        self.reset_all = Rect::new(hint.x - 8.0 - 6.0 - reset_w, foot_line.y, reset_w, reset_h);
        self.danger_button(scene, measurer, &reset);

        let message = Rect::new(
            foot_line.x,
            foot_line.y,
            self.reset_all.x - 16.0 - foot_line.x,
            reset_h,
        );
        line(
            scene,
            measurer,
            &self.message,
            foot_font,
            theme::LEAD_TEXT,
            message,
            Align::Start,
        );

        // The list of pages.
        let body = Rect::new(
            panel.x + 1.0,
            panel.y + header_h,
            panel.w - 2.0,
            footer.y - (panel.y + header_h),
        );
        let nav = Rect::new(body.x, body.y, NAV_WIDTH, body.h);

        // Square against the panel's own edge, rounded where it faces the page.
        scene.draws.push(crate::scene::Draw::PushClip { rect: nav });
        scene.round_rect(
            Rect::new(nav.x - 10.0, nav.y, nav.w + 10.0, nav.h),
            10.0,
            Some(Fill::Solid(NAV_GROUND)),
            Some(Stroke {
                color: RULE,
                width: 1.0,
            }),
        );

        let item_font = theme::ui(13.0);
        scene.draws.push(crate::scene::Draw::Pop);
        let (_, item_h) = measurer.measure("Controls", item_font, None, None);
        let item = Rect::new(
            nav.x + 12.0,
            nav.y + 15.0,
            nav.w - 25.0,
            item_h.max(CARD_ICON).ceil() + 18.0,
        );

        scene.round_rect(item, 7.0, Some(Fill::Solid(NAV_SELECTED)), None);
        scene.round_rect(
            Rect::new(item.x, item.y + 7.0, 3.0, item.h - 14.0),
            2.0,
            Some(Fill::Solid(theme::MARK)),
            None,
        );
        scene.icon(
            theme::icon::SETTINGS,
            Rect::new(
                item.x + 14.0,
                item.y + ((item.h - CARD_ICON) / 2.0),
                CARD_ICON,
                CARD_ICON,
            ),
            NAV_ICON,
        );
        line(
            scene,
            measurer,
            "Controls",
            item_font,
            theme::KEYCAP_TEXT,
            Rect::new(
                item.x + 14.0 + CARD_ICON + 10.0,
                item.y,
                item.w - 40.0,
                item.h,
            ),
            Align::Start,
        );

        // The page.
        self.viewport = Rect::new(
            nav.right() + 26.0,
            body.y,
            body.right() - 14.0 - (nav.right() + 26.0),
            body.h,
        );
        self.paint_page(scene, measurer);
    }

    fn paint_page(&mut self, scene: &mut Scene, measurer: &dyn TextMeasurer) {
        let viewport = self.viewport;
        self.scroll = self.scroll.clamp(0.0, self.max_scroll());

        // On a wide screen a full-width row puts the key an inch and a half from the thing
        // it does.
        let width = (viewport.w - 10.0 - 8.0).clamp(0.0, 700.0);
        let left = viewport.x;
        let mut y = viewport.y + 2.0 - self.scroll;

        let pointer = self.pointer;
        let over = self.target_at(pointer);
        let capturing = self.capturing;
        let mut tip = None;

        scene
            .draws
            .push(crate::scene::Draw::PushClip { rect: viewport });

        let heading = theme::ui_semibold(17.0);
        let (_, heading_h) = measurer.measure("Controls", heading, None, None);
        scene.text(
            "Controls",
            heading,
            theme::TITLE_TEXT,
            Rect::new(left, y, width, heading_h),
            Align::Start,
        );
        y += heading_h.ceil();

        let head_font = theme::ui_semibold(11.0);
        let (_, head_h) = measurer.measure("Ag", head_font, None, None);
        let label_font = theme::ui(12.0);

        for (section, name) in self.sections.clone().into_iter().enumerate() {
            y += 24.0;
            scene.text(
                name,
                head_font,
                theme::SECTION_TEXT,
                Rect::new(left, y, width, head_h),
                Align::Start,
            );
            y += head_h.ceil() + 12.0;

            let count = self
                .rows
                .iter()
                .filter(|row| row.section == section)
                .count();
            let card = Rect::new(
                left,
                y,
                width,
                2.0 + 20.0 + (count as f64 * (ROW_HEIGHT + 8.0)),
            );

            scene.round_rect(
                card,
                10.0,
                Some(Fill::Solid(theme::CARD)),
                Some(Stroke {
                    color: theme::CARD_EDGE,
                    width: 1.0,
                }),
            );

            let mut row_y = card.y + 11.0 + 4.0;

            for (index, row) in self
                .rows
                .iter_mut()
                .enumerate()
                .filter(|(_, row)| row.section == section)
            {
                let inner = Rect::new(card.x + 17.0, row_y, card.w - 34.0, ROW_HEIGHT);

                // Hidden rather than collapsed, so rows do not shift as keys are changed.
                row.revert = Rect::new(inner.right() - 26.0, inner.y, 26.0, 26.0);

                let armed = capturing == Some(index);
                let unbound = !armed && row.entry.is_unbound();

                // What the keycap says: a gesture, an invitation, or the lack of a key.
                let caption = if armed {
                    "Press a key…".to_owned()
                } else if unbound {
                    "Not bound".to_owned()
                } else {
                    row.entry.gesture()
                };

                let (caption_w, caption_h) =
                    measurer.measure(&caption, theme::mono(12.0), None, None);
                let cap_w = (caption_w.ceil() + 18.0).max(CAP_MIN_WIDTH);
                let cap_h = caption_h.ceil() + 10.0;
                row.cap = Rect::new(
                    row.revert.x - 8.0 - cap_w,
                    inner.y + ((ROW_HEIGHT - cap_h) / 2.0),
                    cap_w,
                    cap_h,
                );

                let (ground, edge, ink) = if armed {
                    // Armed: the row is waiting for a keystroke, and it is the only thing on
                    // screen that is.
                    (Color::hex(0x1E2E46), theme::MARK, Color::hex(0x8FC0F8))
                } else if unbound {
                    (
                        Color::hex(0x1B212A),
                        Color::hex(0x2C3540),
                        Color::hex(0x66727F),
                    )
                } else if over == Some(Target::Capture(index)) {
                    (
                        Color::hex(0x2C3644),
                        Color::hex(0x4E5B6B),
                        theme::KEYCAP_TEXT,
                    )
                } else {
                    (theme::KEYCAP, theme::KEYCAP_EDGE, theme::KEYCAP_TEXT)
                };

                scene.round_rect(
                    row.cap,
                    4.0,
                    Some(Fill::Solid(ground)),
                    Some(Stroke {
                        color: edge,
                        width: 1.0,
                    }),
                );
                line(
                    scene,
                    measurer,
                    &caption,
                    theme::mono(12.0),
                    ink,
                    row.cap,
                    Align::Centre,
                );

                let label = Rect::new(
                    inner.x,
                    inner.y,
                    row.cap.x - 12.0 - 10.0 - inner.x,
                    ROW_HEIGHT,
                );
                line(
                    scene,
                    measurer,
                    &row.entry.label,
                    label_font,
                    ROW_LABEL,
                    label,
                    Align::Start,
                );

                if row.entry.is_custom() {
                    let hovered = over == Some(Target::Revert(index));

                    if hovered {
                        scene.round_rect(
                            row.revert,
                            6.0,
                            Some(Fill::Solid(theme::BUTTON_HOVER)),
                            None,
                        );
                        tip = Some((
                            ShortcutTip {
                                name: "Back to the default".to_owned(),
                                gesture: row.entry.default_gesture(),
                                detail: String::new(),
                            },
                            row.revert,
                        ));
                    }

                    scene.icon(
                        theme::icon::RESET,
                        centred(row.revert, 17.0),
                        theme::QUIET_GLYPH,
                    );
                }

                row_y += ROW_HEIGHT + 8.0;
            }

            y = card.bottom() + 2.0;
        }

        self.content_height = (y + self.scroll + 10.0 + 16.0) - viewport.y;
        scene.draws.push(crate::scene::Draw::Pop);

        // The same thumb the rest of the app scrolls with, and only when there is somewhere
        // to scroll to.
        if self.content_height > viewport.h {
            let track = viewport.h;
            let thumb = (track * viewport.h / self.content_height).max(24.0);
            let travel = track - thumb;
            let at = if self.max_scroll() > 0.0 {
                self.scroll / self.max_scroll()
            } else {
                0.0
            };

            scene.round_rect(
                Rect::new(
                    viewport.right() - 8.0,
                    viewport.y + (travel * at),
                    8.0,
                    thumb,
                ),
                4.0,
                Some(Fill::Solid(theme::SCROLL_THUMB)),
                None,
            );
        }

        if let Some((tip, anchor)) = tip {
            tip.paint(scene, measurer, anchor, self.panel);
        }
    }

    fn quiet_button(&self, scene: &mut Scene, rect: Rect, icon: &'static str) {
        if rect.contains(self.pointer) {
            scene.round_rect(rect, 6.0, Some(Fill::Solid(theme::BUTTON_HOVER)), None);
        }

        scene.icon(icon, centred(rect, 17.0), theme::QUIET_GLYPH);
    }

    fn danger_button(&self, scene: &mut Scene, measurer: &dyn TextMeasurer, button: &Button) {
        let rect = self.reset_all;
        let (ground, edge) = if rect.contains(self.pointer) {
            (theme::DANGER_HOVER, theme::DANGER_HOVER_EDGE)
        } else {
            (theme::BUTTON, theme::BUTTON_EDGE)
        };

        scene.round_rect(
            rect,
            5.0,
            Some(Fill::Solid(ground)),
            Some(Stroke {
                color: edge,
                width: 1.0,
            }),
        );
        line(
            scene,
            measurer,
            button.label,
            theme::ui(12.0),
            theme::BUTTON_ICON,
            rect,
            Align::Centre,
        );
    }
}

/// Names whatever the rebind had to take a key away from.
fn lost(result: &RebindResult) -> String {
    match result.displaced.as_slice() {
        [] => String::new(),
        [one] => format!(" {one} has no key now."),
        many => format!(" {} have no key now.", many.join(", ")),
    }
}
