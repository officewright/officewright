//! Enhanced metafiles ([MS-EMF]).

use std::collections::BTreeMap;

use officewright_core::Color;

use crate::bytes::Fields;
use crate::codepage::{SYMBOL, decode};
use crate::dc::{
    Arcs, Brush, Dc, Line, MAX_DASHES, MapMode, Object, PenObject, TRANSPARENT, color,
    draws_without_source, map_mode, point, points,
};
use crate::geometry::{Rect, Transform};
use crate::picture::{FillRule, Omission};
use crate::text::{Alignment, FontObject, Written};
use crate::{Error, FontDesign, Limits, Metafile, Point, Result};

const HEADER: u32 = 1;
const EOF: u32 = 14;
/// `ENHMETA_SIGNATURE`, " EMF".
const SIGNATURE: u32 = 0x464D_4520;
/// The first bytes of a comment that holds EMF+ records.
const EMF_PLUS: u32 = 0x2B46_4D45;
const RECORD_HEADER: usize = 8;

/// Whether `data` starts with the header of an enhanced metafile ([MS-EMF] 2.3.4.2).
pub(crate) fn is_emf(data: &[u8]) -> bool {
    let mut fields = Fields::new(data);
    fields.u32() == Some(HEADER) && fields.take(36).is_some() && fields.u32() == Some(SIGNATURE)
}

/// What the header says of the picture and of the device it was made for.
struct Header {
    /// The picture's frame in the device's units.
    frame: Rect,
    /// The size of the device in its units.
    device: Point,
    /// The device's units in a millimetre, across and down.
    per_millimetre: (f64, f64),
}

/// The size of the device in micrometres, which only a header of the second extension has
/// ([MS-EMF] 2.2.9). A shorter one ends where the description or the pixel format begins, or
/// with its record (2.3.4.2).
fn micrometres(data: &[u8]) -> Option<(f64, f64)> {
    const EXTENDED: u32 = 108;
    let field = |at: usize| Fields::new(data.get(at - RECORD_HEADER..)?).u32();
    for start_of in [64, 92] {
        if (1..EXTENDED).contains(&field(start_of)?) {
            return None;
        }
    }
    let (x, y) = (field(100)?, field(104)?);
    (x > 0 && y > 0).then(|| (f64::from(x), f64::from(y)))
}

fn header(data: &[u8]) -> Option<Header> {
    let mut fields = Fields::new(data);
    fields.take(16)?; // the bounds of what is drawn
    let frame = rect(&mut fields)?; // in hundredths of a millimetre
    fields.take(32)?; // signature, version, sizes and description
    let device = (fields.i32()?, fields.i32()?);
    let millimetres = (fields.i32()?, fields.i32()?);
    let (x, y) = micrometres(data).unwrap_or((
        f64::from(millimetres.0) * 1000.0,
        f64::from(millimetres.1) * 1000.0,
    ));
    if device.0 <= 0 || device.1 <= 0 || x <= 0.0 || y <= 0.0 {
        return None;
    }
    let per_millimetre = (
        f64::from(device.0) * 1000.0 / x,
        f64::from(device.1) * 1000.0 / y,
    );
    Some(Header {
        frame: Rect::new(
            frame.left * per_millimetre.0 / 100.0,
            frame.top * per_millimetre.1 / 100.0,
            frame.right * per_millimetre.0 / 100.0,
            frame.bottom * per_millimetre.1 / 100.0,
        )
        .sorted(),
        device: Point::new(device.0.into(), device.1.into()),
        per_millimetre,
    })
}

