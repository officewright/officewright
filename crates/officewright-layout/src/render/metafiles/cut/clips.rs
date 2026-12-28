//! The clips that EMF and WMF pictures set themselves, of which the PDF holds nothing that they
//! hide, as of a crop. Clips lie one in another: an upright rectangle, as nearly every clip of a
//! real picture is one, makes the box smaller that everything is cut to, so that a step costs the
//! same however many clips it is in. The box around a clip of any other form does the same, and
//! what is in that box is drawn where the clip's outline does not run through it; where it does,
//! what the clip hides is not known, and the picture is not drawn. So the PDF needs no clip but
//! that box, for the lines and letters that reach past its edges.

use officewright_metafile::{self as metafile, Segment};
use officewright_pdf as pdf;

use super::super::Reached;
use super::{At, Bounds, Cutter, Edges, FAR, HALVINGS, ROUNDING, TooMany, figures};

/// How many pieces of an outline are looked at for a unit of a picture's cost: that takes less
/// time than drawing a unit.
const PIECES: usize = 64;

/// A clip in effect: what goes back to as it was when the clip ends.
pub(super) struct Level {
    edges: Edges,
    others: usize,
}

/// What the clips that are no upright rectangles leave of something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Left {
    Whole,
    Nothing,
    /// Maybe a part.
    Unsure,
}

/// How an outline runs by a box that none of it was found in yet.
#[derive(Default)]
struct Way {
    /// Whether it comes into the box.
    crosses: bool,
    /// How often it goes around the middle of the box, against the clock less with it.
    turns: i64,
    /// How often it goes past the middle on one side.
    passes: usize,
}

impl<'p> Cutter<'p> {
    /// The box around what shows inside the clips in effect; `None` when they leave nothing.
    pub(in super::super) fn shown(&self) -> Option<Bounds> {
        (self.hiding == 0).then(|| self.edges.bounds())
    }

    /// Starts a clip to `path`, inside those in effect.
    pub(in super::super) fn enter(&mut self, path: &'p metafile::Path, rule: pdf::FillRule) {
        if self.hiding > 0 {
            self.hiding += 1;
            return;
        }
        let edges = self.edges.shared(self.edges_around(path));
        if edges.least.0 >= edges.most.0 || edges.least.1 >= edges.most.1 {
            self.hiding = 1;
            return;
        }
        let level = Level {
            edges: std::mem::replace(&mut self.edges, edges),
            others: self.others.len(),
        };
        self.levels.push(level);
        if !self.upright(path) {
            self.others.push((path, rule));
        }
    }

    /// Ends the last clip that has not ended yet.
    pub(in super::super) fn leave(&mut self) {
        if self.hiding > 0 {
            self.hiding -= 1;
        } else if let Some(level) = self.levels.pop() {
            self.edges = level.edges;
            self.others.truncate(level.others);
        }
    }

    /// The box that the clips in effect leave; `None` where there is no clip.
    pub(in super::super) fn own(&self) -> Option<Bounds> {
        self.levels.last().map(|_| self.edges.bounds())
    }

    /// What is left of something that is in the box `reach` of the page and nowhere else. What an
    /// upright edge leaves of it is not told: that is for the cutting.
    pub(in super::super) fn left_of(&mut self, reach: &Reached) -> Result<Left, TooMany> {
        if self.hiding > 0 {
            return Ok(Left::Nothing);
        }
        if self.others.is_empty() {
            return Ok(Left::Whole);
        }
        let within = self.edges.shared(Edges {
            least: reach.least,
            most: reach.most,
        });
        if within.least.0 > within.most.0 || within.least.1 > within.most.1 {
            return Ok(Left::Nothing);
        }
        let mut left = Left::Whole;
        for index in 0..self.others.len() {
            let Some(&(path, rule)) = self.others.get(index) else {
                break;
            };
            let way = self.way(path, &within.shrunk())?;
            let inside = match rule {
                pdf::FillRule::EvenOdd => way.passes % 2 == 1,
                _ => way.turns != 0,
            };
            if way.crosses {
                left = Left::Unsure;
            } else if !inside {
                return Ok(Left::Nothing);
            }
        }
        Ok(left)
    }

