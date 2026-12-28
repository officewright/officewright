//! Pictures turned and mirrored about the centre of their frame, as Word draws them:
//! `word-rules/E-vml-crop-rotate.docx`, cases 08 to 12, shows VML pictures turned clockwise
//! by a quarter, mirrored left to right, top to bottom, and both ways, and
//! `word-rules/E-picture-turned.docx` DrawingML pictures turned by quarters and by 30
//! degrees. One that is both is mirrored first and turned then (cases 04b and 05), and a
//! crop cuts the image before either (cases 06 and 07).

use officewright_core::Pt;
use officewright_pdf::GraphicsPath;

use super::{Bounds, MIN_PICTURE, PDF_LIMIT};
use crate::display::ImageItem;

/// Room for rounding, in points, in what a PDF is asked to hold: the sides and corners of a
/// turned box are not exact.
const ROUNDING: f64 = 1e-6;

/// How a picture is turned and mirrored about a point, in the PDF's space (y up).
#[derive(Clone, Copy, Debug)]
pub(super) struct Turn {
    centre: (f64, f64),
    /// Where a step of 1 pt to the right goes.
    across: (f64, f64),
    /// Where a step of 1 pt up goes.
    up: (f64, f64),
}

impl Turn {
    /// How `item`, whose frame is `frame`, is turned and mirrored; `None` when it is neither.
    pub(super) fn of(item: &ImageItem, frame: Bounds) -> Option<Self> {
        let angle = item.rotation.rem_euclid(360.0);
        if angle == 0.0 && !item.flip_horizontal && !item.flip_vertical {
            return None;
        }
        // Quarter turns are exact, so that the sides stay parallel to the page's.
        let (sin, cos) = if angle == 0.0 {
            (0.0, 1.0)
        } else if angle == 90.0 {
            (1.0, 0.0)
        } else if angle == 180.0 {
            (0.0, -1.0)
        } else if angle == 270.0 {
            (-1.0, 0.0)
        } else {
            angle.to_radians().sin_cos()
        };
        let sign = |mirrored: bool| if mirrored { -1.0 } else { 1.0 };
        let (x, y) = (sign(item.flip_horizontal), sign(item.flip_vertical));
        let (left, bottom, width, height) = frame;
        Some(Self {
            centre: (left.0 + width.0 / 2.0, bottom.0 + height.0 / 2.0),
            across: (x * cos, -x * sin),
            up: (y * sin, y * cos),
        })
    }

    /// Where the point (`x`, `y`) goes.
    fn point(self, x: f64, y: f64) -> (f64, f64) {
        let (dx, dy) = (x - self.centre.0, y - self.centre.1);
        (
            self.centre.0 + dx * self.across.0 + dy * self.up.0,
            self.centre.1 + dx * self.across.1 + dy * self.up.1,
        )
    }

    /// Where the corners of the box `at` go, in their order around it.
    fn corners(self, (left, bottom, width, height): Bounds) -> [(f64, f64); 4] {
        let (right, top) = (left.0 + width.0, bottom.0 + height.0);
        [
            (left.0, bottom.0),
            (right, bottom.0),
            (right, top),
            (left.0, top),
        ]
        .map(|(x, y)| self.point(x, y))
    }

    /// The matrix that takes the unit square, which an image fills, to where the box `at`
    /// goes.
    pub(super) fn matrix(self, at: Bounds) -> [f64; 6] {
        let (left, bottom, width, height) = at;
        let (x, y) = self.point(left.0, bottom.0);
        [
            width.0 * self.across.0,
            width.0 * self.across.1,
            height.0 * self.up.0,
            height.0 * self.up.1,
            x,
            y,
        ]
    }

    /// Whether a PDF holds an image drawn where the box `at` goes: its sides, unless they are
    /// too short ([`too_small`](Self::too_small)), and its corners.
    pub(super) fn pdf_holds(self, at: Bounds) -> bool {
        const LIMIT: f64 = PDF_LIMIT - ROUNDING;
        at.2.0 <= LIMIT
            && at.3.0 <= LIMIT
            && self
                .corners(at)
                .iter()
                .all(|(x, y)| x.abs() <= LIMIT && y.abs() <= LIMIT)
    }

    /// Whether the box `at` is too narrow or too low for a PDF to draw an image in it turned.
    pub(super) fn too_small(at: Bounds) -> bool {
        at.2.0.min(at.3.0) < MIN_PICTURE + ROUNDING
    }

