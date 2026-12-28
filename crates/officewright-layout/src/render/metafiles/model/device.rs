//! The device that the random pictures are played on: what each record does to the mapping and
//! to the clips, as [MS-EMF], [MS-WMF] and Microsoft's documentation of the calls that the records
//! play say it, and where they leave something open.

use std::rc::Rc;

/// A point of the device, whose units are those of the picture: 0, 0 is its upper left corner.
pub(super) type At = (f64, f64);
/// A point in the units of a record.
pub(super) type Unit = [i32; 2];

/// How wide and how high every picture is.
pub(super) const SIZE: f64 = 200.0;

/// A record, or the few that go together.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Op {
    /// A polygon, and a box by its corners.
    Fill(Vec<Unit>),
    Box([i32; 4]),
    /// A line of this width.
    Line(Vec<Unit>, i32),
    Letter {
        at: Unit,
        size: i32,
        /// In the advanced graphics mode.
        advanced: bool,
        own: Own,
    },
    Intersect([i32; 4]),
    Exclude([i32; 4]),
    OffsetClip(Unit),
    /// Without a figure the record comes without a path.
    ClipPath {
        figure: Vec<Unit>,
        winding: bool,
        mode: u32,
    },
    /// With the size, the kind and the size of the boxes that its header gives.
    Region {
        boxes: Vec<[i32; 4]>,
        mode: u32,
        header: [i32; 3],
    },
    NoRegion(u32),
    MetaRegion,
    Save,
    Restore(i32),
    MapMode(u32),
    WindowOrigin(Unit),
    WindowExtent(Unit),
    ViewportOrigin(Unit),
    ViewportExtent(Unit),
    OffsetWindow(Unit),
    OffsetViewport(Unit),
    /// Numerator and denominator across, then down.
    ScaleWindow([i32; 4]),
    ScaleViewport([i32; 4]),
    World([f32; 6]),
    Modify([f32; 6], u32),
    Layout(i32),
    /// A message to a printer.
    Escape(i32),
    /// A record of this type that ends before its numbers.
    Short(u32),
}

/// The box that a text's own record cuts it to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Own {
    None,
    Box([i32; 4]),
    /// The record asks for the cut and says that it has no box.
    Missing,
}

/// What may be at a place: any of the bits set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Seen(u8);

impl Seen {
    pub(super) const SHOWN: Self = Self(1);
    pub(super) const HIDDEN: Self = Self(2);
    /// Nothing says whether it shows.
    pub(super) const OPEN: Self = Self(4);

    pub(super) fn may_be(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    fn or(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Every pair of what may be here and there, joined by `join`.
    fn each(self, other: Self, join: impl Fn(Self, Self) -> Self) -> Self {
        const ALL: [Seen; 3] = [Seen::SHOWN, Seen::HIDDEN, Seen::OPEN];
        let mut all = Self(0);
        for a in ALL.into_iter().filter(|&a| self.may_be(a)) {
            for b in ALL.into_iter().filter(|&b| other.may_be(b)) {
                all = all.or(join(a, b));
            }
        }
        all
    }

    fn not(self) -> Self {
        Self(self.0 & 4 | (self.0 & 1) << 1 | (self.0 & 2) >> 1)
    }

    pub(super) fn and(self, other: Self) -> Self {
        self.each(other, |a, b| match (a, b) {
            (Self::HIDDEN, _) | (_, Self::HIDDEN) => Self::HIDDEN,
            (Self::OPEN, _) | (_, Self::OPEN) => Self::OPEN,
            _ => Self::SHOWN,
        })
    }

    fn unlike(self, other: Self) -> Self {
        self.each(other, |a, b| match (a, b) {
            (Self::OPEN, _) | (_, Self::OPEN) => Self::OPEN,
            _ if a == b => Self::HIDDEN,
            _ => Self::SHOWN,
        })
    }
}

/// Closed figures.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Figures {
    pub(super) all: Vec<Vec<At>>,
    pub(super) winding: bool,
}

/// How far `p` is from the line between `a` and `b`.
pub(super) fn distance(p: At, a: At, b: At) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    let along = if length == 0.0 {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / length).clamp(0.0, 1.0)
    };
    (p.0 - a.0 - along * dx).hypot(p.1 - a.1 - along * dy)
}