    /// How the outline of `path`, whose figures are closed, runs by the box `within`.
    fn way(&mut self, path: &metafile::Path, within: &Edges) -> Result<Way, TooMany> {
        self.spend(1 + path.segments().len() / PIECES)?;
        let mut way = Way::default();
        for (start, segments) in figures(path) {
            let start = self.at(start);
            let mut from = start;
            for segment in segments {
                match *segment {
                    Segment::Line(to) => {
                        let to = self.at(to);
                        way.go(from, to, within);
                        from = to;
                    }
                    Segment::Curve(a, b, to) => {
                        let [a, b, to] = [a, b, to].map(|point| self.at(point));
                        self.split([from, a, b, to], within, 0.0, HALVINGS, &mut |part, _| {
                            let [from, .., to] = part;
                            way.go(from, to, within);
                        })?;
                        from = to;
                    }
                    _ => {}
                }
                if way.crosses {
                    return Ok(way);
                }
            }
            way.go(from, start, within);
        }
        Ok(way)
    }

    /// The box around `path` on the page.
    fn edges_around(&self, path: &metafile::Path) -> Edges {
        let around = self.place.around(path);
        let within = |(x, y): At| (x.clamp(-FAR, FAR), y.clamp(-FAR, FAR));
        Edges {
            least: within(around.least),
            most: within(around.most),
        }
    }

    /// Whether `path` is an upright rectangle on the page, but for rounding.
    fn upright(&self, path: &metafile::Path) -> bool {
        let mut figures = figures(path);
        let (Some((start, segments)), None) = (figures.next(), figures.next()) else {
            return false;
        };
        let start = self.at(start);
        let mut corners = vec![start];
        for segment in segments {
            match *segment {
                Segment::Line(to) => corners.push(self.at(to)),
                Segment::Close => {}
                _ => return false,
            }
            if corners.len() > 5 {
                return false;
            }
        }
        let near = |a: f64, b: f64| (a - b).abs() <= ROUNDING;
        let level = |a: At, b: At| near(a.1, b.1);
        let plumb = |a: At, b: At| near(a.0, b.0);
        match *corners.as_slice() {
            [a, b, c, d] | [a, b, c, d, _] => {
                let closed = corners.get(4).is_none_or(|&e| level(a, e) && plumb(a, e));
                closed
                    && (level(a, b) && plumb(b, c) && level(c, d) && plumb(d, a)
                        || plumb(a, b) && level(b, c) && plumb(c, d) && level(d, a))
            }
            _ => false,
        }
    }
}

impl Way {
    /// Goes on straight from `a` to `b`, or as a curve that is past an edge of the box or nowhere
    /// away from that straight way.
    fn go(&mut self, a: At, b: At, within: &Edges) {
        self.crosses |= within.meets(a, b);
        let middle = (
            within.least.0 / 2.0 + within.most.0 / 2.0,
            within.least.1 / 2.0 + within.most.1 / 2.0,
        );
        let up = match (a.1 <= middle.1, b.1 <= middle.1) {
            (true, false) => 1,
            (false, true) => -1,
            _ => return,
        };
        let share = (middle.1 - a.1) / (b.1 - a.1);
        if a.0 + share * (b.0 - a.0) > middle.0 {
            self.turns += up;
            self.passes += 1;
        }
    }
}

impl Edges {
    fn bounds(&self) -> Bounds {
        use officewright_core::Pt;
        let (width, height) = (self.most.0 - self.least.0, self.most.1 - self.least.1);
        (Pt(self.least.0), Pt(self.least.1), Pt(width), Pt(height))
    }

    /// The box that is in both, whose edges have changed sides where there is none.
    fn shared(self, other: Self) -> Self {
        Self {
            least: (
                self.least.0.max(other.least.0),
                self.least.1.max(other.least.1),
            ),
            most: (self.most.0.min(other.most.0), self.most.1.min(other.most.1)),
        }
    }

    /// The box without what rounding makes of its edges: what only touches one is not in it.
    fn shrunk(self) -> Self {
        let shrunk = |least: f64, most: f64| {
            let by = ROUNDING.min((most - least) / 2.0);
            (least + by, most - by)
        };
        let across = shrunk(self.least.0, self.most.0);
        let up = shrunk(self.least.1, self.most.1);
        Self {
            least: (across.0, up.0),
            most: (across.1, up.1),
        }
    }

