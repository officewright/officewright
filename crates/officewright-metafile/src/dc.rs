//! The device context: what GDI remembers between two calls, and the drawing itself, which
//! EMF and WMF records share.

use std::collections::BTreeSet;
use std::sync::Arc;

use officewright_core::Color;

use crate::bytes::Fields;
use crate::geometry::{Rect, Transform};
use crate::picture::{FillRule, LineCap, LineJoin, Omission, Pen, Step};
use crate::{Error, Limits, Path, Point, Result, Segment};

/// A pen as it was made, its width in logical units.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PenObject {
    pub(crate) line: Line,
    pub(crate) color: Color,
    /// `None` for a pen of one pixel whatever the scale.
    pub(crate) width: Option<f64>,
    pub(crate) cap: LineCap,
    pub(crate) join: LineJoin,
}

/// The line a pen draws.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Line {
    /// None at all (PS_NULL).
    None,
    Solid,
    /// Solid, and inside the frame of a box (PS_INSIDEFRAME).
    Inside,
    /// Dashes and gaps in turn, in widths of the pen.
    Dashed(&'static [f64]),
    /// Dashes and gaps in turn, in pixels, of a pen that has them only when it is one pixel
    /// wide.
    Fine(&'static [f64]),
    /// Dashes and gaps in turn, in logical units, or in pixels for a pen of one pixel.
    Styled(Arc<[f64]>),
}

/// The most dashes and gaps of its own a pen has in Windows (ExtCreatePen).
pub(crate) const MAX_DASHES: usize = 16;
const DASH: u32 = 1;
const ALTERNATE: u32 = 8;

impl PenObject {
    const BLACK: Self = Self {
        line: Line::Solid,
        color: Color::BLACK,
        width: None,
        cap: LineCap::Round,
        join: LineJoin::Round,
    };

    /// A pen of `style` ([MS-EMF] 2.1.25, PenStyle; [MS-WMF] 2.1.1.23), its own dashes
    /// `styled` for PS_USERSTYLE.
    pub(crate) fn new(style: u32, width: f64, color: Color, styled: &[f64]) -> Self {
        // In widths of the pen. A pen of one pixel has longer dashes, as GDI draws them.
        const GEOMETRIC: [&[f64]; 4] = [
            &[3.0, 1.0],
            &[1.0, 1.0],
            &[3.0, 1.0, 1.0, 1.0],
            &[3.0, 1.0, 1.0, 1.0, 1.0, 1.0],
        ];
        const COSMETIC: [&[f64]; 4] = [
            &[18.0, 6.0],
            &[3.0, 3.0],
            &[9.0, 6.0, 3.0, 6.0],
            &[9.0, 3.0, 3.0, 3.0, 3.0, 3.0],
        ];
        let (dashes, dashed) = if style & 0x000F_0000 != 0 {
            (GEOMETRIC, Line::Dashed as fn(_) -> _)
        } else {
            (COSMETIC, Line::Fine as fn(_) -> _)
        };
        let kind = style & 0xF;
        let line = match kind {
            5 => Line::None,
            6 => Line::Inside,
            7 if styled.iter().any(|&length| length > 0.0) => Line::Styled(styled.into()),
            ALTERNATE => Line::Fine(&[1.0, 1.0]),
            _ => kind
                .checked_sub(DASH)
                .and_then(|index| dashes.get(index as usize))
                .map_or(Line::Solid, |&dashes| dashed(dashes)),
        };
        Self {
            line,
            color,
            width: (width > 0.0).then_some(width),
            cap: match style & 0xF00 {
                0x100 => LineCap::Square,
                0x200 => LineCap::Flat,
                _ => LineCap::Round,
            },
            join: match style & 0xF000 {
                0x1000 => LineJoin::Bevel,
                0x2000 => LineJoin::Miter,
                _ => LineJoin::Round,
            },
        }
    }
}

/// A brush as it was made.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Brush {
    /// Fills nothing (BS_NULL).
    None,
    Solid(Color),
    /// A hatch or a bitmap, which is not drawn.
    Pattern,
}