pub(crate) fn read(data: &[u8], limits: &Limits) -> Result<Metafile> {
    let mut records = Records { data, at: 0 };
    let malformed = |message| Error::Malformed { offset: 0, message };
    let header = records
        .next()?
        .and_then(|record| header(record.data))
        .ok_or_else(|| malformed("a damaged EMF header"))?;
    let (width, height) = (header.frame.width(), header.frame.height());
    if width <= 0.0 || height <= 0.0 {
        return Err(malformed("an EMF picture without a size"));
    }
    // Word fills a box from its left to its right and from its top to its bottom, as the
    // record gives them (its reference of E-barcode-pictures).
    let mut player = Player {
        dc: Dc::new(limits, header.frame, 1.0, false).with_shape(header.per_millimetre),
        objects: BTreeMap::new(),
        device: header.device,
        per_millimetre: header.per_millimetre,
    };
    while let Some(record) = records.next()? {
        if record.kind == EOF {
            break;
        }
        player.dc.at = record.at;
        if player.play(&record)?.is_none() {
            match record.kind {
                // Those that change the clips.
                26 | 29 | 30 | 67 | 75 => player.dc.damaged_clip(),
                _ => player.dc.omit(Omission::Damaged),
            }
        }
    }
    let (steps, omissions) = player.dc.finish();
    Ok(Metafile {
        width,
        height,
        steps,
        omissions,
    })
}

struct Record<'a> {
    kind: u32,
    /// Its byte offset in the file.
    at: usize,
    /// What follows its type and its size.
    data: &'a [u8],
}

struct Records<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Records<'a> {
    fn next(&mut self) -> Result<Option<Record<'a>>> {
        let at = self.at;
        let rest = self.data.get(at..).unwrap_or_default();
        if rest.is_empty() {
            return Ok(None);
        }
        let mut fields = Fields::new(rest);
        let malformed = || Error::Malformed {
            offset: at,
            message: "an EMF record of a size it cannot have",
        };
        let (Some(kind), Some(size)) = (fields.u32(), fields.u32()) else {
            return Err(malformed());
        };
        let data = usize::try_from(size)
            .ok()
            .and_then(|size| size.checked_sub(RECORD_HEADER))
            .and_then(|size| fields.take(size))
            .ok_or_else(malformed)?;
        self.at = at + RECORD_HEADER + data.len();
        Ok(Some(Record { kind, at, data }))
    }
}

struct Player<'l> {
    dc: Dc<'l>,
    objects: BTreeMap<u32, Object>,
    device: Point,
    per_millimetre: (f64, f64),
}