    /// The part of where the box `at` goes that is on a page `width` by `height`; `None` when
    /// none of it is.
    pub(super) fn on_page(self, at: Bounds, width: f64, height: f64) -> Option<GraphicsPath> {
        // Sutherland and Hodgman's clipping, one side of the page after the other. How far
        // inside a side a point is; 0 on it, which counts as outside, so that a box that
        // only touches the page leaves nothing:
        let sides: [&dyn Fn((f64, f64)) -> f64; 4] =
            [&|(x, _)| x, &|(x, _)| width - x, &|(_, y)| y, &|(_, y)| {
                height - y
            }];
        let mut shape = self.corners(at).to_vec();
        for inside in sides {
            let mut left = Vec::with_capacity(shape.len() + 1);
            let next = shape.iter().skip(1).chain(shape.first());
            for (&from, &to) in shape.iter().zip(next) {
                let (a, b) = (inside(from), inside(to));
                if a > 0.0 {
                    left.push(from);
                }
                if (a > 0.0) != (b > 0.0) {
                    let part = a / (a - b);
                    left.push((
                        from.0 + part * (to.0 - from.0),
                        from.1 + part * (to.1 - from.1),
                    ));
                }
            }
            shape = left;
        }
        let ((x, y), rest) = shape.split_first()?;
        let mut path = GraphicsPath::new(Pt(*x), Pt(*y));
        for (x, y) in rest {
            path.line_to(Pt(*x), Pt(*y));
        }
        path.close();
        Some(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The part on a page 100 pt wide and 200 pt high of a box 40 pt wide and 20 pt high
    /// about (`x`, `y`), turned by a quarter: 20 pt wide and 40 pt high.
    fn part(x: f64, y: f64) -> Option<String> {
        let turn = Turn {
            centre: (x, y),
            across: (0.0, -1.0),
            up: (1.0, 0.0),
        };
        let at = (Pt(x - 20.0), Pt(y - 10.0), Pt(40.0), Pt(20.0));
        turn.on_page(at, 100.0, 200.0)
            .map(|path| format!("{path:?}"))
    }

    /// The path through `points`.
    fn through(points: [(f64, f64); 4]) -> Option<String> {
        let [first, rest @ ..] = points.map(|(x, y)| (Pt(x), Pt(y)));
        let mut path = GraphicsPath::new(first.0, first.1);
        for (x, y) in rest {
            path.line_to(x, y);
        }
        path.close();
        Some(format!("{path:?}"))
    }

    #[test]
    fn a_turned_box_is_cut_at_each_side_of_the_page() {
        // Within the page: from the corner at its lower left, now at its upper left, on.
        let whole = [(40.0, 120.0), (40.0, 80.0), (60.0, 80.0), (60.0, 120.0)];
        assert_eq!(part(50.0, 100.0), through(whole));
        // Half of it past the left, the right, the bottom and the top.
        let left = [(0.0, 80.0), (10.0, 80.0), (10.0, 120.0), (0.0, 120.0)];
        assert_eq!(part(0.0, 100.0), through(left));
        let right = [(90.0, 120.0), (90.0, 80.0), (100.0, 80.0), (100.0, 120.0)];
        assert_eq!(part(100.0, 100.0), through(right));
        let bottom = [(40.0, 20.0), (40.0, 0.0), (60.0, 0.0), (60.0, 20.0)];
        assert_eq!(part(50.0, 0.0), through(bottom));
        let top = [(40.0, 200.0), (40.0, 180.0), (60.0, 180.0), (60.0, 200.0)];
        assert_eq!(part(50.0, 200.0), through(top));
        // Its side on the page's, from within: whole.
        let along = [(80.0, 120.0), (80.0, 80.0), (100.0, 80.0), (100.0, 120.0)];
        assert_eq!(part(90.0, 100.0), through(along));
    }

    #[test]
    fn a_turned_box_that_only_touches_the_page_leaves_nothing() {
        for (x, y) in [(-10.0, 100.0), (110.0, 100.0), (50.0, -20.0), (50.0, 220.0)] {
            assert_eq!(part(x, y), None, "about {x}, {y}");
        }
        // At a corner of the page, and past it.
        assert_eq!(part(110.0, 220.0), None);
        assert_eq!(part(-50.0, -50.0), None);
    }
}
