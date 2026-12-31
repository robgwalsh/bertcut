//! Positioning and resizing of a rectangle inside the output frame, aspect-locked or free.
//!
//! An overlay's landing box is locked to the ratio of the picture going into it, so that
//! picture is never stretched. A **crop** is free: the region worth keeping is not the
//! editor's judgement to make, and a whole-timeline crop hands its own shape to the
//! delivered file rather than being squeezed back into the output's — see
//! [`Project::delivered_size`](super::Project::delivered_size).
//!
//! A non-positive `aspect_w` or `aspect_h` is how a caller asks for the free shape. Locked,
//! the ratio is preserved exactly and resizing is one-dimensional; free, both edges are the
//! pointer's and the only rules left are the frame, the minimum size, and even dimensions.
//!
//! Everything is integer arithmetic in output-space pixels — the same units the export
//! filter graph uses — so a rectangle the user positions is the rectangle ffmpeg receives.

use super::RectI;

/// Where a rectangle can be snapped within the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Anchor {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Centre,
}

/// Smallest edge a rectangle may shrink to, in output pixels.
pub const MINIMUM_SIZE: i32 = 32;

/// Rounds half to even, which is what the C# reference's `Math.Round` does and therefore
/// what every rectangle a session or a script already holds was computed with.
fn round(value: f64) -> i32 {
    value.round_ties_even() as i32
}

/// Whether a caller has asked for a free shape rather than a locked ratio.
fn is_free(aspect_w: i32, aspect_h: i32) -> bool {
    aspect_w <= 0 || aspect_h <= 0
}

/// The nearest usable size to one the pointer asked for, with no ratio to honour.
///
/// Even, because ffmpeg's crop filter fails outright on an odd dimension with yuv420p
/// and a whole-timeline crop's size goes on to be the delivered one. This is the whole
/// of the free-shape rule — the counterpart to [`fit_aspect`], which has a ratio to keep
/// and therefore much more to do.
fn fit_free(width: i32, height: i32, frame_width: i32, frame_height: i32) -> (i32, i32) {
    (even(width, frame_width), even(height, frame_height))
}

fn even(value: i32, limit: i32) -> i32 {
    (value.max(MINIMUM_SIZE).min(limit) & !1).max(2)
}

/// A starting rectangle: the given fraction of the frame, snapped to an anchor.
pub fn initial(
    frame_width: i32,
    frame_height: i32,
    aspect_w: i32,
    aspect_h: i32,
    fraction: f64,
    anchor: Anchor,
) -> RectI {
    let (w, h) = fit_aspect(
        round(f64::from(frame_width) * fraction),
        aspect_w,
        aspect_h,
        frame_width,
        frame_height,
    );

    snap(RectI::new(0, 0, w, h), frame_width, frame_height, anchor, 0)
}

/// Moves a rectangle, keeping it inside the frame.
pub fn move_by(rect: RectI, dx: i32, dy: i32, frame_width: i32, frame_height: i32) -> RectI {
    clamp(
        RectI {
            x: rect.x + dx,
            y: rect.y + dy,
            ..rect
        },
        frame_width,
        frame_height,
    )
}

