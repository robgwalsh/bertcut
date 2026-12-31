//! The draggable rectangle shown over the preview while a crop or overlay is placed.
//!
//! It works in the canvas's own pixels — `Editor::canvas_size`, which is the picture being
//! composited under it — and converts to screen coordinates only when drawing and
//! hit-testing, so what the user positions is literally the rectangle the ffmpeg filter
//! graph receives, with no rounding in between the two.
//!
//! Only the mouse can reshape a box: a corner handle moves two edges, a side handle — on a
//! free box only — moves one, and a drag that starts outside draws a new one.

use bc_app::Editor;
use bc_core::model::RectI;

use crate::geometry::{Color, Point, Rect};
use crate::scene::Scene;

const EDGE: Color = Color::hex(0x4F9CF5);
const GUIDE: Color = Color::hex_argb(0x66FF_FFFF);
const HANDLE: Color = Color::hex(0x4F9CF5);
const SHADE: Color = Color::hex_argb(0x8800_0000);

/// Corner handle size, in screen pixels.
const HANDLE_SIZE: f64 = 10.0;

/// How far the pointer must travel before a press outside the box starts drawing a new one,
/// in screen pixels.
///
/// Without it, the press alone collapses the rectangle to the minimum size at the cursor —
/// so a stray click destroys the placement the user had already made.
const DRAG_THRESHOLD: f64 = 4.0;

/// How close to a side the pointer must be to take hold of it, in screen pixels.
const SIDE_REACH: f64 = 7.0;

/// What the pointer is doing between press and release.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Drag {
    #[default]
    None,

    /// Moving the whole rectangle.
    Move,

    /// Resizing from a corner handle, with the opposite corner pinned.
    Resize,

    /// Dragging one side of a free box, with the other three left where they are.
    Stretch,

    /// Drawing a replacement rectangle, once the pointer has actually moved.
    DrawNew,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Side {
    #[default]
    Left,
    Top,
    Right,
    Bottom,
}

const SIDES: [Side; 4] = [Side::Left, Side::Top, Side::Right, Side::Bottom];

/// What a pointer resting here would do, which is all the cursor says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RectHover {
    /// Outside the box: a drag draws a new one.
    Draw,
    Move,

    /// A corner whose diagonal runs top-left to bottom-right.
    ResizeDown,

    /// A corner whose diagonal runs bottom-left to top-right.
    ResizeUp,
    StretchHorizontal,
    StretchVertical,
}

#[derive(Default)]
pub struct RectEditor {
    width: f64,
    height: f64,
    drag: Drag,
    drag_origin: Point,
    drag_start_rect: RectI,
    resize_anchor: (i32, i32),
    side: Side,
}

impl RectEditor {
    pub fn new() -> Self {
        Self::default()
    }

    /// The size of the preview pane it lies over. Everything below is in the pane's own
    /// coordinates.
    pub fn set_size(&mut self, width: f64, height: f64) {
        self.width = width;
        self.height = height;
    }

    /// True while a press is being followed, which is when the window keeps the mouse.
    pub fn is_dragging(&self) -> bool {
        self.drag != Drag::None
    }

    /// Lets go of a gesture the mode ended underneath: Esc can end a placement mid-drag,
    /// which would otherwise leave the drag behind for the next placement to inherit.
    pub fn sync(&mut self, editor: &Editor) {
        if !editor.is_placing() {
            self.drag = Drag::None;
        }
    }

    /// Where the video actually sits inside the pane.
    ///
    /// The preview is letterboxed, so the video rectangle is not the pane's. Everything
    /// below maps through this; getting it wrong would put the crop box somewhere other
    /// than where it crops.
    pub fn video_bounds(&self, editor: &Editor) -> Rect {
        let (canvas_w, canvas_h) = editor.canvas_size();

        if canvas_w <= 0 || canvas_h <= 0 || self.width <= 0.0 || self.height <= 0.0 {
            return Rect::new(0.0, 0.0, self.width, self.height);
        }

        let (canvas_w, canvas_h) = (f64::from(canvas_w), f64::from(canvas_h));
        let scale = (self.width / canvas_w).min(self.height / canvas_h);
        let (w, h) = (canvas_w * scale, canvas_h * scale);

        Rect::new((self.width - w) / 2.0, (self.height - h) / 2.0, w, h)
    }

