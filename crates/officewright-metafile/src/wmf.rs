//! Windows metafiles of the older kind ([MS-WMF]).

use std::collections::BTreeSet;

use crate::bytes::Fields;
use crate::codepage::decode;
use crate::dc::{
    Arcs, Brush, Dc, MapMode, Object, PenObject, TRANSPARENT, color, draws_without_source,
    map_mode, point, points, restored,
};
use crate::geometry::Rect;
use crate::picture::{FillRule, Omission};
use crate::text::{Alignment, FontObject, Written};
use crate::{Error, Limits, Metafile, Point, Result, emf};

/// The first bytes of the header that places a picture (META_PLACEABLE).
const PLACEABLE: u32 = 0x9AC6_CDD7;
const EOF: u16 = 0;
const SAVE: u16 = 0x001E;
const RESTORE: u16 = 0x0127;
const SET_MAP_MODE: u16 = 0x0103;
const SET_WINDOW_ORIGIN: u16 = 0x020B;
const SET_WINDOW_EXTENT: u16 = 0x020C;
const RECORD_HEADER: usize = 6;

/// The mapping mode before the records set one: the picture's window is drawn into its frame.
const FIRST_MODE: MapMode = MapMode::Anisotropic;

/// Whether `data` starts with the header of a Windows metafile ([MS-WMF] 2.3.2).
pub(crate) fn is_wmf(data: &[u8]) -> bool {
    header(data).is_some()
}

/// Where the picture is, when the file says so.
struct Placed {
    /// The origin and the extent of the window that is the picture, in logical units: an extent
    /// below nothing turns the axis around the origin.
    window: (Point, Point),
    /// The logical units in an inch.
    inch: f64,
}

/// What stands before the records, and the byte offset of the first of them.
fn header(data: &[u8]) -> Option<(Option<Placed>, usize)> {
    let mut fields = Fields::new(data);
    let mut placed = None;
    if fields.u32()? == PLACEABLE {
        fields.take(2)?;
        let [left, top, right, bottom] = numbers(&mut fields)?;
        let frame = Rect::new(left, top, right, bottom).sorted();
        placed = Some(Placed {
            window: (
                Point::new(frame.left, frame.top),
                Point::new(frame.width(), frame.height()),
            ),
            inch: fields.u16()?.into(),
        });
        fields.take(6)?; // reserved, and a checksum, which Word does not need
    } else {
        fields = Fields::new(data);
    }
    let kind = fields.u16()?;
    let size = fields.u16()?;
    let version = fields.u16()?;
    fields.take(12)?;
    ((1..=2).contains(&kind) && size == 9 && matches!(version, 0x100 | 0x300))
        .then(|| (placed, data.len() - fields.left()))
}

