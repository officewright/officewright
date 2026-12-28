//! The box of the ink of a glyph in CFF outlines, found by following its charstring.
//!
//! The charstring is walked as the subsetter reads it (`Walk` in `cff.rs`), so a glyph the
//! subsetter refuses has no box: one with an arithmetic, storage or conditional operator, and
//! one that `endchar` composes out of two others. The operators that draw are followed here as
//! the Type 2 charstring format describes them (Adobe Technical Note 5177, 4.1 and 4.2), and
//! where a charstring departs from it, as poppler and MuPDF draw it, where they draw it alike:
//! a move takes the last of its operands, and a line or curve without a move before it starts
//! where the point is. Any other number of operands than an operator takes is an outline that
//! cannot be read.
//!
//! What a PDF shows of a glyph is its outline through the matrices of the font program: that
//! of its Font DICT, then that of the Top DICT, which gives a share of the font size. The
//! callers scale a box by the face's units per em, so it is measured in those, also where the
//! matrices say another number of units than the `head` table. How far a matrix moves the
//! outline is drawn differently from viewer to viewer, so one that moves it gives no box.

use crate::cff::{Drawing, FIXED};
use crate::font::BoundingBox;

/// How far past a whole number an edge still counts as on it, in font units: a FontMatrix gives
/// the em in rounded decimals, such as 0.000488281 for 2048 units, and nobody sees so little.
const ROUNDING: f64 = 0.01;

/// A point or a way in 16.16 fixed-point numbers, as charstrings have them.
type Fixed = [i32; 2];

/// Follows the operators of a charstring that draw, and finds the box of what they fill.
pub(crate) struct Ink {
    /// Takes a point of the charstring, in 16.16 numbers, to font units of the face.
    matrix: [f64; 4],
    /// The current point.
    at: Fixed,
    /// What is drawn since the last move.
    contour: Option<Contour>,
    /// The edges of the contours before it.
    edges: Option<Edges>,
}

/// A contour that is being drawn.
struct Contour {
    start: Fixed,
    /// The way from the start to the first point that is not there.
    way: Option<[i64; 2]>,
    /// Whether some point is not on the line that `way` lies on. A contour without one has no
    /// area, so filling it shows nothing: poppler and MuPDF draw nothing of it.
    wide: bool,
    edges: Edges,
}

/// The least and the greatest number on each axis, in font units.
#[derive(Clone, Copy)]
struct Edges([(f64, f64); 2]);

impl Edges {
    fn at([x, y]: [f64; 2]) -> Self {
        Self([(x, x), (y, y)])
    }

    fn include(&mut self, point: [f64; 2]) {
        for ((least, most), value) in self.0.iter_mut().zip(point) {
            *least = least.min(value);
            *most = most.max(value);
        }
    }

    fn join(self, other: Self) -> Self {
        let [(left, right), (bottom, top)] = other.0;
        let mut all = self;
        all.include([left, bottom]);
        all.include([right, top]);
        all
    }

    /// Includes the curve with these points, of which both ends are included already.
    fn include_curve(&mut self, [from, a, b, to]: [[f64; 2]; 4]) {
        let axes = from.into_iter().zip(a).zip(b.into_iter().zip(to));
        for ((least, most), ((from, a), (b, to))) in self.0.iter_mut().zip(axes) {
            // A curve lies between its four points.
            if a.min(b) >= *least && a.max(b) <= *most {
                continue;
            }
            for share in turns(from, a, b, to) {
                let value = along([from, a, b, to], share);
                *least = least.min(value);
                *most = most.max(value);
            }
        }
    }
}

/// Where along a curve with these numbers on one axis it may turn back, as shares of it.
fn turns(from: f64, a: f64, b: f64, to: f64) -> impl Iterator<Item = f64> {
    // A third of its derivative is `square` × t² + 2 × `half` × t + `rest`.
    let square = to - 3.0 * b + 3.0 * a - from;
    let half = b - 2.0 * a + from;
    let rest = a - from;
    let root = (half * half - square * rest).sqrt();
    // The form that subtracts no two numbers near each other. Where there is no turn, or one
    // alone, a share is no number or out of range.
    let sum = -(half + root.copysign(half));
    [sum / square, rest / sum]
        .into_iter()
        .filter(|share| *share > 0.0 && *share < 1.0)
}