impl Player<'_> {
    /// Sets the mapping mode with the extents it comes with (Microsoft's article "Coordinate
    /// Mapping"): a mode of fixed units has the device's, one with the same units on both axes
    /// starts with those of tenths of a millimetre, and the freest one keeps those it finds.
    fn map(&mut self, mode: MapMode) {
        let device = self.device;
        let units = |x: f64, y: f64| {
            let window = Point::new(device.x / x, device.y / y);
            (window, Point::new(device.x, -device.y))
        };
        let state = &mut self.dc.state;
        state.mode = mode;
        (state.window.1, state.viewport.1) = match mode {
            MapMode::Text => (Point::new(1.0, 1.0), Point::new(1.0, 1.0)),
            MapMode::Fixed(x, y) => units(x, y),
            MapMode::Isotropic => units(self.per_millimetre.0 / 10.0, self.per_millimetre.1 / 10.0),
            MapMode::Anisotropic => return,
        };
    }

    /// The extent of the window or of the viewport, for a record that changes it; `None` when
    /// the mapping mode ignores the change.
    fn extent(&mut self, viewport: bool) -> Option<&mut Point> {
        let state = &mut self.dc.state;
        let (_, extent) = if viewport {
            &mut state.viewport
        } else {
            &mut state.window
        };
        state.mode.takes_extents().then_some(extent)
    }

    /// Keeps the units of both axes the same where the mapping mode asks for it, now that an
    /// extent has changed: the viewport "MUST be adjusted" ([MS-EMF] 2.1.21, MM_ISOTROPIC), and
    /// what is set later starts from it. An extent of nothing, which leaves no scale, makes every
    /// clip doubtful.
    fn settle(&mut self) {
        let state = &mut self.dc.state;
        let (window, viewport) = (state.window.1, &mut state.viewport.1);
        let (x, y) = (viewport.x / window.x, viewport.y / window.y);
        if window.x * window.y * viewport.x * viewport.y == 0.0 {
            self.dc.doubt();
        } else if state.mode == MapMode::Isotropic {
            let both = x.abs().min(y.abs());
            *viewport = Point::new(window.x * both.copysign(x), window.y * both.copysign(y));
        }
    }

    /// Sets the world transformation. One of numbers past all, or that leaves an area nothing,
    /// makes every clip doubtful: whether GDI takes it is not documented.
    fn transform_world(&mut self, world: Transform, change: Transform) {
        let whole = |by: Transform| by.determinant().is_normal();
        if !whole(world) || !whole(change) {
            self.dc.doubt();
        }
        self.dc.state.world = world;
    }

    /// Plays a record. `None` when it is damaged, and then it draws nothing.
    fn play(&mut self, record: &Record<'_>) -> Result<Option<()>> {
        let mut fields = Fields::new(record.data);
        // The outer result ends the picture, `None` only the record.
        macro_rules! field {
            ($value:expr) => {
                match $value {
                    Some(value) => value,
                    None => return Ok(None),
                }
            };
        }
        let dc = &mut self.dc;
        match record.kind {
            // Lines and polygons, in 32 and in 16 bits.
            kind @ (2..=6 | 85..=89) => {
                let short = kind >= 85;
                field!(fields.take(16)); // bounds
                let count = field!(fields.u32());
                let points = field!(points(&mut fields, count, short));
                match kind {
                    2 | 85 => dc.curves(&points)?,
                    3 | 86 => dc.polygon(&points)?,
                    4 | 87 => dc.polyline(&points)?,
                    5 | 88 => dc.draw_to(&points, true)?,
                    _ => dc.draw_to(&points, false)?,
                }
            }
            kind @ (7 | 8 | 90 | 91) => {
                let short = kind >= 90;
                field!(fields.take(16)); // bounds
                let figures = field!(fields.u32());
                let total = field!(fields.u32());
                let size = field!((figures as usize).checked_mul(4));
                let mut counts = Fields::new(field!(fields.take(size)));
                let all = field!(points(&mut fields, total, short));
                let mut rest = all.as_slice();
                let mut split = Vec::new();
                while let Some(count) = counts.u32() {
                    let (figure, after) = field!(rest.split_at_checked(count as usize));
                    split.push(figure);
                    rest = after;
                }
                dc.many(&split, matches!(kind, 8 | 91))?;
            }
            kind @ (56 | 92) => {
                field!(fields.take(16)); // bounds
                let count = field!(fields.u32());
                let points = field!(points(&mut fields, count, kind == 92));
                let kinds = field!(fields.take(points.len()));
                field!(dc.poly_draw(&points, kinds)?);
            }
            // The mapping of logical units.
            kind @ (9 | 11) => {
                let size = field!(point(&mut fields, false));
                if let Some(extent) = self.extent(kind == 11) {
                    *extent = size;
                    self.settle();
                }
            }
            10 => dc.state.window.0 = field!(point(&mut fields, false)),
            12 => dc.state.viewport.0 = field!(point(&mut fields, false)),
            17 => {
                let mode = field!(map_mode(field!(fields.u32()), self.per_millimetre));
                self.map(mode);
            }
            kind @ (31 | 32) => {
                let [x, x_by, y, y_by] = field!(numbers(&mut fields));
                // None of them may be 0 ([MS-EMF] 2.3.11.7 and 2.3.11.8).
                if x * x_by * y * y_by == 0.0 {
                    return Ok(None);
                }
                if let Some(extent) = self.extent(kind == 31) {
                    *extent = Point::new(extent.x * x / x_by, extent.y * y / y_by);
                    self.settle();
                }
            }
            35 => {
                let world = field!(transform(&mut fields));
                self.transform_world(world, world);
            }
            36 => {
                let change = field!(transform(&mut fields));
                let (world, change) = match field!(fields.u32()) {
                    1 => (Transform::IDENTITY, Transform::IDENTITY),
                    2 => (change.then(dc.state.world), change),
                    3 => (dc.state.world.then(change), change),
                    4 => (change, change),
                    _ => return Ok(None),
                };
                self.transform_world(world, change);
            }
            // What drawing looks like.
            19 => {
                dc.state.rule = if field!(fields.u32()) == 2 {
                    FillRule::NonZero
                } else {
                    FillRule::EvenOdd
                };
            }
            22 => dc.state.alignment = Alignment(field!(fields.u32())),
            24 => dc.state.text_color = field!(color(&mut fields)),
            120 => {
                let [extra, spaces] = field!(numbers(&mut fields));
                dc.state.spacing.1 = if spaces > 0.0 { extra / spaces } else { 0.0 };
            }
            18 => dc.state.opaque = field!(fields.u32()) != TRANSPARENT,
            20 => dc.state.mix = field!(fields.u32()),
            25 => dc.state.background = field!(color(&mut fields)),
            57 => dc.state.clockwise = field!(fields.u32()) == 2,
            58 => {
                // A whole number by the specification; Windows writes a floating-point one,
                // whose bits are far above any limit a pen has.
                let bits = field!(fields.u32());
                let limit = if bits < 0x1_0000 {
                    f64::from(bits)
                } else {
                    f64::from(f32::from_bits(bits))
                };
                if !(1.0..=1e6).contains(&limit) {
                    return Ok(None);
                }
                dc.state.miter_limit = limit;
            }
            27 => dc.move_to(field!(point(&mut fields, false))),
            33 => dc.save()?,
            34 => {
                let index = field!(fields.i32());
                // It "MUST be negative" ([MS-EMF] 2.3.11.6). One above 0 is taken as the number
                // of the state, as RestoreDC does, but no clip is sure after it.
                if index >= 0 {
                    dc.doubt();
                }
                dc.restore(index);
            }
            // Objects.
            37 => {
                let handle = field!(fields.u32());
                match stock(handle) {
                    Some(object) => dc.select(&object),
                    None => dc.select(field!(self.objects.get(&handle))),
                }
            }
            38 => {
                let handle = field!(fields.u32());
                let style = field!(fields.u32());
                let width = field!(fields.i32());
                field!(fields.i32());
                let pen = PenObject::new(style, width.into(), field!(color(&mut fields)), &[]);
                self.objects.insert(handle, Object::Pen(pen));
            }
            39 => {
                let handle = field!(fields.u32());
                let style = field!(fields.u32());
                let brush = Brush::new(style, field!(color(&mut fields)));
                self.objects.insert(handle, Object::Brush(brush));
            }
            40 => {
                self.objects.remove(&field!(fields.u32()));
            }
            93 | 94 => {
                self.objects
                    .insert(field!(fields.u32()), Object::Brush(Brush::Pattern));
            }
            95 => {
                let handle = field!(fields.u32());
                field!(fields.take(16)); // the place of a bitmap
                let pen = field!(self.extended_pen(&mut fields));
                self.objects.insert(handle, Object::Pen(pen));
            }
            82 => {
                let handle = field!(fields.u32());
                // GDI takes what a shorter record lacks as zeros ([MS-EMF] appendix A on
                // 2.3.7.8).
                let data = fields.padded::<92>();
                let font = FontObject::read(&mut Fields::new(&data), false, |fields| {
                    Some(wide(fields.take(64)?))
                });
                self.objects.insert(handle, Object::Font(field!(font)));
            }
            49 | 99 | 122 => {
                self.objects.insert(field!(fields.u32()), Object::Other);
            }
            // Shapes.
            15 => {
                let at = field!(point(&mut fields, false));
                dc.pixel(at, field!(color(&mut fields)))?;
            }
            41 => {
                let center = field!(point(&mut fields, false));
                let radius = field!(fields.u32());
                let (start, sweep) = (field!(fields.f32()), field!(fields.f32()));
                dc.angle_arc(center, radius.into(), start, sweep)?;
            }
            42 => dc.ellipse(field!(rect(&mut fields)))?,
            43 => dc.rectangle(field!(rect(&mut fields)))?,
            44 => {
                let frame = field!(rect(&mut fields));
                let corner = field!(point(&mut fields, false));
                dc.round_rectangle(frame, corner.x, corner.y)?;
            }
            kind @ (45..=47 | 55) => {
                let frame = field!(rect(&mut fields));
                let start = field!(point(&mut fields, false));
                let end = field!(point(&mut fields, false));
                let arcs = match kind {
                    45 => Arcs::Open,
                    46 => Arcs::Chord,
                    47 => Arcs::Pie,
                    _ => Arcs::To,
                };
                dc.arc(frame, start, end, arcs)?;
            }
            54 => dc.draw_to(&[field!(point(&mut fields, false))], false)?,
            // Paths.
            59 => dc.begin_path(),
            60 => dc.end_path(),
            61 => dc.close_figure(),
            62 => dc.draw_path(true, false)?,
            63 => dc.draw_path(true, true)?,
            64 => dc.draw_path(false, true)?,
            67 => dc.clip_path(field!(fields.u32())),
            68 => dc.abort_path(),
            // Clips and regions.
            26 => {
                let by = field!(point(&mut fields, false));
                dc.offset_clip(by.x, by.y)?;
            }
            28 => dc.set_meta_region(),
            29 => dc.exclude_rect(field!(rect(&mut fields))),
            30 => dc.clip_rect(field!(rect(&mut fields))),
            75 => {
                let size = field!(fields.u32());
                let mode = field!(fields.u32());
                if size == 0 {
                    dc.clip_region(None, mode);
                } else {
                    let size = field!(usize::try_from(size).ok());
                    let data = field!(fields.take(size));
                    let boxes = field!(region(&mut Fields::new(data)));
                    if !describes(data, boxes.len()) {
                        return Ok(None);
                    }
                    dc.clip_region(Some(&boxes), mode);
                }
            }
            71 => {
                field!(fields.take(20)); // bounds and size
                let handle = field!(fields.u32());
                let own = self.objects.get(&handle).cloned();
                let Some(Object::Brush(brush)) = stock(handle).or(own) else {
                    return Ok(None);
                };
                dc.fill_region(&field!(region(&mut fields)), Some(brush))?;
            }
            74 => {
                field!(fields.take(20)); // bounds and size
                dc.fill_region(&field!(region(&mut fields)), None)?;
            }
            73 => dc.omit(Omission::Mixing),
            // Bitmaps, of which only fills without one are drawn.
            76..=78 => {
                field!(fields.take(16)); // bounds
                let at = field!(point(&mut fields, false));
                let size = field!(point(&mut fields, false));
                let operation = field!(fields.u32());
                field!(fields.take(44)); // of the source: place, transform, colours, offset
                let bitmap = field!(fields.u32());
                if bitmap == 0 || draws_without_source(operation) {
                    dc.pattern(beside(at, size), operation)?;
                } else {
                    dc.omit(Omission::Bitmaps);
                }
            }
            79..=81 | 114 | 116 => dc.omit(Omission::Bitmaps),
            118 => dc.omit(Omission::Gradients),
            // Text.
            kind @ (83 | 84 | 96 | 97) => {
                field!(fields.take(16)); // bounds
                let advanced = field!(fields.u32()) == 2;
                field!(fields.take(8)); // the scales of the compatible mode
                let texts = if kind >= 96 { field!(fields.u32()) } else { 1 };
                for _ in 0..texts {
                    let text = field!(text_of(record.data, &mut fields, matches!(kind, 84 | 97)));
                    field!(write(dc, text, advanced)?);
                }
            }
            108 => {
                let at = field!(point(&mut fields, false));
                let count = field!(fields.u32()) as usize;
                let options = field!(fields.u32());
                let advanced = field!(fields.u32()) == 2;
                field!(fields.take(8)); // the scales of the compatible mode
                let rect = if options & NO_RECT == 0 {
                    Some(field!(rect(&mut fields)))
                } else {
                    None
                };
                let size = if options & SMALL_CHARS == 0 { 2 } else { 1 };
                let characters = field!(count.checked_mul(size).and_then(|size| fields.take(size)));
                let text = RecordText {
                    at,
                    options,
                    rect: rect.unwrap_or_default(),
                    characters: if size == 2 {
                        Characters::Wide(characters)
                    } else {
                        // The low halves of characters of 16 bits.
                        Characters::Low(characters)
                    },
                    advances: Vec::new(),
                };
                field!(write(dc, text, advanced)?);
            }
            // A comment, which may hold the drawing in EMF+ records too. A picture in both
            // forms says so in the flags of its first EMF+ record ([MS-EMFPLUS] 2.3.3.3),
            // and its EMF records then draw all of it.
            70 => {
                fields.u32();
                if fields.u32() == Some(EMF_PLUS)
                    && fields.u16() == Some(0x4001)
                    && fields.u16().is_some_and(|flags| flags & 1 == 0)
                {
                    dc.omit(Omission::EmfPlus);
                }
            }
            115 => dc.lay_out(field!(fields.u32())),
            // The path's outline, a region's outline, a flood fill and OpenGL.
            53 | 66 | 72 | 102 | 103 => dc.omit(Omission::Other),
            // What changes nothing here: settings of brushes, bitmaps, palettes and
            // colour management, flattened paths and messages to a printer, whose clip
            // (CLIP_TO_PATH, [MS-WMF] 2.3.6.6) is one of PostScript alone.
            13
            | 16
            | 21
            | 23
            | 48
            | 50..=52
            | 65
            | 98
            | 100
            | 101
            | 104..=106
            | 109..=113
            | 119..=121 => {}
            _ => dc.omit(Omission::Other),
        }
        Ok(Some(()))
    }

    /// A pen with ends, corners and dashes of its own ([MS-EMF] 2.2.20, LogPenEx).
    fn extended_pen(&mut self, fields: &mut Fields<'_>) -> Option<PenObject> {
        let style = fields.u32()?;
        let width = fields.u32()?;
        let brush = fields.u32()?;
        let color = color(fields)?;
        fields.u32()?; // the hatch
        let count = usize::try_from(fields.u32()?).ok()?;
        if count > MAX_DASHES {
            return None;
        }
        let dashes = (0..count)
            .map(|_| fields.u32().map(f64::from))
            .collect::<Option<Vec<_>>>()?;
        let mut pen = PenObject::extended(style, width.into(), color, &dashes);
        match Brush::new(brush, color) {
            Brush::Solid(_) => {}
            Brush::None => pen.line = Line::None,
            Brush::Pattern => {
                self.dc.omit(Omission::Patterns);
                pen.line = Line::None;
            }
        }
        Some(pen)
    }
}

