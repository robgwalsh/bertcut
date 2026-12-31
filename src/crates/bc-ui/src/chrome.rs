//! The parts the shell is built out of: the buttons, the keycap, the tooltip.

use bc_core::input::EditorIntent;

use crate::geometry::{Color, Point, Rect};
use crate::scene::{Align, Fill, Font, Scene, Stroke, TextMeasurer};
use crate::theme;

/// What pressing a button does.
///
/// Nearly always an intent — the same one a key reaches, so the two can never drift apart.
/// The exceptions have no key, deliberately: nothing that throws the whole session away
/// should be one keystroke from something that does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Intent(EditorIntent),

    /// Throw every edit away, after asking.
    Reset,

    /// Close everything and let go of the files, after asking.
    Clear,

    /// Hang up on a picker that lives in another program.
    PickCancel,
}

/// Which of the theme's buttons this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// The one button that says what it is in words.
    TextIcon,

    /// A 32px square with a glyph in it.
    Icon,

    /// The same, warming to red: it throws work away.
    Danger,

    /// A borderless chip in the timecode row.
    Transport,

    /// The one in the middle of them, wider and carrying a larger glyph.
    Primary,

    /// Words only.
    Plain,
}

#[derive(Debug, Clone)]
pub struct Button {
    /// The name scripts know it by, or empty.
    pub name: &'static str,

    /// What a screen reader announces, and what the tooltip prints.
    pub label: &'static str,
    pub help: &'static str,
    pub action: Action,
    pub style: Style,
    pub icon: &'static str,

    /// The glyph's colour, where it is not the style's own.
    pub tint: Option<Color>,
    pub rect: Rect,
    pub visible: bool,
    pub enabled: bool,
}

impl Button {
    pub fn new(style: Style, icon: &'static str, action: Action, label: &'static str) -> Self {
        Self {
            name: "",
            label,
            help: "",
            action,
            style,
            icon,
            tint: None,
            rect: Rect::default(),
            visible: true,
            enabled: true,
        }
    }

    pub fn intent(
        style: Style,
        icon: &'static str,
        intent: EditorIntent,
        label: &'static str,
    ) -> Self {
        Self::new(style, icon, Action::Intent(intent), label)
    }

    pub fn named(mut self, name: &'static str) -> Self {
        self.name = name;
        self
    }

    pub fn help(mut self, help: &'static str) -> Self {
        self.help = help;
        self
    }

    pub fn tint(mut self, color: Color) -> Self {
        self.tint = Some(color);
        self
    }

    /// The size the theme gives this style, before any text is measured.
    pub fn size(&self, measurer: &dyn TextMeasurer) -> (f64, f64) {
        match self.style {
            Style::Icon | Style::Danger => (32.0, 32.0),
            Style::Transport => (25.0, 22.0),
            Style::Primary => (32.0, 22.0),

            // Sized to the icon buttons rather than to its own content, so the toolbar
            // keeps a single row height whatever is in it.
            Style::TextIcon => {
                let (text, _) = measurer.measure(self.label, theme::ui_semibold(12.0), None, None);
                (2.0 + 22.0 + CARD_ICON + 8.0 + text.ceil(), 32.0)
            }

            Style::Plain => {
                let (text, height) = measurer.measure(self.label, theme::ui(12.0), None, None);
                (2.0 + 24.0 + text.ceil(), 2.0 + 6.0 + height.ceil())
            }
        }
    }

    /// The gap the theme leaves after it in a row, and before it.
    pub fn margins(&self) -> (f64, f64) {
        match self.style {
            Style::TextIcon => (0.0, 6.0),
            Style::Icon | Style::Danger => (0.0, 4.0),
            Style::Transport | Style::Primary => (1.0, 1.0),
            Style::Plain => (0.0, 0.0),
        }
    }

