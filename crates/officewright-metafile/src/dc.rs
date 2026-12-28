//! The device context: what GDI remembers between two calls, and the drawing itself, which
//! EMF and WMF records share.

use std::collections::BTreeSet;
use std::sync::Arc;

use officewright_core::Color;

use crate::bytes::Fields;
use crate::geometry::{Rect, Transform};
use crate::picture::{FillRule, LineCap, LineJoin, Omission, Pen, Step};
use crate::text::{Alignment, FontObject, Written};
use crate::{Error, FontSize, Limits, Path, Point, Result, Segment, Text, TextAlign};

/// A pen as it was made, its width in logical units.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PenObject {
    pub(crate) line: Line,
    pub(crate) color: Color,
    /// `None` for a pen of one pixel whatever the scale.
    pub(crate) width: Option<f64>,
    pub(crate) cap: LineCap,
    pub(crate) join: LineJoin,
    /// Whether the gaps between its dashes take the background's colour while that is opaque:
    /// for the pens of CreatePen, not for those of ExtCreatePen (SetBkMode).
    pub(crate) fills_gaps: bool,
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
const GEOMETRIC_PEN: u32 = 0x0001_0000;

impl PenObject {
    const BLACK: Self = Self {
        line: Line::Solid,
        color: Color::BLACK,
        width: None,
        cap: LineCap::Round,
        join: LineJoin::Round,
        fills_gaps: true,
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
            fills_gaps: true,
        }
    }

    /// A pen of ExtCreatePen ([MS-EMF] 2.2.20, LogPenEx). Without PS_GEOMETRIC it is one
    /// pixel wide, and its own dashes are in pixels.
    pub(crate) fn extended(style: u32, width: f64, color: Color, styled: &[f64]) -> Self {
        let mut pen = Self::new(style, width, color, styled);
        pen.fills_gaps = false;
        if style & GEOMETRIC_PEN == 0 {
            pen.width = None;
        }
        pen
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
    Font(FontObject),
    /// Palettes.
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

impl MapMode {
    /// Whether a record may change the extents of the window and the viewport: a mode of fixed
    /// units ignores the change (SetWindowExtEx).
    pub(crate) fn takes_extents(self) -> bool {
        matches!(self, Self::Isotropic | Self::Anisotropic)
    }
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

/// Takes the state to go back to off those in `saved`, with all that were saved after it: the
/// `index`th, or for a negative one that many back.
pub(crate) fn restored<T>(saved: &mut Vec<T>, index: i32) -> Option<T> {
    let target = match usize::try_from(index) {
        Ok(index) => index.checked_sub(1),
        Err(_) => saved.len().checked_sub(index.unsigned_abs() as usize),
    }?;
    saved.drain(target.min(saved.len())..).next()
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
enum Clip {
    /// An upright rectangle.
    Rect(Rect),
    /// All but these rectangles, which do not overlap: a picture is often cut out of the
    /// lines of text around it with hundreds of them.
    Without(Arc<Vec<Rect>>),
    /// All but what is inside of this by the even-odd rule.
    Outside(Arc<Path>),
    Path(Arc<Path>, FillRule),
}

/// The most rectangles cut out in one clip, and the most pieces one more is cut into so that
/// it overlaps none of them; past them it starts a clip of its own.
const MAX_HOLES: usize = 256;
const MAX_PIECES: usize = 16;

impl Clip {
    /// Whether two clips are the same one, or the same rectangle.
    fn is(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Rect(a), Self::Rect(b)) => a == b,
            (Self::Without(a), Self::Without(b)) => Arc::ptr_eq(a, b),
            (Self::Outside(a), Self::Outside(b)) => Arc::ptr_eq(a, b),
            (Self::Path(a, _), Self::Path(b, _)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// The box around what it lets show; `None` for one that only cuts something out.
    fn bounds(&self) -> Option<Rect> {
        match self {
            Self::Rect(rect) => Some(*rect),
            Self::Path(path, _) => path.bounds(),
            Self::Without(_) | Self::Outside(_) => None,
        }
    }

    /// The path around it, for a picture of `size`: what is outside of an area cut out, up to
    /// well past the picture, is between it and a rectangle around both.
    fn path(&self, size: (f64, f64)) -> (Arc<Path>, FillRule) {
        match self {
            Self::Rect(rect) => (Arc::new(rect.path()), FillRule::NonZero),
            Self::Without(holes) => {
                let mut path = around(size);
                for hole in holes.iter() {
                    path.extend(&hole.path());
                }
                (Arc::new(path), FillRule::EvenOdd)
            }
            Self::Outside(area) => {
                let mut path = around(size);
                path.extend(area);
                (Arc::new(path), FillRule::EvenOdd)
            }
            Self::Path(path, rule) => (Arc::clone(path), *rule),
        }
    }
}

/// A rectangle around all that a picture of `size` shows.
fn around((width, height): (f64, f64)) -> Path {
    Rect::new(-width, -height, 2.0 * width, 2.0 * height).path()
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
    /// What the box behind a text is filled with, and the gaps between dashes while the
    /// background is `opaque`.
    pub(crate) background: Color,
    pub(crate) opaque: bool,
    pub(crate) font: FontObject,
    pub(crate) text_color: Color,
    pub(crate) alignment: Alignment,
    /// What is added to the width of each character, and of each space.
    pub(crate) spacing: (f64, f64),
    /// Where the last text ended that moved the current position by a length only its font
    /// knows: about there.
    after_text: Option<Point>,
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
    /// Where `clips` hold as they are. Past it the area GDI starts with may end, which is
    /// "implementation-specific" ([MS-EMF] 3.1.1.2.1), and which OffsetClipRgn moves too.
    certain: Rect,
    /// Whether the picture said how its units are placed. A WMF picture without a header that
    /// places it has not before it sets the extent of its window.
    pub(crate) placed: bool,
    /// What a WMF picture may mean otherwise than it is taken, until it sets it again.
    pub(crate) guessed: Guessed,
}

/// What is not known of the window, and whether the viewport is another one than the picture's
/// frame.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Guessed {
    pub(crate) origin: bool,
    pub(crate) extent: bool,
    pub(crate) viewport: bool,
    /// Which way the axes of the viewport run, which a mapping mode may have turned around.
    pub(crate) axes: bool,
}

/// GDI's default way to draw: the colour covers what lies under it.
const COPY_PEN: u32 = 13;
/// The mode of a background that lets what lies under it show ([MS-EMF] 2.1.4).
pub(crate) const TRANSPARENT: u32 = 1;
/// The most clips that are followed at one time.
const MAX_CLIPS: usize = 64;
/// How far clips move at once: past any picture.
const FARTHEST: f64 = 1e12;
const EVERYWHERE: Rect = Rect {
    left: f64::NEG_INFINITY,
    top: f64::NEG_INFINITY,
    right: f64::INFINITY,
    bottom: f64::INFINITY,
};
/// A part of a unit that numbers lose, and nobody sees.
const NOTHING: f64 = 0.001;

/// A path records make.
#[derive(Debug, Default)]
struct Outline {
    path: Path,
    /// Whether EndPath has come: nothing more is added to it.
    ended: bool,
    /// Whether a line from where the last figure ends goes on with it. After a move to that
    /// very point, or once the figure is closed, it starts another one.
    goes_on: bool,
    /// Whether something was left out since it began, which may be a part of it, or a saved state
    /// came back, which may have a path of its own.
    partial: bool,
}

/// Plays records: what GDI remembers, and the steps drawn so far.
pub(crate) struct Dc<'l> {
    limits: &'l Limits,
    pub(crate) state: State,
    saved: Vec<State>,
    /// The path between BeginPath and the call that uses it up.
    path: Option<Outline>,
    /// The size of the picture in device units, whose top left corner is the origin.
    size: (f64, f64),
    /// From the device's units to the picture's, which move with the frame.
    offset: Point,
    /// A pixel of the device, in its units.
    pixel: f64,
    /// How much higher than wide a pixel of the device is.
    shape: f64,
    /// Whether boxes end a pixel before their right and their bottom, as GDI draws them.
    exclusive: bool,
    /// The byte offset of the record being played, for errors.
    pub(crate) at: usize,
    steps: Vec<Step>,
    segments: usize,
    open: Vec<Clip>,
    /// Whether any clip was set yet.
    clipped: bool,
    /// Whether a record came after which it is not known where on the device a clip and what is
    /// drawn in it are.
    doubtful: bool,
    /// The area the picture shows, which the area GDI starts with holds.
    shown: Rect,
    pub(crate) omissions: BTreeSet<Omission>,
}

impl<'l> Dc<'l> {
    /// On a device whose pixels are square, unless [`with_shape`](Self::with_shape) says other.
    pub(crate) fn new(limits: &'l Limits, frame: Rect, pixel: f64, exclusive: bool) -> Self {
        let one = Point::new(1.0, 1.0);
        let shown = Rect::new(0.0, 0.0, frame.width(), frame.height());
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
                opaque: true,
                font: FontObject::system(),
                text_color: Color::BLACK,
                alignment: Alignment::default(),
                spacing: (0.0, 0.0),
                after_text: None,
                rule: FillRule::EvenOdd,
                mix: COPY_PEN,
                miter_limit: 10.0,
                clockwise: false,
                position: Point::default(),
                meta: Vec::new(),
                clips: Vec::new(),
                certain: shown,
                placed: true,
                guessed: Guessed::default(),
            },
            saved: Vec::new(),
            path: None,
            size: (frame.width(), frame.height()),
            offset: Point::new(-frame.left, -frame.top),
            pixel,
            shape: 1.0,
            exclusive,
            at: 0,
            steps: Vec::new(),
            segments: 0,
            open: Vec::new(),
            clipped: false,
            doubtful: false,
            shown,
            omissions: BTreeSet::new(),
        }
    }

    /// On a device of `per_millimetre` units across and down.
    pub(crate) fn with_shape(self, (across, down): (f64, f64)) -> Self {
        Self {
            shape: across / down,
            ..self
        }
    }

    /// The steps drawn, every clip ended.
    pub(crate) fn finish(mut self) -> (Vec<Step>, BTreeSet<Omission>) {
        // After a damaged record, or one that leaves a doubt, the clips may have something else
        // in them than what the steps draw there.
        if self.clipped && (self.doubtful || self.omissions.contains(&Omission::Damaged)) {
            self.omissions.insert(Omission::Clips);
        }
        self.steps
            .extend(self.open.drain(..).map(|_| Step::PopClip));
        (self.steps, self.omissions)
    }

    /// Lays the device out as SetLayout says ([MS-EMF] 2.3.11.17, [MS-WMF] 2.3.5.16): the steps
    /// follow one from left to right alone. Whether bitmaps are kept as they are changes no clip;
    /// other flags are not documented there.
    pub(crate) fn lay_out(&mut self, layout: u32) {
        const FROM_THE_RIGHT: u32 = 1;
        const KEEPS_BITMAPS: u32 = 8;
        if layout & !KEEPS_BITMAPS != 0 {
            self.doubt();
        }
        if layout & FROM_THE_RIGHT != 0 {
            self.omit(Omission::Other);
        }
    }

    /// Notes a value that the specification does not allow, or a setting that is not followed,
    /// of a record that places what is drawn: no clip of the picture is sure after it.
    pub(crate) fn doubt(&mut self) {
        self.doubtful = true;
    }

    /// Notes that what is drawn from here on stands elsewhere on the device than before, how far
    /// is not known. A clip that is set stays where it is, and where the picture's edge is, is not
    /// known either.
    pub(crate) fn elsewhere(&mut self) {
        self.stands(Rect::default());
    }

    /// Notes that what is drawn from here on fills the picture's frame, wherever it stood before.
    pub(crate) fn in_place(&mut self) {
        self.stands(self.picture());
        self.state.placed = true;
    }

    fn stands(&mut self, shown: Rect) {
        if self.wanted().next().is_some() {
            self.omit(Omission::Clips);
        }
        self.shown = shown;
        self.state.certain = shown;
    }

    pub(crate) fn omit(&mut self, what: Omission) {
        self.omissions.insert(what);
        if let Some(outline) = &mut self.path {
            outline.partial = true;
        }
    }

    pub(crate) fn save(&mut self) -> Result<()> {
        let maximum = self.limits.max_saved_states();
        if self.saved.len() >= maximum {
            return Err(self.over("saved drawing states", maximum));
        }
        self.saved.push(self.state.clone());
        Ok(())
    }

    /// Goes back to a saved state, as [`restored`] finds it. When there is none of that number,
    /// which of the clips there were are to hold from here on is not known.
    pub(crate) fn restore(&mut self, index: i32) {
        if let Some(state) = restored(&mut self.saved, index) {
            self.state = state;
            if let Some(outline) = &mut self.path {
                outline.partial = true;
            }
        } else if self.clipped {
            self.omit(Omission::Clips);
        }
    }

    pub(crate) fn select(&mut self, object: &Object) {
        match object {
            Object::Pen(pen) => self.state.pen = pen.clone(),
            Object::Brush(brush) => self.state.brush = *brush,
            Object::Font(font) => self.state.font = font.clone(),
            // Selecting a region sets the clip to it, as SelectClipRgn does.
            Object::Region => self.omit(Omission::Clips),
            Object::Other => {}
        }
    }

    /// From logical units to those of the picture.
    fn transform(&self) -> Transform {
        self.state.world.then(self.page())
    }

    /// From the units of the page, after the world transformation, to those of the picture.
    fn page(&self) -> Transform {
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
        Transform {
            m11: x,
            m12: 0.0,
            m21: 0.0,
            m22: y,
            dx: viewport.0.x + self.offset.x - window.0.x * x,
            dy: viewport.0.y + self.offset.y - window.0.y * y,
        }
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
        self.path = Some(Outline::default());
    }

    pub(crate) fn end_path(&mut self) {
        if let Some(outline) = &mut self.path {
            outline.ended = true;
        }
    }

    pub(crate) fn abort_path(&mut self) {
        self.path = None;
    }

    pub(crate) fn close_figure(&mut self) {
        if let Some(outline) = self.outline() {
            if outline.path.end().is_some() {
                outline.path.push(Segment::Close);
            }
        }
    }

    /// The path drawing is added to, if there is one.
    fn outline(&mut self) -> Option<&mut Outline> {
        self.path.as_mut().filter(|outline| !outline.ended)
    }

    pub(crate) fn move_to(&mut self, point: Point) {
        self.state.position = point;
        self.start_figure();
    }

    /// Lets the next line start a figure of its own.
    fn start_figure(&mut self) {
        if let Some(outline) = self.outline() {
            outline.goes_on = false;
        }
    }

    pub(crate) fn draw_path(&mut self, fill: bool, stroke: bool) -> Result<()> {
        let Some(Outline { mut path, .. }) = self.path.take() else {
            return Ok(());
        };
        if fill {
            self.fill(&path, self.state.rule, self.state.brush)?;
            // Filling and stroking in one draws the closing lines too ([MS-EMF] 2.3.5.38).
            path = path.closed();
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
        if let Some(outline) = self.outline() {
            outline.path.extend(&path);
            outline.goes_on = false;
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
        let (cap, join, color) = (pen.cap, pen.join, pen.color);
        let gaps = pen.fills_gaps && self.state.opaque && !dashes.is_empty();
        if !width.is_finite() || !dashes.iter().all(|length| length.is_finite()) {
            self.omit(Omission::Damaged);
            return Ok(());
        }
        let behind = gaps.then(|| (path.clone(), self.state.background, Vec::new()));
        for (path, color, dashes) in behind.into_iter().chain([(path, color, dashes)]) {
            let Some(color) = self.mixed(color) else {
                return Ok(());
            };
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
        self.enter(path.len())?;
        Ok(true)
    }

    /// Counts `segments` and sets the clips that hold for what is drawn next.
    fn enter(&mut self, segments: usize) -> Result<()> {
        self.count(segments)?;
        let wanted: Vec<Clip> = self.wanted().cloned().collect();
        let same = self
            .open
            .iter()
            .zip(&wanted)
            .take_while(|(open, wanted)| open.is(wanted))
            .count();
        for _ in self.open.drain(same..) {
            self.steps.push(Step::PopClip);
        }
        for clip in wanted.into_iter().skip(same) {
            let (path, rule) = clip.path(self.size);
            self.count(path.len())?;
            self.steps.push(Step::PushClip { path, rule });
            self.open.push(clip);
        }
        Ok(())
    }

    // Text.

    /// Counts the characters of a text, each as a segment. It comes before they are read,
    /// since many texts of one record can name the same ones.
    pub(crate) fn count_characters(&mut self, characters: usize) -> Result<()> {
        self.count(characters)
    }

    /// Draws a line of text, inside `clip` alone when there is one.
    pub(crate) fn write(&mut self, mut written: Written, clip: Option<Rect>) -> Result<()> {
        let alignment = self.state.alignment;
        if alignment.at_position() {
            written.at = self.state.position;
        }
        if written.text.is_empty() {
            return Ok(());
        }
        let follows = alignment.at_position() && self.state.after_text == Some(written.at);
        let (placed, along) = self.place(&written);
        if alignment.at_position() {
            let known = !written.advances.is_empty();
            let length = if known {
                written.advances.iter().sum()
            } else {
                // About as long as the text is; `follows` tells who draws it to look.
                let height = self.state.font.height.abs();
                written.text.chars().count() as f64 * height / 2.0
            };
            let by = match alignment.along() {
                TextAlign::Left => length,
                TextAlign::Center => 0.0,
                TextAlign::Right => -length,
            };
            let at = written.at;
            self.state.position = Point::new(at.x + along.x * by, at.y + along.y * by);
            // The text after it goes on from an end that is not known either.
            self.state.after_text = (!known || follows).then_some(self.state.position);
        }
        let Some(text) = placed.filter(|_| self.path.is_none()) else {
            // The outlines of the characters would be part of the path.
            self.omit(Omission::Text);
            return Ok(());
        };
        let clips = clip.map(|clip| {
            let clips = self.state.clips.clone();
            self.need_order(clip);
            self.clip_rect(clip);
            clips
        });
        let entered = self.enter(0);
        if let Some(clips) = clips {
            self.state.clips = clips;
        }
        entered?;
        self.steps
            .push(Step::Text(Box::new(Text { follows, ..text })));
        Ok(())
    }

    /// `written` in the picture, and the way it runs in logical units; `None` for a text that
    /// is mirrored or has no size. How a font is turned and stretched is in [MS-EMF] 2.1.16
    /// (GraphicsMode): in the advanced mode it goes with the world transformation, in the
    /// compatible one it stands upright on the device whatever the mapping, as high as the
    /// scale down the page makes it and as wide as its shapes are. GDI knows no world
    /// transformation in the compatible mode, but programs write one beside texts of that mode:
    /// its scale counts, not its turn.
    ///
    /// A device whose pixels the header gives as narrower than high, or wider, is the exception:
    /// a mapping that makes up for them stretches the letters too, up to the shape of a pixel.
    /// The pictures Word writes on such a device give their letters places that fit only that,
    /// and those whose mapping leaves the pixels as they are places that fit letters in their
    /// own shapes. A hypothesis until a Word render (#898).
    fn place(&self, written: &Written) -> (Option<Text>, Point) {
        let font = &self.state.font;
        let world = self.state.world;
        // The scales of the page, and whether its units grow against those of the device.
        let page = self.page();
        let (across, down) = (page.m11.abs(), page.m22.abs());
        let flipped = page.m22 < 0.0;
        let up = if flipped { 1.0 } else { -1.0 };
        let (sin, cos) = font.escapement.to_radians().sin_cos();
        let along = Point::new(cos * page.m11.signum(), sin * up);
        // Without the mirroring of the page, which turns no text around.
        let mirror = if flipped != (page.m11 < 0.0) {
            -1.0
        } else {
            1.0
        };
        // The scales of the compatible mode, for places and for letters.
        let places = (
            across * world.m11.hypot(world.m12),
            down * world.m21.hypot(world.m22),
        );
        let (least, most) = (self.shape.min(1.0), self.shape.max(1.0));
        let letters = places.1 * (places.0 / places.1).max(least).min(most);
        let turned = |x: f64, y: f64| {
            if !written.advanced {
                return Point::new(x * letters, y * places.1);
            }
            Point::new(
                (x * world.m11 + y * world.m21 * mirror) * across,
                (x * world.m12 * mirror + y * world.m22) * down,
            )
        };
        let (run, fall) = (turned(cos, -sin), turned(sin, cos));
        let wide = run.x.hypot(run.y);
        let area = run.x * fall.y - run.y * fall.x;
        let high = area / wide;
        // How long a unit along the line is.
        let unit = if written.advanced {
            wide
        } else {
            (cos * places.0).hypot(sin * places.1)
        };
        let height = font.height.abs() * high;
        let at = self.transform().apply(written.at);
        // Letters keep a width where the scale across is nothing, which leaves none to see.
        let flat = !written.advanced && places.0 <= 0.0;
        if !area.is_finite() || area <= 0.0 || !wide.is_finite() || flat {
            return (None, along);
        }
        let alignment = self.state.alignment;
        let (character_spacing, word_spacing) = self.state.spacing;
        let text = Text {
            font: Arc::clone(&font.font),
            size: match font.height {
                0.0 => FontSize::Line(font.pixels * self.pixel),
                below if below < 0.0 => FontSize::Em(height),
                _ => FontSize::Line(height),
            },
            stretch: wide / high,
            average_width: (font.width > 0.0).then_some(font.width * unit),
            color: self.state.text_color,
            background: self.state.opaque.then_some(self.state.background),
            at,
            align: alignment.along(),
            origin: alignment.across(),
            advances: written.advances.iter().map(|by| by * unit).collect(),
            character_spacing: character_spacing * unit,
            word_spacing: word_spacing * unit,
            // Without the sign of a zero.
            angle: (-run.y).atan2(run.x).to_degrees() + 0.0,
            right_to_left: written.right_to_left || alignment.right_to_left(),
            follows: false,
            text: written.text.clone(),
        };
        (Some(text).filter(Text::is_finite), along)
    }

    // Clips.

    fn wanted(&self) -> impl Iterator<Item = &Clip> {
        self.state.meta.iter().chain(&self.state.clips)
    }

    /// Notes a clip that is not followed because it is damaged, or past all numbers.
    pub(crate) fn damaged_clip(&mut self) {
        self.omit(Omission::Damaged);
        self.omit(Omission::Clips);
    }

    /// Cuts what is drawn to `clip` too. One more than can hold at one time is not followed.
    fn add_clip(&mut self, clip: Clip) {
        self.clipped = true;
        if self.wanted().count() < MAX_CLIPS {
            self.state.clips.push(clip);
        } else {
            self.omit(Omission::Clips);
        }
    }

    fn clip_to(&mut self, rect: Rect) {
        if !rect.is_finite() {
            return self.damaged_clip();
        }
        for clip in &mut self.state.clips {
            if let Clip::Rect(clip) = clip {
                *clip = clip.intersection(rect);
                return;
            }
        }
        self.add_clip(Clip::Rect(rect));
    }

    fn clip_to_path(&mut self, path: Path, rule: FillRule) {
        if path.is_finite() {
            self.add_clip(Clip::Path(Arc::new(path), rule));
        } else {
            self.damaged_clip();
        }
    }

    /// Cuts `rect` out of the area that is drawn in: together with what the last such clip cuts
    /// out, while there is room in it. The full ones before it are not looked at, since a
    /// picture may have a record for every few bytes of it.
    fn cut_out(&mut self, rect: Rect) {
        if !rect.is_finite() {
            return self.damaged_clip();
        }
        let last = self
            .state
            .clips
            .iter_mut()
            .rev()
            .find_map(|clip| match clip {
                Clip::Without(holes) => Some(holes),
                _ => None,
            });
        if let Some(holes) = last {
            let room = MAX_HOLES.saturating_sub(holes.len()).min(MAX_PIECES);
            if let Some(pieces) = rect.without(holes, room) {
                if !pieces.is_empty() {
                    Arc::make_mut(holes).extend(pieces);
                }
                return;
            }
        }
        self.add_clip(Clip::Without(Arc::new(vec![rect])));
    }

    /// The area of a rectangle of logical units, where it is an upright rectangle too.
    fn upright(&self, rect: Rect) -> std::result::Result<Rect, Path> {
        let transform = self.transform();
        if transform.keeps_rectangles() {
            Ok(transform.apply_rect(rect).sorted())
        } else {
            Err(rect.path().map(|point| transform.apply(point)))
        }
    }

    /// Notes a clip that is not followed where the first corner of `rect` is not the upper left
    /// one, or the other not the lower right one, or where that is not known: what GDI does then
    /// is known of IntersectClipRect alone.
    fn need_order(&mut self, rect: Rect) {
        let page = self.page();
        let Guessed { extent, axes, .. } = self.state.guessed;
        let open = self.state.mode.takes_extents() && (extent || axes);
        if open || rect.width() * page.m11 < 0.0 || rect.height() * page.m22 < 0.0 {
            self.omit(Omission::Clips);
        }
    }

    /// Cuts what is drawn to a rectangle of logical units, given by any two opposite corners:
    /// LibreOffice's `tdf133448.docx` holds a WMF picture that Windows made of the EMF one in it,
    /// and the clips that have their corners in another order there have them in order in it.
    pub(crate) fn clip_rect(&mut self, rect: Rect) {
        match self.upright(rect) {
            Ok(rect) => self.clip_to(rect),
            Err(path) => self.clip_to_path(path, FillRule::NonZero),
        }
    }

    /// Cuts a rectangle of logical units out of the area that is drawn in.
    pub(crate) fn exclude_rect(&mut self, rect: Rect) {
        self.need_order(rect);
        match self.upright(rect) {
            Ok(rect) => self.cut_out(rect),
            Err(path) => self.exclude(path),
        }
    }

    /// Cuts what is inside of `area` by the even-odd rule out of the area that is drawn in.
    fn exclude(&mut self, area: Path) {
        if area.is_finite() {
            self.add_clip(Clip::Outside(Arc::new(area)));
        } else {
            self.damaged_clip();
        }
    }

    /// Gets the clips ready for an area that `mode` combines with them ([MS-EMF] 2.1.29,
    /// RegionMode): whether what is drawn is to be cut to it, or it is cut out of that;
    /// `None` for the other modes, which are not followed.
    fn combine(&mut self, mode: u32) -> Option<bool> {
        match mode {
            1 => Some(true),
            4 => Some(false),
            5 => {
                self.state.clips.clear();
                self.state.certain = EVERYWHERE;
                Some(true)
            }
            _ => {
                self.omit(Omission::Clips);
                self.state.clips.clear();
                None
            }
        }
    }

    pub(crate) fn clip_path(&mut self, mode: u32) {
        // SelectClipPath needs a closed path. What the clip is without one, or when a part of the
        // path was left out, is not known.
        let whole =
            |outline: &Outline| outline.ended && !outline.partial && !outline.path.is_empty();
        let Some(Outline { path, .. }) = self.path.take().filter(whole) else {
            return self.omit(Omission::Clips);
        };
        let rule = self.state.rule;
        match self.combine(mode) {
            Some(true) => self.clip_to_path(path, rule),
            Some(false) if rule == FillRule::EvenOdd => self.exclude(path),
            // What is outside of figures that go around each other is no path of theirs.
            Some(false) => self.omit(Omission::Clips),
            None => {}
        }
    }

    /// Changes the clip by a region of device units, or takes it away when there is none. The
    /// specification says logical units (2.3.2.2), but the call the record plays takes those of
    /// the device (ExtSelectClipRgn). Other areas that it gives in logical units are in those of
    /// the device too, such as the bounds of the shapes in image5.emf of POI's
    /// `aascu.org_workarea_downloadasset.aspx_id=5864.pptx`.
    pub(crate) fn clip_region(&mut self, region: Option<&[Rect]>, mode: u32) {
        let Some(region) = region else {
            // ExtSelectClipRgn takes none in this mode alone.
            if mode != 5 {
                self.omit(Omission::Clips);
            }
            self.state.clips.clear();
            self.state.certain = self.shown;
            return;
        };
        // The corners of its boxes are in order.
        if region.iter().any(|&rect| rect != rect.sorted()) {
            return self.damaged_clip();
        }
        match (self.combine(mode), region) {
            (Some(true), []) => self.clip_to(Rect::default()),
            (Some(true), &[rect]) => self.clip_to(self.placed(rect)),
            (Some(true), _) => self.clip_to_path(self.region_path(region), FillRule::NonZero),
            (Some(false), _) => {
                for &rect in region {
                    self.cut_out(self.placed(rect));
                }
            }
            (None, _) => {}
        }
    }

    /// Moves the clips by a distance in logical units.
    pub(crate) fn offset_clip(&mut self, x: f64, y: f64) -> Result<()> {
        let transform = self.transform();
        let (from, to) = (
            transform.apply(Point::default()),
            transform.apply(Point::new(x, y)),
        );
        let (dx, dy) = (to.x - from.x, to.y - from.y);
        // What moves is finite, so that only the distance could make it something else.
        if !(dx.abs() < FARTHEST && dy.abs() < FARTHEST) {
            self.damaged_clip();
            return Ok(());
        }
        let mut clips = std::mem::take(&mut self.state.clips);
        for clip in &mut clips {
            match clip {
                Clip::Rect(rect) => *rect = rect.moved(dx, dy),
                Clip::Without(holes) => {
                    self.count(holes.len())?;
                    let moved = holes.iter().map(|hole| hole.moved(dx, dy)).collect();
                    *holes = Arc::new(moved);
                }
                Clip::Outside(path) | Clip::Path(path, _) => {
                    self.count(path.len())?;
                    *path = Arc::new(path.map(|at| Point::new(at.x + dx, at.y + dy)));
                }
            }
        }
        self.state.clips = clips;
        // The edge of the area GDI starts with moves too, unless a clip hides it.
        let certain = self.state.certain.moved(dx, dy);
        let bounds = self.wanted().filter_map(Clip::bounds);
        let left = bounds.fold(self.picture(), Rect::intersection);
        let some = left.width() > 0.0 && left.height() > 0.0;
        if (dx, dy) != (0.0, 0.0) && some && !certain.widened(NOTHING).holds(left) {
            self.omit(Omission::Clips);
        }
        self.state.certain = certain;
        Ok(())
    }

    pub(crate) fn set_meta_region(&mut self) {
        let clips = std::mem::take(&mut self.state.clips);
        self.state.meta.extend(clips);
        self.state.certain = self.shown;
    }

    /// The area of the picture.
    fn picture(&self) -> Rect {
        let (width, height) = self.size;
        Rect::new(0.0, 0.0, width, height)
    }

    fn placed(&self, rect: Rect) -> Rect {
        rect.moved(self.offset.x, self.offset.y).sorted()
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
        let mut position = self.state.position;
        let mut start = position;
        // Whether the next line starts a figure.
        let mut moved = true;
        let moves_first = kinds.first().is_some_and(|kind| kind & !1 == 6);
        let mut pairs = points.iter().zip(kinds);
        while let Some((&point, &kind)) = pairs.next() {
            if kind & !1 == 6 {
                (position, start, moved) = (point, point, true);
                continue;
            }
            if std::mem::take(&mut moved) {
                path.push(Segment::Move(position));
            }
            let mut last = kind;
            position = point;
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
                _ => return Ok(None),
            }
            if last & 1 != 0 {
                path.push(Segment::Close);
                (position, moved) = (start, true);
            }
        }
        if moves_first {
            self.start_figure();
        }
        self.draw_on(&path)?;
        if moved {
            self.start_figure();
        }
        self.state.position = position;
        Ok(Some(()))
    }

    /// Draws a figure of logical units that starts at the current position. In an open path
    /// it goes on with the figure that ends there.
    fn draw_on(&mut self, path: &Path) -> Result<()> {
        let transform = self.transform();
        let placed = path.map(|point| transform.apply(point));
        let start = transform.apply(self.state.position);
        if let Some(outline) = self.outline() {
            // It may have moved by another transformation or a saved state.
            let goes_on = outline.goes_on && outline.path.end() == Some(start);
            for &segment in placed.segments().iter().skip(usize::from(goes_on)) {
                outline.path.push(segment);
            }
            outline.goes_on = true;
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
        if inside == 0.0 || self.outline().is_some() {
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
        // angles grow with the clock where y grows downwards there too. With a world
        // transformation, which only the advanced mode has, the arc is turned around with
        // the rest ([MS-EMF] 2.1.16, GraphicsMode).
        let turned =
            self.state.world == Transform::IDENTITY && self.transform().determinant() < 0.0;
        let with_the_clock = self.state.clockwise != turned;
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
        if let Some(end) = arc.end() {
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