pub(crate) fn read(data: &[u8], limits: &Limits) -> Result<Metafile> {
    let malformed = |message| Error::Malformed { offset: 0, message };
    let (placed, start) = header(data).ok_or_else(|| malformed("a damaged WMF header"))?;
    // Windows keeps the enhanced metafile a picture was made from in it, so that a reader has
    // the picture as it was. That Word draws that one is a hypothesis; the records around it
    // draw some such pictures wrongly, some in units other than those of their window.
    if let Some(picture) = embedded(Records { data, at: start })?
        .filter(|data| emf::is_emf(data))
        .and_then(|data| emf::read(&data, limits).ok())
    {
        return Ok(picture);
    }
    let by_header = placed.is_some();
    let placed = match placed {
        Some(placed) => Some(placed),
        None => window(Records { data, at: start })?,
    };
    // Without a size the picture is as large as what it draws, in units of its own.
    let (width, height, inch) = placed.as_ref().map_or((1.0, 1.0, UNITS_IN_INCH), |placed| {
        let (_, extent) = placed.window;
        (extent.x.abs(), extent.y.abs(), placed.inch)
    });
    if width <= 0.0 || height <= 0.0 || inch <= 0.0 {
        return Err(malformed("a WMF picture without a size"));
    }
    let shown = if placed.is_some() {
        Rect::new(0.0, 0.0, width, height)
    } else {
        Rect::new(0.0, 0.0, FARTHEST, FARTHEST)
    };
    // Word draws a box one pixel of 1/144 in smaller at its right and at its bottom (its
    // reference of E-barcode-pictures, whose pictures have 1,440 units in an inch). That it
    // is that part of an inch in a picture with another number of units is a hypothesis.
    let pixel = inch / UNITS_IN_INCH;
    let mut player = Player {
        dc: Dc::new(limits, shown, pixel, true),
        objects: Objects::default(),
        per_millimetre: inch / 25.4,
    };
    // The picture is a window of its own units; the records may set another, which is then
    // drawn into the same frame. A picture without a size has no window, and none that
    // `window` does not find: a unit stays one, whatever scales the window.
    let state = &mut player.dc.state;
    state.mode = FIRST_MODE;
    state.window = placed
        .as_ref()
        .map(|placed| placed.window)
        .unwrap_or_default();
    state.viewport = (Point::default(), Point::new(width, height));
    if !by_header {
        // How large a unit is before the records say so is up to the program that draws them.
        state.placed = false;
        player.dc.elsewhere();
    }
    let mut records = Records { data, at: start };
    while let Some(record) = records.next()? {
        if record.kind == EOF {
            break;
        }
        player.dc.at = record.at;
        if player.play(&record)?.is_none() {
            match record.kind {
                // Those that change the clips.
                0x0220 | 0x0415 | 0x0416 | 0x012C => player.dc.damaged_clip(),
                _ => player.dc.omit(Omission::Damaged),
            }
        }
    }
    let (steps, omissions) = player.dc.finish();
    let picture = Metafile {
        width,
        height,
        steps,
        omissions,
    };
    if placed.is_some() {
        return Ok(picture);
    }
    picture
        .trimmed()
        .ok_or_else(|| malformed("a WMF picture that does not say its size"))
}

/// The units in an inch of a picture that does not say how many: how large they are is not
/// known, so a pixel is taken as one of them.
const UNITS_IN_INCH: f64 = 144.0;
/// Past what numbers of 16 bits reach, in units of a picture that does not say its size.
const FARTHEST: f64 = 65536.0;

/// Where a picture without a header that places it is: the first window its records set, even
/// after they draw something. `None` when they set none. An OffsetWindowOrg before it changes
/// nothing here: the player moves the origin by it.
fn window(mut records: Records<'_>) -> Result<Option<Placed>> {
    // The window's origin and the mapping mode, which a saved state brings back.
    let mut state = (Point::default(), FIRST_MODE);
    let mut saved = Vec::new();
    while let Some(record) = records.next()? {
        let mut fields = Fields::new(record.data);
        let (origin, mode) = &mut state;
        match record.kind {
            EOF => break,
            SAVE => saved.push(state),
            RESTORE => {
                let index = fields.i16().map(i32::from);
                state = index
                    .and_then(|index| restored(&mut saved, index))
                    .unwrap_or(state);
            }
            SET_MAP_MODE => {
                let set = fields
                    .u16()
                    .and_then(|set| map_mode(set.into(), (1.0, 1.0)));
                *mode = set.unwrap_or(*mode);
            }
            SET_WINDOW_ORIGIN => *origin = reversed(&mut fields).unwrap_or(*origin),
            SET_WINDOW_EXTENT => {
                let extent = reversed(&mut fields).filter(|&extent| sets_window(*mode, extent));
                if let Some(extent) = extent {
                    return Ok(Some(Placed {
                        window: (*origin, extent),
                        inch: UNITS_IN_INCH,
                    }));
                }
            }
            _ => {}
        }
    }
    Ok(None)
}

/// Whether `extent` becomes that of the window in `mode`. An empty one does not, a hypothesis:
/// nothing can be drawn in it.
fn sets_window(mode: MapMode, extent: Point) -> bool {
    mode.takes_extents() && extent.x != 0.0 && extent.y != 0.0
}

/// The enhanced metafile the picture was made from, which comments hold in parts
/// ([MS-WMF] 2.3.6.1); `None` for a picture that holds none, or not all of it.
fn embedded(mut records: Records<'_>) -> Result<Option<Vec<u8>>> {
    const ESCAPE: u16 = 0x0626;
    let mut data = Vec::new();
    while let Some(record) = records.next()? {
        match record.kind {
            EOF => break,
            ESCAPE => {}
            _ => continue,
        }
        let Some((part, left)) = part(record.data) else {
            continue;
        };
        data.extend_from_slice(part);
        if left == 0 {
            return Ok(Some(data));
        }
    }
    Ok(None)
}

