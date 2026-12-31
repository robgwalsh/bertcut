//! What a widget emits instead of drawing.

use std::sync::Arc;

use crate::geometry::{Color, Point, Rect};

/// One thing to paint. Later entries paint over earlier ones.
#[derive(Debug, Clone, PartialEq)]
pub enum Draw {
    FillRect {
        rect: Rect,
        color: Color,
    },

    /// An outline centred on the rectangle's edge, as a pen draws it.
    StrokeRect {
        rect: Rect,
        color: Color,
        width: f64,
    },
    Line {
        from: Point,
        to: Point,
        color: Color,
        width: f64,
    },
    FillEllipse {
        centre: Point,
        radius_x: f64,
        radius_y: f64,
        color: Color,
    },

    /// One closed, filled figure. Shared rather than owned, because the shapes worth
    /// emitting this way — a waveform — are built once and painted every frame.
    FillPolygon {
        points: Arc<[Point]>,
        color: Color,
    },

    /// Many rectangles in one colour, shared for the same reason.
    FillRects {
        rects: Arc<[Rect]>,
        color: Color,
    },

    /// A rectangle with rounded corners, filled, outlined, or both. The outline sits inside
    /// the rectangle, as a border does, rather than straddling its edge.
    RoundRect {
        rect: Rect,
        radius: f64,
        fill: Option<Fill>,
        stroke: Option<Stroke>,
    },

    /// One of the theme's icons, its 24-unit box mapped onto `bounds`.
    Icon {
        data: &'static str,
        bounds: Rect,
        color: Color,
    },

    /// Text laid out from the top of `rect`. Wrapped at its width when `wrap` is set, and
    /// otherwise one line, ended with an ellipsis when `trim` is set and it does not fit.
    Text {
        text: String,
        font: Font,
        color: Color,
        rect: Rect,
        align: Align,
        wrap: bool,
        trim: bool,
        line_height: Option<f64>,
    },

    /// The composited video frame, stretched over `rect`. The pixels are not in the scene:
    /// they are on loan from the pump, and whoever replays the scene is handed them.
    Video {
        rect: Rect,
    },

    /// Everything until the matching [`Draw::Pop`] is faded by this much.
    PushOpacity {
        opacity: f64,
    },

    /// Everything until the matching [`Draw::Pop`] is moved by this much.
    PushOffset {
        dx: f64,
        dy: f64,
    },

    /// Everything until the matching [`Draw::Pop`] is cut off at this rectangle.
    PushClip {
        rect: Rect,
    },
    Pop,
}

/// What a shape is filled with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fill {
    Solid(Color),

    /// From the top-left corner towards a point most of the way across the bottom, which is
    /// the one gradient the cards use.
    Sheen {
        from: Color,
        to: Color,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stroke {
    pub color: Color,
    pub width: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    Regular,
    SemiBold,
    Bold,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Font {
    pub family: &'static str,
    pub size: f64,
    pub weight: Weight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Start,
    Centre,
    End,
}

/// How big a piece of text comes out, asked by layout before anything is painted.
///
/// DirectWrite answers in the app. A test answers with arithmetic, which is enough to pin
/// the layout's rules without pinning a font.
pub trait TextMeasurer {
    /// The width and height of `text`, wrapped at `wrap_width` when one is given.
    fn measure(
        &self,
        text: &str,
        font: Font,
        wrap_width: Option<f64>,
        line_height: Option<f64>,
    ) -> (f64, f64);
}

/// A display list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scene {
    pub draws: Vec<Draw>,
}

impl Scene {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn fill_rect(&mut self, rect: Rect, color: Color) {
        self.draws.push(Draw::FillRect { rect, color });
    }

    pub fn stroke_rect(&mut self, rect: Rect, color: Color, width: f64) {
        self.draws.push(Draw::StrokeRect { rect, color, width });
    }

    pub fn line(&mut self, from: Point, to: Point, color: Color, width: f64) {
        self.draws.push(Draw::Line {
            from,
            to,
            color,
            width,
        });
    }

    pub fn fill_ellipse(&mut self, centre: Point, radius_x: f64, radius_y: f64, color: Color) {
        self.draws.push(Draw::FillEllipse {
            centre,
            radius_x,
            radius_y,
            color,
        });
    }

    pub fn fill_polygon(&mut self, points: Arc<[Point]>, color: Color) {
        self.draws.push(Draw::FillPolygon { points, color });
    }

    pub fn fill_rects(&mut self, rects: Arc<[Rect]>, color: Color) {
        self.draws.push(Draw::FillRects { rects, color });
    }

    pub fn round_rect(
        &mut self,
        rect: Rect,
        radius: f64,
        fill: Option<Fill>,
        stroke: Option<Stroke>,
    ) {
        self.draws.push(Draw::RoundRect {
            rect,
            radius,
            fill,
            stroke,
        });
    }

    pub fn icon(&mut self, data: &'static str, bounds: Rect, color: Color) {
        self.draws.push(Draw::Icon {
            data,
            bounds,
            color,
        });
    }

    /// One line of text, cut short with an ellipsis if it does not fit.
    pub fn text(
        &mut self,
        text: impl Into<String>,
        font: Font,
        color: Color,
        rect: Rect,
        align: Align,
    ) {
        self.draws.push(Draw::Text {
            text: text.into(),
            font,
            color,
            rect,
            align,
            wrap: false,
            trim: true,
            line_height: None,
        });
    }

    /// Text wrapped at the rectangle's width.
    pub fn paragraph(
        &mut self,
        text: impl Into<String>,
        font: Font,
        color: Color,
        rect: Rect,
        align: Align,
        line_height: Option<f64>,
    ) {
        self.draws.push(Draw::Text {
            text: text.into(),
            font,
            color,
            rect,
            align,
            wrap: true,
            trim: false,
            line_height,
        });
    }

    pub fn video(&mut self, rect: Rect) {
        self.draws.push(Draw::Video { rect });
    }

    /// Runs `inside` with everything it emits faded.
    pub fn faded(&mut self, opacity: f64, inside: impl FnOnce(&mut Scene)) {
        if opacity >= 1.0 {
            inside(self);
            return;
        }

        self.draws.push(Draw::PushOpacity { opacity });
        inside(self);
        self.draws.push(Draw::Pop);
    }

    /// Runs `inside` with everything it emits moved to, and cut off at, `bounds` — a
    /// widget painting in its own coordinates, at the place layout gave it.
    pub fn within(&mut self, bounds: Rect, inside: impl FnOnce(&mut Scene)) {
        self.draws.push(Draw::PushOffset {
            dx: bounds.x,
            dy: bounds.y,
        });
        self.draws.push(Draw::PushClip {
            rect: Rect::new(0.0, 0.0, bounds.w, bounds.h),
        });
        inside(self);
        self.draws.push(Draw::Pop);
        self.draws.push(Draw::Pop);
    }
}