    fn to_screen(&self, editor: &Editor, rect: RectI) -> Rect {
        let bounds = self.video_bounds(editor);
        let (canvas_w, canvas_h) = editor.canvas_size();
        let scale_x = bounds.w / f64::from(canvas_w.max(1));
        let scale_y = bounds.h / f64::from(canvas_h.max(1));

        Rect::new(
            bounds.x + (f64::from(rect.x) * scale_x),
            bounds.y + (f64::from(rect.y) * scale_y),
            f64::from(rect.w) * scale_x,
            f64::from(rect.h) * scale_y,
        )
    }

    fn to_canvas(&self, editor: &Editor, point: Point) -> (i32, i32) {
        let bounds = self.video_bounds(editor);
        let (canvas_w, canvas_h) = editor.canvas_size();

        let x = (point.x - bounds.x) / bounds.w.max(1.0) * f64::from(canvas_w);
        let y = (point.y - bounds.y) / bounds.h.max(1.0) * f64::from(canvas_h);

        (x.round_ties_even() as i32, y.round_ties_even() as i32)
    }

    pub fn paint(&self, editor: &Editor, scene: &mut Scene) {
        if !editor.is_placing() {
            return;
        }

        let bounds = self.video_bounds(editor);
        let rect = self.to_screen(editor, editor.pending_rect());

        // Shade everything outside the rectangle so the selection reads at a glance: the
        // video's bounds with the box cut out of them, as four strips.
        let top = rect.y.clamp(bounds.y, bounds.bottom());
        let bottom = rect.bottom().clamp(bounds.y, bounds.bottom());
        let left = rect.x.clamp(bounds.x, bounds.right());
        let right = rect.right().clamp(bounds.x, bounds.right());

        scene.fill_rect(
            Rect::new(bounds.x, bounds.y, bounds.w, top - bounds.y),
            SHADE,
        );
        scene.fill_rect(
            Rect::new(bounds.x, bottom, bounds.w, bounds.bottom() - bottom),
            SHADE,
        );
        scene.fill_rect(
            Rect::new(bounds.x, top, left - bounds.x, bottom - top),
            SHADE,
        );
        scene.fill_rect(
            Rect::new(right, top, bounds.right() - right, bottom - top),
            SHADE,
        );

        scene.stroke_rect(rect, EDGE, 2.0);

        // Thirds, which is how people actually judge framing.
        for i in 1..3 {
            let x = rect.x + (rect.w * f64::from(i) / 3.0);
            let y = rect.y + (rect.h * f64::from(i) / 3.0);

            scene.line(
                Point::new(x, rect.y),
                Point::new(x, rect.bottom()),
                GUIDE,
                1.0,
            );
            scene.line(
                Point::new(rect.x, y),
                Point::new(rect.right(), y),
                GUIDE,
                1.0,
            );
        }

        let handle = |scene: &mut Scene, at: Point| {
            let half = HANDLE_SIZE / 2.0;
            scene.fill_rect(
                Rect::new(at.x - half, at.y - half, HANDLE_SIZE, HANDLE_SIZE),
                HANDLE,
            );
        };

        for corner in corners(rect) {
            handle(scene, corner);
        }

        // Only a free box has sides to drag: a locked one cannot change one edge alone.
        if editor.can_reshape() {
            for side in SIDES {
                handle(scene, middle(rect, side));
            }
        }
    }

    /// Which side of a free box the pointer is over, or `None`. Corners are asked first.
    fn side_at(&self, editor: &Editor, rect: Rect, point: Point) -> Option<Side> {
        if !editor.can_reshape() {
            return None;
        }

        // Never more than a quarter of the box, so a small one can still be grabbed and
        // moved.
        let reach_x = SIDE_REACH.min(rect.w / 4.0);
        let reach_y = SIDE_REACH.min(rect.h / 4.0);
        let along_x = point.x >= rect.x && point.x <= rect.right();
        let along_y = point.y >= rect.y && point.y <= rect.bottom();

        if along_y && (point.x - rect.x).abs() <= reach_x {
            Some(Side::Left)
        } else if along_y && (point.x - rect.right()).abs() <= reach_x {
            Some(Side::Right)
        } else if along_x && (point.y - rect.y).abs() <= reach_y {
            Some(Side::Top)
        } else if along_x && (point.y - rect.bottom()).abs() <= reach_y {
            Some(Side::Bottom)
        } else {
            None
        }
    }