impl Figures {
    pub(super) fn one(figure: Vec<At>) -> Self {
        Self {
            all: vec![figure],
            winding: false,
        }
    }

    pub(super) fn edges(&self) -> impl Iterator<Item = (At, At)> {
        self.all.iter().flat_map(|figure| {
            let ends = figure.iter().cycle().skip(1);
            figure.iter().copied().zip(ends.copied())
        })
    }

    pub(super) fn hold(&self, p: At) -> bool {
        let mut turns = 0;
        for (a, b) in self.edges() {
            if (a.1 <= p.1) != (b.1 <= p.1) {
                let x = a.0 + (p.1 - a.1) / (b.1 - a.1) * (b.0 - a.0);
                if x > p.0 {
                    turns += if b.1 > a.1 { 1 } else { -1 };
                }
            }
        }
        if self.winding {
            turns != 0
        } else {
            turns % 2 != 0
        }
    }

    pub(super) fn edge_distance(&self, p: At) -> f64 {
        let far = self.edges().map(|(a, b)| distance(p, a, b));
        far.fold(f64::INFINITY, f64::min)
    }

    /// The least and the most of its corners.
    pub(super) fn around(&self) -> (At, At) {
        let corners = self.all.iter().flatten();
        let nothing = (
            (f64::INFINITY, f64::INFINITY),
            (f64::NEG_INFINITY, f64::NEG_INFINITY),
        );
        corners.fold(nothing, |(least, most), p| {
            (
                (least.0.min(p.0), least.1.min(p.1)),
                (most.0.max(p.0), most.1.max(p.1)),
            )
        })
    }

    /// Whether it is one upright rectangle.
    fn is_upright(&self) -> bool {
        self.all.len() == 1 && self.edges().all(|(a, b)| a.0 == b.0 || a.1 == b.1)
    }
}

/// An area that drawing is cut to.
#[derive(Debug)]
pub(super) enum Area {
    /// What there is before any clip. It holds the picture; how far past it, is
    /// "implementation-specific" ([MS-EMF] 3.1.1.2.1).
    First,
    Of(Figures),
    Moved(Rc<Area>, At),
    Both(Rc<Area>, Rc<Area>),
    Either(Rc<Area>, Rc<Area>),
    OneOf(Rc<Area>, Rc<Area>),
    Less(Rc<Area>, Rc<Area>),
}

impl Area {
    /// What may be at `p` and up to `margin` around it. `roughly`: with boxes in place of figures
    /// and nothing cut out, so that more may show.
    pub(super) fn at(&self, p: At, margin: f64, roughly: bool) -> Seen {
        let of = |area: &Self| area.at(p, margin, roughly);
        match self {
            Self::First => {
                let past = (-p.0).max(p.0 - SIZE).max(-p.1).max(p.1 - SIZE);
                if past > margin {
                    Seen::OPEN
                } else if past > -margin {
                    Seen::SHOWN.or(Seen::OPEN)
                } else {
                    Seen::SHOWN
                }
            }
            Self::Of(figures) if roughly => {
                let (least, most) = figures.around();
                let past = (least.0 - p.0).max(p.0 - most.0);
                if past.max(least.1 - p.1).max(p.1 - most.1) > margin {
                    Seen::HIDDEN
                } else {
                    Seen::SHOWN
                }
            }
            Self::Of(figures) => {
                if figures.edge_distance(p) <= margin {
                    Seen::SHOWN.or(Seen::HIDDEN)
                } else if figures.hold(p) {
                    Seen::SHOWN
                } else {
                    Seen::HIDDEN
                }
            }
            Self::Moved(area, by) => area.at((p.0 - by.0, p.1 - by.1), margin, roughly),
            Self::Both(a, b) => of(a).and(of(b)),
            Self::Either(a, b) => of(a).not().and(of(b).not()).not(),
            Self::OneOf(a, b) => of(a).unlike(of(b)),
            Self::Less(a, _) if roughly => of(a),
            Self::Less(a, b) => of(a).and(of(b).not()),
        }
    }