    /// Whether any of the straight way from `a` to `b` is in the box or on its edges.
    fn meets(&self, a: At, b: At) -> bool {
        self.within(a, b).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::{bounds, drawn, ids};
    use super::super::super::{MAX_COST, Metafiles, PATH_COST, too_many};
    use super::super::tests::{How, Records, SHOWN, SOLID, figures_of, path_of, pen, shown};
    use super::*;
    use crate::testing::emf;

    /// All of a picture of 100 by 100 units, a point each.
    const ALL: (f64, f64, f64, f64) = (0.0, 0.0, 100.0, 100.0);
    const WHOLE: &str = "0 0 m 100 0 l 100 100 l 0 100 l h";
    const NOTHING: [&str; 0] = [];

    fn save() -> Records {
        vec![(33, vec![])]
    }

    fn restore() -> Records {
        vec![(34, vec![-1])]
    }

    /// The clip that an IntersectClipRect record sets: left, top, right and bottom.
    fn to(sides: [i32; 4]) -> Records {
        vec![(30, sides.to_vec())]
    }

    /// The clip to `path` by the even-odd rule, 1, or the other one, 2, inside those before.
    fn within(path: &str, rule: i32) -> Records {
        let mut records = vec![(19, vec![rule]), (59, vec![])];
        records.extend(figures_of(path));
        records.extend([(60, vec![]), (67, vec![1])]);
        records
    }

    fn fill(path: &str) -> Records {
        path_of(path, How::EvenOdd)
    }

    fn line(width: i32, path: &str) -> Records {
        [pen(SOLID, width, &[]), path_of(path, How::Line)].concat()
    }

    /// What `parts` draw where `visible` shows, of which the report says nothing.
    fn left_in(visible: (f64, f64, f64, f64), parts: &[Records]) -> Vec<String> {
        let (lines, notes) = shown(&parts.concat(), bounds(0.0, 0.0, 100.0, 100.0), visible);
        assert_eq!(notes, NOTHING);
        lines
    }

    fn left(parts: &[Records]) -> Vec<String> {
        left_in(ALL, parts)
    }

    /// What a picture of `parts` costs, whether it is drawn, and what the report says of it.
    fn cost(parts: &[Records]) -> (usize, bool, Vec<String>) {
        let records = parts.concat();
        let records: Vec<(u32, &[i32])> = records.iter().map(|(k, n)| (*k, &n[..])).collect();
        let whole = bounds(0.0, 0.0, 100.0, 100.0);
        let mut metafiles = Metafiles::default();
        let [id] = ids();
        let file = emf(100, 100, &records);
        let (lines, notes) = drawn(&mut metafiles, id, &file, whole, whole);
        (MAX_COST - metafiles.left, lines.is_some(), notes)
    }

    /// Why a picture of `parts` is a grey box.
    fn refused(parts: &[Records]) -> String {
        let (_, drawn, notes) = cost(parts);
        assert!(!drawn, "{notes:?}");
        assert_eq!(notes.len(), 1, "{notes:?}");
        notes.concat()
    }

    #[test]
    fn what_a_clip_of_the_picture_hides_is_not_in_the_pdf() {
        let clip = to([0, 0, 20, 20]);
        let corner = "clip Nonzero 0 80 m 0 100 l 20 100 l 20 80 l h";
        // A line that leaves the clip ends half its width past the edge.
        let path = "2 2 m 18 15 l 61 63 l 87 91 l";
        assert_eq!(
            left(&[clip.clone(), line(2, path)]),
            [
                corner,
                "stroke 2 [] Round Round 2 98 m 18 85 l 21 81.6512 l",
                "end"
            ]
        );
        // One beside it leaves nothing, not even the clip.
        let beside = line(2, "70 30 m 81 32 l");
        assert_eq!(left(&[clip.clone(), beside]), NOTHING);
        // Of a triangle its corner is left.
        assert_eq!(
            left(&[clip, fill("5 5 m 15 6 l 78 56 l h")]),
            [
                corner,
                "fill EvenOdd 20 84.5205 m 5 95 l 15 94 l 20 90.0317 l h",
                "end"
            ]
        );
    }

    #[test]
    fn a_line_beside_a_clip_is_there_when_its_width_comes_into_it() {
        let clip = to([0, 0, 20, 100]);
        for (x, lines) in [(18, 1), (20, 1), (21, 1), (22, 0), (30, 0)] {
            let path = format!("{x} 10 m {x} 90 l");
            let found = left(&[clip.clone(), line(3, &path)]);
            // The line and the clip that cuts its width, or neither.
            assert_eq!(found.len(), 3 * lines, "{x}: {found:?}");
        }
    }

    #[test]
    fn clips_in_each_other_leave_the_box_in_all_of_them_until_they_end() {
        let parts = [
            save(),
            to([10, 10, 60, 60]),
            fill(WHOLE),
            save(),
            to([30, 0, 90, 50]),
            fill(WHOLE),
            restore(),
            fill(WHOLE),
            restore(),
            save(),
            to([70, 70, 80, 90]),
            fill(WHOLE),
            restore(),
            fill(WHOLE),
        ];
        let lines = left(&parts);
        let box_of = |line: &String| {
            let numbers = line.split(' ').filter_map(|word| word.parse::<f64>().ok());
            let numbers: Vec<f64> = numbers.collect();
            let sides = |from: usize| {
                let side = numbers.iter().skip(from).step_by(2).copied();
                (
                    side.clone().fold(f64::INFINITY, f64::min),
                    side.fold(0.0, f64::max),
                )
            };
            (sides(0), sides(1))
        };
        let outer = ((10.0, 60.0), (40.0, 90.0));
        let inner = ((30.0, 60.0), (50.0, 90.0));
        let next = ((70.0, 80.0), (10.0, 30.0));
        let kinds: Vec<&str> = lines.iter().filter_map(|l| l.split(' ').next()).collect();
        let one = ["clip", "fill", "end"];
        assert_eq!(kinds, [&one[..], &one, &one, &one, &["fill"]].concat());
        for (at, sides) in [(0, outer), (3, inner), (6, outer), (9, next)] {
            assert_eq!(box_of(&lines[at]), sides, "{lines:?}");
            assert_eq!(box_of(&lines[at + 1]), sides, "{lines:?}");
        }
        assert_eq!(box_of(&lines[12]), ((0.0, 100.0), (0.0, 100.0)));
    }

    #[test]
    fn a_clip_leaves_what_a_crop_does_not_hide() {
        // 20 to 80 across and 30 to 70 up show of the picture, 10 to 50 and 10 to 60 of the clip.
        assert_eq!(
            left_in(SHOWN, &[to([10, 40, 50, 90]), fill(WHOLE)]),
            [
                "clip Nonzero 20 30 m 20 60 l 50 60 l 50 30 l h",
                "fill EvenOdd 50 60 m 50 30 l 20 30 l 20 60 l h",
                "end"
            ]
        );
        // One only where the crop hides it.
        assert_eq!(left_in(SHOWN, &[to([10, 0, 50, 30]), fill(WHOLE)]), NOTHING);
    }

    #[test]
    fn a_clip_that_leaves_nothing_hides_all_that_is_in_it_and_no_more() {
        let after = "fill EvenOdd 50 50 m 60 50 l 60 40 l h";
        let ring = "0 0 m 100 0 l 100 25 l 0 25 l h";
        for hidden in [
            // Beside the picture, of no width, and beside the clip before.
            to([200, 200, 300, 300]),
            to([40, 0, 40, 100]),
            [to([0, 0, 20, 20]), to([40, 0, 60, 20])].concat(),
            [to([0, 50, 100, 100]), within(ring, 1)].concat(),
        ] {
            let parts = [
                save(),
                hidden,
                fill(WHOLE),
                line(3, "0 0 m 100 100 l"),
                // Clips in it, of which one alone would show something.
                save(),
                to([0, 0, 100, 100]),
                within("0 0 m 100 0 l 0 100 l h", 1),
                fill(WHOLE),
                restore(),
                fill(WHOLE),
                restore(),
                fill("50 50 m 60 50 l 60 60 l h"),
            ];
            assert_eq!(left(&parts), [after]);
        }
    }

    #[test]
    fn a_clip_of_another_form_shows_hides_or_makes_a_grey_box() {
        // Its box is the picture's left half; it is the part of that above the diagonal.
        let triangle = "0 0 m 50 0 l 0 100 l h";
        let edges = "clip Nonzero 0 0 m 0 100 l 50 100 l 50 0 l h";
        let reason = "with a clip other than an upright rectangle that may cut what they draw";
        for rule in [1, 2] {
            let clip = within(triangle, rule);
            let left = |part| left(&[clip.clone(), part]);
            let inside = "fill EvenOdd 5 95 m 15 95 l 15 85 l h";
            assert_eq!(left(fill("5 5 m 15 5 l 15 15 l h")), [edges, inside, "end"]);
            assert_eq!(left(line(2, "5 5 m 15 15 l")).len(), 3);
            // In its box but not in it, and beside its box.
            assert_eq!(left(fill("40 90 m 48 90 l 48 98 l h")), NOTHING);
            assert_eq!(left(line(2, "40 90 m 48 98 l")), NOTHING);
            assert_eq!(left(fill("60 10 m 70 10 l 70 20 l h")), NOTHING);
            // Across its edge, a line only with its width: 24 to 26 at 50 from the top, where
            // the edge is at 25.
            for part in [
                fill("20 40 m 40 40 l 40 60 l h"),
                fill(WHOLE),
                line(2, "20 40 m 40 60 l"),
                line(4, "22 49 m 22 50 l"),
            ] {
                assert!(refused(&[clip.clone(), part]).contains(reason));
            }
            assert_eq!(left(line(2, "22 49 m 22 50 l")).len(), 3);
            // Once it has ended it hides nothing.
            let inner = fill("5 5 m 15 5 l 15 15 l h");
            let ended = [save(), clip.clone(), inner, restore(), fill(WHOLE)];
            assert_eq!(self::left(&ended).len(), 3 + 1);
        }
    }

    #[test]
    fn a_clip_with_a_hole_hides_what_is_in_the_hole() {
        // As ExcludeClipRect makes one: both squares run the same way around, so that the
        // other rule leaves no hole.
        let ring = "0 0 m 80 0 l 80 80 l 0 80 l h 20 20 m 60 20 l 60 60 l 20 60 l h";
        let (hole, beside) = ("30 30 m 50 30 l 50 50 l h", "5 5 m 15 5 l 15 15 l h");
        let lines = |rule, path| left(&[within(ring, rule), fill(path)]).len();
        assert_eq!((lines(1, hole), lines(1, beside)), (0, 3));
        assert_eq!((lines(2, hole), lines(2, beside)), (3, 3));
        refused(&[within(ring, 1), fill("10 10 m 50 10 l 50 50 l h")]);
        // The square itself fits: only the edges touch.
        assert_eq!(lines(1, "20 20 m 60 20 l 60 60 l 20 60 l h"), 0);
        // Of two such clips each hides its part.
        let other = "0 0 m 80 0 l 80 80 l 0 80 l h 2 2 m 18 2 l 18 18 l 2 18 l h";
        let both = [within(ring, 1), within(other, 1)].concat();
        for path in [hole, beside] {
            assert_eq!(left(&[both.clone(), fill(path)]), NOTHING);
        }
        assert_eq!(left(&[both, fill("70 5 m 75 5 l 75 10 l h")]).len(), 3);
    }

    #[test]
    fn a_round_clip_is_followed_along_its_curves() {
        // The quarter of a circle of 80 around the upper left corner.
        let quarter = "0 0 m 80 0 l 80 44 44 80 0 80 c h";
        let clip = within(quarter, 1);
        let one = |path: &str| left(&[clip.clone(), fill(path)]).len();
        // 71 from the corner, more than half of the box away from it, and 92.
        assert_eq!(one("40 40 m 50 40 l 50 50 l h"), 3);
        assert_eq!(one("65 65 m 78 65 l 78 78 l h"), 0);
        // Between them, where a straight way from one end of the curve to the other is far.
        refused(&[clip.clone(), fill("50 50 m 62 50 l 62 62 l h")]);
        // Where the straight way runs, the curve is far.
        assert_eq!(one("35 35 m 45 35 l 45 45 l h"), 3);
    }

    #[test]
    fn whatever_numbers_a_clip_has_the_pdf_takes_what_it_leaves() {
        let (least, most) = (i32::MIN, i32::MAX);
        for path in [
            format!("{least} {least} m {most} {least} l {most} {most} l {least} {most} l h"),
            format!("{least} 50 m {most} 50 l {most} {most} l h"),
            format!("50 50 m {most} {least} {least} {most} 50 50 c h"),
            format!("{most} {most} m {most} {most} l h"),
            "50 50 m".to_owned(),
            "50 50 m 50 90 l 50 10 l h".to_owned(),
        ] {
            for rule in [1, 2] {
                let parts = [
                    save(),
                    within(&path, rule),
                    fill("40 60 m 60 60 l 60 80 l h"),
                    line(3, "10 90 m 90 90 l"),
                    restore(),
                    fill("5 5 m 15 5 l 15 15 l h"),
                ];
                // `drawn` puts all of it into a PDF, unless it is a grey box for its clip.
                let (_, drawn, notes) = cost(&parts);
                let grey = notes.iter().any(|note| note.contains("a clip other than"));
                assert_ne!(drawn, grey, "{path}: {notes:?}");
            }
        }
    }

    /// So many clips in each other, each a little smaller: paths, since the reader makes one
    /// clip of clips to rectangles.
    fn nested(many: i32) -> Records {
        let clips = (0..many).flat_map(|n| {
            let (near, far) = (n / 4, 100 - n / 4);
            let path = format!("{near} {near} m {far} {near} l {far} {far} l {near} {far} l h");
            within(&path, 1)
        });
        clips.collect()
    }

    #[test]
    fn a_step_costs_the_same_in_any_number_of_rectangles() {
        let steps = |clips, steps: usize| {
            let all = (0..steps).flat_map(|_| fill("40 40 m 50 40 l 50 50 l h"));
            let (cost, drawn, notes) = cost(&[nested(clips), all.collect()]);
            assert!(drawn, "{notes:?}");
            cost
        };
        let one = steps(0, 1);
        for clips in [1, 60] {
            let first = steps(clips, 1);
            assert_eq!(steps(clips, 100), first + 99 * one, "{clips}");
        }
        // Each of the clips costs its outline.
        assert_eq!(steps(60, 1), one + 60 * (5 + PATH_COST));
        // What is left is the box in all of them.
        assert_eq!(
            left(&[nested(60), fill(WHOLE)]),
            [
                "clip Nonzero 14 14 m 14 86 l 86 86 l 86 14 l h",
                "fill EvenOdd 86 86 m 86 14 l 14 14 l 14 86 l h",
                "end"
            ]
        );
    }

    #[test]
    fn looking_at_the_outline_of_a_clip_costs_its_length_for_each_step() {
        // A clip of many corners along the picture's edges, and steps in its middle.
        let corners = |many: i32| {
            let mut path = "0 0 m".to_owned();
            for n in 1..many {
                path += &format!(" {} {} l", 100 * n / many, n % 2);
            }
            within(&(path + " 100 100 l 0 100 l h"), 1)
        };
        let steps = |many, steps: usize| {
            let all = (0..steps).flat_map(|_| fill("40 40 m 50 40 l 50 50 l h"));
            let (cost, drawn, notes) = cost(&[corners(many), all.collect()]);
            assert!(drawn, "{notes:?}");
            cost
        };
        let own = 4 + PATH_COST;
        for many in [10, 640, 6400] {
            let each = own + 1 + (many as usize + 3) / PIECES;
            assert_eq!(steps(many, 11) - steps(many, 1), 10 * each, "{many}");
        }
        // Past what the pictures of a document may cost it is a grey box, like any other.
        let all = (0..20_000).flat_map(|_| fill("40 40 m 50 40 l 50 50 l h"));
        let (spent, drawn, notes) = cost(&[corners(60_000), all.collect()]);
        assert_eq!((spent, drawn, notes), (MAX_COST, false, vec![too_many()]));
    }
}
