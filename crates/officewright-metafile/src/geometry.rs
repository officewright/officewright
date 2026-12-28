//! Points, paths and transforms, in units of the picture with y growing downwards.

/// A point of a picture: from its left edge and from its top edge.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Point {
    /// The distance from the left edge.
    pub x: f64,
    /// The distance from the top edge.
    pub y: f64,
}

impl Point {
    pub(crate) const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub(crate) fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

/// A piece of a [`Path`].
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Segment {
    /// Starts a figure at a point.
    Move(Point),
    /// A straight line to a point.
    Line(Point),
    /// A Bézier curve: its two control points and its end.
    Curve(Point, Point, Point),
    /// Joins the end of the figure to its start.
    Close,
}

/// The outline of what a [`Step`](crate::Step) draws: figures of lines and curves.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Path {
    segments: Vec<Segment>,
}

impl Path {
    /// The segments. Each figure starts with a [`Segment::Move`].
    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        self.segments.len()
    }

    pub(crate) fn push(&mut self, segment: Segment) {
        self.segments.push(segment);
    }

    pub(crate) fn extend(&mut self, other: &Path) {
        self.segments.extend_from_slice(&other.segments);
    }

    pub(crate) fn polyline(points: &[Point], close: bool) -> Self {
        let mut path = Self::default();
        let Some((first, rest)) = points.split_first() else {
            return path;
        };
        path.push(Segment::Move(*first));
        path.segments
            .extend(rest.iter().map(|&point| Segment::Line(point)));
        if close {
            path.push(Segment::Close);
        }
        path
    }

    /// The Bézier curves of `points`, a start and then three points for each.
    pub(crate) fn curves(points: &[Point]) -> Self {
        let mut path = Self::default();
        let Some((first, rest)) = points.split_first() else {
            return path;
        };
        path.push(Segment::Move(*first));
        path.add_curves(rest);
        path
    }

    pub(crate) fn add_curves(&mut self, points: &[Point]) {
        self.segments
            .extend(points.chunks_exact(3).filter_map(|points| match points {
                &[a, b, end] => Some(Segment::Curve(a, b, end)),
                _ => None,
            }));
    }

    /// The path with every point changed by `change`.
    pub(crate) fn map(&self, change: impl Fn(Point) -> Point) -> Self {
        let segments = self.segments.iter().map(|segment| match *segment {
            Segment::Move(point) => Segment::Move(change(point)),
            Segment::Line(point) => Segment::Line(change(point)),
            Segment::Curve(a, b, end) => Segment::Curve(change(a), change(b), change(end)),
            Segment::Close => Segment::Close,
        });
        Self {
            segments: segments.collect(),
        }
    }

    /// The box around what it draws; `None` for a path without any points.
    pub(crate) fn bounds(&self) -> Option<Rect> {
        let mut bounds: Option<Rect> = None;
        let mut add = |at: Point| {
            let at = Rect::new(at.x, at.y, at.x, at.y);
            bounds = Some(bounds.map_or(at, |bounds| bounds.union(at)));
        };
        let mut from = Point::default();
        for segment in &self.segments {
            match *segment {
                Segment::Move(to) | Segment::Line(to) => {
                    add(to);
                    from = to;
                }
                Segment::Curve(a, b, to) => {
                    add(to);
                    for t in turns([from.x, a.x, b.x, to.x]).chain(turns([from.y, a.y, b.y, to.y]))
                    {
                        let at = |[p, q, r, s]: [f64; 4]| {
                            let u = 1.0 - t;
                            u * u * (u * p + 3.0 * t * q) + t * t * (3.0 * u * r + t * s)
                        };
                        add(Point::new(
                            at([from.x, a.x, b.x, to.x]),
                            at([from.y, a.y, b.y, to.y]),
                        ));
                    }
                    from = to;
                }
                Segment::Close => {}
            }
        }
        bounds
    }

    pub(crate) fn is_finite(&self) -> bool {
        self.segments.iter().all(|segment| match *segment {
            Segment::Move(point) | Segment::Line(point) => point.is_finite(),
            Segment::Curve(a, b, end) => a.is_finite() && b.is_finite() && end.is_finite(),
            Segment::Close => true,
        })
    }

    /// Where the last figure ends; `None` for a closed one.
    pub(crate) fn end(&self) -> Option<Point> {
        match *self.segments.last()? {
            Segment::Move(point) | Segment::Line(point) | Segment::Curve(_, _, point) => {
                Some(point)
            }
            Segment::Close => None,
        }
    }

    /// The path with every figure closed.
    pub(crate) fn closed(&self) -> Self {
        let mut closed = Self::default();
        let mut open = false;
        for &segment in &self.segments {
            if open && matches!(segment, Segment::Move(_)) {
                closed.push(Segment::Close);
            }
            open = segment != Segment::Close;
            closed.push(segment);
        }
        if open {
            closed.push(Segment::Close);
        }
        closed
    }
}