/// The part of an enhanced metafile the comment `data` holds, and how many bytes follow in
/// others.
fn part(data: &[u8]) -> Option<(&[u8], u32)> {
    const COMMENT: u16 = 15;
    /// "WMFC", an enhanced metafile (1) and its version.
    const HOLDS_EMF: [u32; 3] = [0x4346_4D57, 1, 0x1_0000];
    let mut fields = Fields::new(data);
    if fields.u16()? != COMMENT {
        return None;
    }
    fields.take(2)?; // the size of the comment
    for expected in HOLDS_EMF {
        if fields.u32()? != expected {
            return None;
        }
    }
    fields.take(10)?; // a checksum, flags and the number of parts
    let size = fields.u32()?;
    let left = fields.u32()?;
    fields.take(4)?; // the size of all parts
    Some((fields.take(usize::try_from(size).ok()?)?, left))
}

struct Record<'a> {
    kind: u16,
    /// Its byte offset in the file.
    at: usize,
    /// What follows its size and its kind.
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
            message: "a WMF record of a size it cannot have",
        };
        let (Some(words), Some(kind)) = (fields.u32(), fields.u16()) else {
            return Err(malformed());
        };
        let data = usize::try_from(words)
            .ok()
            .and_then(|words| words.checked_mul(2))
            .and_then(|size| size.checked_sub(RECORD_HEADER))
            .and_then(|size| fields.take(size))
            .ok_or_else(malformed)?;
        self.at = at + RECORD_HEADER + data.len();
        Ok(Some(Record { kind, at, data }))
    }
}

/// The objects made so far. A new one takes the first place that is free.
#[derive(Default)]
struct Objects {
    all: Vec<Option<Object>>,
    free: BTreeSet<usize>,
}

impl Objects {
    fn add(&mut self, object: Object) {
        match self.free.pop_first() {
            Some(place) => {
                if let Some(free) = self.all.get_mut(place) {
                    *free = Some(object);
                }
            }
            None => self.all.push(Some(object)),
        }
    }

    fn get(&self, place: u16) -> Option<&Object> {
        self.all.get(usize::from(place))?.as_ref()
    }

    fn remove(&mut self, place: u16) -> Option<Object> {
        let removed = self.all.get_mut(usize::from(place))?.take()?;
        self.free.insert(place.into());
        Some(removed)
    }
}

struct Player<'l> {
    dc: Dc<'l>,
    objects: Objects,
    per_millimetre: f64,
}