impl Brush {
    /// A brush of `style` ([MS-WMF] 2.1.1.4, BrushStyle).
    pub(crate) fn new(style: u32, color: Color) -> Self {
        match style {
            0 => Self::Solid(color),
            1 => Self::None,
            _ => Self::Pattern,
        }
    }
}

/// An object of the table records select from.
#[derive(Clone, Debug)]
pub(crate) enum Object {
    Pen(PenObject),
    Brush(Brush),
    Region,
    /// Fonts and palettes.
    Other,
}

/// How logical units become those of the device ([MS-EMF] 2.1.21, MapMode).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum MapMode {
    /// One to one.
    Text,
    /// Of this many device units each, y growing upwards.
    Fixed(f64, f64),
    /// By the extents of the window and the viewport, the same on both axes.
    Isotropic,
    /// By the extents, each axis for itself.
    Anisotropic,
}

/// The mapping mode of a record, on a device of `per_millimetre` units across and down.
pub(crate) fn map_mode(mode: u32, per_millimetre: (f64, f64)) -> Option<MapMode> {
    let fixed = |millimetres| {
        let (x, y) = per_millimetre;
        MapMode::Fixed(x * millimetres, y * millimetres)
    };
    Some(match mode {
        1 => MapMode::Text,
        2 => fixed(0.1),
        3 => fixed(0.01),
        4 => fixed(0.254),
        5 => fixed(0.0254),
        6 => fixed(25.4 / 1440.0),
        7 => MapMode::Isotropic,
        8 => MapMode::Anisotropic,
        _ => return None,
    })
}

/// Whether a raster operation draws the same whatever the bitmap ([MS-WMF] 2.1.1.31):
/// black, white, the brush alone or nothing.
pub(crate) fn draws_without_source(operation: u32) -> bool {
    matches!(
        operation,
        0x0000_0042 | 0x00FF_0062 | 0x00F0_0021 | 0x00AA_0029
    )
}

/// An area drawing is cut to.
#[derive(Clone, Debug)]
struct Clip {
    path: Arc<Path>,
    rule: FillRule,
    /// The area, where it is an upright rectangle.
    rect: Option<Rect>,
}

impl Clip {
    fn rect(rect: Rect) -> Self {
        Self {
            path: Arc::new(rect.path()),
            rule: FillRule::NonZero,
            rect: Some(rect),
        }
    }
}

/// What SaveDC keeps.
#[derive(Clone, Debug)]
pub(crate) struct State {
    pub(crate) mode: MapMode,
    pub(crate) window: (Point, Point),
    pub(crate) viewport: (Point, Point),
    pub(crate) world: Transform,
    pub(crate) pen: PenObject,
    pub(crate) brush: Brush,
    /// What the box behind a text is filled with.
    pub(crate) background: Color,
    pub(crate) rule: FillRule,
    /// How colours mix with what lies under them (ROP2).
    pub(crate) mix: u32,
    pub(crate) miter_limit: f64,
    pub(crate) clockwise: bool,
    /// The current position, in logical units.
    pub(crate) position: Point,
    /// The clips SetMetaRgn put aside, and those since; drawing is cut to all of them.
    meta: Vec<Clip>,
    clips: Vec<Clip>,
}

/// GDI's default way to draw: the colour covers what lies under it.
const COPY_PEN: u32 = 13;
/// The most clips that can hold at one time. A rectangle cut out of a rectangle is one.
const MAX_CLIPS: usize = 64;

/// Plays records: what GDI remembers, and the steps drawn so far.
pub(crate) struct Dc<'l> {
    limits: &'l Limits,
    pub(crate) state: State,
    saved: Vec<State>,
    /// The path between BeginPath and the call that uses it up, and whether it is open.
    path: Option<(Path, bool)>,
    /// The size of the picture in device units, whose top left corner is the origin.
    size: (f64, f64),
    /// From the device's units to the picture's, which move with the frame.
    offset: Point,
    /// A pixel of the device, in its units.
    pixel: f64,
    /// Whether boxes end a pixel before their right and their bottom, as GDI draws them.
    exclusive: bool,
    /// The byte offset of the record being played, for errors.
    pub(crate) at: usize,
    steps: Vec<Step>,
    segments: usize,
    open: Vec<Clip>,
    pub(crate) omissions: BTreeSet<Omission>,
}