    /// The outlines that are not those of an upright rectangle drawing is cut to, moved by `by`.
    pub(super) fn outlines(&self, by: At, cut_out: bool, all: &mut Vec<(At, At)>) {
        match self {
            Self::First => {}
            Self::Of(figures) if !cut_out && figures.is_upright() => {}
            Self::Of(figures) => {
                let moved = |p: At| (p.0 + by.0, p.1 + by.1);
                all.extend(figures.edges().map(|(a, b)| (moved(a), moved(b))));
            }
            Self::Moved(area, far) => area.outlines((by.0 + far.0, by.1 + far.1), cut_out, all),
            Self::Both(a, b) | Self::Either(a, b) | Self::OneOf(a, b) => {
                a.outlines(by, cut_out, all);
                b.outlines(by, cut_out, all);
            }
            Self::Less(a, b) => {
                a.outlines(by, cut_out, all);
                b.outlines(by, true, all);
            }
        }
    }
}

/// A transformation of points as [MS-EMF] 2.2.28 has it: M11, M12, M21, M22, Dx, Dy.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Matrix(pub(super) [f64; 6]);

impl Matrix {
    pub(super) const SAME: Self = Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    pub(super) fn of(self, (x, y): At) -> At {
        let [a, b, c, d, dx, dy] = self.0;
        (x * a + y * c + dx, x * b + y * d + dy)
    }

    /// `self` and `next` after it.
    fn then(self, next: Self) -> Self {
        let far = next.of((self.0[4], self.0[5]));
        let along = |x: f64, y: f64| {
            let [a, b, c, d, ..] = next.0;
            (x * a + y * c, x * b + y * d)
        };
        let (x, y) = (along(self.0[0], self.0[1]), along(self.0[2], self.0[3]));
        Self([x.0, x.1, y.0, y.1, far.0, far.1])
    }

    pub(super) fn determinant(self) -> f64 {
        self.0[0] * self.0[3] - self.0[1] * self.0[2]
    }

    /// The most and the least that it makes a length longer.
    pub(super) fn scales(self) -> (f64, f64) {
        let [a, b, c, d, ..] = self.0;
        let squares = a * a + b * b + c * c + d * d;
        let area = self.determinant();
        let most =
            ((squares + (squares * squares - 4.0 * area * area).max(0.0).sqrt()) / 2.0).sqrt();
        (most, area.abs() / most)
    }

    pub(super) fn back(self, (x, y): At) -> At {
        let [a, b, c, d, dx, dy] = self.0;
        let (x, y, area) = (x - dx, y - dy, self.determinant());
        ((x * d - y * c) / area, (y * a - x * b) / area)
    }
}

/// What SaveDC keeps.
#[derive(Clone, Debug)]
pub(super) struct State {
    mode: u32,
    window: (At, At),
    viewport: (At, At),
    world: Matrix,
    /// The clip, and what SetMetaRgn has put aside; `None` before there is one.
    region: Option<Rc<Area>>,
    meta: Option<Rc<Area>>,
    /// Of a WMF picture: whether what is drawn stands where nothing says how far it is from the
    /// picture's edges. The device a WMF picture is played on is not in it, so that a unit of the
    /// device, which its viewport and its mapping modes are in, may be of any size. What is drawn
    /// in a clip stands in it all the same, as long as both have the same mapping.
    pub(super) adrift: bool,
    /// Whether the picture has said how large its units are.
    placed: bool,
    /// Whether it moved the origin of its window by numbers that [MS-WMF] 2.3.5.7 has in units of
    /// the device and OffsetWindowOrgEx in logical ones.
    origin_open: bool,
    /// Whether a mapping mode set the extent of its window, to that of the device, and that of its
    /// viewport, whose axis down it may have turned around.
    extent_open: bool,
    axes_open: bool,
}

/// What the records draw.
#[derive(Debug)]
pub(super) enum Ink {
    Fill(Figures),
    /// A line, and how wide it is at least and at most.
    Line(Vec<At>, (f64, f64)),
    /// A letter, no part of which is farther from this point.
    Letter(At, f64),
}

#[derive(Debug)]
pub(super) struct Shape {
    pub(super) ink: Ink,
    /// The clips it is in, but for the edge of the picture.
    clips: Vec<Rc<Area>>,
    pub(super) adrift: bool,
}