impl Player<'_> {
    /// Notes that the scale of the window changes, around its origin. How far what is drawn next
    /// moves against a clip is known where the picture has placed its units and its origin, and
    /// where each axis has its own scale: for the same on both, the viewport of the device is
    /// adjusted ([MS-WMF] 2.1.1.16, MM_ISOTROPIC).
    fn scaled(&mut self) {
        let state = &self.dc.state;
        if !state.placed || state.guessed.origin || state.mode == MapMode::Isotropic {
            self.dc.elsewhere();
        }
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
            // The mapping of logical units.
            SET_MAP_MODE => {
                let both = (self.per_millimetre, self.per_millimetre);
                let mode = field!(map_mode(field!(fields.u16()).into(), both));
                // Each mode but the first has units of the device, which is not the frame, and
                // sets the extents that a mode after it starts with.
                if mode != dc.state.mode || mode == MapMode::Isotropic {
                    dc.elsewhere();
                    dc.state.guessed.extent = true;
                    dc.state.guessed.axes = true;
                }
                dc.state.mode = mode;
            }
            SET_WINDOW_ORIGIN => {
                let origin = field!(reversed(&mut fields));
                if !dc.state.placed || dc.state.guessed.origin {
                    dc.elsewhere();
                }
                dc.state.guessed.origin = false;
                dc.state.window.0 = origin;
            }
            SET_WINDOW_EXTENT => {
                let extent = field!(reversed(&mut fields));
                if sets_window(dc.state.mode, extent) {
                    let guessed = dc.state.guessed;
                    if !dc.state.placed {
                        dc.in_place();
                        if guessed.viewport {
                            dc.elsewhere();
                        }
                    }
                    if guessed.extent {
                        dc.elsewhere();
                        dc.state.guessed.extent = false;
                    }
                    self.scaled();
                    self.dc.state.window.1 = extent;
                } else if dc.state.mode.takes_extents() {
                    dc.doubt();
                }
            }
            // The viewport is in the units of a device that is not the picture's frame, so
            // the frame stays. A clip that is set stays on the device, and what is drawn next
            // moves against it.
            0x020D | 0x0211 => {
                field!(reversed(&mut fields));
                dc.elsewhere();
                dc.state.guessed.viewport = true;
            }
            kind @ (0x020E | 0x0412) => {
                // One that mirrors the picture, or leaves nothing of it, may be meant otherwise.
                let upright = if kind == 0x020E {
                    let extent = field!(reversed(&mut fields));
                    extent.x > 0.0 && extent.y > 0.0
                } else {
                    let [y_by, y, x_by, x] = field!(numbers(&mut fields));
                    x * x_by > 0.0 && y * y_by > 0.0
                };
                if dc.state.mode.takes_extents() {
                    dc.elsewhere();
                    dc.state.guessed.viewport = true;
                    dc.state.guessed.axes &= kind != 0x020E;
                    if !upright {
                        dc.doubt();
                    }
                }
            }
            0x020F => {
                let by = field!(reversed(&mut fields));
                // In logical units (OffsetWindowOrgEx), while the specification says units of the
                // device (2.3.5.7), and no picture of POI's or LibreOffice's documents has one.
                if by != Point::default() {
                    dc.elsewhere();
                    dc.state.guessed.origin = true;
                }
                let origin = &mut dc.state.window.0;
                *origin = Point::new(origin.x + by.x, origin.y + by.y);
            }
            0x0410 => {
                let [y_by, y, x_by, x] = field!(numbers(&mut fields));
                // None of them may be 0 in an EMF ([MS-EMF] 2.3.11.8).
                if x * x_by * y * y_by == 0.0 {
                    return Ok(None);
                }
                if dc.state.mode.takes_extents() {
                    self.scaled();
                    let extent = &mut self.dc.state.window.1;
                    *extent = Point::new(extent.x * x / x_by, extent.y * y / y_by);
                }
            }
            // What drawing looks like.
            0x0108 => dc.state.spacing.0 = field!(fields.i16()).into(),
            0x012E => dc.state.alignment = Alignment(field!(fields.u16()).into()),
            0x0209 => dc.state.text_color = field!(color(&mut fields)),
            0x020A => {
                let [spaces, extra] = field!(numbers(&mut fields));
                dc.state.spacing.1 = if spaces > 0.0 { extra / spaces } else { 0.0 };
            }
            0x0102 => dc.state.opaque = u32::from(field!(fields.u16())) != TRANSPARENT,
            0x0104 => dc.state.mix = field!(fields.u16()).into(),
            0x0106 => {
                dc.state.rule = if field!(fields.u16()) == 2 {
                    FillRule::NonZero
                } else {
                    FillRule::EvenOdd
                };
            }
            0x0201 => dc.state.background = field!(color(&mut fields)),
            0x0214 => dc.move_to(field!(reversed(&mut fields))),
            SAVE => dc.save()?,
            RESTORE => dc.restore(field!(fields.i16()).into()),
            // Objects.
            0x012D => dc.select(field!(self.objects.get(field!(fields.u16())))),
            0x01F0 => {
                field!(self.objects.remove(field!(fields.u16())));
            }
            0x02FA => {
                let style = field!(fields.u16());
                let width = field!(fields.i16());
                field!(fields.i16());
                let color = field!(color(&mut fields));
                let pen = PenObject::new(style.into(), width.into(), color, &[]);
                self.objects.add(Object::Pen(pen));
            }
            0x02FC => {
                let style = field!(fields.u16());
                let brush = Brush::new(style.into(), field!(color(&mut fields)));
                self.objects.add(Object::Brush(brush));
            }
            0x0142 | 0x01F9 => self.objects.add(Object::Brush(Brush::Pattern)),
            0x02FB => {
                // One that ends early is taken as in an EMF, a hypothesis; that it takes a
                // number, as every object does, matters to all objects after it.
                let data = fields.padded::<50>();
                let font = FontObject::read(&mut Fields::new(&data), true, |fields| {
                    let name = fields.take(32)?;
                    let name = name.split(|&byte| byte == 0).next()?;
                    // In the code page of the machine that wrote it, taken as Western.
                    decode(name, 0)
                });
                self.objects.add(Object::Font(field!(font)));
            }
            0x00F7 => self.objects.add(Object::Other),
            0x06FF => self.objects.add(Object::Region),
            // Lines and shapes.
            0x0213 => dc.draw_to(&[field!(reversed(&mut fields))], false)?,
            kind @ (0x0324 | 0x0325) => {
                let count = field!(fields.u16());
                let points = field!(points(&mut fields, count.into(), true));
                if kind == 0x0324 {
                    dc.polygon(&points)?;
                } else {
                    dc.polyline(&points)?;
                }
            }
            0x0538 => {
                let figures = usize::from(field!(fields.u16()));
                let mut counts = Fields::new(field!(fields.take(figures * 2)));
                let mut all = Vec::with_capacity(figures);
                while let Some(count) = counts.u16() {
                    all.push(field!(points(&mut fields, count.into(), true)));
                }
                let all: Vec<&[Point]> = all.iter().map(Vec::as_slice).collect();
                dc.many(&all, true)?;
            }
            0x0418 => dc.ellipse(field!(rect(&mut fields)))?,
            0x041B => dc.rectangle(field!(rect(&mut fields)))?,
            0x061C => {
                let [height, width] = field!(numbers(&mut fields));
                dc.round_rectangle(field!(rect(&mut fields)), width, height)?;
            }
            kind @ (0x0817 | 0x081A | 0x0830) => {
                let end = field!(reversed(&mut fields));
                let start = field!(reversed(&mut fields));
                let arcs = match kind {
                    0x0817 => Arcs::Open,
                    0x081A => Arcs::Pie,
                    _ => Arcs::Chord,
                };
                dc.arc(field!(rect(&mut fields)), start, end, arcs)?;
            }
            0x041F => {
                let color = field!(color(&mut fields));
                dc.pixel(field!(reversed(&mut fields)), color)?;
            }
            // Clips and regions.
            0x0220 => {
                let by = field!(reversed(&mut fields));
                dc.offset_clip(by.x, by.y)?;
            }
            0x0415 => dc.exclude_rect(field!(rect(&mut fields))),
            0x0416 => dc.clip_rect(field!(rect(&mut fields))),
            // A region of its own, which is not read, or none at all: Windows writes 0 for that,
            // where another object may be (the WMF picture of LibreOffice's `tdf133448.docx`,
            // which holds the EMF one it was made of). What another place without a region means
            // is not known.
            0x012C => {
                let place = field!(fields.u16());
                if place != 0 || matches!(self.objects.get(place), Some(Object::Region)) {
                    dc.omit(Omission::Clips);
                }
                dc.clip_region(None, 5);
            }
            0x012A => dc.omit(Omission::Mixing),
            // Bitmaps, of which only fills without one are drawn.
            0x061D => {
                let operation = field!(fields.u32());
                let size = field!(reversed(&mut fields));
                dc.pattern(beside(field!(reversed(&mut fields)), size), operation)?;
            }
            kind @ (0x0922 | 0x0940 | 0x0B23 | 0x0B41) => {
                let operation = field!(fields.u32());
                // Without a bitmap the record is as long as its kind says, and a number
                // that means nothing stands where the bitmap's kin have none.
                let words = usize::from(kind >> 8);
                let bitmap = record.data.len() != words * 2;
                if bitmap && !draws_without_source(operation) {
                    dc.omit(Omission::Bitmaps);
                    return Ok(Some(()));
                }
                let stretched = matches!(kind, 0x0B23 | 0x0B41);
                field!(fields.take(if stretched { 8 } else { 4 })); // of the source
                if !bitmap {
                    field!(fields.take(2));
                }
                let size = field!(reversed(&mut fields));
                dc.pattern(beside(field!(reversed(&mut fields)), size), operation)?;
            }
            0x0D33 | 0x0F43 => dc.omit(Omission::Bitmaps),
            // Text.
            0x0521 => {
                let count = usize::from(field!(fields.u16()));
                let bytes = field!(fields.take(count));
                fields.take(count % 2);
                let at = field!(reversed(&mut fields));
                write(dc, at, bytes, Vec::new(), 0, None)?;
            }
            0x0A32 => {
                let at = field!(reversed(&mut fields));
                let count = usize::from(field!(fields.u16()));
                let options = field!(fields.u16());
                let mut rect = None;
                if options & (OPAQUE | CLIPPED) != 0 {
                    let [left, top, right, bottom] = field!(numbers(&mut fields));
                    rect = Some(Rect::new(left, top, right, bottom));
                }
                let bytes = field!(fields.take(count));
                fields.take(count % 2);
                // Distances that are not there, or not whole, are left to the font. Each may
                // have one down after it, as in an EMF ([MS-EMF] 2.2.5).
                let step = if options & DOWN_TOO == 0 { 1 } else { 2 };
                let advances: Vec<f64> = std::iter::from_fn(|| fields.i16().map(f64::from))
                    .step_by(step)
                    .take(count)
                    .collect();
                let advances = if advances.len() == count {
                    advances
                } else {
                    Vec::new()
                };
                if let Some(rect) = rect.filter(|_| options & OPAQUE != 0) {
                    dc.fill_background(rect)?;
                }
                write(dc, at, bytes, advances, options, rect)?;
            }
            // What changes nothing here: settings of bitmaps and palettes, and messages to a
            // printer, whose clip (CLIP_TO_PATH, [MS-WMF] 2.3.6.6) is one of PostScript alone.
            // Excel writes it (LibreOffice's `tdf110440.xlsx`).
            0x0035 | 0x0037 | 0x0105 | 0x0107 | 0x0139 | 0x0231 | 0x0234 | 0x0436 | 0x0626 => {}
            0x0149 => dc.lay_out(field!(fields.u16()).into()),
            // Regions filled and outlined, flood fills and what does not exist.
            _ => dc.omit(Omission::Other),
        }
        Ok(Some(()))
    }
}