impl<'l> Dc<'l> {
    pub(crate) fn new(limits: &'l Limits, frame: Rect, pixel: f64, exclusive: bool) -> Self {
        let one = Point::new(1.0, 1.0);
        Self {
            limits,
            state: State {
                mode: MapMode::Text,
                window: (Point::default(), one),
                viewport: (Point::default(), one),
                world: Transform::IDENTITY,
                pen: PenObject::BLACK,
                brush: Brush::Solid(Color::WHITE),
                background: Color::WHITE,
                rule: FillRule::EvenOdd,
                mix: COPY_PEN,
                miter_limit: 10.0,
                clockwise: false,
                position: Point::default(),
                meta: Vec::new(),
                clips: Vec::new(),
            },
            saved: Vec::new(),
            path: None,
            size: (frame.width(), frame.height()),
            offset: Point::new(-frame.left, -frame.top),
            pixel,
            exclusive,
            at: 0,
            steps: Vec::new(),
            segments: 0,
            open: Vec::new(),
            omissions: BTreeSet::new(),
        }
    }

    /// The steps drawn, every clip ended.
    pub(crate) fn finish(mut self) -> (Vec<Step>, BTreeSet<Omission>) {
        self.steps
            .extend(self.open.drain(..).map(|_| Step::PopClip));
        (self.steps, self.omissions)
    }

    pub(crate) fn omit(&mut self, what: Omission) {
        self.omissions.insert(what);
    }

    pub(crate) fn save(&mut self) -> Result<()> {
        let maximum = self.limits.max_saved_states();
        if self.saved.len() >= maximum {
            return Err(self.over("saved drawing states", maximum));
        }
        self.saved.push(self.state.clone());
        Ok(())
    }

    /// Goes back to a saved state: the `index`th, or for a negative one that many back.
    pub(crate) fn restore(&mut self, index: i32) {
        let saved = self.saved.len();
        let target = match usize::try_from(index) {
            Ok(index) => index.checked_sub(1),
            Err(_) => saved.checked_sub(index.unsigned_abs() as usize),
        };
        if let Some(state) = target.and_then(|target| self.saved.drain(target.min(saved)..).next())
        {
            self.state = state;
        }
    }

    pub(crate) fn select(&mut self, object: &Object) {
        match object {
            Object::Pen(pen) => self.state.pen = pen.clone(),
            Object::Brush(brush) => self.state.brush = *brush,
            Object::Region | Object::Other => {}
        }
    }

    /// From logical units to those of the picture.
    fn transform(&self) -> Transform {
        let State {
            window, viewport, ..
        } = self.state;
        let ratio = |to: f64, from: f64| if from == 0.0 { 1.0 } else { to / from };
        let (x, y) = (
            ratio(viewport.1.x, window.1.x),
            ratio(viewport.1.y, window.1.y),
        );
        let (x, y) = match self.state.mode {
            MapMode::Text => (1.0, 1.0),
            MapMode::Fixed(x, y) => (x, -y),
            MapMode::Isotropic => {
                let both = x.abs().min(y.abs());
                (both.copysign(x), both.copysign(y))
            }
            MapMode::Anisotropic => (x, y),
        };
        self.state.world.then(Transform {
            m11: x,
            m12: 0.0,
            m21: 0.0,
            m22: y,
            dx: viewport.0.x + self.offset.x - window.0.x * x,
            dy: viewport.0.y + self.offset.y - window.0.y * y,
        })
    }

    fn over(&self, what: &'static str, maximum: usize) -> Error {
        Error::LimitExceeded {
            what,
            maximum,
            offset: self.at,
        }
    }

    fn count(&mut self, segments: usize) -> Result<()> {
        self.segments = self.segments.saturating_add(segments);
        let maximum = self.limits.max_segments();
        if self.segments > maximum {
            return Err(self.over("path segments", maximum));
        }
        Ok(())
    }

    // Paths.

    pub(crate) fn begin_path(&mut self) {
        self.path = Some((Path::default(), true));
    }

    pub(crate) fn end_path(&mut self) {
        if let Some((_, open)) = &mut self.path {
            *open = false;
        }
    }

    pub(crate) fn abort_path(&mut self) {
        self.path = None;
    }