impl Shape {
    /// What may be at `p` and up to `margin` around it.
    pub(super) fn at(&self, p: At, margin: f64) -> Seen {
        let start = if self.adrift {
            Seen::SHOWN
        } else {
            frame().at(p, margin, false)
        };
        let clips = self.clips.iter();
        clips.fold(start, |seen, area| seen.and(area.at(p, margin, false)))
    }

    /// The outlines of its clips that are no upright rectangles.
    pub(super) fn outlines(&self) -> Vec<(At, At)> {
        let mut all = Vec::new();
        for area in &self.clips {
            area.outlines((0.0, 0.0), false, &mut all);
        }
        all
    }
}

/// The edges of the picture.
fn frame() -> Area {
    Area::Of(Figures::one(corners([0.0, 0.0, SIZE, SIZE])))
}

fn corners([left, top, right, bottom]: [f64; 4]) -> Vec<At> {
    vec![(left, top), (right, top), (right, bottom), (left, bottom)]
}

/// The order of the corners of a box is then another one than on the page of the picture.
const MIRRORED: &str = "a viewport that mirrors a WMF picture";

/// The clips at a time: what is kept and what SetMetaRgn has put aside.
type Clips = Vec<Rc<Area>>;

pub(super) struct Device {
    pub(super) wmf: bool,
    /// The device's units, across and down, and in a millimetre.
    size: At,
    in_millimetre: f64,
    pub(super) state: State,
    pub(super) saved: Vec<State>,
    /// Whether any clip was set.
    pub(super) clipped: bool,
    /// Why the picture has to be a grey box, for one, once it has a clip.
    pub(super) doubt: Option<&'static str>,
    /// Why it has to be one.
    pub(super) must: Option<&'static str>,
    /// Why it may be one: what the reader is known not to follow.
    pub(super) may: Vec<&'static str>,
    /// The clips after each move, where the edge of [`Area::First`] may have come into the picture.
    pub(super) moved: Vec<Clips>,
    /// Whether a text of the advanced mode was mirrored.
    pub(super) mirrors: bool,
    /// Whether anything stood adrift.
    lost: bool,
    pub(super) shapes: Vec<Shape>,
}

impl Device {
    /// An EMF picture says which device it was made on: 1,000 by 2,000 pixels of a tenth of a
    /// millimetre.
    pub(super) fn emf() -> Self {
        let one = ((0.0, 0.0), (1.0, 1.0));
        Self::new(false, (1000.0, 2000.0), 10.0, 1, (one, one), true)
    }

    /// A WMF picture is played with its window over all of the frame, where its header says which
    /// window that is, or else its first one. It has 144 units in an inch.
    pub(super) fn wmf(placed: bool) -> Self {
        let all = ((0.0, 0.0), (SIZE, SIZE));
        Self::new(true, (SIZE, SIZE), 144.0 / 25.4, 8, (all, all), placed)
    }

    fn new(
        wmf: bool,
        size: At,
        in_millimetre: f64,
        mode: u32,
        (window, viewport): ((At, At), (At, At)),
        placed: bool,
    ) -> Self {
        Self {
            wmf,
            size,
            in_millimetre,
            state: State {
                mode,
                window,
                viewport,
                world: Matrix::SAME,
                region: None,
                meta: None,
                adrift: !placed,
                placed,
                origin_open: false,
                extent_open: false,
                axes_open: false,
            },
            saved: Vec::new(),
            clipped: false,
            doubt: None,
            must: None,
            may: Vec::new(),
            moved: Vec::new(),
            mirrors: false,
            lost: !placed,
            shapes: Vec::new(),
        }
    }

    /// From the units of the page to those of the device.
    pub(super) fn page(&self) -> Matrix {
        let State {
            window, viewport, ..
        } = self.state;
        let (x, y) = (viewport.1.0 / window.1.0, viewport.1.1 / window.1.1);
        let (dx, dy) = (viewport.0.0 - window.0.0 * x, viewport.0.1 - window.0.1 * y);
        Matrix([x, 0.0, 0.0, y, dx, dy])
    }

    /// From the units of the records to those of the device.
    pub(super) fn map(&self) -> Matrix {
        self.state.world.then(self.page())
    }

    pub(super) fn is_placed(&self) -> bool {
        self.state.placed
    }