/// The number at `share` of the curve with these numbers.
fn along(mut points: [f64; 4], share: f64) -> f64 {
    for _ in 0..3 {
        let [a, b, c, d] = points;
        let between = |from: f64, to: f64| from + (to - from) * share;
        points = [between(a, b), between(b, c), between(c, d), d];
    }
    let [value, ..] = points;
    value
}

/// The point at `way` from `point`; `None` past the numbers a charstring has.
fn step([x, y]: Fixed, [right, up]: Fixed) -> Option<Fixed> {
    Some([x.checked_add(right)?, y.checked_add(up)?])
}

/// `ways` in groups of `N`, and what is left of them after those.
fn groups<const N: usize>(ways: &[i32]) -> (impl ExactSizeIterator<Item = [i32; N]>, &[i32]) {
    let groups = ways.chunks_exact(N);
    let rest = groups.remainder();
    // Each is of `N` operands.
    (groups.map(|group| group.try_into().unwrap_or([0; N])), rest)
}

impl Ink {
    /// For a glyph whose points `matrix` takes to the font size, in a face of `units_per_em`
    /// units.
    pub(crate) fn new(matrix: [f64; 4], units_per_em: u16) -> Self {
        Self {
            matrix: matrix.map(|entry| entry * f64::from(units_per_em) / FIXED),
            at: [0, 0],
            contour: None,
            edges: None,
        }
    }

    /// The box of what was drawn: all zeros for nothing; `None` where it is past the numbers
    /// of a box.
    pub(crate) fn into_box(mut self) -> Option<BoundingBox> {
        self.close();
        let Some(Edges([(left, right), (bottom, top)])) = self.edges else {
            return Some(BoundingBox::default());
        };
        let whole = |edge: f64| {
            let fits = (f64::from(i16::MIN)..=f64::from(i16::MAX)).contains(&edge);
            fits.then_some(edge as i16)
        };
        let low = |edge: f64| whole((edge + ROUNDING).floor());
        let high = |edge: f64| whole((edge - ROUNDING).ceil());
        Some(BoundingBox::new([
            low(left)?,
            low(bottom)?,
            high(right)?,
            high(top)?,
        ]))
    }

    /// Ends the contour, which a viewer closes and fills.
    fn close(&mut self) {
        if let Some(contour) = self.contour.take().filter(|contour| contour.wide) {
            let edges = contour.edges;
            self.edges = Some(self.edges.map_or(edges, |all| all.join(edges)));
        }
    }

    fn in_units(&self, [x, y]: Fixed) -> [f64; 2] {
        let [a, b, c, d] = self.matrix;
        let (x, y) = (f64::from(x), f64::from(y));
        [a * x + c * y, b * x + d * y]
    }

    /// The contour that goes on at the current point, with `points` taken into account for
    /// whether it has an area.
    fn through(&mut self, points: &[Fixed]) -> &mut Contour {
        let start = self.at;
        let edges = Edges::at(self.in_units(start));
        let contour = self.contour.get_or_insert(Contour {
            start,
            way: None,
            wide: false,
            edges,
        });
        for point in points {
            let [x, y] = [0, 1].map(|axis: usize| {
                let of = |point: &Fixed| point.get(axis).copied().map_or(0, i64::from);
                of(point) - of(&contour.start)
            });
            match contour.way {
                None if [x, y] != [0, 0] => contour.way = Some([x, y]),
                Some([right, up]) => {
                    contour.wide |=
                        i128::from(x) * i128::from(up) != i128::from(y) * i128::from(right);
                }
                None => {}
            }
        }
        contour
    }

    fn go(&mut self, way: Fixed) -> Option<()> {
        self.close();
        self.at = step(self.at, way)?;
        Some(())
    }

    fn line(&mut self, way: Fixed) -> Option<()> {
        let to = step(self.at, way)?;
        let end = self.in_units(to);
        self.through(&[to]).edges.include(end);
        self.at = to;
        Some(())
    }

    /// A curve, each of its points by the way from the one before.
    fn curve(&mut self, a: Fixed, b: Fixed, to: Fixed) -> Option<()> {
        let a = step(self.at, a)?;
        let b = step(a, b)?;
        self.curve_to([a, b, step(b, to)?]);
        Some(())
    }

    fn curve_to(&mut self, [a, b, to]: [Fixed; 3]) {
        let points = [self.at, a, b, to].map(|point| self.in_units(point));
        let [.., end] = points;
        let edges = &mut self.through(&[a, b, to]).edges;
        edges.include(end);
        edges.include_curve(points);
        self.at = to;
    }