    pub(crate) fn close_figure(&mut self) {
        if let Some((path, true)) = &mut self.path {
            if !path.is_empty() {
                path.push(Segment::Close);
            }
        }
    }

    pub(crate) fn draw_path(&mut self, fill: bool, stroke: bool) -> Result<()> {
        let Some((path, _)) = self.path.take() else {
            return Ok(());
        };
        if fill {
            self.fill(&path, self.state.rule, self.state.brush)?;
        }
        if stroke {
            self.stroke(path)?;
        }
        Ok(())
    }

    /// Draws a path of logical units, or adds it to the open one: filled when `fill`, then
    /// stroked.
    fn draw(&mut self, path: &Path, fill: bool) -> Result<()> {
        let transform = self.transform();
        self.draw_placed(path.map(|point| transform.apply(point)), fill)
    }

    /// [`Dc::draw`] for a path in units of the picture.
    fn draw_placed(&mut self, path: Path, fill: bool) -> Result<()> {
        if path.is_empty() {
            return Ok(());
        }
        if let Some((open, true)) = &mut self.path {
            open.extend(&path);
            return self.count(path.len());
        }
        if fill {
            self.fill(&path, self.state.rule, self.state.brush)?;
        }
        self.stroke(path)
    }

    fn fill(&mut self, path: &Path, rule: FillRule, brush: Brush) -> Result<()> {
        let color = match brush {
            Brush::None => return Ok(()),
            Brush::Pattern => {
                self.omit(Omission::Patterns);
                return Ok(());
            }
            Brush::Solid(color) => color,
        };
        let Some(color) = self.mixed(color) else {
            return Ok(());
        };
        if self.prepare(path)? {
            self.steps.push(Step::Fill {
                path: path.clone(),
                rule,
                color,
            });
        }
        Ok(())
    }

    fn stroke(&mut self, path: Path) -> Result<()> {
        let pen = &self.state.pen;
        let scale = self.transform().determinant().abs().sqrt();
        let width = pen
            .width
            .map_or(self.pixel, |width| (width * scale).max(self.pixel));
        let dashes: Vec<f64> = match &pen.line {
            Line::None => return Ok(()),
            Line::Solid | Line::Inside => Vec::new(),
            Line::Dashed(dashes) => dashes.iter().map(|length| length * width).collect(),
            Line::Fine(_) if width > self.pixel => Vec::new(),
            Line::Fine(dashes) => dashes.iter().map(|length| length * width).collect(),
            Line::Styled(dashes) => {
                let unit = if pen.width.is_some() {
                    scale
                } else {
                    self.pixel
                };
                dashes.iter().map(|length| length * unit).collect()
            }
        };
        let (cap, join) = (pen.cap, pen.join);
        let Some(color) = self.mixed(pen.color) else {
            return Ok(());
        };
        if !width.is_finite() || !dashes.iter().all(|length| length.is_finite()) {
            self.omit(Omission::Damaged);
            return Ok(());
        }
        if self.prepare(&path)? {
            self.steps.push(Step::Stroke {
                path,
                pen: Pen {
                    width,
                    color,
                    dashes,
                    cap,
                    join,
                    miter_limit: self.state.miter_limit,
                },
            });
        }
        Ok(())
    }

    /// The colour drawing in `color` leaves by the mix that is set ([MS-EMF] 2.1.2.. ROP2),
    /// or `None` when it leaves everything as it was.
    fn mixed(&mut self, color: Color) -> Option<Color> {
        match self.state.mix {
            COPY_PEN => Some(color),
            1 => Some(Color::BLACK),
            16 => Some(Color::WHITE),
            11 => None,
            _ => {
                self.omit(Omission::Mixing);
                Some(color)
            }
        }
    }