    // The three methods below are the gesture, and the window procedure's handlers are
    // three lines each. The split is the same one the strip makes and for the same reason:
    // the harness cannot synthesise a pointer, and a free-shaped box is something only a
    // pointer can draw.

    /// Begins whatever gesture a press at this point means.
    pub fn pointer_down(&mut self, editor: &Editor, point: Point) {
        if !editor.is_placing() {
            return;
        }

        let rect = self.to_screen(editor, editor.pending_rect());

        self.drag_origin = point;
        self.drag_start_rect = editor.pending_rect();

        // A corner handle resizes; a side stretches; inside the box moves it; anywhere else
        // draws a new one, so a user who wants a completely different region does not have
        // to drag the old one there. Drawing waits for the pointer to move.
        if let Some(corner) = corner_at(rect, point) {
            self.drag = Drag::Resize;
            self.resize_anchor = opposite_corner(self.drag_start_rect, corner);
        } else if let Some(side) = self.side_at(editor, rect, point) {
            self.drag = Drag::Stretch;
            self.side = side;
        } else {
            self.drag = if rect.contains(point) {
                Drag::Move
            } else {
                Drag::DrawNew
            };
        }
    }

    /// Carries the gesture the press began to this point.
    ///
    /// `snap_to_video` is Shift, which holds a free crop to the video's own ratio while it
    /// is down. Passed in rather than read off the keyboard here so a scripted run can hold
    /// it, and read on every move rather than once at the press, so it can be taken up and
    /// let go partway through a drag.
    pub fn pointer_move(&mut self, editor: &mut Editor, point: Point, snap_to_video: bool) {
        if !editor.is_placing() {
            return;
        }

        match self.drag {
            Drag::None => {}

            Drag::Resize => {
                let (x, y) = self.to_canvas(editor, point);
                let (anchor_x, anchor_y) = self.resize_anchor;
                editor.resize_pending_rect(anchor_x, anchor_y, x, y, snap_to_video);
            }

            // A corner resize whose other coordinate never moves. No snap: holding the
            // video's ratio means moving two sides, which is what the corners are for.
            Drag::Stretch => {
                let (x, y) = self.to_canvas(editor, point);
                let from = self.drag_start_rect;

                let (anchor_x, anchor_y, to_x, to_y) = match self.side {
                    Side::Left => (from.right(), from.y, x, from.bottom()),
                    Side::Right => (from.x, from.y, x, from.bottom()),
                    Side::Top => (from.x, from.bottom(), from.right(), y),
                    Side::Bottom => (from.x, from.y, from.right(), y),
                };

                editor.resize_pending_rect(anchor_x, anchor_y, to_x, to_y, false);
            }

            Drag::Move => {
                let bounds = self.video_bounds(editor);
                let (canvas_w, canvas_h) = editor.canvas_size();
                let travelled = |by: f64, across: f64, canvas: i32| {
                    (by / across.max(1.0) * f64::from(canvas)).round_ties_even() as i32
                };

                let from = self.drag_start_rect;
                editor.place_pending_rect(RectI {
                    x: from.x + travelled(point.x - self.drag_origin.x, bounds.w, canvas_w),
                    y: from.y + travelled(point.y - self.drag_origin.y, bounds.h, canvas_h),
                    ..from
                });
            }

            Drag::DrawNew => {
                if (point.x - self.drag_origin.x).abs() < DRAG_THRESHOLD
                    && (point.y - self.drag_origin.y).abs() < DRAG_THRESHOLD
                {
                    return;
                }

                let (x0, y0) = self.to_canvas(editor, self.drag_origin);
                let (x1, y1) = self.to_canvas(editor, point);
                editor.drag_pending_rect(x0, y0, x1, y1, snap_to_video);
            }
        }
    }