/// Scales a rectangle about its centre, keeping its shape.
///
/// Growing about the centre rather than a corner is what makes repeated presses feel
/// like zooming rather than dragging — the region of interest stays where the user put it.
///
/// A locked rectangle goes through [`fit_aspect`], which lands on an exact multiple of the
/// ratio. A free one cannot: an arbitrary shape's reduced unit is often most of the frame
/// — 400x798 reduces to 400:798, which fits inside 1920x1080 exactly once — so every press
/// would clamp to the same single step and the key would do nothing. Both edges are scaled
/// and rounded to even instead, which can drift the shape by a pixel over a run of presses;
/// that is the right trade for a rectangle whose shape was never promised to anybody.
pub fn resize(
    rect: RectI,
    factor: f64,
    frame_width: i32,
    frame_height: i32,
    lock_aspect: bool,
) -> RectI {
    let centre_x = f64::from(rect.x) + f64::from(rect.w) / 2.0;
    let centre_y = f64::from(rect.y) + f64::from(rect.h) / 2.0;

    let (w, h) = if lock_aspect {
        fit_aspect(
            MINIMUM_SIZE.max(round(f64::from(rect.w) * factor)),
            rect.w,
            rect.h,
            frame_width,
            frame_height,
        )
    } else {
        fit_free(
            round(f64::from(rect.w) * factor),
            round(f64::from(rect.h) * factor),
            frame_width,
            frame_height,
        )
    };

    clamp(
        RectI::new(
            round(centre_x - f64::from(w) / 2.0),
            round(centre_y - f64::from(h) / 2.0),
            w,
            h,
        ),
        frame_width,
        frame_height,
    )
}

/// Places a rectangle against an edge or the centre, with a small margin.
pub fn snap(
    rect: RectI,
    frame_width: i32,
    frame_height: i32,
    anchor: Anchor,
    margin: i32,
) -> RectI {
    let (x, y) = match anchor {
        Anchor::TopLeft => (margin, margin),
        Anchor::TopRight => (frame_width - rect.w - margin, margin),
        Anchor::BottomLeft => (margin, frame_height - rect.h - margin),
        Anchor::BottomRight => (
            frame_width - rect.w - margin,
            frame_height - rect.h - margin,
        ),
        Anchor::Centre => ((frame_width - rect.w) / 2, (frame_height - rect.h) / 2),
    };

    clamp(RectI { x, y, ..rect }, frame_width, frame_height)
}

/// Builds the largest rectangle of the given ratio that fits both the requested width
/// and the frame.
///
/// The result is an exact integer multiple of the reduced ratio rather than a rounded
/// approximation. An overlay's box is locked to the ratio of the picture going into it,
/// and rounding the height off the width leaves a sliver of stretch that a run of resizes
/// accumulates: for a 5:3 source, a width of 768 wants a height of 460.8, and neither 460
/// nor 462 is exactly 5:3.
///
/// Both dimensions also have to be even, since ffmpeg's crop filter fails outright on an
/// odd dimension with yuv420p. When the reduced ratio has an odd term, the unit is doubled
/// so every multiple of it is even.
///
/// A non-positive ratio is a caller asking for a free shape, which has nothing to fit: the
/// width is taken as asked and the height fills the frame. Callers that mean it go through
/// `fit_free`, which keeps both of the pointer's edges.
pub fn fit_aspect(
    target_width: i32,
    aspect_w: i32,
    aspect_h: i32,
    frame_width: i32,
    frame_height: i32,
) -> (i32, i32) {
    if is_free(aspect_w, aspect_h) {
        return (target_width.min(frame_width), frame_height);
    }

    let divisor = gcd(aspect_w, aspect_h);
    let mut unit_w = aspect_w / divisor;
    let mut unit_h = aspect_h / divisor;

    if unit_w % 2 != 0 || unit_h % 2 != 0 {
        unit_w *= 2;
        unit_h *= 2;
    }

    let max_steps = (frame_width / unit_w).min(frame_height / unit_h);
    if max_steps < 1 {
        // The ratio is too extreme to express exactly inside the frame. Fall back to the
        // nearest even fit; only a crop is invariant-checked, and a crop's ratio always
        // divides its own frame.
        let w = (frame_width.min(target_width) & !1).max(2);
        let ideal_h = round(f64::from(w) * f64::from(aspect_h) / f64::from(aspect_w));
        let h = (frame_height.min(ideal_h) & !1).max(2);
        return (w, h);
    }

    let min_steps = ((f64::from(MINIMUM_SIZE) / f64::from(unit_w)).ceil() as i32).max(1);
    let min_steps = min_steps.min(max_steps);

    let steps = round(f64::from(target_width) / f64::from(unit_w)).clamp(min_steps, max_steps);
    (unit_w * steps, unit_h * steps)
}