    /// Counts `path` and sets the clips it is drawn in; whether it can be drawn.
    fn prepare(&mut self, path: &Path) -> Result<bool> {
        if path.is_empty() {
            return Ok(false);
        }
        if !path.is_finite() {
            self.omit(Omission::Damaged);
            return Ok(false);
        }
        self.count(path.len())?;
        let wanted: Vec<Clip> = self.wanted().cloned().collect();
        let same = self
            .open
            .iter()
            .zip(&wanted)
            .take_while(|(open, wanted)| Arc::ptr_eq(&open.path, &wanted.path))
            .count();
        for _ in self.open.drain(same..) {
            self.steps.push(Step::PopClip);
        }
        for clip in wanted.into_iter().skip(same) {
            self.count(clip.path.len())?;
            self.steps.push(Step::PushClip {
                path: Arc::clone(&clip.path),
                rule: clip.rule,
            });
            self.open.push(clip);
        }
        Ok(true)
    }

    // Clips.

    fn wanted(&self) -> impl Iterator<Item = &Clip> {
        self.state.meta.iter().chain(&self.state.clips)
    }

    fn add_clip(&mut self, clip: Clip) -> Result<()> {
        if !clip.path.is_finite() {
            self.omit(Omission::Damaged);
            return Ok(());
        }
        if let (Some(rect), Some(last)) = (clip.rect, self.state.clips.last_mut()) {
            if let Some(inner) = last.rect {
                *last = Clip::rect(inner.intersection(rect));
                return Ok(());
            }
        }
        if self.wanted().count() >= MAX_CLIPS {
            return Err(self.over("clips at one time", MAX_CLIPS));
        }
        self.state.clips.push(clip);
        Ok(())
    }

    /// The area of a rectangle of logical units.
    fn area(&self, rect: Rect) -> Clip {
        let transform = self.transform();
        if transform.keeps_rectangles() {
            return Clip::rect(transform.apply_rect(rect).sorted());
        }
        Clip {
            path: Arc::new(rect.path().map(|point| transform.apply(point))),
            rule: FillRule::NonZero,
            rect: None,
        }
    }

    pub(crate) fn clip_rect(&mut self, rect: Rect) -> Result<()> {
        self.add_clip(self.area(rect))
    }

    /// Cuts `rect` out of the area that is drawn in.
    pub(crate) fn exclude_rect(&mut self, rect: Rect) -> Result<()> {
        self.exclude(&self.area(rect).path)
    }

    /// Cuts an area whose figures do not overlap out of the area that is drawn in: what is
    /// outside of it, up to well past the picture, is inside a figure around both.
    fn exclude(&mut self, area: &Path) -> Result<()> {
        let (width, height) = self.size;
        let mut path = Rect::new(-width, -height, 2.0 * width, 2.0 * height).path();
        path.extend(area);
        self.count(path.len())?;
        self.add_clip(Clip {
            path: Arc::new(path),
            rule: FillRule::EvenOdd,
            rect: None,
        })
    }

    /// Changes the clip by an area as `mode` says ([MS-EMF] 2.1.29, RegionMode).
    fn combine(&mut self, clip: Clip, mode: u32) -> Result<()> {
        match mode {
            1 => self.add_clip(clip),
            4 => self.exclude(&clip.path),
            5 => {
                self.state.clips.clear();
                self.add_clip(clip)
            }
            _ => {
                self.omit(Omission::Clips);
                self.state.clips.clear();
                Ok(())
            }
        }
    }

    pub(crate) fn clip_path(&mut self, mode: u32) -> Result<()> {
        let Some((path, _)) = self.path.take() else {
            return Ok(());
        };
        let clip = Clip {
            path: Arc::new(if path.is_empty() {
                Rect::default().path()
            } else {
                path
            }),
            rule: self.state.rule,
            rect: None,
        };
        self.combine(clip, mode)
    }

    /// Changes the clip by a region of device units, or takes it away when there is none.
    pub(crate) fn clip_region(&mut self, region: Option<&[Rect]>, mode: u32) -> Result<()> {
        let Some(region) = region else {
            self.state.clips.clear();
            return Ok(());
        };
        let clip = match *region {
            [] => Clip::rect(Rect::default()),
            [rect] => Clip::rect(self.placed(rect)),
            _ => Clip {
                path: Arc::new(self.region_path(region)),
                rule: FillRule::NonZero,
                rect: None,
            },
        };
        self.count(clip.path.len())?;
        self.combine(clip, mode)
    }