    pub(super) fn takes_extents(&self) -> bool {
        self.state.mode >= 7
    }

    fn figure(&self, points: &[Unit]) -> Vec<At> {
        let map = self.map();
        let points = points.iter();
        let points = points.map(|&[x, y]| map.of((f64::from(x), f64::from(y))));
        points.collect()
    }

    fn rectangle(&self, [left, top, right, bottom]: [i32; 4]) -> Figures {
        Figures::one(self.figure(&[[left, top], [right, top], [right, bottom], [left, bottom]]))
    }

    pub(super) fn has_clip(&self) -> bool {
        self.state.region.is_some() || self.state.meta.is_some()
    }

    fn clips(&self) -> Clips {
        let State { region, meta, .. } = &self.state;
        region.iter().chain(meta).cloned().collect()
    }

    fn doubt(&mut self, why: &'static str) {
        self.doubt.get_or_insert(why);
    }

    fn must(&mut self, why: &'static str) {
        self.must.get_or_insert(why);
    }

    /// A WMF picture moves what it draws next by a distance nothing gives: a clip there is stays
    /// where it is.
    fn drift(&mut self, why: &'static str) {
        if self.has_clip() {
            self.must(why);
        }
        self.state.adrift = true;
        self.lost = true;
    }

    /// Joins an area with the clip by a RegionMode ([MS-EMF] 2.1.29).
    fn join(&mut self, area: Area, mode: u32) {
        self.clipped = true;
        let area = Rc::new(area);
        let first = || Rc::new(Area::First);
        let old = self.state.region.take().unwrap_or_else(first);
        self.state.region = Some(match mode {
            1 => Rc::new(Area::Both(old, area)),
            2 => Rc::new(Area::Either(old, area)),
            3 => Rc::new(Area::OneOf(old, area)),
            4 => Rc::new(Area::Less(old, area)),
            5 => area,
            _ => {
                self.must("a way to join clips that there is none of");
                old
            }
        });
        if matches!(mode, 2 | 3) {
            self.may.push("clips joined out of several areas");
        }
    }

    /// The first corner of a box is the upper left one ([MS-WMF] 2.2.2.19, RectL), on the page.
    fn in_order(&mut self, [left, top, right, bottom]: [i32; 4]) -> bool {
        if self.takes_extents() && (self.state.extent_open || self.state.axes_open) {
            self.must("a box on a device whose axes are not known");
        }
        let Matrix([x, _, _, y, ..]) = self.page();
        f64::from(right - left) * x >= 0.0 && f64::from(bottom - top) * y >= 0.0
    }

    fn draw(&mut self, ink: Ink, own: Option<Area>) {
        let mut clips = self.clips();
        clips.extend(own.map(Rc::new));
        self.shapes.push(Shape {
            ink,
            clips,
            adrift: self.state.adrift,
        });
    }