/// Where a cubic curve turns back on an axis, on which its points are at these numbers: between
/// 0, its start, and 1, its end.
fn turns([p, q, r, s]: [f64; 4]) -> impl Iterator<Item = f64> {
    // A third of its derivative, a·t² + b·t + c.
    let (a, b, c) = (s - 3.0 * r + 3.0 * q - p, 2.0 * (r - 2.0 * q + p), q - p);
    let root = (b * b - 4.0 * a * c).sqrt();
    // Where a is 0 the first two are no numbers; the third is right for that case alone.
    [(root - b) / (2.0 * a), (-root - b) / (2.0 * a), -c / b]
        .into_iter()
        .filter(|t| (0.0..=1.0).contains(t))
}

/// A rectangle by its edges; `right` and `bottom` may lie before `left` and `top`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Rect {
    pub(crate) left: f64,
    pub(crate) top: f64,
    pub(crate) right: f64,
    pub(crate) bottom: f64,
}

/// How far from the middle of a quarter of a circle of radius 1 the control points of the
/// Bézier curve that draws it lie on its tangents: 4/3 (√2 − 1).
const QUARTER: f64 = 0.552_284_749_830_793_6;

impl Rect {
    pub(crate) fn new(left: f64, top: f64, right: f64, bottom: f64) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    /// The rectangle with its edges in order.
    pub(crate) fn sorted(self) -> Self {
        Self {
            left: self.left.min(self.right),
            top: self.top.min(self.bottom),
            right: self.left.max(self.right),
            bottom: self.top.max(self.bottom),
        }
    }

    pub(crate) fn width(self) -> f64 {
        self.right - self.left
    }

    pub(crate) fn height(self) -> f64 {
        self.bottom - self.top
    }

    pub(crate) fn is_finite(self) -> bool {
        [self.left, self.top, self.right, self.bottom]
            .into_iter()
            .all(f64::is_finite)
    }

    /// The rectangle with every edge `by` farther out.
    pub(crate) fn widened(self, by: f64) -> Self {
        Self::new(
            self.left - by,
            self.top - by,
            self.right + by,
            self.bottom + by,
        )
    }

    /// The rectangle around both.
    pub(crate) fn union(self, other: Self) -> Self {
        Self::new(
            self.left.min(other.left),
            self.top.min(other.top),
            self.right.max(other.right),
            self.bottom.max(other.bottom),
        )
    }

    /// Whether all of `other` is in it.
    pub(crate) fn holds(self, other: Self) -> bool {
        self.left <= other.left
            && self.top <= other.top
            && self.right >= other.right
            && self.bottom >= other.bottom
    }

    pub(crate) fn moved(self, dx: f64, dy: f64) -> Self {
        Self::new(
            self.left + dx,
            self.top + dy,
            self.right + dx,
            self.bottom + dy,
        )
    }