    /// Moves the clips by a distance in logical units.
    pub(crate) fn offset_clip(&mut self, x: f64, y: f64) -> Result<()> {
        let transform = self.transform();
        let (from, to) = (
            transform.apply(Point::default()),
            transform.apply(Point::new(x, y)),
        );
        let (dx, dy) = (to.x - from.x, to.y - from.y);
        let mut clips = std::mem::take(&mut self.state.clips);
        for clip in &mut clips {
            self.count(clip.path.len())?;
            let path = clip.path.map(|at| Point::new(at.x + dx, at.y + dy));
            if !path.is_finite() {
                self.omit(Omission::Damaged);
                continue;
            }
            clip.path = Arc::new(path);
            clip.rect = clip.rect.map(|rect| {
                Rect::new(
                    rect.left + dx,
                    rect.top + dy,
                    rect.right + dx,
                    rect.bottom + dy,
                )
            });
        }
        self.state.clips = clips;
        Ok(())
    }

    pub(crate) fn set_meta_region(&mut self) {
        let clips = std::mem::take(&mut self.state.clips);
        self.state.meta.extend(clips);
    }

    fn placed(&self, rect: Rect) -> Rect {
        Rect::new(
            rect.left + self.offset.x,
            rect.top + self.offset.y,
            rect.right + self.offset.x,
            rect.bottom + self.offset.y,
        )
        .sorted()
    }

    fn region_path(&self, region: &[Rect]) -> Path {
        let mut path = Path::default();
        for &rect in region {
            path.extend(&self.placed(rect).path());
        }
        path
    }

    /// Fills a region of device units with `brush`, or with the brush that is selected.
    pub(crate) fn fill_region(&mut self, region: &[Rect], brush: Option<Brush>) -> Result<()> {
        let path = self.region_path(region);
        let brush = brush.unwrap_or(self.state.brush);
        self.fill(&path, FillRule::NonZero, brush)
    }

    // Shapes, in logical units.

    pub(crate) fn polygon(&mut self, points: &[Point]) -> Result<()> {
        self.draw(&Path::polyline(points, true), true)
    }

    pub(crate) fn polyline(&mut self, points: &[Point]) -> Result<()> {
        self.draw(&Path::polyline(points, false), false)
    }

    pub(crate) fn curves(&mut self, points: &[Point]) -> Result<()> {
        self.draw(&Path::curves(points), false)
    }

    /// Draws several polygons as one, or several lines.
    pub(crate) fn many(&mut self, figures: &[&[Point]], close: bool) -> Result<()> {
        let mut path = Path::default();
        for points in figures {
            path.extend(&Path::polyline(points, close));
        }
        self.draw(&path, close)
    }

    /// Draws on from the current position: lines to `points`, or curves through them.
    pub(crate) fn draw_to(&mut self, points: &[Point], curves: bool) -> Result<()> {
        let Some(&end) = points.last() else {
            return Ok(());
        };
        let mut all = Vec::with_capacity(points.len() + 1);
        all.push(self.state.position);
        all.extend_from_slice(points);
        let path = if curves {
            Path::curves(&all)
        } else {
            Path::polyline(&all, false)
        };
        self.draw_on(&path)?;
        self.state.position = end;
        Ok(())
    }

    /// Draws lines, curves and moves as `kinds` say ([MS-EMF] 2.1.26, Point), from the
    /// current position on. `None` when a kind does not exist or a curve lacks points, and
    /// then nothing is drawn.
    pub(crate) fn poly_draw(&mut self, points: &[Point], kinds: &[u8]) -> Result<Option<()>> {
        let mut path = Path::default();
        path.push(Segment::Move(self.state.position));
        let mut start = self.state.position;
        let mut position = start;
        let mut pairs = points.iter().zip(kinds);
        while let Some((&point, &kind)) = pairs.next() {
            position = point;
            let mut last = kind;
            match kind & !1 {
                2 => path.push(Segment::Line(point)),
                4 => {
                    let (Some((&second, _)), Some((&end, &kind))) = (pairs.next(), pairs.next())
                    else {
                        return Ok(None);
                    };
                    path.push(Segment::Curve(point, second, end));
                    position = end;
                    last = kind;
                }
                6 => {
                    path.push(Segment::Move(point));
                    start = point;
                }
                _ => return Ok(None),
            }
            if last & 1 != 0 {
                path.push(Segment::Close);
                position = start;
            }
        }
        self.draw_on(&path)?;
        self.state.position = position;
        Ok(Some(()))
    }