fn gcd(mut a: i32, mut b: i32) -> i32 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.max(1)
}

/// The width a locked box needs so that neither edge of what was dragged is given up.
fn covering_width(width: i32, height: i32, aspect_w: i32, aspect_h: i32) -> i32 {
    width.max(round(
        f64::from(height) * f64::from(aspect_w) / f64::from(aspect_h),
    ))
}

/// Builds a rectangle from a freehand drag.
///
/// Free, the drag *is* the answer, and the only corrections are the frame, the minimum
/// size and an even edge. Locked, the ratio is not negotiable, so what comes back is the
/// aspect-correct rectangle nearest what was drawn, centred on it — which is why both
/// paths end up centred on the drag: the free one is already there.
pub fn from_drag(
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    aspect_w: i32,
    aspect_h: i32,
    frame_width: i32,
    frame_height: i32,
) -> RectI {
    let left = x0.min(x1);
    let top = y0.min(y1);
    let width = (x1 - x0).abs();
    let height = (y1 - y0).abs();

    // Take whichever dimension demands the larger rectangle, so the drag is fully covered.
    let (w, h) = if is_free(aspect_w, aspect_h) {
        fit_free(width, height, frame_width, frame_height)
    } else {
        fit_aspect(
            covering_width(width, height, aspect_w, aspect_h),
            aspect_w,
            aspect_h,
            frame_width,
            frame_height,
        )
    };

    let centre_x = left + width / 2;
    let centre_y = top + height / 2;

    clamp(
        RectI::new(centre_x - w / 2, centre_y - h / 2, w, h),
        frame_width,
        frame_height,
    )
}

/// Resizes from a dragged corner, keeping the opposite corner where it is.
///
/// The counterpart to [`from_drag`] for a grab on one of the four handles. Centring the
/// result the way a freehand drag does would drag the anchored corner along with the
/// pointer, which is the one thing a corner handle must not do, so the pointer sets the
/// size and the anchor sets the position. Free, that makes a handle the only way to
/// reshape a box in one direction; locked, the pointer's larger demand still wins on both
/// axes so the box keeps up with it.
pub fn from_corner(
    anchor_x: i32,
    anchor_y: i32,
    mut x: i32,
    mut y: i32,
    aspect_w: i32,
    aspect_h: i32,
    frame_width: i32,
    frame_height: i32,
) -> RectI {
    let free = is_free(aspect_w, aspect_h);

    // A free box stops at the frame. Sizing from a pointer beyond it and clamping
    // afterwards would push the anchored edge along to make room.
    if free {
        x = x.clamp(0, frame_width);
        y = y.clamp(0, frame_height);
    }

    let width = (x - anchor_x).abs();
    let height = (y - anchor_y).abs();

    // Whichever dimension demands the larger rectangle wins, so the box keeps up with
    // the pointer on both axes.
    let (w, h) = if free {
        fit_free(width, height, frame_width, frame_height)
    } else {
        fit_aspect(
            covering_width(width, height, aspect_w, aspect_h),
            aspect_w,
            aspect_h,
            frame_width,
            frame_height,
        )
    };

    clamp(
        RectI::new(
            if x >= anchor_x {
                anchor_x
            } else {
                anchor_x - w
            },
            if y >= anchor_y {
                anchor_y
            } else {
                anchor_y - h
            },
            w,
            h,
        ),
        frame_width,
        frame_height,
    )
}

/// Shifts a rectangle back inside the frame, shrinking it only if it cannot fit.
pub fn clamp(rect: RectI, frame_width: i32, frame_height: i32) -> RectI {
    let w = rect.w.min(frame_width);
    let h = rect.h.min(frame_height);

    RectI::new(
        rect.x.clamp(0, (frame_width - w).max(0)),
        rect.y.clamp(0, (frame_height - h).max(0)),
        w,
        h,
    )
}