    /// What `others` leave of the rectangle, in upright pieces; `None` for more than `most` of
    /// them.
    pub(crate) fn without(self, others: &[Self], most: usize) -> Option<Vec<Self>> {
        let shared = |piece: Self, other: Self| {
            let cut = piece.intersection(other);
            (cut.width() > 0.0 && cut.height() > 0.0).then_some(cut)
        };
        let mut left = vec![self];
        for &other in others {
            if left.iter().all(|&piece| shared(piece, other).is_none()) {
                continue;
            }
            let mut pieces = Vec::with_capacity(left.len());
            for piece in left {
                let Some(cut) = shared(piece, other) else {
                    pieces.push(piece);
                    continue;
                };
                let around = [
                    Self::new(piece.left, piece.top, piece.right, cut.top),
                    Self::new(piece.left, cut.top, cut.left, cut.bottom),
                    Self::new(cut.right, cut.top, piece.right, cut.bottom),
                    Self::new(piece.left, cut.bottom, piece.right, piece.bottom),
                ];
                pieces.extend(
                    around
                        .into_iter()
                        .filter(|rest| rest.width() > 0.0 && rest.height() > 0.0),
                );
            }
            if pieces.len() > most {
                return None;
            }
            left = pieces;
        }
        (left.len() <= most).then_some(left)
    }

    pub(crate) fn intersection(self, other: Self) -> Self {
        let left = self.left.max(other.left);
        let top = self.top.max(other.top);
        Self {
            left,
            top,
            right: self.right.min(other.right).max(left),
            bottom: self.bottom.min(other.bottom).max(top),
        }
    }

    pub(crate) fn path(self) -> Path {
        let corners = [
            Point::new(self.left, self.top),
            Point::new(self.right, self.top),
            Point::new(self.right, self.bottom),
            Point::new(self.left, self.bottom),
        ];
        Path::polyline(&corners, true)
    }

    /// The point of the ellipse in this rectangle at `angle`, from the right end of its
    /// width towards the bottom.
    fn on_ellipse(self, angle: f64) -> Point {
        Point::new(
            (self.left + self.right) / 2.0 + self.width() / 2.0 * angle.cos(),
            (self.top + self.bottom) / 2.0 + self.height() / 2.0 * angle.sin(),
        )
    }

    /// The angle of `point` seen from the middle, as [`Rect::on_ellipse`] takes it.
    pub(crate) fn angle(self, point: Point) -> f64 {
        let across = (point.x - (self.left + self.right) / 2.0) * self.height();
        let down = (point.y - (self.top + self.bottom) / 2.0) * self.width();
        down.atan2(across)
    }

    pub(crate) fn ellipse(self) -> Path {
        let mut path = self.arc(0.0, std::f64::consts::TAU);
        path.push(Segment::Close);
        path
    }

    /// The part of the ellipse in this rectangle from `start` over `sweep`, both in
    /// radians, in curves of at most a quarter each.
    pub(crate) fn arc(self, start: f64, sweep: f64) -> Path {
        let sweep = sweep.clamp(-std::f64::consts::TAU, std::f64::consts::TAU);
        let count = (sweep.abs() / std::f64::consts::FRAC_PI_2 - 1e-9)
            .ceil()
            .max(1.0);
        let step = sweep / count;
        let reach = 4.0 / 3.0 * (step / 4.0).tan();
        let (rx, ry) = (self.width() / 2.0, self.height() / 2.0);
        let mut path = Path::default();
        let mut from = self.on_ellipse(start);
        path.push(Segment::Move(from));
        for index in 0..count as usize {
            let angle = start + step * index as f64;
            let next = angle + step;
            let to = self.on_ellipse(next);
            path.push(Segment::Curve(
                Point::new(
                    from.x - reach * rx * angle.sin(),
                    from.y + reach * ry * angle.cos(),
                ),
                Point::new(
                    to.x + reach * rx * next.sin(),
                    to.y - reach * ry * next.cos(),
                ),
                to,
            ));
            from = to;
        }
        path
    }