    /// Draws a figure of logical units that starts at the current position. In an open path
    /// it goes on with the figure that ends there.
    fn draw_on(&mut self, path: &Path) -> Result<()> {
        let transform = self.transform();
        let placed = path.map(|point| transform.apply(point));
        let start = transform.apply(self.state.position);
        if let Some((open, true)) = &mut self.path {
            let goes_on = open.ends().is_some_and(|(end, _)| end == start)
                && open.segments().last() != Some(&Segment::Close);
            let skip = usize::from(goes_on);
            for &segment in placed.segments().iter().skip(skip) {
                open.push(segment);
            }
            return self.count(placed.len());
        }
        self.stroke(placed)
    }

    /// The box as GDI draws it, `rect` without its last pixels where they do not count.
    fn drawn_box(&self, rect: Rect) -> Rect {
        let mut rect = rect.sorted();
        if self.exclusive {
            let transform = self.transform();
            let across = (self.pixel / transform.m11.abs()).min(rect.width());
            let down = (self.pixel / transform.m22.abs()).min(rect.height());
            if transform.m11 < 0.0 {
                rect.left += across;
            } else {
                rect.right -= across;
            }
            if transform.m22 < 0.0 {
                rect.top += down;
            } else {
                rect.bottom -= down;
            }
        }
        rect
    }

    /// Draws the shape `make` gives for a box. The line of a pen that stays inside is half
    /// its width further in.
    fn boxed(&mut self, rect: Rect, make: impl Fn(Rect) -> Path) -> Result<()> {
        let rect = self.drawn_box(rect);
        let inside = match (&self.state.pen.line, self.state.pen.width) {
            (Line::Inside, Some(width)) => width / 2.0,
            _ => 0.0,
        };
        if inside == 0.0 || matches!(self.path, Some((_, true))) {
            return self.draw(&make(rect), true);
        }
        let transform = self.transform();
        let place = |path: Path| path.map(|point| transform.apply(point));
        self.fill(&place(make(rect)), self.state.rule, self.state.brush)?;
        let (across, down) = (
            inside.min(rect.width() / 2.0),
            inside.min(rect.height() / 2.0),
        );
        let line = Rect::new(
            rect.left + across,
            rect.top + down,
            rect.right - across,
            rect.bottom - down,
        );
        self.stroke(place(make(line)))
    }

    pub(crate) fn rectangle(&mut self, rect: Rect) -> Result<()> {
        self.boxed(rect, Rect::path)
    }

    pub(crate) fn ellipse(&mut self, rect: Rect) -> Result<()> {
        self.boxed(rect, Rect::ellipse)
    }

    pub(crate) fn round_rectangle(&mut self, rect: Rect, width: f64, height: f64) -> Result<()> {
        self.boxed(rect, |rect| rect.rounded(width, height))
    }

    /// Draws a part of an ellipse: that in `rect`, from the ray through `start` to the one
    /// through `end`.
    pub(crate) fn arc(&mut self, rect: Rect, start: Point, end: Point, kind: Arcs) -> Result<()> {
        let rect = self.drawn_box(rect);
        if rect.width() <= 0.0 || rect.height() <= 0.0 {
            return Ok(());
        }
        let (from, to) = (rect.angle(start), rect.angle(end));
        // GDI draws against the clock as the device shows it, unless told otherwise; the
        // angles grow with the clock where y grows downwards there too.
        let with_the_clock = self.state.clockwise == (self.transform().determinant() >= 0.0);
        let full = std::f64::consts::TAU;
        let mut sweep = (to - from).rem_euclid(full);
        if !with_the_clock {
            sweep -= full;
        }
        if sweep == 0.0 {
            sweep = full;
        }
        let mut path = rect.arc(from, sweep);
        match kind {
            Arcs::Open => self.draw(&path, false),
            Arcs::Chord => {
                path.push(Segment::Close);
                self.draw(&path, true)
            }
            Arcs::Pie => {
                path.push(Segment::Line(Point::new(
                    (rect.left + rect.right) / 2.0,
                    (rect.top + rect.bottom) / 2.0,
                )));
                path.push(Segment::Close);
                self.draw(&path, true)
            }
            Arcs::To => self.arc_to(&path),
        }
    }