    /// Ends the gesture, whatever it was.
    pub fn pointer_up(&mut self) {
        self.drag = Drag::None;
    }

    /// What an idle pointer here would do.
    pub fn hover(&self, editor: &Editor, point: Point) -> RectHover {
        let rect = self.to_screen(editor, editor.pending_rect());

        match (corner_at(rect, point), self.side_at(editor, rect, point)) {
            (Some(0 | 3), _) => RectHover::ResizeDown,
            (Some(_), _) => RectHover::ResizeUp,
            (None, Some(Side::Left | Side::Right)) => RectHover::StretchHorizontal,
            (None, Some(_)) => RectHover::StretchVertical,
            (None, None) if rect.contains(point) => RectHover::Move,
            (None, None) => RectHover::Draw,
        }
    }

    // ---- for a harness driving a gesture -----------------------------------------------

    /// Where a point of the canvas sits on screen — the inverse of the mapping the gestures
    /// above run, so a caller with a rectangle in mind can press on it.
    pub fn point_for(&self, editor: &Editor, x: i32, y: i32) -> Point {
        let bounds = self.video_bounds(editor);
        let (canvas_w, canvas_h) = editor.canvas_size();

        Point::new(
            bounds.x + (f64::from(x) / f64::from(canvas_w.max(1)) * bounds.w),
            bounds.y + (f64::from(y) / f64::from(canvas_h.max(1)) * bounds.h),
        )
    }

    /// Which corner of the pending box is nearest a point of the canvas.
    ///
    /// So a scripted drag can grab a handle the way a hand does — by aiming at roughly the
    /// right corner — rather than by being told which of the four it wants.
    pub fn nearest_corner_point(&self, editor: &Editor, x: i32, y: i32) -> Point {
        let rect = editor.pending_rect();
        let nearer = |at: i32, low: i32, high: i32| {
            if (at - low).abs() <= (at - high).abs() {
                low
            } else {
                high
            }
        };

        self.point_for(
            editor,
            nearer(x, rect.x, rect.right()),
            nearer(y, rect.y, rect.bottom()),
        )
    }

    /// The middle of the side nearest a point of the canvas, for a scripted stretch.
    pub fn nearest_side_point(&self, editor: &Editor, x: i32, y: i32) -> Point {
        let rect = self.to_screen(editor, editor.pending_rect());
        let target = self.point_for(editor, x, y);
        let distance = |at: Point| (at.x - target.x).powi(2) + (at.y - target.y).powi(2);

        SIDES
            .map(|side| middle(rect, side))
            .into_iter()
            .min_by(|a, b| distance(*a).total_cmp(&distance(*b)))
            .unwrap_or(target)
    }
}

fn middle(rect: Rect, side: Side) -> Point {
    match side {
        Side::Left => Point::new(rect.x, rect.y + (rect.h / 2.0)),
        Side::Top => Point::new(rect.x + (rect.w / 2.0), rect.y),
        Side::Right => Point::new(rect.right(), rect.y + (rect.h / 2.0)),
        Side::Bottom => Point::new(rect.x + (rect.w / 2.0), rect.bottom()),
    }
}

fn corners(rect: Rect) -> [Point; 4] {
    [
        Point::new(rect.x, rect.y),
        Point::new(rect.right(), rect.y),
        Point::new(rect.x, rect.bottom()),
        Point::new(rect.right(), rect.bottom()),
    ]
}

/// Which corner handle the pointer is over, or `None`.
fn corner_at(rect: Rect, point: Point) -> Option<usize> {
    corners(rect).iter().position(|corner| {
        (point.x - corner.x).abs() <= HANDLE_SIZE && (point.y - corner.y).abs() <= HANDLE_SIZE
    })
}

/// The corner that stays put while `corner` is dragged.
fn opposite_corner(rect: RectI, corner: usize) -> (i32, i32) {
    match corner {
        0 => (rect.right(), rect.bottom()),
        1 => (rect.x, rect.bottom()),
        2 => (rect.right(), rect.y),
        _ => (rect.x, rect.y),
    }
}