/// The objects Windows always has ([MS-EMF] 2.1.31, StockObject).
fn stock(handle: u32) -> Option<Object> {
    let grey = |level| Object::Brush(Brush::Solid(Color::rgb(level, level, level)));
    let pen = |style, color| Object::Pen(PenObject::new(style, 0.0, color, &[]));
    let font = |family: &str, design| {
        // As high as the fonts of 8 points on a screen of 96 pixels to an inch.
        Object::Font(FontObject::stock(family, 400, design, 13.0))
    };
    Some(match handle.checked_sub(0x8000_0000)? {
        0 | 18 => grey(0xFF),
        1 => grey(0xC0),
        2 => grey(0x80),
        3 => grey(0x40),
        4 => grey(0),
        5 => Object::Brush(Brush::None),
        6 => pen(0, Color::WHITE),
        7 | 19 => pen(0, Color::BLACK),
        8 => pen(5, Color::BLACK),
        10 | 11 | 16 => font("Courier New", FontDesign::Monospace),
        12 | 14 | 17 => font("Microsoft Sans Serif", FontDesign::SansSerif),
        13 => Object::Font(FontObject::system()),
        _ => Object::Other,
    })
}

/// Options of a text ([MS-EMF] 2.1.11, ExtTextOutOptions).
const OPAQUE: u32 = 2;
const CLIPPED: u32 = 4;
const GLYPH_INDEX: u32 = 0x10;
const RIGHT_TO_LEFT: u32 = 0x80;
const NO_RECT: u32 = 0x100;
const SMALL_CHARS: u32 = 0x200;
/// Each distance between two characters has one down after it.
const DOWN_TOO: u32 = 0x2000;