    pub fn paint(
        &self,
        scene: &mut Scene,
        measurer: &dyn TextMeasurer,
        hover: bool,
        pressed: bool,
    ) {
        if !self.visible {
            return;
        }

        let hover = hover && self.enabled;
        let pressed = pressed && hover;

        match self.style {
            Style::Icon | Style::Danger => {
                let danger = self.style == Style::Danger;

                let (ground, edge) = match (pressed, hover, danger) {
                    (true, _, true) => (theme::DANGER_PRESSED, theme::DANGER_HOVER_EDGE),
                    (true, _, false) => (theme::BUTTON_PRESSED, theme::BUTTON_HOVER_EDGE),
                    (false, true, true) => (theme::DANGER_HOVER, theme::DANGER_HOVER_EDGE),
                    (false, true, false) => (theme::BUTTON_HOVER, theme::BUTTON_HOVER_EDGE),
                    (false, false, _) => (theme::BUTTON, theme::BUTTON_EDGE),
                };

                let glyph = match (danger, hover) {
                    (true, true) => theme::DANGER_GLYPH_HOVER,
                    (true, false) => theme::DANGER_GLYPH,
                    (false, _) => self.tint.unwrap_or(theme::GLYPH),
                };

                // A disabled button fades whole, so the question it raises — why — is the
                // only thing left for the tooltip to answer.
                scene.faded(if self.enabled { 1.0 } else { 0.35 }, |scene| {
                    scene.round_rect(
                        self.rect,
                        6.0,
                        Some(Fill::Solid(ground)),
                        Some(Stroke {
                            color: edge,
                            width: 1.0,
                        }),
                    );
                    scene.icon(self.icon, centred(self.rect, 17.0), glyph);
                });
            }

            // Borderless: seven bordered chips at this size would read as a fence. The
            // hover fill is what says they are clickable, and it lights the glyph as well as
            // the ground because at this size the ground alone is not much of a signal.
            Style::Transport | Style::Primary => {
                let ground = match (pressed, hover) {
                    (true, _) => Some(theme::BUTTON_PRESSED),
                    (false, true) => Some(theme::BUTTON_HOVER),
                    (false, false) => None,
                };

                if let Some(ground) = ground {
                    scene.round_rect(self.rect, 4.0, Some(Fill::Solid(ground)), None);
                }

                // The primary's colour is the meaning — green to start, red to stop — so
                // hover deliberately does not touch it.
                let (box_size, glyph) = if self.style == Style::Primary {
                    (19.2, self.tint.unwrap_or(theme::TRANSPORT_GLYPH))
                } else if hover {
                    (15.0, theme::TRANSPORT_GLYPH_HOVER)
                } else {
                    (15.0, self.tint.unwrap_or(theme::TRANSPORT_GLYPH))
                };

                scene.icon(self.icon, centred(self.rect, box_size), glyph);
            }

            Style::TextIcon | Style::Plain => {
                let (ground, edge) = match (pressed, hover) {
                    (true, _) => (theme::TEXT_BUTTON_PRESSED, theme::TEXT_BUTTON_HOVER_EDGE),
                    (false, true) => (theme::TEXT_BUTTON_HOVER, theme::TEXT_BUTTON_HOVER_EDGE),
                    (false, false) => (theme::BUTTON, theme::BUTTON_EDGE),
                };

                scene.round_rect(
                    self.rect,
                    5.0,
                    Some(Fill::Solid(ground)),
                    Some(Stroke {
                        color: edge,
                        width: 1.0,
                    }),
                );

                let mut x = self.rect.x + 12.0;

                if self.style == Style::TextIcon {
                    let icon = Rect::new(
                        x,
                        self.rect.y + ((self.rect.h - CARD_ICON) / 2.0),
                        CARD_ICON,
                        CARD_ICON,
                    );
                    scene.icon(self.icon, icon, theme::BUTTON_ICON);
                    x += CARD_ICON + 8.0;
                }

                let (font, color) = if self.style == Style::TextIcon {
                    (theme::ui_semibold(12.0), theme::BUTTON_LABEL)
                } else {
                    (theme::ui(12.0), theme::BUTTON_ICON)
                };

                let width = self.rect.right() - 12.0 - x;
                line(
                    scene,
                    measurer,
                    self.label,
                    font,
                    color,
                    Rect::new(x, self.rect.y, width, self.rect.h),
                    Align::Start,
                );
            }
        }
    }
}

/// The icons at prose size, for the places the app prints prose beside one.
pub const CARD_ICON: f64 = 24.0 * 0.62;

/// A square of `size` in the middle of `rect`.
pub fn centred(rect: Rect, size: f64) -> Rect {
    Rect::new(
        rect.x + ((rect.w - size) / 2.0),
        rect.y + ((rect.h - size) / 2.0),
        size,
        size,
    )
}

/// One line of text, centred vertically in `rect`.
pub fn line(
    scene: &mut Scene,
    measurer: &dyn TextMeasurer,
    text: &str,
    font: Font,
    color: Color,
    rect: Rect,
    align: Align,
) {
    let (_, height) = measurer.measure("Ag", font, None, None);
    let top = rect.y + ((rect.h - height) / 2.0);

    scene.text(
        text,
        font,
        color,
        Rect::new(rect.x, top, rect.w.max(0.0), height),
        align,
    );
}

