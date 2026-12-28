//! Cuts what EMF and WMF pictures draw at the edges of what shows of them, so that the PDF holds
//! nothing of what a crop, the picture's frame or the page hides: anybody can take a shape that
//! is only hidden by a clip out of a PDF, and the values of a chart with it.
//!
//! Fills and clips end at the edges. Lines end where their ink does: half their width past an
//! edge, a little more where they have square ends, and at a pointed corner farther out only
//! when its tip shows, of which a short piece stays. A curve that is cut becomes straight
//! pieces, since the control points of a part of a curve tell where the rest of it goes.

use officewright_core::Pt;
use officewright_metafile::{self as metafile, Segment};
use officewright_pdf as pdf;

use super::super::{Bounds, PDF_LIMIT};
use super::{MITER_LIMIT, PATH_COST, Place};

/// A point of the page.
type At = (f64, f64);

/// How far the straight pieces of a curve are from it at most, in points: nobody sees that.
const FLAT: f64 = 0.02;

/// How far past an edge a point still counts as on it, in points: what rounding makes of one
/// that is on it.
const ROUNDING: f64 = 1e-6;

/// The most times that a curve is halved: what is left after that is smaller than the rounding
/// of its points.
const HALVINGS: u32 = 32;

/// The farthest a point is from the page's corner, in points: products of two such numbers are
/// numbers still.
const FAR: f64 = 1e150;

/// The cutting would cost more than there is room for.
#[derive(Debug)]
pub(super) struct TooMany;

/// Cuts the paths of one picture.
pub(super) struct Cutter<'p> {
    place: &'p Place,
    /// What shows of the picture.
    edges: Edges,
    /// The room for what cutting adds to the picture's cost: a unit for each straight piece of a
    /// curve and for each piece of a path, and the cost of a path for each more that is drawn.
    pub(super) left: usize,
}

/// A box, by its lower left and its upper right corner.
#[derive(Clone, Copy)]
struct Edges {
    least: At,
    most: At,
}

/// What a crop, or the page, leaves of a picture on the sides where it cuts some of it off;
/// without an end on the others, where the picture ends by itself.
#[derive(Clone, Copy)]
pub(super) struct Cropped(Edges);

/// One edge of a box.
struct Side {
    /// Whether it is upright: the left or the right one.
    upright: bool,
    at: f64,
    /// 1 when the box is on the side of the smaller numbers, else -1.
    sign: f64,
}

/// A piece of an outline: the way to a point from the one before it, straight or as a curve with
/// these control points.
#[derive(Clone, Copy)]
struct Node {
    curve: Option<(At, At)>,
    to: At,
}

/// A stretch of a line, straight or as a curve with the points of a Bézier curve. The second
/// and the third point of a straight one are its ends.
struct Run {
    points: [At; 4],
    kind: Kind,
    /// Whether the picture has a point where it starts, and so a corner.
    corner: bool,
    /// How long it is; 0 for a curve of a line without dashes, where nobody asks.
    length: f64,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Straight,
    /// A curve that lies wholly in what shows.
    Curve,
    /// A part of a curve that lies past one of the edges.
    Hidden,
}

/// A place on a [`Run`]: as a share of it, as a length from its start, and on the page.
type Stop = (f64, f64, At);

/// A piece of a figure of a line.
struct Piece {
    start: At,
    nodes: Vec<Node>,
    closed: bool,
    /// How long the line is up to it.
    before: f64,
}

/// How a line is cut.
struct Line {
    half: f64,
    pointed: bool,
    dashed: bool,
    /// How far it may reach.
    edges: Edges,
}

/// What is in `visible` of the shape with these corners of the page; `None` when nothing is.
pub(super) fn shape(corners: [At; 4], visible: Bounds) -> Option<pdf::GraphicsPath> {
    let mut outlines = vec![corners.map(Node::straight).to_vec()];
    for side in Edges::of(visible).sides() {
        outlines = side.keep(outlines, false);
    }
    let mut out = Written::default();
    for outline in &outlines {
        out.outline(outline);
    }
    out.path
}

impl Cropped {
    /// What `visible` leaves of the picture that fills the box `whole`.
    pub(super) fn new(whole: Bounds, visible: Bounds) -> Self {
        let (whole, mut left) = (Edges::of(whole), Edges::of(visible));
        let ends = [
            (&mut left.least.0, whole.least.0, f64::NEG_INFINITY),
            (&mut left.least.1, whole.least.1, f64::NEG_INFINITY),
            (&mut left.most.0, whole.most.0, f64::INFINITY),
            (&mut left.most.1, whole.most.1, f64::INFINITY),
        ];
        for (edge, own, open) in ends {
            if (*edge - own).abs() <= ROUNDING {
                *edge = open;
            }
        }
        Self(left)
    }

    /// Whether the box between two upright ends, each from its foot to its head, shows in all its
    /// height somewhere along it.
    pub(super) fn holds_height(&self, [start, end]: [[At; 2]; 2]) -> bool {
        let ways = start.into_iter().zip(end);
        let shares = ways.map(|(from, to)| self.0.stretch(from, to));
        let both = shares.reduce(|foot, head| {
            let (foot, head) = (foot?, head?);
            Some((foot.0.max(head.0), foot.1.min(head.1)))
        });
        both.flatten().is_some_and(|(first, last)| first < last)
    }
}

impl<'p> Cutter<'p> {
    /// Cuts the paths of a picture at `place`, of which only `visible` shows, for `left` units
    /// at most.
    pub(super) fn new(place: &'p Place, visible: Bounds, left: usize) -> Self {
        let edges = Edges::of(visible);
        Self { place, edges, left }
    }

    fn spend(&mut self, units: usize) -> Result<(), TooMany> {
        self.left = self.left.checked_sub(units).ok_or(TooMany)?;
        Ok(())
    }

    /// What shows of `path` as a fill or a clip with this rule; `None` when nothing does.
    pub(super) fn fill(
        &mut self,
        path: &metafile::Path,
        rule: pdf::FillRule,
    ) -> Result<Option<pdf::GraphicsPath>, TooMany> {
        let mut out = Written::default();
        let edges = self.edges;
        if figures(path).all(|figure| self.holds(&edges, figure)) {
            figures(path).for_each(|figure| self.write_whole(figure, &mut out));
        } else {
            let mut outlines = Vec::new();
            for figure in figures(path) {
                outlines.push(self.outline(figure)?);
            }
            let count = |outlines: &[Vec<Node>]| outlines.iter().map(Vec::len).sum::<usize>();
            let before = count(&outlines);
            for side in edges.sides() {
                outlines = side.keep(outlines, rule == pdf::FillRule::EvenOdd);
            }
            self.spend(count(&outlines).saturating_sub(before))?;
            for outline in &outlines {
                out.outline(outline);
            }
        }
        Ok(out.path.map(|path| path.with_fill_rule(rule)))
    }

    /// What shows of `path` as a line that looks as `stroke` says: in several paths where the
    /// dashes of the pieces that are left start at another place in their pattern each.
    pub(super) fn stroke(
        &mut self,
        path: &metafile::Path,
        stroke: pdf::Stroke,
    ) -> Result<Vec<(pdf::GraphicsPath, pdf::Stroke)>, TooMany> {
        let half = stroke.width().0 / 2.0;
        let dashes = stroke.dash();
        // A pattern of an odd number of lengths has dashes where the one before had gaps. Viewers
        // start in the first of the two whatever the phase, so that both are written for one.
        let both = dashes.repeat(1 + dashes.len() % 2);
        let pattern = both.iter().map(|length| length.0).sum::<f64>();
        let dashed = pattern > 0.0;
        let square = stroke.cap() == pdf::LineCap::Square;
        let mut out = Written::default();
        let mut others = Vec::new();
        for figure in figures(path) {
            let ends = dashed || figure.1.last() != Some(&Segment::Close);
            // The corner of a square end is this much farther from the line's end.
            let room = if square && ends {
                half * std::f64::consts::SQRT_2
            } else {
                half
            };
            let line = Line {
                half,
                pointed: half > 0.0 && stroke.join() == pdf::LineJoin::Miter,
                dashed,
                edges: self.edges.widened(room),
            };
            if self.holds(&line.edges, figure) {
                self.write_whole(figure, &mut out);
                continue;
            }
            for piece in self.pieces(figure, &line)? {
                let phase = if dashed { piece.before % pattern } else { 0.0 };
                if phase == 0.0 {
                    self.spend(1)?;
                    out.piece(&piece);
                    continue;
                }
                self.spend(PATH_COST + both.len() + 1)?;
                let mut own = Written::default();
                own.piece(&piece);
                // Only a pattern longer than a PDF is wide starts later than a PDF can say.
                let phase = Pt(phase.min(PDF_LIMIT));
                let stroke = stroke.clone().with_dash(&both, phase);
                others.extend(own.path.map(|path| (path, stroke)));
            }
        }
        let first = out.path.map(|path| (path, stroke));
        Ok(first.into_iter().chain(others).collect())
    }

    /// `point` of the picture on the page.
    fn at(&self, point: metafile::Point) -> At {
        let (x, y) = self.place.of(point);
        (x.clamp(-FAR, FAR), y.clamp(-FAR, FAR))
    }

    /// Whether all points of a figure, those that bend its curves too, are within `edges`.
    fn holds(&self, edges: &Edges, (start, segments): Figure<'_>) -> bool {
        let holds = |point: metafile::Point| edges.holds(self.place.of(point));
        holds(start)
            && segments.iter().all(|segment| match *segment {
                Segment::Move(to) | Segment::Line(to) => holds(to),
                Segment::Curve(a, b, to) => holds(a) && holds(b) && holds(to),
                _ => true,
            })
    }

    /// A figure as the picture has it.
    fn write_whole(&self, (start, segments): Figure<'_>, out: &mut Written) {
        let of = |point| self.place.of(point);
        out.start(of(start));
        for segment in segments {
            match *segment {
                Segment::Line(to) => out.node(&Node::straight(of(to))),
                Segment::Curve(a, b, to) => out.node(&Node {
                    curve: Some((of(a), of(b))),
                    to: of(to),
                }),
                Segment::Close => out.close(),
                _ => {}
            }
        }
    }

    /// The outline of a figure to fill, which starts with a straight way from its end. Its
    /// curves are those that show wholly.
    fn outline(&mut self, (start, segments): Figure<'_>) -> Result<Vec<Node>, TooMany> {
        let edges = self.edges;
        let mut from = self.at(start);
        let mut outline = vec![Node::straight(from)];
        for segment in segments {
            let (a, b, to) = match *segment {
                Segment::Line(to) => {
                    from = self.at(to);
                    outline.push(Node::straight(from));
                    continue;
                }
                Segment::Curve(a, b, to) => (a, b, to),
                _ => continue,
            };
            let [a, b, to] = [a, b, to].map(|point| self.at(point));
            let points = [from, a, b, to];
            if points.iter().all(|&point| edges.holds(point)) {
                let curve = Some((a, b));
                outline.push(Node { curve, to });
            } else {
                // A part that is past an edge may go straight: it stays past it.
                self.split(points, &edges, 0.0, HALVINGS, &mut |[.., to], _| {
                    outline.push(Node::straight(to));
                })?;
            }
            from = to;
        }
        Ok(outline)
    }