/// The characters of a text as its record holds them.
enum Characters<'a> {
    /// UTF-16.
    Wide(&'a [u8]),
    /// UTF-16 of characters below 256, their high halves left out.
    Low(&'a [u8]),
    /// In the code page of the font.
    Bytes(&'a [u8]),
}

/// A text of a record.
struct RecordText<'a> {
    at: Point,
    options: u32,
    rect: Rect,
    characters: Characters<'a>,
    /// One for each unit of `characters`, or none.
    advances: Vec<f64>,
}

/// The text `fields` describes ([MS-EMF] 2.2.5, EmrText), whose characters and distances lie
/// at offsets of the record `data`. Reading it takes time by its length, which [`write`]
/// counts.
fn text_of<'a>(data: &'a [u8], fields: &mut Fields<'_>, wide: bool) -> Option<RecordText<'a>> {
    let at = point(fields, false)?;
    let count = fields.u32()? as usize;
    let characters = fields.u32()? as usize;
    let options = fields.u32()?;
    let rect = rect(fields)?;
    let distances = fields.u32()? as usize;
    let part = |offset: usize, size: usize| {
        let start = offset.checked_sub(RECORD_HEADER)?;
        data.get(start..start.checked_add(size)?)
    };
    if count == 0 {
        return Some(RecordText {
            at,
            options,
            rect,
            characters: Characters::Wide(&[]),
            advances: Vec::new(),
        });
    }
    let size = count.checked_mul(if wide { 2 } else { 1 })?;
    let found = part(characters, size)?;
    let step = if options & DOWN_TOO == 0 { 1 } else { 2 };
    // Distances that are not there, or not whole, are left to the font.
    let advances = count
        .checked_mul(4 * step)
        .filter(|_| distances != 0)
        .and_then(|size| part(distances, size))
        .map(|data| {
            let mut fields = Fields::new(data);
            let all = std::iter::from_fn(|| fields.i32().map(f64::from));
            all.step_by(step).collect()
        });
    Some(RecordText {
        at,
        options,
        rect,
        characters: if wide {
            Characters::Wide(found)
        } else {
            Characters::Bytes(found)
        },
        advances: advances.unwrap_or_default(),
    })
}

/// The characters of UTF-16, up to the first zero.
fn wide(bytes: &[u8]) -> String {
    let units = bytes.chunks_exact(2);
    let units = units.map(|unit| {
        unit.iter()
            .rev()
            .fold(0, |all, &byte| all << 8 | u16::from(byte))
    });
    let name: Vec<u16> = units.take_while(|&unit| unit != 0).collect();
    String::from_utf16_lossy(&name)
}

/// Draws `text`; `None` when it is damaged.
fn write(dc: &mut Dc<'_>, text: RecordText<'_>, advanced: bool) -> Result<Option<()>> {
    let options = text.options;
    dc.count_characters(match text.characters {
        Characters::Wide(units) => units.len() / 2,
        Characters::Low(bytes) | Characters::Bytes(bytes) => bytes.len(),
    })?;
    if options & OPAQUE != 0 {
        dc.fill_background(text.rect)?;
    }
    if options & GLYPH_INDEX != 0 {
        // The numbers of glyphs of a font that is not there.
        dc.omit(Omission::Text);
        return Ok(Some(()));
    }
    let charset = dc.state.font.charset;
    let mut advances = text.advances.into_iter();
    let mut written = Written {
        at: text.at,
        right_to_left: options & RIGHT_TO_LEFT != 0,
        advanced,
        ..Written::default()
    };
    match text.characters {
        Characters::Bytes(bytes) => match decode(bytes, charset) {
            Some(text) => {
                written.text = text;
                written.advances = advances.collect();
            }
            None => {
                dc.omit(Omission::Text);
                return Ok(Some(()));
            }
        },
        Characters::Low(bytes) => {
            let symbol = |byte: u8| symbol(char::from(byte), charset);
            written.text = bytes.iter().map(|&byte| symbol(byte)).collect();
        }
        Characters::Wide(bytes) => {
            let units = bytes.chunks_exact(2).map(|unit| {
                unit.iter()
                    .rev()
                    .fold(0, |all, &byte| all << 8 | u16::from(byte))
            });
            // A character of two units is as wide as both together.
            for character in char::decode_utf16(units) {
                let character = character.unwrap_or(char::REPLACEMENT_CHARACTER);
                written.text.push(symbol(character, charset));
                let width = advances.by_ref().take(character.len_utf16());
                written
                    .advances
                    .extend(width.reduce(|all, next| all + next));
            }
        }
    }
    if options & CLIPPED != 0 && options & NO_RECT != 0 {
        dc.omit(Omission::Clips);
    }
    let clip = (options & CLIPPED != 0).then_some(text.rect);
    dc.write(written, clip)?;
    Ok(Some(()))
}

/// `character` of a font of `charset`: a symbol font has its characters from U+F000 on.
fn symbol(character: char, charset: u8) -> char {
    match u32::from(character) {
        code @ 0x20..=0xFF if charset == SYMBOL => {
            char::from_u32(0xF000 + code).unwrap_or(character)
        }
        _ => character,
    }
}

fn numbers<const N: usize>(fields: &mut Fields<'_>) -> Option<[f64; N]> {
    let mut numbers = [0.0; N];
    for number in &mut numbers {
        *number = fields.i32()?.into();
    }
    Some(numbers)
}

fn rect(fields: &mut Fields<'_>) -> Option<Rect> {
    let [left, top, right, bottom] = numbers(fields)?;
    Some(Rect::new(left, top, right, bottom))
}

/// The box with a corner at `at` that reaches `size` from it.
fn beside(at: Point, size: Point) -> Rect {
    Rect::new(at.x, at.y, at.x + size.x, at.y + size.y)
}

fn transform(fields: &mut Fields<'_>) -> Option<Transform> {
    Some(Transform {
        m11: fields.f32()?,
        m12: fields.f32()?,
        m21: fields.f32()?,
        m22: fields.f32()?,
        dx: fields.f32()?,
        dy: fields.f32()?,
    })
}

/// The kind of a region made of boxes, the only one there is.
const RECTANGLES: u32 = 1;

/// Whether the header of the region `data` ([MS-EMF] 2.2.25) has the one size it can have, and
/// gives that of its `count` boxes, or 0 where the writer did not know it (RGNDATAHEADER).
fn describes(data: &[u8], count: usize) -> bool {
    const HEADER_SIZE: u32 = 32;
    let mut fields = Fields::new(data);
    let size = fields.u32();
    fields.take(8); // the kind, and the number of boxes
    let boxes = fields.u32().map(|size| size as usize);
    size == Some(HEADER_SIZE) && (boxes == Some(0) || boxes == count.checked_mul(16))
}

/// The boxes of a region ([MS-EMF] 2.2.24, RegionData).
fn region(fields: &mut Fields<'_>) -> Option<Vec<Rect>> {
    let size = usize::try_from(fields.u32()?).ok()?;
    if fields.u32()? != RECTANGLES {
        return None;
    }
    let count = usize::try_from(fields.u32()?).ok()?;
    fields.take(size.checked_sub(12)?)?; // the size of the boxes, and their bounds
    let mut boxes = Fields::new(fields.take(count.checked_mul(16)?)?);
    (0..count).map(|_| rect(&mut boxes)).collect()
}