    /// Plays a record.
    pub(super) fn play(&mut self, op: &Op) {
        let number = |[x, y]: Unit| (f64::from(x), f64::from(y));
        match op {
            Op::Fill(points) => {
                let figure = self.figure(points);
                self.draw(Ink::Fill(Figures::one(figure)), None);
            }
            Op::Box(corners) => {
                let figures = self.rectangle(*corners);
                self.draw(Ink::Fill(figures), None);
            }
            Op::Line(points, width) => {
                let (most, least) = self.map().scales();
                let width = f64::from(*width);
                let ink = Ink::Line(self.figure(points), (width * least, width * most));
                self.draw(ink, None);
            }
            Op::Letter {
                at,
                size,
                advanced,
                own,
            } => {
                self.mirrors |= *advanced && self.state.world.determinant() < 0.0;
                self.letter(*at, *size, *own);
            }
            Op::Intersect(corners) => {
                // In any order of its corners: a picture of LibreOffice's `tdf133448.docx` has
                // them in others, and the one Windows made of it the same clips.
                let area = Area::Of(self.rectangle(*corners));
                self.join(area, 1);
            }
            Op::Exclude(corners) => {
                if !self.in_order(*corners) {
                    self.must("a box cut out whose corners are in another order");
                }
                let area = Area::Of(self.rectangle(*corners));
                self.join(area, 4);
            }
            Op::OffsetClip(by) => self.offset(number(*by)),
            Op::ClipPath {
                figure,
                winding,
                mode,
            } => {
                if figure.is_empty() {
                    return self.must("a clip by a path that is not there");
                }
                let figures = Figures {
                    all: vec![self.figure(figure)],
                    winding: *winding,
                };
                if *winding && *mode == 4 {
                    self.may.push("a path cut out by the winding rule");
                }
                self.join(Area::Of(figures), *mode);
            }
            Op::Region {
                boxes,
                mode,
                header,
            } => self.region(boxes, *mode, *header),
            Op::NoRegion(mode) => {
                // "If this handle is NULL and the RGN_COPY mode is specified, the current clipping
                // region is reset to the default"; none is documented for the other modes.
                if *mode != 5 {
                    self.must("no region joined with the clip");
                }
                self.state.region = None;
            }
            Op::MetaRegion => {
                let State { region, meta, .. } = &mut self.state;
                *meta = match (region.take(), meta.take()) {
                    (Some(a), Some(b)) => Some(Rc::new(Area::Both(a, b))),
                    (a, b) => a.or(b),
                };
            }
            Op::Save => self.saved.push(self.state.clone()),
            Op::Restore(index) => self.restore(*index),
            Op::World(matrix) => {
                let world = Matrix(matrix.map(f64::from));
                self.transform(world, world);
            }
            Op::Modify(matrix, mode) => {
                let change = Matrix(matrix.map(f64::from));
                let world = self.state.world;
                match mode {
                    1 => self.state.world = Matrix::SAME,
                    2 => self.transform(change, change.then(world)),
                    3 => self.transform(change, world.then(change)),
                    4 => self.transform(change, change),
                    _ => self.doubt("a way to change the transformation that there is none of"),
                }
            }
            Op::Layout(layout) => {
                // LAYOUT_BITMAPORIENTATIONPRESERVED changes how bitmaps are copied alone.
                if layout & !8 != 0 {
                    self.doubt("a layout other than from left to right");
                }
            }
            // The clip of CLIP_TO_PATH is one of PostScript printers ([MS-WMF] 2.3.6.6).
            Op::Escape(_) => {}
            Op::Short(kind) => {
                let clips: &[u32] = if self.wmf {
                    &[0x0220, 0x0415, 0x0416, 0x012C]
                } else {
                    &[26, 29, 30, 67, 75]
                };
                if clips.contains(kind) {
                    self.must("a clip that ends early");
                } else {
                    self.doubt("a record that ends early");
                }
            }
            _ => self.place(op),
        }
    }

    fn letter(&mut self, at: Unit, size: i32, own: Own) {
        let map = self.map();
        let Matrix([x, _, _, y, ..]) = self.page();
        // The advanced mode maps letters as everything else, the compatible one stretches them by
        // the page alone; that the size of the world counts there is open.
        let world = self.state.world.scales().0;
        let most = map.scales().0.max(x.abs().max(y.abs()) * world.max(1.0));
        let own = match own {
            Own::None => None,
            Own::Missing => {
                self.must("a text cut to a box that is not there");
                None
            }
            Own::Box(corners) => {
                self.clipped = true;
                if !self.in_order(corners) {
                    self.must("a text cut to a box whose corners are in another order");
                }
                Some(Area::Of(self.rectangle(corners)))
            }
        };
        // The ink of an A of the test font is 0.6 em wide and 0.7 em high.
        let reach = f64::from(size) * 0.95 * most;
        let at = map.of((f64::from(at[0]), f64::from(at[1])));
        self.draw(Ink::Letter(at, reach), own);
    }

    /// Moves the clip, by logical units (OffsetClipRgn).
    fn offset(&mut self, by: At) {
        let map = self.map();
        let (from, to) = (map.of((0.0, 0.0)), map.of(by));
        let by = (to.0 - from.0, to.1 - from.1);
        if by == (0.0, 0.0) {
            return;
        }
        let old = self.state.region.take();
        let old = old.unwrap_or_else(|| Rc::new(Area::First));
        self.state.region = Some(Rc::new(Area::Moved(old, by)));
        if self.lost {
            self.may
                .push("a clip moved where the picture's edge is not known");
        }
        self.moved.push(self.clips());
    }