    /// Halves a curve until each part is straight, for a line of twice `half` in width too, or
    /// past an edge, and gives `part` each with whether it is past one.
    fn split(
        &mut self,
        points: [At; 4],
        edges: &Edges,
        half: f64,
        halvings: u32,
        part: &mut dyn FnMut([At; 4], bool),
    ) -> Result<(), TooMany> {
        let hidden = edges.miss(&points);
        if hidden || halvings == 0 || flat(&points, half) {
            part(points, hidden);
            return Ok(());
        }
        self.spend(1)?;
        let (first, second) = halves(points);
        self.split(first, edges, half, halvings - 1, part)?;
        self.split(second, edges, half, halvings - 1, part)
    }

    /// How long a curve is.
    fn length(&mut self, points: [At; 4], halvings: u32) -> Result<f64, TooMany> {
        let [p, q, r, s] = points;
        let (least, most) = (
            distance(p, s),
            distance(p, q) + distance(q, r) + distance(r, s),
        );
        // Between the two, and in their middle for a part that bends little: off by about a
        // twentieth of the square of what is between them in lengths of the part, a thousandth
        // of a point here, or less than the rounding of a very long one.
        let (middle, between) = ((least + most) / 2.0, most - least);
        if between * between <= FLAT * middle || between <= 1e-5 * middle || halvings == 0 {
            return Ok(middle);
        }
        self.spend(1)?;
        let (first, second) = halves(points);
        Ok(self.length(first, halvings - 1)? + self.length(second, halvings - 1)?)
    }

    /// The stretches of a figure of a line, without those that go nowhere, and whether they end
    /// where they start by a line that closes the figure.
    fn runs(
        &mut self,
        (start, segments): Figure<'_>,
        line: &Line,
    ) -> Result<(Vec<Run>, bool), TooMany> {
        let edges = line.edges;
        let start = self.at(start);
        let (mut runs, mut from, mut closed) = (Vec::new(), start, false);
        for segment in segments {
            let mut corner = true;
            let mut add = |points: [At; 4], kind, length| {
                let [from, rest @ ..] = points;
                if rest.iter().any(|&point| point != from) {
                    let corner = std::mem::take(&mut corner);
                    runs.push(Run {
                        points,
                        kind,
                        corner,
                        length,
                    });
                }
            };
            let mut straight = |from, to| {
                add([from, from, to, to], Kind::Straight, distance(from, to));
                to
            };
            let points = match *segment {
                Segment::Line(to) => {
                    from = straight(from, self.at(to));
                    continue;
                }
                Segment::Close => {
                    from = straight(from, start);
                    closed = true;
                    continue;
                }
                Segment::Curve(a, b, to) => {
                    let [a, b, to] = [a, b, to].map(|point| self.at(point));
                    [from, a, b, to]
                }
                _ => continue,
            };
            [.., from] = points;
            let mut parts = Vec::new();
            if points.iter().all(|&point| edges.holds(point)) {
                parts.push((points, Kind::Curve));
            } else {
                self.split(points, &edges, line.half, HALVINGS, &mut |part, hidden| {
                    parts.push((part, if hidden { Kind::Hidden } else { Kind::Straight }));
                })?;
            }
            let last_part = parts.len().saturating_sub(1);
            for (index, (points, kind)) in parts.into_iter().enumerate() {
                let [first, a, b, last] = points;
                let ends = (index == 0, index == last_part);
                if kind == Kind::Straight && line.pointed && (ends.0 || ends.1) {
                    // At a corner the line keeps the way of the curve, on which its next point
                    // that bends it is: of the tip a small turn would make another.
                    let (from_first, to_last) = (a != first, b != last);
                    let next = if from_first { a } else { b };
                    let before = if to_last { b } else { a };
                    let bends = from_first || to_last;
                    let mut from = first;
                    let by = [(ends.0 && bends, next), (ends.1 && bends, before)];
                    let by = by.into_iter().filter(|(there, _)| *there).map(|(_, by)| by);
                    for to in by.chain([last]) {
                        add([from, from, to, to], kind, distance(from, to));
                        from = to;
                    }
                    continue;
                }
                let length = if line.dashed {
                    self.length(points, HALVINGS)?
                } else {
                    0.0
                };
                let points = if kind == Kind::Straight {
                    [first, first, last, last]
                } else {
                    points
                };
                add(points, kind, length);
            }
        }
        Ok((runs, closed))
    }

    /// What is left of a figure of a line.
    fn pieces(&mut self, figure: Figure<'_>, line: &Line) -> Result<Vec<Piece>, TooMany> {
        let (runs, closed) = self.runs(figure, line)?;
        let around = |run: Option<&Run>, next: Option<&Run>| {
            run.zip(next)
                .is_some_and(|(run, next)| self.tip_shows(run, next, line))
        };
        let mut pieces: Vec<Piece> = Vec::new();
        // Whether the last piece goes on where the next run starts, and whether the tip of the
        // corner there shows.
        let mut goes_on = false;
        let mut tip = closed && around(runs.last(), runs.first());
        let mut from_start = false;
        let mut before = 0.0;
        for (index, run) in runs.iter().enumerate() {
            let next = runs
                .get(index + 1)
                .or_else(|| runs.first().filter(|_| closed));
            let next_tip = around(Some(run), next);
            let mut on = std::mem::take(&mut goes_on);
            run.shown(line, tip, next_tip, |(share, along, at), end| {
                let first = share == 0.0;
                if !(first && std::mem::take(&mut on)) {
                    from_start |= first && index == 0;
                    pieces.push(Piece {
                        start: at,
                        nodes: Vec::new(),
                        closed: false,
                        before: before + along,
                    });
                }
                if let Some(piece) = pieces.last_mut() {
                    let [_, a, b, to] = run.points;
                    piece.nodes.push(if run.kind == Kind::Curve {
                        let curve = Some((a, b));
                        Node { curve, to }
                    } else {
                        Node::straight(end.2)
                    });
                }
                goes_on = end.0 == 1.0;
            });
            before += run.length;
            tip = next_tip;
        }
        // The last piece ends where the figure starts, and so where the first piece starts.
        if closed && goes_on && from_start {
            if let [only] = pieces.as_mut_slice() {
                only.closed = true;
                // The way back to the start is what closing it draws.
                let back = |node: &Node| node.curve.is_none() && node.to == only.start;
                if only.nodes.last().is_some_and(back) {
                    only.nodes.pop();
                }
            } else if !line.dashed {
                // The dashes start anew at the start of a figure, and so does their piece.
                if let Some(mut last) = pieces.pop() {
                    if let Some(first) = pieces.first_mut() {
                        last.nodes.append(&mut first.nodes);
                        *first = last;
                    }
                }
            }
        }
        Ok(pieces)
    }

    /// Whether the corner between `run` and `next`, which is no part of what `line` leaves of
    /// them, comes to a point that shows.
    fn tip_shows(&self, run: &Run, next: &Run, line: &Line) -> bool {
        let [corner, ..] = next.points;
        let reach = MITER_LIMIT * line.half;
        if !line.pointed
            || !next.corner
            || line.edges.inside(corner)
            || !self.edges.widened(reach).inside(corner)
            // The short piece must be within what a PDF holds.
            || corner.0.abs().max(corner.1.abs()) + line.half > PDF_LIMIT
        {
            return false;
        }
        let (come, go) = (
            towards(run.arrives_from(), corner),
            towards(corner, next.leaves_to()),
        );
        // Half the turn the line makes there: the tip is this much farther out than half the
        // width, and the corner is cut off when that is too far.
        let cos = ((1.0 + dot(come, go)) / 2.0).max(0.0).sqrt();
        let out = (come.0 - go.0, come.1 - go.1);
        let turn = out.0.hypot(out.1);
        if cos * MITER_LIMIT < 1.0 || turn < 1e-9 {
            return false;
        }
        let beside = |along: At| {
            let normal = (-along.1, along.0);
            let sign = if dot(normal, out) < 0.0 { -1.0 } else { 1.0 };
            (sign * normal.0, sign * normal.1)
        };
        let (one, other) = (beside(come), beside(go));
        let from_corner = |way: At, far: f64| (corner.0 + way.0 * far, corner.1 + way.1 * far);
        let point = [
            corner,
            from_corner(one, line.half),
            from_corner(out, line.half / cos / turn),
            from_corner(other, line.half),
        ];
        let (least, most) = (self.edges.least, self.edges.most);
        let shown = [least, most, (least.0, most.1), (most.0, least.1)];
        // Two boxes with corners are apart when they are so along a side of one of them.
        let apart = |axis: At| {
            let along = |points: [At; 4]| {
                let along = points.map(|point| dot(point, axis));
                let least = along.into_iter().fold(f64::INFINITY, f64::min);
                (least, along.into_iter().fold(f64::NEG_INFINITY, f64::max))
            };
            let (a, b) = (along(point), along(shown));
            a.1 <= b.0 || b.1 <= a.0
        };
        let axes = [(1.0, 0.0), (0.0, 1.0), come, go, one, other];
        !axes.into_iter().any(apart)
    }
}

/// A figure of a path: where it starts, and its other segments.
type Figure<'s> = (metafile::Point, &'s [Segment]);

/// The figures of `path`, each of which starts with a point to start at.
fn figures(path: &metafile::Path) -> impl Iterator<Item = Figure<'_>> {
    let figures = path.segments().chunk_by(|segment, next| {
        !matches!(segment, Segment::Close) && !matches!(next, Segment::Move(_))
    });
    figures.filter_map(|figure| match figure {
        [Segment::Move(start), segments @ ..] => Some((*start, segments)),
        _ => None,
    })
}

fn distance(a: At, b: At) -> f64 {
    (b.0 - a.0).hypot(b.1 - a.1)
}

fn dot(a: At, b: At) -> f64 {
    a.0 * b.0 + a.1 * b.1
}

/// The way from `a` to `b`, one long.
fn towards(a: At, b: At) -> At {
    let length = distance(a, b);
    ((b.0 - a.0) / length, (b.1 - a.1) / length)
}

/// The two halves of a curve.
fn halves([p, q, r, s]: [At; 4]) -> ([At; 4], [At; 4]) {
    let middle = |a: At, b: At| (a.0 / 2.0 + b.0 / 2.0, a.1 / 2.0 + b.1 / 2.0);
    let (pq, qr, rs) = (middle(p, q), middle(q, r), middle(r, s));
    let (first, second) = (middle(pq, qr), middle(qr, rs));
    let half = middle(first, second);
    ([p, pq, first, half], [half, second, rs, s])
}