/// A keystroke, drawn as a key. Used for every gesture the app prints.
pub struct KeyCap;

impl KeyCap {
    pub const FONT: Font = theme::mono(12.0);

    pub fn size(measurer: &dyn TextMeasurer, text: &str) -> (f64, f64) {
        let (width, height) = measurer.measure(text, Self::FONT, None, None);
        (
            (width.ceil() + 16.0 + 2.0).max(26.0),
            height.ceil() + 6.0 + 2.0,
        )
    }

    pub fn paint(
        scene: &mut Scene,
        measurer: &dyn TextMeasurer,
        text: &str,
        at: Point,
        colors: Option<(Color, Color, Color)>,
    ) -> Rect {
        let (width, height) = Self::size(measurer, text);
        let rect = Rect::new(at.x, at.y, width, height);
        let (ground, edge, ink) =
            colors.unwrap_or((theme::KEYCAP, theme::KEYCAP_EDGE, theme::KEYCAP_TEXT));

        scene.round_rect(
            rect,
            4.0,
            Some(Fill::Solid(ground)),
            Some(Stroke {
                color: edge,
                width: 1.0,
            }),
        );
        line(scene, measurer, text, Self::FONT, ink, rect, Align::Centre);

        rect
    }
}

/// What a tooltip says: what the button does, and the key that does the same thing.
///
/// The gesture comes from the live key map, so a rebound key is reflected here rather than
/// in a string somebody has to remember to update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutTip {
    pub name: String,
    pub gesture: String,
    pub detail: String,
}

impl ShortcutTip {
    const MAX_WIDTH: f64 = 260.0;

    /// Paints the tip under `anchor`, kept inside `bounds`.
    pub fn paint(
        &self,
        scene: &mut Scene,
        measurer: &dyn TextMeasurer,
        anchor: Rect,
        bounds: Rect,
    ) {
        let name_font = theme::ui_semibold(12.0);
        let detail_font = theme::ui(11.5);

        let (name_w, name_h) = measurer.measure(&self.name, name_font, None, None);
        let cap = (!self.gesture.is_empty()).then(|| KeyCap::size(measurer, &self.gesture));
        let head_w = name_w.ceil() + cap.map_or(0.0, |(w, _)| 10.0 + w);
        let head_h = name_h.max(cap.map_or(0.0, |(_, h)| h));

        let detail = (!self.detail.is_empty()).then(|| {
            let width = Self::MAX_WIDTH.min(
                measurer
                    .measure(&self.detail, detail_font, None, None)
                    .0
                    .ceil(),
            );
            let width = width.max(head_w.min(Self::MAX_WIDTH));
            (
                width,
                measurer
                    .measure(&self.detail, detail_font, Some(width), None)
                    .1,
            )
        });

        let content_w = head_w
            .max(detail.map_or(0.0, |(w, _)| w))
            .min(Self::MAX_WIDTH.max(head_w));
        let content_h = head_h + detail.map_or(0.0, |(_, h)| 6.0 + h);
        let (width, height) = (content_w + 20.0 + 2.0, content_h + 14.0 + 2.0);

        // Below the button, and nudged back inside the window where it would leave it.
        let x = anchor
            .x
            .min(bounds.right() - width - 4.0)
            .max(bounds.x + 4.0);
        let below = anchor.bottom() + 6.0;
        let y = if below + height > bounds.bottom() - 4.0 {
            anchor.y - 6.0 - height
        } else {
            below
        };
        let rect = Rect::new(x, y, width, height);

        scene.round_rect(
            rect,
            6.0,
            Some(Fill::Solid(theme::TIP)),
            Some(Stroke {
                color: theme::TIP_EDGE,
                width: 1.0,
            }),
        );

        let (left, top) = (rect.x + 11.0, rect.y + 8.0);
        line(
            scene,
            measurer,
            &self.name,
            name_font,
            theme::TITLE_TEXT,
            Rect::new(left, top, name_w.ceil(), head_h),
            Align::Start,
        );

        if let Some((_, cap_h)) = cap {
            let at = Point::new(left + name_w.ceil() + 10.0, top + ((head_h - cap_h) / 2.0));
            KeyCap::paint(scene, measurer, &self.gesture, at, None);
        }

        if let Some((detail_w, detail_h)) = detail {
            scene.paragraph(
                self.detail.as_str(),
                detail_font,
                theme::SUBTLE_TEXT,
                Rect::new(left, top + head_h + 6.0, detail_w, detail_h),
                Align::Start,
                None,
            );
        }
    }
}