    /// Joins boxes in units of the device with the clip (ExtSelectClipRgn).
    fn region(&mut self, boxes: &[[i32; 4]], mode: u32, [size, kind, all]: [i32; 3]) {
        if self.wmf {
            // SelectClipRgn takes units of the device, of which the picture does not say how large
            // they are.
            return self.must("a region of a WMF picture");
        }
        // [MS-EMF] 2.2.25: the size "MUST be 0x00000020", the kind "MUST be 0x00000001"; the size
        // of the boxes may be 0 where it is not known (RGNDATAHEADER).
        let whole = 16 * boxes.len() as i32;
        if size != 32 || kind != 1 || !(all == whole || all == 0) {
            return self.must("a region with another header");
        }
        let boxes = boxes.iter().map(|side| corners(side.map(f64::from)));
        let figures = Figures {
            all: boxes.collect(),
            winding: true,
        };
        self.join(Area::Of(figures), mode);
    }

    fn restore(&mut self, index: i32) {
        let count = self.saved.len() as i32;
        // [MS-EMF] 2.3.11.6: it "MUST be negative". A WMF picture may name a state by its number.
        if index >= 0 && !self.wmf {
            self.doubt("a state by a number that is not below 0");
        }
        let place = if index < 0 { count + index } else { index - 1 };
        if (0..count).contains(&place) {
            self.saved.truncate(place as usize + 1);
            self.state = self.saved.pop().expect("a state");
        } else if self.clipped {
            self.must("a state that was not saved");
        }
    }

    fn transform(&mut self, change: Matrix, world: Matrix) {
        let whole = |by: Matrix| by.0.iter().all(|x| x.is_finite()) && by.determinant() != 0.0;
        if whole(change) && whole(world) {
            self.state.world = world;
        } else {
            self.doubt("a transformation that leaves nothing");
        }
    }

    /// Plays a record of the window, the viewport or the mapping mode.
    fn place(&mut self, op: &Op) {
        let number = |[x, y]: Unit| (f64::from(x), f64::from(y));
        let sum = |a: At, b: At| (a.0 + b.0, a.1 + b.1);
        let isotropic = self.state.mode == 7;
        match *op {
            Op::MapMode(mode) => self.map_mode(mode),
            Op::WindowOrigin(at) => {
                if self.has_clip() && (!self.state.placed || self.state.origin_open) {
                    self.must("a window that moves by an unknown distance");
                }
                self.state.origin_open = false;
                self.state.window.0 = number(at);
            }
            Op::OffsetWindow(by) if by != [0, 0] => {
                self.drift("a window moved by units that two documents name differently");
                self.state.origin_open = true;
                self.state.window.0 = sum(self.state.window.0, number(by));
            }
            Op::ViewportOrigin(at) => {
                self.viewport();
                self.state.viewport.0 = number(at);
            }
            Op::OffsetViewport(by) => {
                self.viewport();
                self.state.viewport.0 = sum(self.state.viewport.0, number(by));
            }
            Op::WindowExtent(extent) if self.takes_extents() => {
                if extent.contains(&0) {
                    return self.doubt("an extent of nothing");
                }
                if self.wmf {
                    self.window(isotropic);
                }
                self.state.window.1 = number(extent);
                self.adjust();
            }
            // "Ignored" in the modes of fixed units (SetViewportExtEx, SetWindowExtEx).
            Op::ViewportExtent(extent) if self.takes_extents() => {
                self.viewport();
                if extent.contains(&0) {
                    return self.doubt("an extent of nothing");
                }
                if self.wmf && extent.iter().any(|&side| side < 0) {
                    self.doubt(MIRRORED);
                }
                self.state.axes_open = false;
                self.state.viewport.1 = number(extent);
                self.adjust();
            }
            // "MUST NOT be zero" ([MS-EMF] 2.3.11.8); [MS-WMF] says nothing of it.
            Op::ScaleWindow(by) | Op::ScaleViewport(by) if by.contains(&0) => {
                // The reader does not look at the viewport of a WMF picture in fixed units.
                if self.takes_extents() || !self.wmf || matches!(op, Op::ScaleWindow(_)) {
                    self.doubt("a scale of nothing");
                }
            }
            Op::ScaleWindow([x, x_by, y, y_by]) if self.takes_extents() => {
                if self.has_clip()
                    && (!self.state.placed || self.state.origin_open || self.wmf && isotropic)
                {
                    self.must("a window scaled around an unknown point");
                }
                let extent = &mut self.state.window.1;
                extent.0 *= f64::from(x) / f64::from(x_by);
                extent.1 *= f64::from(y) / f64::from(y_by);
                self.adjust();
            }
            Op::ScaleViewport([x, x_by, y, y_by]) if self.takes_extents() => {
                self.viewport();
                if self.wmf && (x * x_by < 0 || y * y_by < 0) {
                    self.doubt(MIRRORED);
                }
                let extent = &mut self.state.viewport.1;
                extent.0 *= f64::from(x) / f64::from(x_by);
                extent.1 *= f64::from(y) / f64::from(y_by);
                self.adjust();
            }
            // Those that change nothing.
            _ => {}
        }
    }