    /// This rectangle with its corners rounded by quarters of an ellipse `width` wide and
    /// `height` high.
    pub(crate) fn rounded(self, width: f64, height: f64) -> Path {
        let rect = self.sorted();
        let rx = (width.abs() / 2.0).min(rect.width() / 2.0);
        let ry = (height.abs() / 2.0).min(rect.height() / 2.0);
        if rx <= 0.0 || ry <= 0.0 {
            return rect.path();
        }
        let (kx, ky) = (rx * (1.0 - QUARTER), ry * (1.0 - QUARTER));
        let Rect {
            left,
            top,
            right,
            bottom,
        } = rect;
        let mut path = Path::default();
        path.push(Segment::Move(Point::new(left + rx, top)));
        path.push(Segment::Line(Point::new(right - rx, top)));
        path.push(Segment::Curve(
            Point::new(right - kx, top),
            Point::new(right, top + ky),
            Point::new(right, top + ry),
        ));
        path.push(Segment::Line(Point::new(right, bottom - ry)));
        path.push(Segment::Curve(
            Point::new(right, bottom - ky),
            Point::new(right - kx, bottom),
            Point::new(right - rx, bottom),
        ));
        path.push(Segment::Line(Point::new(left + rx, bottom)));
        path.push(Segment::Curve(
            Point::new(left + kx, bottom),
            Point::new(left, bottom - ky),
            Point::new(left, bottom - ry),
        ));
        path.push(Segment::Line(Point::new(left, top + ry)));
        path.push(Segment::Curve(
            Point::new(left, top + ky),
            Point::new(left + kx, top),
            Point::new(left + rx, top),
        ));
        path.push(Segment::Close);
        path
    }
}

/// x' = x·m11 + y·m21 + dx, y' = x·m12 + y·m22 + dy ([MS-EMF] 2.2.28, XForm).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Transform {
    pub(crate) m11: f64,
    pub(crate) m12: f64,
    pub(crate) m21: f64,
    pub(crate) m22: f64,
    pub(crate) dx: f64,
    pub(crate) dy: f64,
}

impl Transform {
    pub(crate) const IDENTITY: Self = Self {
        m11: 1.0,
        m12: 0.0,
        m21: 0.0,
        m22: 1.0,
        dx: 0.0,
        dy: 0.0,
    };

    pub(crate) fn apply(self, point: Point) -> Point {
        Point::new(
            point.x * self.m11 + point.y * self.m21 + self.dx,
            point.x * self.m12 + point.y * self.m22 + self.dy,
        )
    }

    /// First `self`, then `next`.
    pub(crate) fn then(self, next: Self) -> Self {
        Self {
            m11: self.m11 * next.m11 + self.m12 * next.m21,
            m12: self.m11 * next.m12 + self.m12 * next.m22,
            m21: self.m21 * next.m11 + self.m22 * next.m21,
            m22: self.m21 * next.m12 + self.m22 * next.m22,
            dx: self.dx * next.m11 + self.dy * next.m21 + next.dx,
            dy: self.dx * next.m12 + self.dy * next.m22 + next.dy,
        }
    }

    pub(crate) fn determinant(self) -> f64 {
        self.m11 * self.m22 - self.m12 * self.m21
    }

    /// Whether an upright rectangle stays one.
    pub(crate) fn keeps_rectangles(self) -> bool {
        (self.m12 == 0.0 && self.m21 == 0.0) || (self.m11 == 0.0 && self.m22 == 0.0)
    }

    pub(crate) fn apply_rect(self, rect: Rect) -> Rect {
        let a = self.apply(Point::new(rect.left, rect.top));
        let b = self.apply(Point::new(rect.right, rect.bottom));
        Rect::new(a.x, a.y, b.x, b.y)
    }
}