    fn lines(&mut self, ways: &[i32]) -> Option<()> {
        let (mut ways, rest) = groups(ways);
        ways.try_for_each(|way| self.line(way))?;
        rest.is_empty().then_some(())
    }

    fn curves(&mut self, ways: &[i32]) -> Option<()> {
        let (ways, rest) = groups(ways);
        for [ax, ay, bx, by, x, y] in ways {
            self.curve([ax, ay], [bx, by], [x, y])?;
        }
        rest.is_empty().then_some(())
    }

    /// Lines along the axes in turn, the first `across` or up.
    fn lines_in_turn(&mut self, mut across: bool, ways: &[i32]) -> Option<()> {
        for &way in ways {
            self.line(if across { [way, 0] } else { [0, way] })?;
            across = !across;
        }
        Some(())
    }

    /// Curves that start along the axes in turn, the first `across` or up, and end along the
    /// other axis, but for the last, whose end a fifth operand may turn away from it.
    fn curves_in_turn(&mut self, mut across: bool, ways: &[i32]) -> Option<()> {
        let (curves, rest) = groups(ways);
        let count = curves.len();
        let last = match rest {
            _ if count == 0 => return None,
            [] => 0,
            &[last] => last,
            _ => return None,
        };
        for (i, [a, bx, by, to]) in curves.enumerate() {
            let turned = if i + 1 == count { last } else { 0 };
            if across {
                self.curve([a, 0], [bx, by], [turned, to])?;
            } else {
                self.curve([0, a], [bx, by], [to, turned])?;
            }
            across = !across;
        }
        Some(())
    }

    /// Curves that start and end along one axis, `across` or up, but for the start of the
    /// first, which an operand before all others may turn away from it.
    fn curves_along(&mut self, across: bool, ways: &[i32]) -> Option<()> {
        let (mut turned, ways) = match ways.split_first() {
            Some((&turned, rest)) if ways.len() % 4 == 1 => (turned, rest),
            _ => (0, ways),
        };
        let (curves, rest) = groups(ways);
        if curves.len() == 0 {
            return None;
        }
        for [a, bx, by, to] in curves {
            if across {
                self.curve([a, turned], [bx, by], [to, 0])?;
            } else {
                self.curve([turned, a], [bx, by], [0, to])?;
            }
            turned = 0;
        }
        rest.is_empty().then_some(())
    }

    /// Two curves that come back to the height they start at, or, for `flex1`, to that or to
    /// the place across, whichever the way they went is less of.
    fn flex(&mut self, operator: u16, ways: &[i32]) -> Option<()> {
        let start = self.at;
        match (operator, ways) {
            (HFLEX, &[a, bx, by, c, d, e, to]) => {
                self.curve([a, 0], [bx, by], [c, 0])?;
                let d = step(self.at, [d, 0])?;
                let level = |[x, _]: Fixed, way| Some([x.checked_add(way)?, start[1]]);
                let e = level(d, e)?;
                self.curve_to([d, e, level(e, to)?]);
            }
            // The last operand is how deep the curves must be to be drawn as such, which
            // poppler and MuPDF do whatever it says.
            (FLEX, [ways @ .., _]) if ways.len() == 12 => self.curves(ways)?,
            (HFLEX1, &[ax, ay, bx, by, c, d, ex, ey, to]) => {
                self.curve([ax, ay], [bx, by], [c, 0])?;
                let d = step(self.at, [d, 0])?;
                let e = step(d, [ex, ey])?;
                self.curve_to([d, e, [e[0].checked_add(to)?, start[1]]]);
            }
            (FLEX1, &[ax, ay, bx, by, cx, cy, dx, dy, ex, ey, to]) => {
                self.curve([ax, ay], [bx, by], [cx, cy])?;
                let d = step(self.at, [dx, dy])?;
                let e = step(d, [ex, ey])?;
                let [across, up] =
                    [(e[0], start[0]), (e[1], start[1])].map(|(to, from)| to.abs_diff(from));
                let end = if across > up {
                    [e[0].checked_add(to)?, start[1]]
                } else {
                    [start[0], e[1].checked_add(to)?]
                };
                self.curve_to([d, e, end]);
            }
            _ => return None,
        }
        Some(())
    }
}

