//! The path mini-language the icons are written in: `M4 3 H10.5 V6 … Z`.
//!
//! Every icon is authored in the same 24x24 box, so the toolbar's optical weight is
//! something the theme controls instead of something the installed fonts decide. Only what
//! the icons use is understood — absolute moves, lines, arcs and closes — and anything else
//! is an authoring mistake that fails loudly rather than drawing something nearly right.

use crate::geometry::Point;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Segment {
    Line(Point),

    /// An elliptical arc to `to`, as SVG describes one.
    Arc {
        to: Point,
        radius_x: f64,
        radius_y: f64,
        large: bool,
        clockwise: bool,
    },
}

/// One closed, filled outline.
#[derive(Debug, Clone, PartialEq)]
pub struct Figure {
    pub start: Point,
    pub segments: Vec<Segment>,
}

/// A parsed icon.
#[derive(Debug, Clone, PartialEq)]
pub struct IconPath {
    /// `F1`: overlapping figures add up rather than punching holes in each other. Without
    /// it the rule is even-odd, which is what makes a frame out of two nested rectangles.
    pub nonzero: bool,
    pub figures: Vec<Figure>,
}

/// Parses path data. Panics on anything the icons do not use, since the only input is the
/// theme's own constants and a test walks every one of them.
pub fn parse(data: &str) -> IconPath {
    let mut tokens = Tokens { rest: data };
    let mut path = IconPath {
        nonzero: false,
        figures: Vec::new(),
    };
    let mut at = Point::default();
    let mut command = ' ';

    loop {
        tokens.skip_separators();

        let Some(next) = tokens.rest.chars().next() else {
            break;
        };

        if next.is_ascii_alphabetic() {
            tokens.rest = &tokens.rest[1..];
            command = next;

            match command {
                'F' => {
                    path.nonzero = tokens.number() != 0.0;
                    continue;
                }
                'Z' => continue,
                _ => {}
            }
        }

        // A command letter is given once and then holds for every further group of numbers:
        // after a move, those are lines.
        match command {
            'M' => {
                at = tokens.point();
                path.figures.push(Figure {
                    start: at,
                    segments: Vec::new(),
                });
                command = 'L';
                continue;
            }
            'L' => at = tokens.point(),
            'H' => at.x = tokens.number(),
            'V' => at.y = tokens.number(),
            'A' => {
                let (radius_x, radius_y) = (tokens.number(), tokens.number());
                let _rotation = tokens.number();
                let (large, clockwise) = (tokens.number() != 0.0, tokens.number() != 0.0);
                at = tokens.point();

                let arc = Segment::Arc {
                    to: at,
                    radius_x,
                    radius_y,
                    large,
                    clockwise,
                };
                current(&mut path, data).segments.push(arc);
                continue;
            }
            other => panic!("unsupported path command {other:?} in {data:?}"),
        }

        current(&mut path, data).segments.push(Segment::Line(at));
    }

    path
}

fn current<'a>(path: &'a mut IconPath, data: &str) -> &'a mut Figure {
    path.figures
        .last_mut()
        .unwrap_or_else(|| panic!("a path must begin with a move: {data:?}"))
}

struct Tokens<'a> {
    rest: &'a str,
}

impl Tokens<'_> {
    fn skip_separators(&mut self) {
        self.rest = self.rest.trim_start_matches([' ', ',']);
    }

    fn number(&mut self) -> f64 {
        self.skip_separators();

        let length = self
            .rest
            .char_indices()
            .find(|&(i, c)| !(c.is_ascii_digit() || c == '.' || (c == '-' && i == 0)))
            .map_or(self.rest.len(), |(i, _)| i);

        let (number, rest) = self.rest.split_at(length);
        self.rest = rest;

        number
            .parse()
            .unwrap_or_else(|_| panic!("expected a number before {rest:?}"))
    }

    fn point(&mut self) -> Point {
        Point::new(self.number(), self.number())
    }
}