    /// Draws a line from the current position to the start of an arc, then the arc.
    fn arc_to(&mut self, arc: &Path) -> Result<()> {
        let mut path = Path::default();
        path.push(Segment::Move(self.state.position));
        for &segment in arc.segments() {
            path.push(match segment {
                Segment::Move(point) => Segment::Line(point),
                other => other,
            });
        }
        self.draw_on(&path)?;
        if let Some((end, _)) = arc.ends() {
            self.state.position = end;
        }
        Ok(())
    }

    /// Draws a line to the start of an arc around `center` and then the arc, both angles in
    /// degrees against the clock from the right ([MS-EMF] 2.3.5.1, EMR_ANGLEARC).
    pub(crate) fn angle_arc(
        &mut self,
        center: Point,
        radius: f64,
        start: f64,
        sweep: f64,
    ) -> Result<()> {
        let rect = Rect::new(
            center.x - radius,
            center.y - radius,
            center.x + radius,
            center.y + radius,
        );
        self.arc_to(&rect.arc(-start.to_radians(), -sweep.to_radians()))
    }

    /// Fills a rectangle by a raster operation that needs no bitmap.
    pub(crate) fn pattern(&mut self, rect: Rect, operation: u32) -> Result<()> {
        let brush = match operation {
            0x00F0_0021 => self.state.brush,
            0x0000_0042 => Brush::Solid(Color::BLACK),
            0x00FF_0062 => Brush::Solid(Color::WHITE),
            // Leaves everything as it was.
            0x00AA_0029 => return Ok(()),
            _ => {
                self.omit(Omission::Mixing);
                return Ok(());
            }
        };
        let transform = self.transform();
        let path = rect.path().map(|point| transform.apply(point));
        let mix = std::mem::replace(&mut self.state.mix, COPY_PEN);
        let filled = self.fill(&path, FillRule::NonZero, brush);
        self.state.mix = mix;
        filled
    }

    /// Fills a rectangle with the colour behind texts.
    pub(crate) fn fill_background(&mut self, rect: Rect) -> Result<()> {
        let transform = self.transform();
        let path = rect.path().map(|point| transform.apply(point));
        let brush = Brush::Solid(self.state.background);
        self.fill(&path, FillRule::NonZero, brush)
    }

    /// Fills the pixel at a point.
    pub(crate) fn pixel(&mut self, at: Point, color: Color) -> Result<()> {
        let at = self.transform().apply(at);
        let rect = Rect::new(at.x, at.y, at.x + self.pixel, at.y + self.pixel);
        self.fill(&rect.path(), FillRule::NonZero, Brush::Solid(color))
    }
}

/// What to draw of a part of an ellipse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arcs {
    /// The line alone.
    Open,
    /// With the line between its ends, filled.
    Chord,
    /// With the lines to the middle, filled.
    Pie,
    /// With the line from the current position, which moves to its end.
    To,
}

/// A colour as records hold it ([MS-WMF] 2.2.2.8, ColorRef): red, green, blue and a byte
/// that says how to match it, which is left out.
pub(crate) fn color(fields: &mut Fields<'_>) -> Option<Color> {
    let [red, green, blue] = [fields.u8()?, fields.u8()?, fields.u8()?];
    fields.u8()?;
    Some(Color::rgb(red, green, blue))
}

/// `count` points of 32 or, when `short`, 16 bits a coordinate.
pub(crate) fn points(fields: &mut Fields<'_>, count: u32, short: bool) -> Option<Vec<Point>> {
    let count = usize::try_from(count).ok()?;
    let size = if short { 4 } else { 8 };
    let mut data = Fields::new(fields.take(count.checked_mul(size)?)?);
    (0..count)
        .map(|_| point(&mut data, short))
        .collect::<Option<Vec<_>>>()
}

pub(crate) fn point(fields: &mut Fields<'_>, short: bool) -> Option<Point> {
    Some(Point::new(
        fields.coordinate(short)?,
        fields.coordinate(short)?,
    ))
}