/// Whether nobody can tell a curve from the straight line between its ends, nor the edge of a
/// line of twice `half` in width along it.
fn flat(&[p, q, r, s]: &[At; 4], half: f64) -> bool {
    let bend = |a: At, b: At, c: At| (a.0 - 2.0 * b.0 + c.0).hypot(a.1 - 2.0 * b.1 + c.1);
    // The curve is at most an eighth of its greatest second derivative from the straight line.
    let off = 0.75 * bend(p, q, r).max(bend(q, r, s));
    // By the angle between two pieces the edge is off by half the width times an eighth of its
    // square, and the angle is about eight times `off` in lengths of the piece. At a point
    // where a curve turns back no piece is short enough for that.
    let turn = 8.0 * half * off * off <= FLAT * distance(p, s).powi(2);
    off <= FLAT && (turn || off <= FLAT / 32.0)
}

impl Node {
    fn straight(to: At) -> Self {
        Self { curve: None, to }
    }
}

impl Edges {
    fn of((x, y, width, height): Bounds) -> Self {
        Self {
            least: (x.0, y.0),
            most: (x.0 + width.0, y.0 + height.0),
        }
    }

    /// The box with every edge `by` farther out.
    fn widened(self, by: f64) -> Self {
        Self {
            least: (self.least.0 - by, self.least.1 - by),
            most: (self.most.0 + by, self.most.1 + by),
        }
    }

    /// Whether `point` is in the box or, but for rounding, on an edge.
    fn holds(&self, (x, y): At) -> bool {
        x >= self.least.0 - ROUNDING
            && x <= self.most.0 + ROUNDING
            && y >= self.least.1 - ROUNDING
            && y <= self.most.1 + ROUNDING
    }

    /// Whether `point` is in the box and on none of its edges.
    fn inside(&self, (x, y): At) -> bool {
        x > self.least.0 && x < self.most.0 && y > self.least.1 && y < self.most.1
    }

    fn nearest(&self, (x, y): At) -> At {
        (
            x.max(self.least.0).min(self.most.0),
            y.max(self.least.1).min(self.most.1),
        )
    }

    /// Whether all `points` are past the same edge, and so what is between them.
    fn miss(&self, points: &[At; 4]) -> bool {
        points.iter().all(|point| point.0 <= self.least.0)
            || points.iter().all(|point| point.0 >= self.most.0)
            || points.iter().all(|point| point.1 <= self.least.1)
            || points.iter().all(|point| point.1 >= self.most.1)
    }

    fn sides(&self) -> [Side; 4] {
        let side = |upright, at, sign| Side { upright, at, sign };
        [
            side(true, self.least.0, -1.0),
            side(true, self.most.0, 1.0),
            side(false, self.least.1, -1.0),
            side(false, self.most.1, 1.0),
        ]
    }

    /// The shares of the straight way from `a` to `b` between which it is in the box; `None`
    /// when no length of it is (Liang and Barsky).
    fn stretch(&self, a: At, b: At) -> Option<(f64, f64)> {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let (mut start, mut end) = (0.0_f64, 1.0_f64);
        for (towards, room) in [
            (-dx, a.0 - self.least.0),
            (dx, self.most.0 - a.0),
            (-dy, a.1 - self.least.1),
            (dy, self.most.1 - a.1),
        ] {
            if towards == 0.0 {
                if room < 0.0 {
                    return None;
                }
            } else if towards < 0.0 {
                start = start.max(room / towards);
            } else {
                end = end.min(room / towards);
            }
        }
        (start < end).then_some((start, end))
    }
}

impl Side {
    /// A point by how far it is across the edge's line and along it.
    fn turned(&self, (x, y): At) -> (f64, f64) {
        if self.upright { (x, y) } else { (y, x) }
    }

    /// Whether `point` is past the edge or on it.
    fn past(&self, point: At) -> bool {
        self.sign * (self.turned(point).0 - self.at) >= 0.0
    }

    /// Where the way from `a` to `b` crosses the edge.
    fn crossing(&self, a: At, b: At) -> At {
        let (a, b) = (self.turned(a), self.turned(b));
        let share = (self.at - a.0) / (b.0 - a.0);
        self.turned((self.at, a.1 + share * (b.1 - a.1)))
    }

    /// What the edge leaves of closed `outlines`. The path winds around every point inside as
    /// often as before; with `parity`, as often but for an even number.
    ///
    /// As Sutherland and Hodgman do it, the outlines go along the edge where they went past it.
    /// But they are joined there anew, whichever outline they were part of, so that they go
    /// along no more of the edge than what is filled there: two that go there and back over the
    /// same part of it enclose nothing, but a viewer draws the thinnest area as a line.
    fn keep(&self, outlines: Vec<Vec<Node>>, parity: bool) -> Vec<Vec<Node>> {
        let (mut kept, mut chains) = (Vec::new(), Vec::new());
        for outline in outlines {
            let Some(first) = outline.iter().position(|node| self.past(node.to)) else {
                kept.push(outline);
                continue;
            };
            let (end, start) = outline.split_at(first + 1);
            let Some(mut from) = end.last().map(|node| node.to) else {
                continue;
            };
            let mut chain = Vec::new();
            for node in start.iter().chain(end) {
                let (was_past, is_past) = (self.past(from), self.past(node.to));
                // A curve is wholly inside, and at most ends on the edge.
                let curved = node.curve.is_some();
                if curved || !(was_past && is_past) {
                    if was_past {
                        let start = if curved {
                            from
                        } else {
                            self.crossing(from, node.to)
                        };
                        chain.push(Node::straight(start));
                    }
                    chain.push(if is_past && !curved {
                        Node::straight(self.crossing(from, node.to))
                    } else {
                        *node
                    });
                    if is_past {
                        chains.push(std::mem::take(&mut chain));
                    }
                }
                from = node.to;
            }
        }
        self.join(chains, parity, &mut kept);
        kept
    }

    /// Joins `chains`, whose ends are on the edge, along it into closed outlines.
    fn join(&self, mut chains: Vec<Vec<Node>>, parity: bool, outlines: &mut Vec<Vec<Node>>) {
        // The start of chain n is end 2n, its end 2n + 1.
        let mut ends = Vec::with_capacity(2 * chains.len());
        for (index, chain) in chains.iter().enumerate() {
            let along = |node: Option<&Node>| node.map_or(0.0, |node| self.turned(node.to).1);
            ends.push((along(chain.first()), 2 * index));
            ends.push((along(chain.last()), 2 * index + 1));
        }
        ends.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        // Along the edge, each end is joined to the last one that is not yet: one of the other
        // kind, so that the outlines keep their direction, where that counts.
        let mut joined = vec![0; ends.len()];
        let mut waiting: Vec<usize> = Vec::new();
        for (_, end) in ends {
            let fits = |other: &usize| parity || (*other ^ end) & 1 == 1;
            let Some(other) = waiting.last().copied().filter(fits) else {
                waiting.push(end);
                continue;
            };
            waiting.pop();
            for (one, other) in [(end, other), (other, end)] {
                if let Some(joined) = joined.get_mut(one) {
                    *joined = other;
                }
            }
        }
        for index in 0..chains.len() {
            let (mut outline, mut end) = (Vec::new(), 2 * index);
            while let Some(chain) = chains.get_mut(end / 2).filter(|chain| !chain.is_empty()) {
                let chain = std::mem::take(chain);
                if end % 2 == 0 {
                    outline.extend(chain);
                } else {
                    outline.extend(reversed(&chain));
                }
                end = joined.get(end ^ 1).copied().unwrap_or_default();
            }
            if !outline.is_empty() {
                outlines.push(outline);
            }
        }
    }
}

/// `chain` from its end to its start.
fn reversed(chain: &[Node]) -> impl Iterator<Item = Node> {
    let ways = chain.iter().rev().map(|node| node.curve);
    let ways = std::iter::once(None).chain(ways.map(|curve| curve.map(|(a, b)| (b, a))));
    let points = chain.iter().rev().map(|node| node.to);
    ways.zip(points).map(|(curve, to)| Node { curve, to })
}

impl Run {
    /// The point it goes to at its start.
    fn leaves_to(&self) -> At {
        let [from, rest @ ..] = self.points;
        rest.into_iter()
            .find(|&point| point != from)
            .unwrap_or(from)
    }

    /// The point it comes from at its end.
    fn arrives_from(&self) -> At {
        let [rest @ .., to] = self.points;
        let mut back = rest.into_iter().rev();
        back.find(|&point| point != to).unwrap_or(to)
    }

    /// Gives `piece` where each part of it that `line` leaves starts and ends: what is within the
    /// line's edges, or a short piece at each end where the tip of the corner shows. Never both:
    /// towards an edge to which one of its two lines goes, a corner's tip is no farther than half
    /// the width from it, so that it does not show past an edge that the line comes in by.
    fn shown(&self, line: &Line, tip: bool, next_tip: bool, mut piece: impl FnMut(Stop, Stop)) {
        let [from, .., to] = self.points;
        let (start, end) = ((0.0, 0.0, from), (1.0, self.length, to));
        if self.kind == Kind::Curve {
            return piece(start, end);
        }
        let straight = self.kind == Kind::Straight;
        // The way from an end to a point towards the other one, half the line's width long. That
        // of a curve goes straight on, and is no share of it.
        let short = |from: At, to: At| {
            let (length, way) = (distance(from, to), towards(from, to));
            let far = line.half.min(length);
            let share = if straight { far / length } else { 0.25 };
            (share, far, (from.0 + far * way.0, from.1 + far * way.1))
        };
        if tip {
            piece(start, short(from, self.leaves_to()));
        }
        if let Some((first, last)) = line.edges.stretch(from, to) {
            let stop = |share: f64| {
                let at = (
                    from.0 + share * (to.0 - from.0),
                    from.1 + share * (to.1 - from.1),
                );
                (share, share * self.length, line.edges.nearest(at))
            };
            piece(
                if first == 0.0 { start } else { stop(first) },
                if last == 1.0 { end } else { stop(last) },
            );
        }
        if next_tip {
            let (share, far, at) = short(to, self.arrives_from());
            piece((1.0 - share, (self.length - far).max(0.0), at), end);
        }
    }
}

/// A path being written.
#[derive(Default)]
struct Written {
    path: Option<pdf::GraphicsPath>,
}

impl Written {
    fn start(&mut self, (x, y): At) {
        match &mut self.path {
            Some(path) => {
                path.move_to(Pt(x), Pt(y));
            }
            none => *none = Some(pdf::GraphicsPath::new(Pt(x), Pt(y))),
        }
    }

