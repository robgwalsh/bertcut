//! The icons' path language.

use bc_ui::Point;
use bc_ui::path::{Segment, parse};
use bc_ui::theme::{ICON_BOX, icon};

#[test]
fn every_icon_parses_into_closed_figures_inside_its_box() {
    for data in icon::ALL {
        let path = parse(data);
        assert!(!path.figures.is_empty(), "{data}");

        for figure in &path.figures {
            assert!(
                figure.segments.len() >= 2,
                "a figure encloses something: {data}"
            );

            let ends = figure.segments.iter().map(|segment| match *segment {
                Segment::Line(to) | Segment::Arc { to, .. } => to,
            });

            for point in ends.chain([figure.start]) {
                assert!(
                    (0.0..=ICON_BOX).contains(&point.x) && (0.0..=ICON_BOX).contains(&point.y),
                    "{point:?} is outside the box: {data}"
                );
            }
        }
    }
}

#[test]
fn a_letter_holds_until_the_next_one_and_a_move_is_followed_by_lines() {
    let path = parse("F1 M1 2 H5 V6 L7,8 9 10 Z M3 3 A2,2 0 1 0 5,5 Z");

    assert!(path.nonzero);
    assert_eq!(path.figures.len(), 2);
    assert_eq!(path.figures[0].start, Point::new(1.0, 2.0));
    assert_eq!(
        path.figures[0].segments,
        [
            Segment::Line(Point::new(5.0, 2.0)),
            Segment::Line(Point::new(5.0, 6.0)),
            Segment::Line(Point::new(7.0, 8.0)),
            Segment::Line(Point::new(9.0, 10.0)),
        ]
    );
    assert_eq!(
        path.figures[1].segments,
        [Segment::Arc {
            to: Point::new(5.0, 5.0),
            radius_x: 2.0,
            radius_y: 2.0,
            large: true,
            clockwise: false
        }]
    );

    assert!(
        !parse(icon::PLAY).nonzero,
        "even-odd unless it says otherwise"
    );
}