const HFLEX: u16 = 12 << 8 | 34;
const FLEX: u16 = 12 << 8 | 35;
const HFLEX1: u16 = 12 << 8 | 36;
const FLEX1: u16 = 12 << 8 | 37;

impl Drawing for Ink {
    fn follow(&mut self, operator: u16, operands: &[i32]) -> Option<()> {
        match (operator, operands) {
            // The first operand of the first move may be the width. Viewers take the last ones
            // of any move.
            (21, &[.., right, up]) => self.go([right, up]),
            (22, &[.., right]) => self.go([right, 0]),
            (4, &[.., up]) => self.go([0, up]),
            // endchar, which may have the width; with more, viewers draw nothing.
            (14, [] | [_]) => Some(()),
            // hintmask and cntrmask, after the hints they declare.
            (19 | 20, []) => Some(()),
            // The lines and curves need operands.
            (_, []) => None,
            (5, ways) => self.lines(ways),
            (6, ways) => self.lines_in_turn(true, ways),
            (7, ways) => self.lines_in_turn(false, ways),
            (8, ways) => self.curves(ways),
            // rcurveline and rlinecurve
            (24, [curves @ .., right, up]) if !curves.is_empty() => {
                self.curves(curves)?;
                self.line([*right, *up])
            }
            (25, ways) => {
                let (lines, curve) = ways.split_at_checked(ways.len().checked_sub(6)?)?;
                if lines.is_empty() {
                    return None;
                }
                self.lines(lines)?;
                self.curves(curve)
            }
            (26, ways) => self.curves_along(false, ways),
            (27, ways) => self.curves_along(true, ways),
            (30, ways) => self.curves_in_turn(false, ways),
            (31, ways) => self.curves_in_turn(true, ways),
            _ => self.flex(operator, operands),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A thousandth: the matrix of a font of 1000 units.
    const PLAIN: [f64; 4] = [0.001, 0.0, 0.0, 0.001];

    /// An operator after its operands.
    type Step<'a> = (&'a [i32], u16);

    const RMOVETO: u16 = 21;
    const RLINETO: u16 = 5;
    const RRCURVETO: u16 = 8;

    /// The box of what `program` draws through `matrix`, in a face of 1000 units: left,
    /// bottom, right and top.
    fn through(matrix: [f64; 4], program: &[Step<'_>]) -> Option<[i16; 4]> {
        let mut ink = Ink::new(matrix, 1000);
        for (operands, operator) in program {
            let operands: Vec<i32> = operands.iter().map(|value| value * 65536).collect();
            ink.follow(*operator, &operands)?;
        }
        edges(ink)
    }

    fn drawn(program: &[Step<'_>]) -> Option<[i16; 4]> {
        through(PLAIN, program)
    }

    fn edges(ink: Ink) -> Option<[i16; 4]> {
        let found = ink.into_box()?;
        Some([found.x_min(), found.y_min(), found.x_max(), found.y_max()])
    }

    /// Checks that `step` draws what the curves and lines of `as_is` do, from (30, -20), in the
    /// box of the outline seen from many sides, and with a line after it, which starts where
    /// it ends.
    fn draws(step: Step<'_>, as_is: &[Step<'_>]) {
        let start: Step<'_> = (&[30, -20], RMOVETO);
        let line: Step<'_> = (&[-170, 260], RLINETO);
        for turn in 0..12 {
            let (sin, cos) = (f64::from(turn) * std::f64::consts::FRAC_PI_6).sin_cos();
            let matrix = [cos, sin, -sin, cos].map(|entry| entry * 0.001);
            for end in [&[][..], &[line]] {
                let one = [&[start, step][..], end].concat();
                let other = [&[start][..], as_is, end].concat();
                let (one, other) = (through(matrix, &one), through(matrix, &other));
                assert!(other.is_some_and(|found| found != [0; 4]), "{step:?}");
                assert_eq!(one, other, "{step:?} turned {turn}");
            }
        }
    }

    #[test]
    fn follows_lines() {
        // Through (300, 60) and (330, 360) to (240, 340).
        let slanted = (&[200, 10, 30, 300, -90, -20][..], RLINETO);
        assert_eq!(
            drawn(&[(&[100, 50], RMOVETO), slanted]),
            Some([100, 50, 330, 360])
        );
        // Across to 300, up to 350, back to 50 and down to -50; and up first.
        let turns = &[200, 300, -250, -400][..];
        assert_eq!(
            drawn(&[(&[100, 50], RMOVETO), (turns, 6)]),
            Some([50, -50, 300, 350])
        );
        assert_eq!(
            drawn(&[(&[100, 50], RMOVETO), (turns, 7)]),
            Some([0, 0, 400, 250])
        );
    }

    #[test]
    fn moves_by_the_last_operands() {
        let square = (&[10, 10, -10][..], 6);
        for (operands, operator, corner) in [
            (&[300, 40][..], RMOVETO, [300, 40]),
            (&[300], 22, [300, 0]),
            (&[40], 4, [0, 40]),
            // After the width, and after more than that.
            (&[500, 300, 40], RMOVETO, [300, 40]),
            (&[7, 500, 300, 40], RMOVETO, [300, 40]),
            (&[500, 300], 22, [300, 0]),
            (&[500, 40], 4, [0, 40]),
        ] {
            let [x, y] = corner;
            assert_eq!(
                drawn(&[(operands, operator), square]),
                Some([x, y, x + 10, y + 10]),
                "{operands:?} {operator}"
            );
        }
        // Each from the point before.
        assert_eq!(
            drawn(&[(&[300, 40], RMOVETO), (&[-100], 22), (&[-60], 4), square]),
            Some([200, -20, 210, -10])
        );
        // Without one, from the origin.
        assert_eq!(drawn(&[square]), Some([0, 0, 10, 10]));
    }

    #[test]
    fn finds_the_edges_of_curves_where_they_turn() {
        // Up to its points at 100, a curve comes to 75, and as far down.
        let arch = |up: i32| drawn(&[(&[0, up, 100, 0, 0, -up], RRCURVETO)]);
        assert_eq!(arch(100), Some([0, 0, 100, 75]));
        assert_eq!(arch(-100), Some([0, -75, 100, 0]));
        // To the left, to -67.5.
        assert_eq!(
            drawn(&[(&[-90, 0, 0, 90, 90, 0], RRCURVETO)]),
            Some([-68, 0, 0, 90])
        );
        // Beyond both ends, at -29.2 and 529.2.
        assert_eq!(
            drawn(&[(&[-200, 300, 900, 100, -200, 300], RRCURVETO)]),
            Some([-30, 0, 530, 700])
        );
        // From elsewhere than the origin.
        assert_eq!(
            drawn(&[
                (&[300, 40], RMOVETO),
                (&[0, 100, 100, 0, 0, -100], RRCURVETO)
            ]),
            Some([300, 40, 400, 115])
        );
        // One control point alone is past the ends: up to 44.4, and as far down.
        assert_eq!(
            drawn(&[(&[0, 100, 50, -100, 50, 0], RRCURVETO)]),
            Some([0, 0, 100, 45])
        );
        assert_eq!(
            drawn(&[(&[50, 0, 0, -100, 50, 100], RRCURVETO)]),
            Some([0, -45, 100, 0])
        );
        // Up to 60.9; where it would turn again, at -123, is past its end.
        assert_eq!(
            drawn(&[(&[0, 100, 50, -40, 50, -60], RRCURVETO)]),
            Some([0, 0, 100, 61])
        );
        // One end of it is as far as it goes, although its points are not between its ends.
        assert_eq!(
            drawn(&[(&[0, 30, 40, 30, 40, -60], RRCURVETO), (&[0, 300], RLINETO)]),
            Some([0, 0, 80, 300])
        );
        // The second of two starts where the first ends.
        assert_eq!(
            drawn(&[(
                &[0, 100, 100, 0, 0, -100, 0, -100, 100, 0, 0, 100],
                RRCURVETO
            )]),
            Some([0, -75, 200, 75])
        );
        // One that starts at its first control point: up to 21.16, at 8/11 of the way.
        assert_eq!(
            drawn(&[(&[0, 0, 5, 40, 5, -30], RRCURVETO), (&[-10, 0], RLINETO)]),
            Some([0, 0, 10, 22])
        );
    }

    #[test]
    fn follows_every_kind_of_curve() {
        let curves = |ways: &[i32], operator, plain: &[i32]| {
            draws((ways, operator), &[(plain, RRCURVETO)]);
        };
        // hhcurveto, with and without the operand that turns its start away, once and twice.
        curves(&[90, 40, 170, 60], 27, &[90, 0, 40, 170, 60, 0]);
        curves(&[-80, 90, 40, 170, 60], 27, &[90, -80, 40, 170, 60, 0]);
        curves(
            &[-80, 90, 40, 170, 60, 20, -50, 130, -70],
            27,
            &[90, -80, 40, 170, 60, 0, 20, 0, -50, 130, -70, 0],
        );
        // vvcurveto
        curves(&[90, 40, 170, 60], 26, &[0, 90, 40, 170, 0, 60]);
        curves(&[-80, 90, 40, 170, 60], 26, &[-80, 90, 40, 170, 0, 60]);
        curves(
            &[-80, 90, 40, 170, 60, 20, -50, 130, -70],
            26,
            &[-80, 90, 40, 170, 0, 60, 0, 20, -50, 130, 0, -70],
        );
        // hvcurveto, with and without the operand that turns its end away.
        curves(&[90, 40, 170, 60], 31, &[90, 0, 40, 170, 0, 60]);
        curves(&[90, 40, 170, 60, -80], 31, &[90, 0, 40, 170, -80, 60]);
        curves(
            &[90, 40, 170, 60, 20, -50, 130, -70, -80],
            31,
            &[90, 0, 40, 170, 0, 60, 0, 20, -50, 130, -70, -80],
        );
        curves(
            &[90, 40, 170, 60, 20, -50, 130, -70, 55, 45, 35, 25],
            31,
            &[
                90, 0, 40, 170, 0, 60, 0, 20, -50, 130, -70, 0, 55, 0, 45, 35, 0, 25,
            ],
        );
        // vhcurveto
        curves(&[90, 40, 170, 60], 30, &[0, 90, 40, 170, 60, 0]);
        curves(&[90, 40, 170, 60, -80], 30, &[0, 90, 40, 170, 60, -80]);
        curves(
            &[90, 40, 170, 60, 20, -50, 130, -70, -80],
            30,
            &[0, 90, 40, 170, 60, 0, 20, 0, -50, 130, -80, -70],
        );
        // rcurveline and rlinecurve
        let curve = [90, 25, 40, 170, 60, -35];
        let lines = [-45, 75, 15, 95];
        draws(
            (&[90, 25, 40, 170, 60, -35, 15, 95], 24),
            &[(&curve, RRCURVETO), (&[15, 95], RLINETO)],
        );
        draws(
            (&[-45, 75, 15, 95, 90, 25, 40, 170, 60, -35], 25),
            &[(&lines, RLINETO), (&curve, RRCURVETO)],
        );
    }

    #[test]
    fn follows_the_flexes() {
        // hflex comes back to its height twice.
        draws(
            (&[50, 60, 90, 40, 45, 55, 35], HFLEX),
            &[(&[50, 0, 60, 90, 40, 0, 45, 0, 55, -90, 35, 0], RRCURVETO)],
        );
        // The depth at its end draws nothing.
        draws(
            (&[50, 5, 60, 90, 40, 8, 45, -9, 55, -70, 35, 20, 50], FLEX),
            &[(&[50, 5, 60, 90, 40, 8, 45, -9, 55, -70, 35, 20], RRCURVETO)],
        );
        // hflex1 ends at the height it starts at: 15 + 90 - 65 = 40 down.
        draws(
            (&[50, 15, 60, 90, 40, 45, 55, -65, 35], HFLEX1),
            &[(&[50, 15, 60, 90, 40, 0, 45, 0, 55, -65, 35, -40], RRCURVETO)],
        );
        // flex1 went 250 across and 40 up, so its last point is across, at the first height;
        // and 40 across and 250 up, and as far down, so it is up or down at the first place.
        draws(
            (&[50, 15, 60, 90, 40, 5, 45, -5, 55, -65, 35], FLEX1),
            &[(
                &[50, 15, 60, 90, 40, 5, 45, -5, 55, -65, 35, -40],
                RRCURVETO,
            )],
        );
        draws(
            (&[15, 50, 90, 60, 5, 40, -5, 45, -65, 55, 35], FLEX1),
            &[(
                &[15, 50, 90, 60, 5, 40, -5, 45, -65, 55, -40, 35],
                RRCURVETO,
            )],
        );
        draws(
            (&[15, -50, 90, -60, 5, -40, -5, -45, -65, -55, 35], FLEX1),
            &[(
                &[15, -50, 90, -60, 5, -40, -5, -45, -65, -55, -40, 35],
                RRCURVETO,
            )],
        );
        // As far across as up: up.
        draws(
            (&[20, 20, 60, 90, 10, -5, 10, -5, 20, 20, 35], FLEX1),
            &[(
                &[20, 20, 60, 90, 10, -5, 10, -5, 20, 20, -120, 35],
                RRCURVETO,
            )],
        );
    }

    #[test]
    fn only_what_has_an_area_is_ink() {
        let nothing = Some([0; 4]);
        let far = (&[500, 600][..], RMOVETO);
        // No outline, moves alone, a point, and lines that only go and come back, straight on
        // or as curves whose points are in line.
        assert_eq!(drawn(&[]), nothing);
        assert_eq!(drawn(&[(&[], 14)]), nothing);
        assert_eq!(drawn(&[far, far]), nothing);
        let flat: [Step<'_>; 6] = [
            (&[0, 0], RLINETO),
            (&[0, 0, 200, 0], RLINETO),
            (&[0, 200, 0, -300], RLINETO),
            (&[30, 40, 60, 80, -150, -200], RLINETO),
            (&[30, 40, 60, 80, -150, -200], RRCURVETO),
            (&[0, 0, 0, 0, 0, 0], RRCURVETO),
        ];
        let square: Step<'_> = (&[10, 10, -10], 6);
        for contour in flat {
            assert_eq!(drawn(&[far, contour]), nothing, "{contour:?}");
            // Nor do they add to the ink of others, before or after them.
            let before = drawn(&[(&[], RMOVETO), square]);
            assert_eq!(before, None);
            assert_eq!(
                drawn(&[square, far, contour]),
                Some([0, 0, 10, 10]),
                "{contour:?}"
            );
            let [x, y] = match contour {
                (ways, RLINETO | RRCURVETO) => [0, 1].map(|axis| {
                    let whole: i32 = ways.iter().skip(axis).step_by(2).sum();
                    i16::try_from(whole).unwrap()
                }),
                _ => [0, 0],
            };
            assert_eq!(
                drawn(&[far, contour, (&[-500, -600], RMOVETO), square]),
                Some([x, y, x + 10, y + 10]),
                "{contour:?}"
            );
        }
        // One point beside the line is an area, on either side, of a line or of a curve.
        for (ways, operator) in [
            (&[30, 40, 60, 81][..], RLINETO),
            (&[30, 40, 60, 79], RLINETO),
            (&[30, 41, 30, 39, -90, -120], RRCURVETO),
            (&[30, 40, 60, 81, -10, -11], RRCURVETO),
            (&[30, 40, 30, 40, 10, 0], RRCURVETO),
        ] {
            assert_ne!(drawn(&[far, (ways, operator)]), nothing, "{ways:?}");
        }
        // All contours count, the one before another move and the last, whichever is farther.
        assert_eq!(
            drawn(&[far, square, (&[-900, -900], RMOVETO), square]),
            Some([-400, -290, 510, 610])
        );
    }

    #[test]
    fn an_outline_with_other_numbers_of_operands_is_not_read() {
        let counts = |operator: u16| -> Vec<usize> {
            let ones = [1; 14];
            (0..=14)
                .filter(|&count| drawn(&[(&ones[..count], operator)]).is_some())
                .collect()
        };
        assert_eq!(counts(RLINETO), [2, 4, 6, 8, 10, 12, 14]);
        for operator in [6, 7] {
            assert_eq!(counts(operator), (1..=14).collect::<Vec<_>>());
        }
        assert_eq!(counts(RRCURVETO), [6, 12]);
        assert_eq!(counts(24), [8, 14]);
        assert_eq!(counts(25), [8, 10, 12, 14]);
        for operator in [26, 27, 30, 31] {
            assert_eq!(counts(operator), [4, 5, 8, 9, 12, 13], "{operator}");
        }
        assert_eq!(counts(HFLEX), [7]);
        assert_eq!(counts(FLEX), [13]);
        assert_eq!(counts(HFLEX1), [9]);
        assert_eq!(counts(FLEX1), [11]);
        assert_eq!(counts(RMOVETO), (2..=14).collect::<Vec<_>>());
        for operator in [4, 22] {
            assert_eq!(counts(operator), (1..=14).collect::<Vec<_>>());
        }
        // endchar may have the width before it; hint masks nothing.
        assert_eq!(counts(14), [0, 1]);
        assert_eq!((counts(19), counts(20)), (vec![0], vec![0]));
    }

    #[test]
    fn rounds_the_edges_outwards() {
        let boxed = |[left, bottom, right, top]: [f64; 4]| {
            let of = |value: f64| (value * 65536.0).round() as i32;
            let mut ink = Ink::new(PLAIN, 1000);
            ink.follow(RMOVETO, &[of(left), of(bottom)])?;
            ink.follow(
                6,
                &[
                    of(right) - of(left),
                    of(top) - of(bottom),
                    of(left) - of(right),
                ],
            )?;
            edges(ink)
        };
        assert_eq!(boxed([1.5, 2.25, 9.5, 8.75]), Some([1, 2, 10, 9]));
        assert_eq!(boxed([-9.5, -8.75, -1.5, -2.25]), Some([-10, -9, -1, -2]));
        // Two hundredths past a whole number are past it, half of one is not.
        assert_eq!(boxed([0.98, 1.98, 9.02, 8.02]), Some([0, 1, 10, 9]));
        assert_eq!(boxed([0.995, 1.995, 9.005, 8.005]), Some([1, 2, 9, 8]));
        // As far as a box goes, and past that.
        let most = f64::from(i16::MAX);
        let least = f64::from(i16::MIN);
        assert_eq!(
            boxed([least / 2.0, -16000.0, 16000.0, most / 2.0]),
            Some([-16384, -16000, 16000, 16384])
        );
        let edge = |matrix: [f64; 4], units: u16| {
            let mut ink = Ink::new(matrix, units);
            ink.follow(6, &[65536 * 4, 65536 * 4, -65536 * 4])?;
            edges(ink)
        };
        assert_eq!(
            edge([most / 4000.0, 0.0, 0.0, 0.001], 1000),
            Some([0, 0, i16::MAX, 4])
        );
        assert_eq!(edge([most / 3999.0, 0.0, 0.0, 0.001], 1000), None);
        assert_eq!(
            edge([least / 4000.0, 0.0, 0.0, 0.001], 1000),
            Some([i16::MIN, 0, 0, 4])
        );
        assert_eq!(edge([0.001, 0.0, 0.0, least / 3999.0], 1000), None);
    }

    #[test]
    fn a_point_past_the_numbers_of_a_charstring_is_not_read() {
        let far = |operator, ways: &[i32]| {
            let mut ink = Ink::new([1e-6, 0.0, 0.0, 1e-6], 1000);
            ink.follow(RMOVETO, &[30000 * 65536, -30000 * 65536])?;
            let ways: Vec<i32> = ways.iter().map(|way| way * 65536).collect();
            ink.follow(operator, &ways)?;
            Some(())
        };
        assert_eq!(far(RLINETO, &[2000, -2000]), Some(()));
        for (operator, ways) in [
            (RMOVETO, &[3000, 0][..]),
            (RMOVETO, &[0, -3000]),
            (RLINETO, &[3000, 0]),
            (RLINETO, &[0, -3000]),
            (RRCURVETO, &[3000, 0, -3000, 0, 0, 0]),
            (RRCURVETO, &[0, 0, 3000, 0, -3000, 0]),
            (RRCURVETO, &[0, 0, 0, 0, 0, -3000]),
            (HFLEX, &[1, 1, 1, 1, 3000, -3000, 1]),
            (HFLEX, &[1, 1, 1, 1, 1, 3000, 1]),
            (HFLEX, &[1, 1, 1, 1, 1, 1, 3000]),
            (HFLEX1, &[1, 1, 1, 1, 1, 3000, 1, 1, 1]),
            (HFLEX1, &[1, 1, 1, 1, 1, 1, 1, -3000, 1]),
            (HFLEX1, &[1, 1, 1, 1, 1, 1, 1, 1, 3000]),
            (FLEX1, &[1, 1, 1, 1, 1, 1, 3000, 1, 1, 1, 1]),
            (FLEX1, &[1, 1, 1, 1, 1, 1, 1, 1, 1, -3000, 1]),
            (FLEX1, &[9, 1, 1, 1, 1, 1, 1, 1, 1, 1, 3000]),
            (FLEX1, &[1, 9, 1, 1, 1, 1, 1, 1, 1, 1, -3000]),
        ] {
            assert_eq!(far(operator, ways), None, "{operator} {ways:?}");
        }
    }
}