    /// A record of the viewport of the device a WMF picture is played on.
    fn viewport(&mut self) {
        if self.wmf {
            self.drift("a viewport of an unknown device");
        }
    }

    /// The first window of a WMF picture that has no header says how large its units are, and any
    /// other scales them.
    fn window(&mut self, isotropic: bool) {
        let open = !self.state.placed || self.state.origin_open || self.state.extent_open;
        if self.has_clip() && (open || isotropic) {
            self.must("a window of an unknown scale");
        }
        if !self.state.placed && !self.state.origin_open && !self.state.extent_open {
            self.state.adrift = self.state.viewport != ((0.0, 0.0), (SIZE, SIZE));
        }
        self.state.placed = true;
        self.state.extent_open = false;
    }

    /// The extents that a mode sets are in Microsoft's article "Coordinate Mapping": a mode of
    /// fixed units has those of the device, one of equal units starts with those of tenths of a
    /// millimetre, and the freest one keeps those there are.
    fn map_mode(&mut self, mode: u32) {
        let millimetres = match mode {
            1 | 8 => 0.0,
            2 | 7 => 0.1,
            3 => 0.01,
            4 => 0.254,
            5 => 0.0254,
            6 => 25.4 / 1440.0,
            _ => return self.doubt("a mapping mode that there is none of"),
        };
        if self.wmf && (mode != self.state.mode || mode == 7) {
            self.drift("a mapping mode of an unknown device");
            self.state.extent_open = true;
            self.state.axes_open = true;
        }
        self.state.mode = mode;
        let State {
            window, viewport, ..
        } = &mut self.state;
        if mode == 1 {
            (window.1, viewport.1) = ((1.0, 1.0), (1.0, 1.0));
        } else if mode != 8 {
            let unit = millimetres * self.in_millimetre;
            window.1 = (self.size.0 / unit, self.size.1 / unit);
            viewport.1 = (self.size.0, -self.size.1);
        }
    }

    /// With the same units on both axes the viewport "MUST be adjusted" to the window ([MS-EMF]
    /// 2.1.21, MM_ISOTROPIC): it shrinks on the axis whose units are larger.
    fn adjust(&mut self) {
        if self.state.mode != 7 {
            return;
        }
        let Matrix([x, _, _, y, ..]) = self.page();
        let viewport = &mut self.state.viewport.1;
        if x.abs() > y.abs() {
            viewport.0 *= (y / x).abs();
        } else {
            viewport.1 *= (x / y).abs();
        }
    }
}

/// Whether, after any of these moves, the edge of [`Area::First`] may be in the picture where
/// nothing hides it.
pub(super) fn uncovers(moved: &[Clips]) -> bool {
    const STEP: i32 = 5;
    // Half of the way across a square of these steps.
    let margin = f64::from(STEP) * 0.71;
    let frame = frame();
    let steps = || (0..=SIZE as i32 / STEP).map(|step| f64::from(step * STEP));
    moved.iter().any(|clips| {
        steps().any(|x| {
            steps().any(|y| {
                let start = frame.at((x, y), margin, true);
                let clips = clips.iter();
                let seen = clips.fold(start, |seen, area| seen.and(area.at((x, y), margin, true)));
                seen.may_be(Seen::OPEN)
            })
        })
    })
}