    fn node(&mut self, node: &Node) {
        let Some(path) = &mut self.path else { return };
        let (x, y) = (Pt(node.to.0), Pt(node.to.1));
        match node.curve {
            Some((a, b)) => path.curve_to(Pt(a.0), Pt(a.1), Pt(b.0), Pt(b.1), x, y),
            None => path.line_to(x, y),
        };
    }

    fn close(&mut self) {
        if let Some(path) = &mut self.path {
            path.close();
        }
    }

    /// The closed `outline`, without the steps that go nowhere, such as the one from the end of a
    /// figure to its start where they are the same: poppler draws all edges of a shape that has
    /// one a little darker or lighter.
    fn outline(&mut self, outline: &[Node]) {
        let Some((first, rest)) = outline.split_first() else {
            return;
        };
        let mut from = first.to;
        self.start(from);
        for node in rest {
            if node.curve.is_some() || node.to != from {
                self.node(node);
            }
            from = node.to;
        }
        self.close();
    }

    fn piece(&mut self, piece: &Piece) {
        self.start(piece.start);
        piece.nodes.iter().for_each(|node| self.node(node));
        if piece.closed {
            self.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{bounds, drawn, ids};
    use super::super::{MAX_COST, Metafiles, too_many};
    use super::*;
    use crate::testing::emf;

    /// The records of an EMF file.
    type Records = Vec<(u32, Vec<i32>)>;

    /// How a picture draws a path: filled by the even-odd rule or by the other one, or as a line
    /// with the pen 1.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum How {
        EvenOdd,
        Nonzero,
        Line,
    }

    /// The figures of `path`, written as a PDF writes them: `m` and `l` after a point, `c` after
    /// three and `h` to close a figure.
    fn figures_of(path: &str) -> Records {
        let mut records = Records::new();
        let mut numbers = Vec::new();
        for word in path.split_whitespace() {
            let kind = match word {
                "m" => 27,
                "l" => 54,
                "c" => {
                    numbers.splice(0..0, [0, 0, 0, 0, 3]);
                    5
                }
                "h" => 61,
                number => {
                    numbers.push(number.parse().expect("a number"));
                    continue;
                }
            };
            records.push((kind, std::mem::take(&mut numbers)));
        }
        records
    }

    /// The records that draw `path`.
    fn path_of(path: &str, how: How) -> Records {
        let mut records = vec![(59, vec![])];
        records.extend(figures_of(path));
        records.push((60, vec![]));
        match how {
            How::EvenOdd => records.extend([(19, vec![1]), (62, vec![0; 4])]),
            How::Nonzero => records.extend([(19, vec![2]), (62, vec![0; 4])]),
            How::Line => records.push((64, vec![0; 4])),
        }
        records
    }

    const SOLID: i32 = 0x1_0000;
    const DASHED: i32 = 0x1_0007;
    const SQUARE: i32 = 0x100;
    const FLAT_ENDS: i32 = 0x200;
    const POINTED: i32 = 0x2000;

    /// Creates and selects the pen 1.
    fn pen(style: i32, width: i32, dashes: &[i32]) -> Records {
        let mut pen = vec![1, 0, 0, 0, 0, style, width, 0, 0, 0, dashes.len() as i32];
        pen.extend(dashes);
        vec![(95, pen), (37, vec![1])]
    }

    /// The part of a picture of 100 by 100 units that shows in these tests, in a frame that
    /// makes a unit a point: 20 to 80 from its left, and 30 to 70 from its bottom.
    const SHOWN: (f64, f64, f64, f64) = (20.0, 30.0, 60.0, 40.0);

    /// What `records` draw where `shown` shows, without the clip of the frame, and what the
    /// report says. The points of a picture are measured from its top: the numbers of the tests
    /// are, those of what is drawn are not.
    fn shown(
        records: &Records,
        whole: Bounds,
        shown: (f64, f64, f64, f64),
    ) -> (Vec<String>, Vec<String>) {
        let records: Vec<(u32, &[i32])> = records.iter().map(|(k, n)| (*k, &n[..])).collect();
        let file = emf(100, 100, &records);
        let visible = bounds(shown.0, shown.1, shown.2, shown.3);
        let [id] = ids();
        let (lines, notes) = drawn(&mut Metafiles::default(), id, &file, whole, visible);
        let mut lines = lines.unwrap_or_else(|| panic!("a drawing: {notes:?}"));
        lines.remove(0);
        lines.pop();
        (lines, notes)
    }

    /// What is left of `path`, drawn so, in [`SHOWN`].
    fn left(path: &str, how: How) -> Vec<String> {
        let (lines, notes) = shown(&path_of(path, how), bounds(0.0, 0.0, 100.0, 100.0), SHOWN);
        assert_eq!(notes, [""; 0]);
        lines
    }

    /// What is left of `path` as a line of this pen in [`SHOWN`].
    fn line(style: i32, width: i32, dashes: &[i32], path: &str) -> Vec<String> {
        let mut records = pen(style, width, dashes);
        records.extend(path_of(path, How::Line));
        let (lines, notes) = shown(&records, bounds(0.0, 0.0, 100.0, 100.0), SHOWN);
        assert_eq!(notes, [""; 0]);
        lines
    }

    #[test]
    fn the_hidden_part_of_a_chart_s_line_is_not_in_the_pdf() {
        // #978: a picture of 2000 by 1000 units of which the left half shows, 100 pt wide from
        // 72 on, with a line whose last two points are hidden, and one that is hidden wholly.
        let mut wmf = Vec::new();
        for record in [
            &[1_i16, 9, 0x300, 40, 0, 1, 10, 0, 0][..],
            &[5, 0, 0x020C, 1000, 2000],
            &[
                12,
                0,
                0x0325,
                4,
                200,
                900,
                1200,
                500,
                1200 + 634,
                321,
                2377,
                111,
            ],
            &[8, 0, 0x0325, 2, 1100, 100, 1900, 900],
            &[3, 0, 0],
        ] {
            wmf.extend(record.iter().flat_map(|word| word.to_le_bytes()));
        }
        let (whole, frame) = (
            bounds(72.0, 620.0, 200.0, 100.0),
            bounds(72.0, 620.0, 100.0, 100.0),
        );
        let [id] = ids();
        let (lines, notes) = drawn(&mut Metafiles::default(), id, &wmf, whole, frame);
        assert_eq!(notes, [""; 0]);
        let lines = lines.expect("a drawing");
        assert_eq!(lines.len(), 3, "{lines:?}");
        let (figures, _) = parsed(&lines[1]);
        let points = &figures[0].0;
        assert_eq!(points[0], (92.0, 630.0));
        // The first point past the edge is 20 pt past it: only the way to it is there.
        let last = points[points.len() - 1];
        assert!(last.0 > 172.0 && last.0 < 172.1, "{lines:?}");
    }

    #[test]
    fn a_fill_ends_at_the_edges_of_what_shows() {
        let whole = "80 70 m 80 30 l 20 30 l 20 70 l h";
        for (path, even_odd, nonzero) in [
            // A corner of it shows, all but a corner, a box around all and one beside it.
            (
                "10 50 m 50 40 l 50 60 l h",
                "20 52.5 m 50 60 l 50 40 l 20 47.5 l h",
                None,
            ),
            ("0 0 m 100 0 l 100 100 l 0 100 l h", whole, None),
            ("0 0 m 100 0 l 100 25 l 0 25 l h", "", None),
            // Around a corner of what shows, but not over it.
            (
                "85 10 m 95 10 l 95 90 l 10 90 l 10 80 l 85 80 l h",
                "",
                None,
            ),
            // The edge through a hole, which is one by both rules, or by the even-odd rule
            // alone. The edge is not gone along where the hole is.
            (
                "60 40 m 100 40 l 100 60 l 60 60 l h 70 45 m 70 55 l 90 55 l 90 45 l h",
                "80 40 m 60 40 l 60 60 l 80 60 l 80 55 l 70 55 l 70 45 l 80 45 l h",
                None,
            ),
            (
                "60 40 m 100 40 l 100 60 l 60 60 l h 70 45 m 90 45 l 90 55 l 70 55 l h",
                "80 40 m 60 40 l 60 60 l 80 60 l 80 55 l 70 55 l 70 45 l 80 45 l h",
                Some("80 40 m 60 40 l 60 60 l 80 60 l h 80 45 m 70 45 l 70 55 l 80 55 l h"),
            ),
            // One that goes back to its start before it is closed: no step goes nowhere there.
            (
                "60 40 m 60 60 l 100 60 l 100 40 l 60 40 l h",
                "80 60 m 60 60 l 60 40 l 80 40 l h",
                None,
            ),
            // The points that bend a curve change places where the hole is gone around the other
            // way.
            (
                "60 40 m 100 40 l 100 60 l 60 60 l h 90 45 m 90 55 l 75 55 l 65 55 70 50 75 45 c h",
                "80 40 m 60 40 l 60 60 l 80 60 l 80 55 l 75 55 l 70 50 65 45 75 45 c 80 45 l h",
                Some(
                    "80 40 m 60 40 l 60 60 l 80 60 l h \
                     80 45 m 75 45 l 65 45 70 50 75 55 c 80 55 l h",
                ),
            ),
            // Two teeth of a comb whose back is hidden: nothing joins them.
            (
                "90 35 m 60 40 l 90 45 l 60 50 l 90 55 l h",
                "80 63.3333 m 60 60 l 80 56.6667 l h 80 53.3333 m 60 50 l 80 46.6667 l h",
                None,
            ),
            // An edge of it on an edge of what shows, and one that goes on past a corner.
            (
                "50 40 m 80 40 l 80 80 l 50 80 l h",
                "50 30 m 50 60 l 80 60 l 80 30 l h",
                None,
            ),
            // Beside what shows with an edge on its edge.
            ("80 40 m 90 40 l 90 60 l 80 60 l h", "", None),
            // An open figure is filled as if it were closed.
            (
                "50 50 m 100 50 l 100 60 l",
                "80 44 m 50 50 l 80 50 l h",
                None,
            ),
        ] {
            let fill = |rule: &str, path: &str| {
                if path.is_empty() {
                    Vec::new()
                } else {
                    vec![format!("fill {rule} {path}")]
                }
            };
            assert_eq!(
                left(path, How::EvenOdd),
                fill("EvenOdd", even_odd),
                "{path}"
            );
            let nonzero = nonzero.unwrap_or(even_odd);
            assert_eq!(left(path, How::Nonzero), fill("Nonzero", nonzero), "{path}");
        }
        // What is not cut stays as it is, an open figure open, beside one that is cut or not.
        let open = "30 60 m 50 60 l 50 40 l";
        assert_eq!(
            left("30 40 m 50 40 l 50 60 l", How::EvenOdd),
            [format!("fill EvenOdd {open}")]
        );
    }

    #[test]
    fn a_curve_that_is_cut_leaves_only_pieces_that_show() {
        // One inside with the points that bend it stays, whatever becomes of the rest.
        let inside = "30 40 m 40 40 75 60 60 40 c 100 40 l";
        assert_eq!(
            left(inside, How::EvenOdd),
            ["fill EvenOdd 80 60 m 30 60 l 40 60 75 40 60 60 c 80 60 l h"]
        );
        let ends = "stroke 2 [] Round Round 30 60 m 40 60 75 40 60 60 c 81 60 l";
        assert_eq!(line(SOLID, 2, &[], inside), [ends]);
        for (path, whole) in [
            // One that goes out at the top and comes back, and one of which only a point that
            // bends it is outside: all of it is there, in pieces.
            ("30 40 m 30 0 80 60 60 40 c", false),
            ("30 40 m 30 20 50 40 60 40 c", true),
        ] {
            let start = curve([(30.0, 60.0), (30.0, 100.0), (80.0, 40.0), (60.0, 60.0)]);
            let shape = if whole {
                curve([(30.0, 60.0), (30.0, 80.0), (50.0, 60.0), (60.0, 60.0)])
            } else {
                start
            };
            for (lines, room) in [
                (left(path, How::Nonzero), 0.0),
                (line(SOLID, 2, &[], path), 1.0),
                // A thick line takes more pieces, for its outer edge.
                (line(SOLID, 16, &[], path), 8.0),
            ] {
                assert_eq!(lines.len(), 1, "{path}");
                assert!(!lines[0].contains(" c"), "{lines:?}");
                let (figures, _) = parsed(&lines[0]);
                assert_eq!(figures.len(), if whole || room != 1.0 { 1 } else { 2 });
                let points: Vec<At> = figures.iter().flat_map(|figure| figure.0.clone()).collect();
                assert!(points.len() > 12 && points.len() < 200, "{lines:?}");
                let farthest = points.iter().map(|point| point.1).fold(0.0, f64::max);
                assert!(farthest <= 70.0 + room, "{lines:?}");
                // Each piece is on the curve, but for the way along the edge.
                let on_edge = |point: At| (point.1 - 70.0 - room).abs() < 1e-3;
                for &point in points.iter().filter(|&&point| !on_edge(point)) {
                    assert!(near(&shape, point) < 0.01, "{path} {point:?}");
                }
                for &point in shape.iter().filter(|point| point.1 < 70.0 + room) {
                    assert!(near(&points, point) < 0.03, "{path} {point:?}");
                }
            }
        }
        // The outer edge of a line of 30 pt around a tight bend has no corners to see: they are
        // what the turn between two pieces makes them.
        let thick = line(SOLID, 30, &[], "30 10 m 55 22 25 22 50 10 c");
        let points = parsed(&thick[0]).0.remove(0).0;
        assert!(points.len() > 20, "{thick:?}");
        for turn in points.windows(3) {
            let turn = dot(towards(turn[0], turn[1]), towards(turn[1], turn[2]));
            assert!(15.0 * (1.0 - turn) / 4.0 < 0.03, "{turn}: {thick:?}");
        }
        // One wholly past the edge.
        let outside = "0 10 m 30 25 60 25 90 10 c";
        assert_eq!(left(outside, How::Nonzero), [""; 0]);
        assert_eq!(line(SOLID, 2, &[], outside), [""; 0]);
    }

    #[test]
    fn a_line_ends_half_its_width_past_the_edge() {
        let across = "0 50 m 100 50 l";
        for (style, width, ends) in [
            (SOLID, 1, "stroke 1 [] Round Round 19.5 50 m 80.5 50 l"),
            (
                SOLID | FLAT_ENDS | POINTED,
                20,
                "stroke 20 [] Butt Miter 10 50 m 90 50 l",
            ),
            // The corners of a square end are farther from the end of the line.
            (
                SOLID | SQUARE,
                10,
                "stroke 10 [] Square Round 12.9289 50 m 87.0711 50 l",
            ),
        ] {
            assert_eq!(line(style, width, &[], across), [ends]);
        }
        // Lines that run beside what shows, by less than half their width and by more.
        for (x, shown) in [(16, true), (14, false), (5, false)] {
            let upright = format!("{x} 0 m {x} 100 l");
            let lines = line(SOLID | POINTED | FLAT_ENDS, 10, &[], &upright);
            assert_eq!(lines.is_empty(), !shown, "{x}: {lines:?}");
        }
        // A line without a width ends at the edge, and shows nothing beside it.
        let place = Place {
            whole: bounds(0.0, 0.0, 100.0, 100.0),
            left: 0.0,
            top: 100.0,
            across: 1.0,
            down: 1.0,
        };
        let (path, beside) = (path_in(across), path_in("0 20 m 100 20 l"));
        let mut cutter = Cutter::new(&place, bounds(20.0, 30.0, 60.0, 40.0), 100);
        let thinnest = pdf::Stroke::new(Pt(0.0), officewright_core::Color::BLACK);
        let mut stroke = |path| cutter.stroke(path, thinnest.clone()).expect("room");
        let mut expected = pdf::GraphicsPath::new(Pt(20.0), Pt(50.0));
        expected.line_to(Pt(80.0), Pt(50.0));
        assert_eq!(stroke(&path), [(expected, thinnest.clone())]);
        assert_eq!(stroke(&beside), []);

        // A square end whose corner alone shows, and the same point where the line has no end.
        let end = "85 50 m 105 30 l";
        let kept = "stroke 8 [] Square Round 85 50 m 85.6569 50.6569 l";
        assert_eq!(line(SOLID | SQUARE, 8, &[], end), [kept]);
        assert_eq!(line(SOLID, 8, &[], end), [""; 0]);
        let closed = "85 50 m 105 30 l 105 70 l h";
        assert_eq!(line(SOLID | SQUARE, 8, &[], closed), [""; 0]);
    }

    #[test]
    fn a_pointed_corner_past_the_edge_stays_only_where_its_tip_shows() {
        let pointed = SOLID | POINTED | FLAT_ENDS;
        // The corner is 8 pt past the edge, and its tip 16.8 pt before it.
        let corner = "120 40 m 88 50 l 120 60 l";
        let ends = "92.7724 51.4914 m 88 50 l 92.7724 48.5086 l";
        assert_eq!(
            line(pointed, 10, &[], corner),
            [format!("stroke 10 [] Butt Miter {ends}")]
        );
        // The dashes go on in the short piece: 28.5 pt after the start.
        let dashed = DASHED | POINTED | FLAT_ENDS;
        assert_eq!(
            line(dashed, 10, &[9, 1], corner),
            [format!("stroke 10 [9.0, 1.0] from 8.526 Butt Miter {ends}")]
        );
        // At the first point of a closed figure too, whether or not it ends there twice.
        let closed = "92.7724 48.5086 m 88 50 l 92.7724 51.4914 l";
        for path in [
            "88 50 m 120 40 l 120 60 l h",
            "88 50 m 120 40 l 120 60 l 88 50 l h",
        ] {
            assert_eq!(
                line(pointed, 10, &[], path),
                [format!("stroke 10 [] Butt Miter {closed}")]
            );
        }
        // A curve's corner points where its first and last points that differ say.
        let curved = "120 40 m 104 45 88 50 88 50 c 88 50 104 55 120 60 c";
        assert_eq!(
            line(pointed, 10, &[], curved),
            [format!("stroke 10 [] Butt Miter {ends}")]
        );
        for (style, path) in [
            // Corners that are rounded or cut off do not come to a point.
            (SOLID, corner),
            (SOLID | 0x1000 | FLAT_ENDS, corner),
            // The tip ends 3 pt past the edge, or points away.
            (pointed, "120 40 m 100 50 l 120 60 l"),
            (pointed, "130 0 m 88 50 l 130 0 l"),
            // Too pointed a corner is cut off, and a line that goes on straight has none.
            (pointed, "120 48 m 88 50 l 120 52 l"),
            (pointed, "88 0 m 88 50 l 88 100 l"),
            // The first corner of an open figure is none.
            (pointed, "88 50 m 120 40 l 120 60 l 88 50 l"),
        ] {
            assert_eq!(line(style, 10, &[], path), [""; 0], "{style:x} {path}");
        }
        // A tip that passes by a corner of what shows, and one that does not.
        assert_eq!(line(pointed, 8, &[], "-41 101 m 8 38 l -55 88 l"), [""; 0]);
        assert_eq!(line(pointed, 8, &[], "-41 107 m 8 44 l -55 94 l").len(), 1);
        // A corner farther out than half the width of a line that comes in there: only that line.
        assert_eq!(
            line(pointed, 10, &[], "120 40 m 86 50 l 70 55 l"),
            ["stroke 10 [] Butt Miter 85 49.6875 m 70 45 l"]
        );
        assert_eq!(
            line(pointed, 10, &[], "86 70 m 87 50 l 50 47 l"),
            ["stroke 10 [] Butt Miter 85 50.1622 m 50 53 l"]
        );
    }

    #[test]
    fn the_pieces_of_a_figure_keep_its_corners() {
        for (path, pieces) in [
            // An open line that goes out and comes back.
            (
                "30 50 m 90 50 l 90 40 l 40 40 l",
                "30 50 m 81 50 l 81 60 m 40 60 l",
            ),
            // A closed figure cut once keeps the corner where it starts, also when it goes back
            // there by itself.
            (
                "30 50 m 90 50 l 90 40 l 30 40 l h",
                "81 60 m 30 60 l 30 50 l 81 50 l",
            ),
            (
                "30 50 m 90 50 l 90 40 l 30 40 l 30 50 l h",
                "81 60 m 30 60 l 30 50 l 81 50 l",
            ),
            // One that is open and ends where it starts has no corner there.
            (
                "30 50 m 90 50 l 90 40 l 30 40 l 30 50 l",
                "30 50 m 81 50 l 81 60 m 30 60 l 30 50 l",
            ),
            // Cut where it starts, and several times.
            (
                "10 50 m 50 50 l 50 40 l 10 40 l h",
                "19 50 m 50 50 l 50 60 l 19 60 l",
            ),
            (
                "50 50 m 90 50 l 90 40 l 10 40 l 10 50 l h",
                "19 50 m 50 50 l 81 50 l 81 60 m 19 60 l",
            ),
            // A figure that is not cut stays closed beside one that is.
            (
                "30 50 m 40 50 l 40 40 l h 0 35 m 100 35 l",
                "30 50 m 40 50 l 40 60 l h 19 65 m 81 65 l",
            ),
            // So does one with a curve that shows wholly, though not the points that bend it.
            (
                "40 40 m 40 40 40 40 40 40 c h",
                "40 60 m 40 60 40 60 40 60 c h",
            ),
        ] {
            assert_eq!(
                line(SOLID, 2, &[], path),
                [format!("stroke 2 [] Round Round {pieces}")],
                "{path}"
            );
        }
        let bent = line(SOLID, 2, &[], "40 40 m 60 40 l 60 28 40 28 40 40 c h");
        let (figures, _) = parsed(&bent[0]);
        assert_eq!((figures.len(), figures[0].1), (1, true), "{bent:?}");
        assert!(!bent[0].contains(" c"), "{bent:?}");
    }

    /// The points of the only line in `lines`, whose name and settings take `words` words.
    fn points(lines: &[String], words: usize) -> Vec<At> {
        let [line] = lines else {
            panic!("one line: {lines:?}")
        };
        let numbers = line.split(' ').skip(words);
        let numbers: Vec<f64> = numbers.filter_map(|word| word.parse().ok()).collect();
        numbers.chunks_exact(2).map(|at| (at[0], at[1])).collect()
    }

    #[test]
    fn a_pointed_corner_keeps_the_way_of_a_curve_that_is_cut_elsewhere() {
        // Up to the corner at (40, 50), and on as a curve that leaves it by 1 to 6.
        let pointed = SOLID | POINTED | FLAT_ENDS;
        let on = points(
            &line(pointed, 4, &[], "40 35 m 40 50 l 41 44 50 42 150 40 c"),
            5,
        );
        let back = points(
            &line(pointed, 4, &[], "150 40 m 50 42 41 44 40 50 c 40 35 l"),
            5,
        );
        for (corner, next) in [(on[1], on[2]), (back[back.len() - 2], back[back.len() - 3])] {
            assert_eq!(corner, (40.0, 50.0));
            let (across, up) = (next.0 - corner.0, next.1 - corner.1);
            assert!(across > 0.0 && (up / across - 6.0).abs() < 0.01, "{next:?}");
        }
        // The dashes behind it stay where they were.
        let dashed = |style| {
            let lines = line(style, 2, &[5, 3], "40 35 m 40 50 l 41 44 50 42 150 40 c");
            lines.concat()
        };
        let (pointed, round) = (dashed(DASHED | POINTED), dashed(DASHED));
        assert_eq!(
            pointed.matches(" l").count(),
            round.matches(" l").count() + 1
        );
    }

    #[test]
    fn a_very_large_curve_stays_one_where_it_shows() {
        // A parabola of 2 km, of which 60 pt around its lowest point show.
        let curve = "-949 -49849 m -283 16683 383 16683 1049 -49849 c";
        let left = points(&line(SOLID, 0, &[], curve), 5);
        let bend = 49_899.0 / (999.0 * 999.0);
        let lowest = 50.0;
        assert!(left.len() > 10, "{left:?}");
        for pair in left.windows(2) {
            let ((x, y), next) = (pair[0], pair[1].0);
            assert!(
                (y - lowest - bend * (x - 50.0) * (x - 50.0)).abs() < 0.03,
                "{x} {y}"
            );
            // As far as a parabola is from the straight way between two of its points.
            assert!(bend * (next - x) * (next - x) / 4.0 < 0.03, "{x} to {next}");
        }
    }

    #[test]
    fn dashes_go_on_where_a_line_was_cut() {
        for (dashes, path, pieces) in [
            // 19 units are cut off, 3 of the third pattern of 8.
            (
                &[5, 3][..],
                "0 50 m 100 50 l",
                &["from 3 Round Round 19 50 m 81 50 l"][..],
            ),
            // The second time round, dashes and gaps of an odd pattern change places.
            (
                &[3, 2, 4],
                "-10 50 m 100 50 l",
                &["from 11 Round Round 19 50 m 81 50 l"],
            ),
            // Each piece has its own place in the pattern; at the start of a closed figure the
            // pattern starts anew.
            (
                &[5, 3],
                "30 50 m 90 50 l 90 40 l 30 40 l h",
                &[
                    "Round Round 30 50 m 81 50 l",
                    "from 7 Round Round 81 60 m 30 60 l 30 50 l",
                ],
            ),
            // Pieces that start with the pattern are one path.
            (
                &[5, 3],
                "30 50 m 40 50 l 11 60 m 50 60 l",
                &["Round Round 30 50 m 40 50 l 19 40 m 50 40 l"],
            ),
            // Longer dashes than a PDF holds: 32767 pt and as long a gap.
            (
                &[100_000, 5],
                "-50000 50 m 100 50 l",
                &["from 17247 Round Round 19 50 m 81 50 l"],
            ),
            (
                &[100_000, 100_000],
                "-40000 50 m 100 50 l",
                &["from 32767 Round Round 19 50 m 81 50 l"],
            ),
        ] {
            let lines = line(DASHED, 2, dashes, path);
            let lengths: Vec<f64> = dashes
                .iter()
                .map(|&length| f64::from(length).min(PDF_LIMIT))
                .collect();
            let pieces = pieces.iter();
            let pieces: Vec<String> = pieces
                .map(|piece| {
                    // An odd pattern that does not start at its start is there twice: viewers
                    // take the start in the first of the two.
                    let odd = lengths.len() % 2 == 1 && piece.starts_with("from");
                    let lengths = lengths.repeat(1 + usize::from(odd));
                    format!("stroke 2 {lengths:?} {piece}")
                })
                .collect();
            assert_eq!(lines, pieces, "{path}");
        }
    }

    #[test]
    fn clips_are_cut_and_one_with_nothing_left_hides_what_is_in_it() {
        const SAVE: (u32, &[i32]) = (33, &[]);
        const RESTORE: (u32, &[i32]) = (34, &[-1]);
        let own = |records: &[(u32, &[i32])]| -> Records {
            records.iter().map(|(k, n)| (*k, n.to_vec())).collect()
        };
        // Clips to `path` and fills all of the picture, after which the clip ends.
        let clipped = |path: &str, inner: &str| {
            let mut records = own(&[(19, &[1]), SAVE, (59, &[])]);
            records.extend(figures_of(path));
            records.extend(own(&[(60, &[]), (67, &[5])]));
            if !inner.is_empty() {
                records.push((59, vec![]));
                records.extend(figures_of(inner));
                records.extend(own(&[(60, &[]), (67, &[1])]));
            }
            records.extend(path_of("0 0 m 100 0 l 100 100 l 0 100 l h", How::EvenOdd));
            records.extend(own(&[RESTORE]));
            records.extend(path_of("50 50 m 60 50 l 60 60 l h", How::EvenOdd));
            let (lines, notes) = shown(&records, bounds(0.0, 0.0, 100.0, 100.0), SHOWN);
            assert_eq!(notes, [""; 0]);
            lines
        };
        let (all, after) = (
            "fill EvenOdd 80 70 m 80 30 l 20 30 l 20 70 l h",
            "fill EvenOdd 50 50 m 60 50 l 60 40 l h",
        );
        let (seen, hidden) = (
            "10 50 m 50 40 l 50 60 l h",
            "0 0 m 100 0 l 100 25 l 0 25 l h",
        );
        let cut = "clip EvenOdd 20 52.5 m 50 60 l 50 40 l 20 47.5 l h";
        let within = "clip EvenOdd 40 60 m 50 60 l 50 50 l h";
        assert_eq!(clipped(seen, ""), [cut, all, "end", after]);
        assert_eq!(
            clipped(seen, "40 40 m 50 40 l 50 50 l h"),
            [cut, within, all, "end", "end", after]
        );
        assert_eq!(clipped(hidden, ""), [after]);
        assert_eq!(clipped(hidden, seen), [after]);
        assert_eq!(clipped(seen, hidden), [cut, "end", after]);
    }

    #[test]
    fn a_stretched_picture_is_cut_where_it_ends_on_the_page() {
        // 2 pt a unit across and half a point down, from 10, 20 on: a line 3 units wide is 3 pt
        // wide.
        let whole = bounds(10.0, 20.0, 200.0, 50.0);
        let part = (50.0, 30.0, 100.0, 20.0);
        let mut records = path_of("0 50 m 60 50 l 60 100 l h", How::EvenOdd);
        records.extend(pen(SOLID, 3, &[]));
        records.extend(path_of("0 50 m 60 50 l 60 100 l h", How::Line));
        let (lines, notes) = shown(&records, whole, part);
        assert_eq!(notes, [""; 0]);
        assert_eq!(
            lines,
            [
                "fill EvenOdd 82 30 m 50 36.6667 l 50 45 l 130 45 l 130 30 l h",
                "stroke 3 [] Round Round 48.5 45 m 130 45 l 130 28.5 l 89.2 28.5 m 48.5 36.9792 l",
            ]
        );
    }

    #[test]
    fn whatever_numbers_a_picture_has_the_pdf_takes_what_is_left_of_it() {
        let (far, most) = (1 << 30, i32::MAX);
        let paths = [
            format!("{} 50 m {most} 50 l {most} {most} l h", i32::MIN),
            format!("50 50 m {most} {most} l"),
            format!("{} {} m {most} {most} l", i32::MIN, i32::MIN),
            format!(
                "50 50 m 50 50 50 50 {far} {far} c {} 7 {most} -9 50 50 c h",
                -far
            ),
            format!("-{far} -{far} m {far} {far} -{far} {far} {far} -{far} c h"),
            format!("{far} 50 m -{far} 50 -{far} 50 {far} 50 c"),
            format!("{far} {far} m {far} {far} {far} {far} {far} {far} c h"),
            "200 50 m 200 50 l h".to_owned(),
            "20 30 m 20 30 l 20 70 l 80 70 l 80 30 l h 20 30 m h".to_owned(),
        ];
        let mut records = Records::new();
        for (style, width, dashes) in [
            (SOLID, 1, &[][..]),
            (DASHED | POINTED, 9, &[5, 3]),
            (SOLID | POINTED, 5000, &[]),
            (DASHED | POINTED | SQUARE, most, &[1, most]),
        ] {
            records.extend(pen(style, width, dashes));
            for path in &paths {
                for how in [How::EvenOdd, How::Nonzero, How::Line] {
                    records.extend(path_of(path, how));
                }
            }
        }
        for (width, height) in [
            (100.0, 100.0),
            (1e300, 1e300),
            (1e-300, 1e5),
            (1e308, 1e-300),
        ] {
            let whole = bounds(0.0, 0.0, width, height);
            let (lines, _) = shown(&records, whole, SHOWN);
            for line in &lines {
                let (figures, room) = parsed(line);
                // Short pieces at pointed corners are farther out.
                let room = if line.contains("Miter") {
                    12.0 * room
                } else {
                    room
                };
                for (x, y) in figures.iter().flat_map(|figure| &figure.0) {
                    assert!(*x >= 20.0 - room && *x <= 80.0 + room, "{line}");
                    assert!(*y >= 30.0 - room && *y <= 70.0 + room, "{line}");
                }
            }
        }
    }

    #[test]
    fn a_picture_that_ends_at_its_frame_is_drawn_as_it_is() {
        // Its points at the frame's edges are on them but for rounding, wherever the frame is.
        let round = "0 50 m 0 100 100 100 100 50 c 100 0 0 0 0 50 c h";
        for step in 1..200 {
            let step = f64::from(step);
            let frame = (step * 0.7, step / 3.0, step * 1.3, step * 0.9);
            let whole = bounds(frame.0, frame.1, frame.2, frame.3);
            let (lines, _) = shown(&path_of(round, How::Nonzero), whole, frame);
            assert_eq!(lines[0].matches(" c").count(), 2, "{frame:?} {lines:?}");
        }
    }

    #[test]
    fn a_line_from_far_away_ends_where_the_picture_does() {
        // It ends in what shows and starts so far from it that where it crosses the edge, as a
        // share of the line, is rounded by more than the picture is wide.
        let mut records = pen(SOLID, 1, &[]);
        records.extend(path_of("2147483647 50 m 50 50 l", How::Line));
        let mut drawn = 0;
        for doubled in 0..60 {
            // As much lower as it is wider, so that the line stays a point wide.
            let scale = 2f64.powi(doubled);
            let (width, height) = (100.0 * scale, 100.0 / scale);
            let whole = bounds(50.0 - width / 2.0, 50.0 - height / 2.0, width, height);
            let (lines, _) = shown(&records, whole, SHOWN);
            for (x, _) in lines.iter().flat_map(|line| parsed(line).0.remove(0).0) {
                assert!((19.5..=80.5).contains(&x), "{doubled} {lines:?}");
                drawn += 1;
            }
        }
        assert!(drawn > 40, "{drawn}");
    }

    #[test]
    fn a_pointed_corner_farther_out_than_a_pdf_holds_is_left_out() {
        // A line of the greatest width on a page of the greatest size: the tip of its corner
        // shows, though the corner itself is 34200 pt from the page's left edge.
        let mut records = pen(SOLID | POINTED | FLAT_ENDS, 20_000, &[]);
        for (corner, drawn) in [(19_900, 0), (15_000, 1)] {
            records.truncate(2);
            let far = corner + 80_000;
            let path = format!("{far} -8158 m {corner} 50 l {far} 8258 l");
            records.extend(path_of(&path, How::Line));
            let part = (14_300.0, 14_300.0, 100.0, 100.0);
            let whole = bounds(part.0, part.1, part.2, part.3);
            let (lines, notes) = shown(&records, whole, part);
            assert_eq!(
                (lines.len(), notes.len()),
                (drawn, 1),
                "{lines:?} {notes:?}"
            );
        }
    }

    #[test]
    fn cutting_costs_what_it_adds() {
        let whole = bounds(0.0, 0.0, 100.0, 100.0);
        let visible = bounds(20.0, 30.0, 60.0, 40.0);
        let cost = |records: &Records, most: usize| {
            let records: Vec<(u32, &[i32])> = records.iter().map(|(k, n)| (*k, &n[..])).collect();
            let mut metafiles = Metafiles::allowing(most);
            let [id] = ids();
            let file = emf(100, 100, &records);
            let (lines, notes) = drawn(&mut metafiles, id, &file, whole, visible);
            (most - metafiles.left, lines, notes)
        };
        let with = |style, dashes: &[i32], path: &str| {
            let mut records = pen(style, 2, dashes);
            records.extend(path_of(path, How::Line));
            records
        };
        for (records, own, added) in [
            // Nothing for what is not cut; a unit for each piece of a line, and as much as for a
            // path with these dashes for each path more.
            (with(SOLID, &[], "30 50 m 40 50 l"), 2, 0),
            (with(SOLID, &[], "30 50 m 90 50 l 90 40 l 30 40 l"), 4, 2),
            (
                with(DASHED, &[5, 3], "30 50 m 90 50 l 90 40 l 30 40 l"),
                4 + 2,
                1 + PATH_COST + 2 + 1,
            ),
            (
                with(DASHED, &[5, 3, 2], "30 50 m 90 50 l 90 40 l 30 40 l"),
                4 + 3,
                1 + PATH_COST + 2 * 3 + 1,
            ),
            // The points more that a fill has.
            (path_of("10 50 m 50 40 l 50 60 l h", How::EvenOdd), 4, 1),
        ] {
            let (spent, ..) = cost(&records, MAX_COST);
            assert_eq!(spent, own + PATH_COST + added, "{records:?}");
        }
        // The pieces of a curve, for each path anew.
        let curve = path_of("30 40 m 30 0 80 60 60 40 c", How::Nonzero);
        let own = 1 + 3 + PATH_COST;
        let (once, lines, _) = cost(&curve, MAX_COST);
        let pieces = lines.expect("a drawing")[1].matches(" l").count();
        assert!(
            once > own + pieces - 4 && once < own + 2 * pieces,
            "{once} for {pieces}"
        );
        let twice = [curve.clone(), curve.clone()].concat();
        assert_eq!(cost(&twice, MAX_COST).0, 2 * once);
        // With less room it is a grey box, and nothing is left for others, since the time is
        // gone.
        assert_eq!(cost(&curve, once).2, [""; 0]);
        assert_eq!(cost(&curve, once - 1), (once - 1, None, vec![too_many()]));
        // Nothing is left where it is a dearer piece than the rest that there is no room for.
        let dashed = with(DASHED, &[5, 3], "30 50 m 90 50 l 90 40 l 30 40 l");
        let all = cost(&dashed, MAX_COST).0;
        assert_eq!(cost(&dashed, all - 1).0, all - 1);
        // However large a curve is, its parts are few.
        for size in [1000, 1_000_000, i32::MAX / 4] {
            for (style, dashes) in [(SOLID, &[][..]), (DASHED, &[5, 3])] {
                let path = format!(
                    "-{size} -{size} m {size} {} 7 -{size} {size} {size} c",
                    2 * size
                );
                let (spent, _, notes) = cost(&with(style, dashes, &path), MAX_COST);
                assert_eq!(notes, [""; 0]);
                assert!(spent < 1000, "{spent} for {size}");
            }
        }
    }

    /// The figures of a line of [`shown`], each with whether it is closed, their curves in
    /// straight pieces, and half the width of the line.
    fn parsed(line: &str) -> (Vec<(Vec<At>, bool)>, f64) {
        let width = line.strip_prefix("stroke ").map_or(0.0, |line| {
            let width = line.split(' ').next().expect("a width");
            width.parse().expect("a number")
        });
        let mut figures: Vec<(Vec<At>, bool)> = Vec::new();
        let mut numbers: Vec<f64> = Vec::new();
        for word in line.split(' ') {
            if let Ok(number) = word.parse() {
                numbers.push(number);
                continue;
            }
            let points: Vec<At> = numbers
                .chunks(2)
                .map(|point| (point[0], *point.last().unwrap()))
                .collect();
            numbers.clear();
            match word {
                "m" => figures.push((points, false)),
                "l" => figures.last_mut().expect("a figure").0.extend(points),
                "c" => {
                    let figure = &mut figures.last_mut().expect("a figure").0;
                    let from = figure[figure.len() - 1];
                    figure.extend(&curve([from, points[0], points[1], points[2]])[1..]);
                }
                "h" => figures.last_mut().expect("a figure").1 = true,
                _ => {}
            }
        }
        (figures, width / 2.0)
    }

    /// 129 points of a curve.
    fn curve([p, q, r, s]: [At; 4]) -> Vec<At> {
        let at = |t: f64, [p, q, r, s]: [f64; 4]| {
            let u = 1.0 - t;
            u * u * (u * p + 3.0 * t * q) + t * t * (3.0 * u * r + t * s)
        };
        let shares = (0..=128).map(|n| f64::from(n) / 128.0);
        shares
            .map(|t| (at(t, [p.0, q.0, r.0, s.0]), at(t, [p.1, q.1, r.1, s.1])))
            .collect()
    }

    /// How far `point` is from the way from `a` to `b`, and how far along it the nearest is.
    fn beside(point: At, a: At, b: At) -> (f64, f64) {
        let length = distance(a, b);
        let way = if length > 0.0 {
            towards(a, b)
        } else {
            (0.0, 0.0)
        };
        let along = dot((point.0 - a.0, point.1 - a.1), way).clamp(0.0, length);
        let nearest = (a.0 + along * way.0, a.1 + along * way.1);
        (distance(point, nearest), along)
    }

    /// How far `point` is from the way through `points`.
    fn near(points: &[At], point: At) -> f64 {
        let ways = points.windows(2).map(|way| beside(point, way[0], way[1]).0);
        ways.fold(f64::INFINITY, f64::min)
    }

    /// The path of `text` as a picture has it.
    fn path_in(text: &str) -> metafile::Path {
        let records = path_of(text, How::Line);
        let records: Vec<(u32, &[i32])> = records.iter().map(|(k, n)| (*k, &n[..])).collect();
        let picture =
            metafile::Metafile::from_bytes(&emf(100, 100, &records), &metafile::Limits::default());
        let picture = picture.expect("a picture");
        match &picture.steps()[0] {
            metafile::Step::Stroke { path, .. } => path.clone(),
            step => panic!("a line: {step:?}"),
        }
    }

    /// Numbers without an order, the same in every run.
    struct Random(u64);

    impl Random {
        fn below(&mut self, most: u64) -> i32 {
            // The generator of Knuth's MMIX.
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005);
            self.0 = self.0.wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 33) % most) as i32
        }

        /// A path of up to three figures, many of its points on the edges of [`SHOWN`].
        fn path(&mut self, curves: bool) -> String {
            let mut path = String::new();
            for _ in 0..=self.below(3) {
                let mut points = |many: usize, what: &str| {
                    for _ in 0..many {
                        // From -20 to 120 in steps of 5 or of 1.
                        let mut number = || match self.below(4) {
                            0 => self.below(141) - 20,
                            _ => 5 * self.below(29) - 20,
                        };
                        path += &format!("{} {} ", number(), number());
                    }
                    path += what;
                };
                points(1, "m ");
                for _ in 0..2 + self.below(6) {
                    let curved = curves && self.below(3) == 0;
                    // One of three curves in what shows.
                    let inside = curved && self.below(3) == 0;
                    let mut points = |many: usize, what: &str| {
                        for _ in 0..many {
                            let (x, y) = if inside {
                                (20 + 5 * self.below(13), 30 + 5 * self.below(9))
                            } else {
                                (5 * self.below(29) - 20, 5 * self.below(29) - 20)
                            };
                            path += &format!("{x} {y} ");
                        }
                        path += what;
                    };
                    if curved {
                        points(3, "c ")
                    } else {
                        points(1, "l ")
                    }
                }
                if self.below(2) == 0 {
                    path += "h ";
                }
            }
            path
        }

        /// A point of what shows, on no line that the paths have.
        fn point(&mut self) -> At {
            let part = |number: i32| f64::from(number) / 1000.0 + 0.000_37;
            (
                20.0 + part(self.below(60_000)),
                30.0 + part(self.below(40_000)),
            )
        }
    }

    /// How often `figures` go around `point`, all closed.
    fn turns(figures: &[(Vec<At>, bool)], point: At) -> i32 {
        let mut turns = 0;
        for (points, _) in figures {
            let back = points.last().into_iter().chain(points);
            for (a, b) in back.zip(points) {
                if (a.1 <= point.1) != (b.1 <= point.1) {
                    let x = a.0 + (point.1 - a.1) / (b.1 - a.1) * (b.0 - a.0);
                    if x > point.0 {
                        turns += if b.1 > a.1 { 1 } else { -1 };
                    }
                }
            }
        }
        turns
    }

    /// The figures of `path` as a picture draws it that shows wholly.
    fn uncut(path: &str) -> Vec<(Vec<At>, bool)> {
        let whole = (-1000.0, -1000.0, 3000.0, 3000.0);
        let (lines, _) = shown(
            &path_of(path, How::Nonzero),
            bounds(0.0, 0.0, 100.0, 100.0),
            whole,
        );
        parsed(&lines[0]).0
    }

    #[test]
    fn what_is_left_of_a_fill_goes_around_the_same_points_and_none_past_the_edges() {
        let mut random = Random(978);
        let mut counts = (0, 0, 0);
        for _ in 0..400 {
            let path = random.path(true);
            let before = uncut(&path);
            for how in [How::EvenOdd, How::Nonzero] {
                let lines = left(&path, how);
                assert!(lines.len() < 2);
                let after = lines.first().map(|line| parsed(line).0).unwrap_or_default();
                for (x, y) in after.iter().flat_map(|figure| &figure.0) {
                    assert!(
                        (20.0..=80.0).contains(x) && (30.0..=70.0).contains(y),
                        "{path}"
                    );
                }
                // How often a rule counts `turns`.
                let counted = |turns: i32| {
                    if how == How::EvenOdd {
                        turns % 2
                    } else {
                        turns
                    }
                };
                let close = |figures: &[(Vec<At>, bool)], point: At, by: f64| {
                    figures.iter().any(|(points, _)| {
                        near(points, point) < by
                            || beside(point, points[points.len() - 1], points[0]).0 < by
                    })
                };
                for _ in 0..12 {
                    let point = random.point();
                    if !close(&before, point, 0.06) {
                        let (before, after) = (turns(&before, point), turns(&after, point));
                        assert_eq!(
                            counted(before).abs(),
                            counted(after).abs(),
                            "{point:?}: {path}"
                        );
                        if how == How::Nonzero {
                            assert_eq!(before, after, "{point:?}: {path}");
                        }
                        counts.0 += i32::from(before != 0);
                    }
                }
                // Along an edge goes what is left as often as it goes around the points at it.
                let (along, up) = (random.point().0, random.point().1);
                for (edge, inside) in [
                    ((20.0, up), (20.2, up)),
                    ((80.0, up), (79.8, up)),
                    ((along, 30.0), (along, 30.2)),
                    ((along, 70.0), (along, 69.8)),
                ] {
                    let ways = |figures: &[(Vec<At>, bool)]| -> Vec<(At, At)> {
                        let ways = figures.iter().flat_map(|(points, _)| {
                            points
                                .iter()
                                .copied()
                                .zip(points[1..].iter().chain(&points[..1]).copied())
                        });
                        ways.collect()
                    };
                    let on = |point: At| {
                        (edge.0 == inside.0 && point.1 == edge.1)
                            || (edge.1 == inside.1 && point.0 == edge.0)
                    };
                    let others = ways(&before)
                        .into_iter()
                        .filter(|(a, b)| !(on(*a) && on(*b)));
                    if others
                        .map(|(a, b)| beside(edge, a, b).0)
                        .any(|far| far < 0.5)
                    {
                        continue;
                    }
                    let along = ways(&after).into_iter().filter(|(a, b)| {
                        on(*a) && on(*b) && a != b && beside(edge, *a, *b).0 < 1e-6
                    });
                    let around = counted(turns(&before, inside)).abs();
                    assert_eq!(along.count() as i32, around, "{how:?} at {edge:?}: {path}");
                    counts.1 += around;
                }
                counts.2 += i32::from(after.is_empty());
            }
        }
        // The paths are not all hidden, and some are.
        assert!(
            counts.0 > 1000 && counts.1 > 100 && counts.2 > 4,
            "{counts:?}"
        );
    }

    /// Whether a line along `figures`, half as wide as `half`, with round ends and corners has
    /// ink on `point`; its dashes start `phase` into their pattern.
    fn inks(figures: &[(Vec<At>, bool)], half: f64, dashes: (&[f64], f64), point: At) -> bool {
        let (dashes, phase) = dashes;
        let pattern: Vec<f64> = dashes.iter().chain(dashes).copied().collect();
        let whole: f64 = pattern.iter().sum();
        figures.iter().any(|(points, closed)| {
            let mut points = points.clone();
            if *closed {
                points.push(points[0]);
            }
            let mut start = phase;
            points.windows(2).any(|way| {
                let (a, b) = (way[0], way[1]);
                let length = distance(a, b);
                let from = start;
                start += length;
                if dashes.is_empty() || length == 0.0 {
                    return dashes.is_empty() && beside(point, a, b).0 <= half;
                }
                let at = |far: f64| {
                    let share = (far - from) / length;
                    (a.0 + share * (b.0 - a.0), a.1 + share * (b.1 - a.1))
                };
                let mut dash = (from / whole).floor() * whole;
                while dash < from + length {
                    for pair in pattern.chunks(2) {
                        let (first, last) = (dash.max(from), (dash + pair[0]).min(from + length));
                        if first <= last && beside(point, at(first), at(last)).0 <= half {
                            return true;
                        }
                        dash += pair[0] + pair[1];
                    }
                }
                false
            })
        })
    }

    #[test]
    fn what_is_left_of_a_line_has_the_same_ink_and_no_point_farther_than_half_its_width() {
        let mut random = Random(932);
        let mut inked = 0;
        for index in 0..300 {
            let path = random.path(true);
            let before = uncut(&path);
            let dashes: &[i32] = [&[][..], &[9, 7], &[4, 11, 6]][index % 3];
            let style = if dashes.is_empty() { SOLID } else { DASHED };
            let width = 1 + random.below(12);
            let half = f64::from(width) / 2.0;
            let lengths: Vec<f64> = dashes.iter().map(|&length| f64::from(length)).collect();
            let after = line(style, width, dashes, &path);
            let after: Vec<_> = after
                .iter()
                .map(|line| {
                    let phase = line.split("from ").nth(1);
                    let phase = phase.map_or("0", |from| from.split(' ').next().unwrap());
                    (parsed(line).0, phase.parse::<f64>().expect("a number"))
                })
                .collect();
            let points = after.iter().flat_map(|(figures, _)| figures);
            for (x, y) in points.flat_map(|figure| &figure.0) {
                let room = half + 1e-3;
                assert!(*x >= 20.0 - room && *x <= 80.0 + room, "{x} {y}: {path}");
                assert!(*y >= 30.0 - room && *y <= 70.0 + room, "{x} {y}: {path}");
            }
            for _ in 0..30 {
                let point = random.point();
                let was = |half| inks(&before, half, (&lengths, 0.0), point);
                let is = |half| {
                    let mut lines = after.iter();
                    lines.any(|(figures, phase)| inks(figures, half, (&lengths, *phase), point))
                };
                assert!(
                    !was(half - 0.1) || is(half + 0.1),
                    "{point:?} is lost: {path}"
                );
                assert!(
                    !is(half - 0.1) || was(half + 0.1),
                    "{point:?} is new: {path}"
                );
                inked += i32::from(was(half));
            }
        }
        assert!(inked > 1000, "{inked}");
    }

    /// Whether a line along `figures` with flat ends and pointed corners has ink on `point`.
    fn inks_pointed(figures: &[(Vec<At>, bool)], half: f64, point: At) -> bool {
        let inside = |corners: &[At]| turns(&[(corners.to_vec(), true)], point) != 0;
        let beside = |at: At, way: At, far: f64| (at.0 - way.1 * far, at.1 + way.0 * far);
        figures.iter().any(|(points, closed)| {
            let mut points = points.clone();
            points.dedup();
            if *closed && points.len() > 1 {
                // The first way again, for the corner before it.
                if points[0] != points[points.len() - 1] {
                    points.push(points[0]);
                }
                points.push(points[1]);
            }
            let ways = points.windows(2).any(|way| {
                let (a, b) = (way[0], way[1]);
                let along = towards(a, b);
                inside(&[
                    beside(a, along, half),
                    beside(b, along, half),
                    beside(b, along, -half),
                    beside(a, along, -half),
                ])
            });
            ways || points.windows(3).any(|way| {
                let [a, b, c] = [way[0], way[1], way[2]];
                let (come, go) = (towards(a, b), towards(b, c));
                let cross = come.0 * go.1 - come.1 * go.0;
                let side = if cross > 0.0 { -half } else { half };
                let (one, other) = (beside(b, come, side), beside(b, go, side));
                // Where the outer edges meet.
                let far = half * cross.abs() / (1.0 + dot(come, go));
                let tip = (one.0 + come.0 * far, one.1 + come.1 * far);
                let limit = distance(b, tip) <= MITER_LIMIT * half;
                cross != 0.0
                    && if limit {
                        inside(&[b, one, tip, other])
                    } else {
                        inside(&[b, one, other])
                    }
            })
        })
    }

    #[test]
    fn what_is_left_of_a_line_with_pointed_corners_has_the_same_ink() {
        let mut random = Random(955);
        let (mut inked, mut far) = (0, 0);
        for _ in 0..800 {
            let path = random.path(false);
            let before = uncut(&path);
            let width = 1 + random.below(40);
            let half = f64::from(width) / 2.0;
            let after = line(SOLID | POINTED | FLAT_ENDS, width, &[], &path);
            let after = after.first().map(|line| parsed(line).0).unwrap_or_default();
            let points = after.iter().flat_map(|figure| &figure.0);
            far += points
                .filter(|(x, y)| (x - 50.0).abs() > 30.1 + half || (y - 50.0).abs() > 20.1 + half)
                .count();
            for _ in 0..30 {
                let point = random.point();
                let was = |by| inks_pointed(&before, half + by, point);
                let is = |by| inks_pointed(&after, half + by, point);
                assert!(!was(-0.05) || is(0.05), "{point:?} is lost: {width} {path}");
                assert!(!is(-0.05) || was(0.05), "{point:?} is new: {width} {path}");
                inked += i32::from(was(0.0));
            }
        }
        assert!(inked > 1000 && far > 20, "{inked} {far}");
    }
}