/// Options of a text ([MS-WMF] 2.1.2.2, ExtTextOutOptions).
const OPAQUE: u16 = 2;
const CLIPPED: u16 = 4;
const GLYPH_INDEX: u16 = 0x10;
const RIGHT_TO_LEFT: u16 = 0x80;
const DOWN_TOO: u16 = 0x2000;

/// Draws the text `bytes`, inside `rect` when its options say so.
fn write(
    dc: &mut Dc<'_>,
    at: Point,
    bytes: &[u8],
    advances: Vec<f64>,
    options: u16,
    rect: Option<Rect>,
) -> Result<()> {
    dc.count_characters(bytes.len())?;
    let text = decode(bytes, dc.state.font.charset).filter(|_| options & GLYPH_INDEX == 0);
    let Some(text) = text else {
        dc.omit(Omission::Text);
        return Ok(());
    };
    let written = Written {
        at,
        text,
        advances,
        right_to_left: options & RIGHT_TO_LEFT != 0,
        advanced: false,
    };
    dc.write(written, rect.filter(|_| options & CLIPPED != 0))
}

fn numbers<const N: usize>(fields: &mut Fields<'_>) -> Option<[f64; N]> {
    let mut numbers = [0.0; N];
    for number in &mut numbers {
        *number = fields.i16()?.into();
    }
    Some(numbers)
}

/// Two numbers of a record, whose parameters are stored from the last to the first: down,
/// then across.
fn reversed(fields: &mut Fields<'_>) -> Option<Point> {
    let Point { x: down, y: across } = point(fields, true)?;
    Some(Point::new(across, down))
}

fn rect(fields: &mut Fields<'_>) -> Option<Rect> {
    let [bottom, right, top, left] = numbers(fields)?;
    Some(Rect::new(left, top, right, bottom))
}

/// The box with a corner at `at` that reaches `size` from it.
fn beside(at: Point, size: Point) -> Rect {
    Rect::new(at.x, at.y, at.x + size.x, at.y + size.y)
}
