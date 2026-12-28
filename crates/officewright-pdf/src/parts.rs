//! Parts cut out of an image while it is read, so that an image of which a document shows many
//! parts is decompressed once: a PDF that draws a part holds no pixel beside it. The parts of
//! JPEG files are cut in `jpeg.rs`, those of PNG files here.
//!
//! A PNG filter works out each byte of a row from the pixels to the left, above and above to
//! the left (PNG specification, 9.2). The filtered rows of a part are therefore those of the
//! file but for the part's first pixel and its first row, where a neighbour is cut off: they
//! are filtered again, with the filter type the file's encoder chose for what the row shows.

use std::fmt;

use crate::image::{average, paeth, unfilter};
use crate::jpeg;
use crate::stream::{Kept, Zlib};

/// A part of an image, in pixels from its upper left corner
/// ([`Image::from_bytes_with_parts`](crate::Image::from_bytes_with_parts)).
///
/// One of the drawing primitives the layout engine paints with: public, but exempt from
/// semantic versioning until officewright 1.0 (feature `unstable-drawing`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ImagePart {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl ImagePart {
    /// The part from column `x` and row `y` on, `width` by `height` pixels.
    pub fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// The first column.
    pub fn x(self) -> u32 {
        self.x
    }

    /// The first row.
    pub fn y(self) -> u32 {
        self.y
    }

    /// The width in pixels.
    pub fn width(self) -> u32 {
        self.width
    }

    /// The height in pixels.
    pub fn height(self) -> u32 {
        self.height
    }

    /// Whether the part has pixels, and only those of an image `width` by `height`.
    pub(crate) fn is_inside(self, width: u32, height: u32) -> bool {
        let inside = |from: u32, length: u32, size: u32| {
            length > 0 && from.checked_add(length).is_some_and(|end| end <= size)
        };
        inside(self.x, self.width, width) && inside(self.y, self.height, height)
    }
}

/// Why a part of an image is not cut out of it.
///
/// One of the drawing primitives the layout engine paints with: public, but exempt from
/// semantic versioning until officewright 1.0 (feature `unstable-drawing`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Uncut {
    /// The part is empty or reaches past the image.
    Outside,
    /// The image is a JPEG file that is damaged where the part needs it, or of a rare kind
    /// whose parts are not cut.
    Jpeg,
    /// The image is a PNG file whose data is damaged, which shows once it is decompressed.
    Png,
    /// Cutting it takes more than is left of the [`ImageAllowance`](crate::ImageAllowance), or
    /// than is spent on any part.
    Allowance,
}

impl fmt::Display for Uncut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Outside => "the part of the image is empty or reaches past it",
            Self::Jpeg => "a part of this JPEG image cannot be cut out",
            Self::Png => "the PNG image a part is cut out of is damaged",
            Self::Allowance => "cutting parts out of images takes more than is allowed",
        })
    }
}

impl std::error::Error for Uncut {}

/// A part of an [`ImageFile`](crate::ImageFile) that could not be cut out of it when a document
/// was written, and is a grey pixel in the PDF.
///
/// One of the drawing primitives the layout engine paints with: public, but exempt from
/// semantic versioning until officewright 1.0 (feature `unstable-drawing`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct UncutPart {
    /// The part.
    pub part: ImagePart,
    /// Why it was not cut.
    pub why: Uncut,
}

/// What cutting parts out of the images of a document may still take.
///
/// The images a document only shows whole need none of it. A document of a few kilobytes can
/// ask for any number of parts of an image that take seconds together, and as many megabytes;
/// one with a hundred photos takes seconds too, and may. So the document has some work and
/// room, and more for each byte of the files that parts are cut out of: what a part takes that
/// is not in proportion to them is what is limited.
///
/// Work is counted, so that the same document always gives the same PDF. A unit is a tenth of a
/// nanosecond on the slower cores of a desktop computer of 2024, by which the constants here
/// and in `jpeg.rs` were measured.
#[derive(Clone, Debug)]
pub(crate) struct CutAllowance {
    /// The work, as [`PixelRows::cost`], [`Reading`] and the constants of `jpeg.rs` count it.
    pub(crate) work: u64,
    /// The bytes of the compressed parts and of the files of JPEG parts.
    pub(crate) room: usize,
    /// The work and the room that each byte of a file adds.
    pub(crate) by_byte: (u64, usize),
    /// The bytes of the parts of a file that are in memory while a document is written, but for
    /// those of the last part.
    pub(crate) held: usize,
}

impl Default for CutAllowance {
    fn default() -> Self {
        Self {
            work: Self::WORK,
            room: Self::ROOM,
            by_byte: (Self::WORK_BY_BYTE, Self::ROOM_BY_BYTE),
            held: Self::HELD,
        }
    }
}

impl CutAllowance {
    /// The work of a document beside that of its files: nine seconds.
    const WORK: u64 = 90_000_000_000;

    /// The work for each byte of a file, 125 nanoseconds, so that a document with 100 MB of
    /// cropped pictures takes at most 21.5 seconds. Photos of 12 million pixels take 45 to 80
    /// for each byte of a JPEG file of 3.3 to 0.9 MB, and 25 of a PNG file; screenshots of 8
    /// million pixels take 50, 120 with an alpha that is opaque everywhere, and are counted as
    /// 190 with another. Pictures that compress better take more, but are small: the work beside
    /// that of the files is enough for 150 of them.
    const WORK_BY_BYTE: u64 = 1250;

    /// The room of a document beside that of its files, 96 MiB.
    const ROOM: usize = 96 << 20;

    /// The room for each byte of a file. The parts of photos take no more than the file as a
    /// rule, and those of screenshots half as much again.
    const ROOM_BY_BYTE: usize = 2;

    /// The parts held at a time, 48 MiB, which few pictures fill: each further reading takes
    /// time again.
    const HELD: usize = 48 << 20;

    /// The work of a byte of a compressed part.
    const WRITTEN: u64 = 200;

    /// Exactly `work` and `room`, whatever the size of the files.
    pub(crate) fn fixed(work: u64, room: usize) -> Self {
        Self {
            work,
            room,
            by_byte: (0, 0),
            held: Self::HELD,
        }
    }

    /// Adds what a file of `length` bytes allows, which parts are cut out of.
    pub(crate) fn add_file(&mut self, length: usize) {
        let (work, room) = self.by_byte;
        let bytes = u64::try_from(length).unwrap_or(u64::MAX);
        self.work = self.work.saturating_add(bytes.saturating_mul(work));
        self.room = self.room.saturating_add(length.saturating_mul(room));
    }

    /// The compressed rows of `part` of an image whose rows are `data`, as `rows` says, and,
    /// if `check_set` asks for that, whether every bit of its pixels is set.
    fn cut(
        &mut self,
        rows: PixelRows,
        data: &[u8],
        part: ImagePart,
        check_set: bool,
    ) -> Result<(Kept, bool), Uncut> {
        let work = rows.cost(part, check_set).ok_or(Uncut::Allowance)?;
        self.work = self.work.checked_sub(work).ok_or(Uncut::Allowance)?;
        let affordable = usize::try_from(self.work / Self::WRITTEN).unwrap_or(usize::MAX);
        let room = self.room.min(affordable);
        let mut out = Zlib::new(CUT_LEVEL, room);
        let cut = rows
            .cut(data, part, check_set, &mut out)
            .and_then(|all_set| Some((out.finish()?, all_set)));
        // A part that takes more than the room has taken the time of filling it.
        let written = cut.as_ref().map_or(room, |(kept, _)| kept.room());
        let written = u64::try_from(written).unwrap_or(u64::MAX);
        self.work = self
            .work
            .saturating_sub(written.saturating_mul(Self::WRITTEN));
        let (kept, all_set) = cut.ok_or(Uncut::Allowance)?;
        self.room = self.room.saturating_sub(kept.room());
        Ok((kept, all_set))
    }
}

/// How the parts are compressed (RFC 1951, as zlib counts levels). The level above takes twice
/// as long, four times for one colour; it makes the part of a screenshot a fifth smaller and
/// that of a photo larger.
pub(crate) const CUT_LEVEL: u8 = 1;

/// What reading a PNG file takes that parts are cut out of.
#[derive(Clone, Copy)]
pub(crate) struct Reading {
    /// The bytes of the file.
    pub(crate) file: usize,
    /// The bytes of its rows, decompressed.
    pub(crate) rows: usize,
    /// The pixels that are taken apart, those that take longer counted more often.
    pub(crate) pixels: u64,
}

impl Reading {
    /// The work of a byte of the file, of one of its rows, and of a pixel that is taken apart.
    const BYTE: u64 = 90;
    const ROW_BYTE: u64 = 10;
    const PIXEL: u64 = 60;

    /// The work of a block of compressed data, which is known once the data is decompressed.
    const BLOCK: u64 = 43_000;

    fn cost(self) -> u64 {
        let of = |count: usize, each: u64| {
            let count = u64::try_from(count).unwrap_or(u64::MAX);
            count.saturating_mul(each)
        };
        of(self.file, Self::BYTE)
            .saturating_add(of(self.rows, Self::ROW_BYTE))
            .saturating_add(self.pixels.saturating_mul(Self::PIXEL))
    }
}

/// How a file is read for its parts.
#[derive(Clone, Copy)]
pub(crate) struct Turn {
    /// Whether the header of the file was read before, and its chunks checked.
    pub(crate) checked: bool,
    /// Whether parts were cut out of the file before, so that what it adds to the allowance is
    /// added already.
    pub(crate) again: bool,
    /// Once the parts that are cut take as many bytes, those after them wait for another
    /// reading.
    pub(crate) held: usize,
}

impl Turn {
    /// The first reading of a file, which cuts all parts.
    pub(crate) const ALL: Self = Self {
        checked: false,
        again: false,
        held: usize::MAX,
    };
}

/// The parts to cut out of an image, each with what is cut of it so far.
pub(crate) struct Cuts {
    parts: Vec<(ImagePart, Cut)>,
    turn: Turn,
}

/// What is cut of a part.
pub(crate) enum Cut {
    /// The part is the whole image.
    Whole,
    /// The planes of the part cut so far; the alpha stays `None` where every pixel of the
    /// part is opaque.
    Planes {
        samples: Option<CutPlane>,
        alpha: Option<CutPlane>,
    },
    /// The part of a JPEG file.
    Jpeg(jpeg::Cut),
    Uncut(Uncut),
    /// It waits for another reading of the file.
    Waits,
}

/// The colours or the alpha of a part.
pub(crate) struct CutPlane {
    pub(crate) data: Kept,
    /// Whether each row has a PNG filter, and the byte of its type before it.
    pub(crate) filtered: bool,
}

impl Cuts {
    /// How many times the pixels of an image with an alpha the parts have that one reading
    /// cuts. The colours and the alphas are cut one after the other, so that the work of the
    /// first is spent for nothing when there is none left for the second.
    const TIMES_WITH_ALPHA: u64 = 4;

    /// `parts` of an image `width` by `height`, nothing of them cut yet.
    pub(crate) fn new(parts: Vec<ImagePart>, width: u32, height: u32, turn: Turn) -> Self {
        let parts = parts.into_iter().map(|part| {
            let cut = if !part.is_inside(width, height) {
                Cut::Uncut(Uncut::Outside)
            } else if (part.width, part.height) == (width, height) {
                Cut::Whole
            } else {
                Cut::Planes {
                    samples: None,
                    alpha: None,
                }
            };
            (part, cut)
        });
        Self {
            parts: parts.collect(),
            turn,
        }
    }

    /// Whether one of the parts is the whole image.
    pub(crate) fn whole(&self) -> bool {
        self.parts.iter().any(|(_, cut)| matches!(cut, Cut::Whole))
    }

    /// Whether a part is still to be cut.
    pub(crate) fn wanted(&self) -> bool {
        self.parts
            .iter()
            .any(|(_, cut)| matches!(cut, Cut::Planes { .. }))
    }

    /// Takes the work of `reading` the PNG file off `allowance`, with what the file adds to it,
    /// if a part is to be cut out of its `rows`. When no part can be cut after it, none is, and
    /// nothing is taken. `pixels` are those of the image if it may have an alpha.
    pub(crate) fn read_png(
        &mut self,
        reading: Reading,
        rows: PixelRows,
        pixels: Option<u64>,
        allowance: &mut CutAllowance,
    ) {
        if !self.wanted() {
            return;
        }
        if !self.turn.again {
            allowance.add_file(reading.file);
        }
        let most = pixels.filter(|_| self.turn.held < usize::MAX);
        let most = most.map_or(u64::MAX, |all| all.saturating_mul(Self::TIMES_WITH_ALPHA));
        let mut before = 0_u64;
        let cuts = self.parts.iter_mut();
        let cuts = cuts.filter(|(_, cut)| matches!(cut, Cut::Planes { .. }));
        let mut any = false;
        for (part, cut) in cuts {
            if before >= most {
                *cut = Cut::Waits;
                continue;
            }
            let cost = rows.cost(*part, false);
            let needed = cost.map(|cost| cost.saturating_add(reading.cost()));
            if needed.is_some_and(|needed| needed <= allowance.work) {
                any = true;
                let pixels = u64::from(part.width) * u64::from(part.height);
                before = before.saturating_add(pixels);
            } else {
                *cut = Cut::Uncut(Uncut::Allowance);
            }
        }
        if any {
            allowance.work = allowance.work.saturating_sub(reading.cost());
        }
    }

    /// Takes the work of the `blocks` of the PNG file's data off `allowance`.
    pub(crate) fn read_blocks(&self, blocks: usize, allowance: &mut CutAllowance) {
        if self.wanted() {
            let blocks = u64::try_from(blocks).unwrap_or(u64::MAX);
            let work = blocks.saturating_mul(Reading::BLOCK);
            allowance.work = allowance.work.saturating_sub(work);
        }
    }

    /// Cuts the parts out of `data`, the JPEG file of the image.
    pub(crate) fn cut_jpeg(&mut self, data: &[u8], allowance: &mut CutAllowance) {
        if self.wanted() && !self.turn.again {
            allowance.add_file(data.len());
        }
        let held = self.turn.held;
        let cuts = self.parts.iter_mut();
        let (parts, cuts): (Vec<_>, Vec<_>) = cuts
            .filter(|(_, cut)| matches!(cut, Cut::Planes { .. }))
            .map(|(part, cut)| (*part, cut))
            .unzip();
        let files = jpeg::cut(data, &parts, held, allowance);
        for (cut, file) in cuts.into_iter().zip(files) {
            *cut = file.map_or(Cut::Waits, |file| file.map_or_else(Cut::Uncut, Cut::Jpeg));
        }
    }

    /// Cuts the colours of the parts out of `data`, the image's rows, which are as `rows`
    /// says.
    pub(crate) fn cut_samples(
        &mut self,
        rows: PixelRows,
        data: &[u8],
        allowance: &mut CutAllowance,
    ) {
        self.cut(rows, data, allowance, false);
    }

    /// Cuts the alpha of the parts out of `data`, the rows of the image's alpha.
    pub(crate) fn cut_alpha(&mut self, rows: PixelRows, data: &[u8], allowance: &mut CutAllowance) {
        self.cut(rows, data, allowance, true);
    }

    fn cut(&mut self, rows: PixelRows, data: &[u8], allowance: &mut CutAllowance, is_alpha: bool) {
        // What the parts before take.
        let mut held = 0;
        for (part, cut) in &mut self.parts {
            let Cut::Planes { samples, alpha } = cut else {
                continue;
            };
            let room = |plane: &Option<CutPlane>| plane.as_ref().map_or(0, |cut| cut.data.room());
            if held >= self.turn.held {
                // What is cut of it is cut again.
                let cut_so_far = room(samples) + room(alpha);
                allowance.room = allowance.room.saturating_add(cut_so_far);
                *cut = Cut::Waits;
                continue;
            }
            let filtered = rows.filtered;
            match allowance.cut(rows, data, *part, is_alpha) {
                Ok((data, opaque)) if is_alpha => {
                    *alpha = (!opaque).then_some(CutPlane { data, filtered });
                }
                Ok((data, _)) => *samples = Some(CutPlane { data, filtered }),
                Err(why) => {
                    *cut = Cut::Uncut(why);
                    continue;
                }
            }
            held += room(samples) + room(alpha);
        }
    }

    /// The parts with what was cut of them.
    pub(crate) fn finish(self) -> Vec<(ImagePart, Cut)> {
        self.parts
    }
}

/// Rows of pixels, from the first bit of a byte each.
#[derive(Clone, Copy)]
pub(crate) struct PixelRows {
    /// The pixels in a row.
    pub(crate) width: u32,
    pub(crate) bits_per_pixel: usize,
    /// Whether each row has a PNG filter, and the byte of its type before it.
    pub(crate) filtered: bool,
}

impl PixelRows {
    /// The longest rows that parts are cut out of, in bytes: several of them are held beside
    /// the image, and those of an image as long as this are more than a million pixels.
    const LONGEST: usize = 1 << 22;

    /// The work of cutting a part, whatever it is: the compressor's own memory is cleared.
    const PART: u64 = 400_000;

    /// The work of a row, however short it is, of a byte whose filter is undone, and of one of
    /// the part, which is compressed.
    const ROW: u64 = 200;
    const UNFILTERED: u64 = 25;
    const CUT: u64 = 12;

    /// The bits of `pixels` pixels.
    fn bits(self, pixels: u32) -> Option<usize> {
        usize::try_from(pixels)
            .ok()?
            .checked_mul(self.bits_per_pixel)
    }

    /// The bytes of a row of `pixels` pixels, that of its filter type included.
    fn row(self, pixels: u32) -> Option<usize> {
        Some(self.bits(pixels)?.div_ceil(8) + usize::from(self.filtered))
    }

    /// Whether the rows of a part below its first are taken from the file as they are, all but
    /// the first pixel: the pixels to the right of it need not be unfiltered, unless
    /// `check_set` asks for what they are. Pixels of less than a byte share theirs with others.
    fn as_they_are(self, check_set: bool) -> bool {
        self.filtered && self.bits_per_pixel % 8 == 0 && !check_set
    }

    /// The work of cutting `part`, but for what the bytes of the compressed part take; `None` if
    /// the rows are too long.
    fn cost(self, part: ImagePart, check_set: bool) -> Option<u64> {
        let row = self.row(self.width).filter(|&row| row <= Self::LONGEST)?;
        let bytes = |length: usize| u64::try_from(length).unwrap_or(u64::MAX);
        let (row, part_row) = (bytes(row), bytes(self.row(part.width)?));
        let (above, own) = (u64::from(part.y), u64::from(part.height));
        let (rows, unfiltered) = if self.as_they_are(check_set) {
            let to_first_pixel = bytes(self.row(part.x.checked_add(1)?)?);
            let below = to_first_pixel.saturating_mul(own.saturating_sub(1));
            (
                above + own,
                row.saturating_mul(above + 1).saturating_add(below),
            )
        } else if self.filtered {
            (above + own, row.saturating_mul(above + own))
        } else {
            (own, 0)
        };
        Some(
            (Self::PART + rows * Self::ROW)
                .saturating_add(unfiltered.saturating_mul(Self::UNFILTERED))
                .saturating_add(part_row.saturating_mul(own).saturating_mul(Self::CUT)),
        )
    }

    /// Writes the rows of `part` of the image whose rows are `data` to `out`, and says whether
    /// every bit of the part's pixels is set, if `check_set` asks for that. `None` once `out`
    /// is full, and if `data` is not the rows of such an image, which reading the file has
    /// checked.
    fn cut(self, data: &[u8], part: ImagePart, check_set: bool, out: &mut Zlib) -> Option<bool> {
        let length = self.bits(self.width)?.div_ceil(8);
        let cut_length = self.bits(part.width)?.div_ceil(8);
        let bytes_per_pixel = self.bits_per_pixel.div_ceil(8);
        let first = usize::try_from(part.y).ok()?;
        let end = first.checked_add(usize::try_from(part.height).ok()?)?;
        let from = self.bits(part.x)?;
        let (from, shift) = (from / 8, from % 8);
        // The bits of the last byte past the part, which would show the pixels beside it.
        let past = 8 * cut_length - self.bits(part.width)?;
        // A byte of 0 follows the image's rows, and a pixel of 0 is before those of the part.
        let (mut row, mut previous) = (vec![0; length + 1], vec![0; length + 1]);
        let (mut cut, mut above) = (
            vec![0; bytes_per_pixel + cut_length],
            vec![0; bytes_per_pixel + cut_length],
        );
        let mut part_row = Vec::with_capacity(1 + cut_length);
        let mut all_set = check_set;
        let as_they_are = self.as_they_are(check_set);
        let first_pixel = from..from + bytes_per_pixel;
        // Filters are undone from the top; without them the rows above are not looked at.
        let start = if self.filtered { 0 } else { first };
        let rows = data.chunks_exact(self.row(self.width)?).enumerate();
        for (y, bytes) in rows.take(end).skip(start) {
            part_row.clear();
            if as_they_are && y > first {
                let (&filter, bytes) = bytes.split_first()?;
                let row = row.get_mut(..first_pixel.end)?;
                row.copy_from_slice(bytes.get(..first_pixel.end)?);
                unfilter(filter, row, &previous, bytes_per_pixel);
                let pixel = row.get(first_pixel.clone())?;
                let above = previous.get(first_pixel.clone())?;
                part_row.push(filter);
                part_row.extend(pixel.iter().zip(above).map(|(byte, &up)| {
                    byte.wrapping_sub(match filter {
                        2 | 4 => up,
                        3 => up / 2,
                        _ => 0,
                    })
                }));
                part_row.extend_from_slice(bytes.get(first_pixel.end..from + cut_length)?);
                out.write(&part_row)?;
                previous.get_mut(..first_pixel.end)?.copy_from_slice(row);
                continue;
            }
            let filter = if self.filtered {
                let (&filter, bytes) = bytes.split_first()?;
                let row = row.get_mut(..length)?;
                row.copy_from_slice(bytes);
                unfilter(filter, row, &previous, bytes_per_pixel);
                Some(filter)
            } else {
                row.get_mut(..length)?.copy_from_slice(bytes);
                None
            };
            if y >= first {
                let pixels = cut.get_mut(bytes_per_pixel..)?;
                let bytes = row.get(from..from + cut_length)?;
                if shift == 0 {
                    pixels.copy_from_slice(bytes);
                } else {
                    let next = row.get(from + 1..=from + cut_length)?;
                    for (byte, (&one, &next)) in pixels.iter_mut().zip(bytes.iter().zip(next)) {
                        *byte = one << shift | next >> (8 - shift);
                    }
                }
                if let Some((last, others)) = pixels.split_last_mut() {
                    *last = *last >> past << past;
                    all_set = all_set
                        && *last == 0xFF >> past << past
                        && others.iter().all(|&b| b == 0xFF);
                }
                match filter {
                    Some(filter) => {
                        part_row.push(filter);
                        filter_row(filter, &cut, &above, bytes_per_pixel, &mut part_row)?;
                        out.write(&part_row)?;
                    }
                    None => out.write(pixels)?,
                }
                std::mem::swap(&mut above, &mut cut);
            }
            std::mem::swap(&mut previous, &mut row);
        }
        Some(all_set)
    }
}

/// Adds the filtered bytes of a row to `out`, given the row above it; a pixel of 0 stands
/// before the pixels of each. `None` if they are of different lengths.
fn filter_row(
    filter: u8,
    row: &[u8],
    above: &[u8],
    bytes_per_pixel: usize,
    out: &mut Vec<u8>,
) -> Option<()> {
    let (bytes, up) = (row.get(bytes_per_pixel..)?, above.get(bytes_per_pixel..)?);
    let (left, up_left) = (row.get(..bytes.len())?, above.get(..bytes.len())?);
    let beside = bytes.iter().zip(left);
    match filter {
        1 => out.extend(beside.map(|(byte, &left)| byte.wrapping_sub(left))),
        2 => out.extend(
            bytes
                .iter()
                .zip(up)
                .map(|(byte, &up)| byte.wrapping_sub(up)),
        ),
        3 => out.extend(
            beside
                .zip(up)
                .map(|((byte, &left), &up)| byte.wrapping_sub(average(left, up))),
        ),
        4 => {
            out.extend(beside.zip(up.iter().zip(up_left)).map(
                |((byte, &left), (&up, &up_left))| byte.wrapping_sub(paeth(left, up, up_left)),
            ))
        }
        _ => out.extend_from_slice(bytes),
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::tests::specified_paeth;

    #[test]
    fn a_document_has_the_work_and_the_room_for_150_screenshots_and_no_more_than_seconds() {
        let mut allowance = CutAllowance::default();
        // 3840 by 2160 pixels in 950,000 bytes, with an alpha that is opaque everywhere, a
        // tenth cut off the left, and 1,200,000 bytes of what is left, compressed.
        let rows = |channels: usize| PixelRows {
            width: 3840,
            bits_per_pixel: 8 * channels,
            filtered: true,
        };
        let reading = Reading {
            file: 950_000,
            rows: 2160 * (1 + 4 * 3840),
            pixels: 3840 * 2160,
        };
        let part = ImagePart::new(384, 0, 3456, 2160);
        let work = rows(3).cost(part, false).unwrap() + reading.cost();
        for _ in 0..150 {
            allowance.add_file(reading.file);
            allowance.work -= work + 1_200_000 * CutAllowance::WRITTEN;
            allowance.room -= 1_200_000;
        }
        // An alpha that is not opaque is cut too, and compresses to little.
        let mut allowance = CutAllowance::default();
        let work = work + rows(1).cost(part, true).unwrap();
        for _ in 0..150 {
            allowance.add_file(reading.file);
            allowance.work -= work + 1_200_000 * CutAllowance::WRITTEN;
        }
        // A unit is a tenth of a nanosecond: 100 MB of files take at most 21.5 seconds.
        let mut allowance = CutAllowance::default();
        assert!(allowance.work <= 10 * 10_000_000_000 && allowance.room <= 100 << 20);
        allowance.add_file(100_000_000);
        assert!(allowance.work <= 215_000_000_000);
        assert!(allowance.room <= 300_000_000 + (1 << 20));
    }

    #[test]
    fn filters_rows_as_the_specification_says_for_every_size_of_pixel() {
        let mut state = 7_u32;
        let mut noise = |length: usize| -> Vec<u8> {
            let next = |_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (state >> 16) as u8
            };
            (0..length).map(next).collect()
        };
        for bytes_per_pixel in [1, 2, 3, 4, 6, 8] {
            for pixels in [1, 2, 41] {
                let length = bytes_per_pixel * pixels;
                let (row, above) = (noise(length), noise(length));
                for filter in 0..=4 {
                    let filtered: Vec<u8> = (0..length)
                        .map(|i| {
                            let before =
                                |row: &[u8]| i.checked_sub(bytes_per_pixel).map_or(0, |i| row[i]);
                            let (a, b, c) = (before(&row), above[i], before(&above));
                            row[i].wrapping_sub(match filter {
                                0 => 0,
                                1 => a,
                                2 => b,
                                3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
                                _ => specified_paeth(a, b, c),
                            })
                        })
                        .collect();
                    let case = (bytes_per_pixel, pixels, filter);
                    let mut back = filtered.clone();
                    unfilter(filter, &mut back, &above, bytes_per_pixel);
                    assert_eq!(back, row, "{case:?}");
                    // With a pixel of 0 before each row.
                    let padded = |row: &[u8]| [&vec![0; bytes_per_pixel][..], row].concat();
                    let mut out = vec![filter];
                    let (row, above) = (padded(&row), padded(&above));
                    filter_row(filter, &row, &above, bytes_per_pixel, &mut out).unwrap();
                    assert_eq!(out[1..], filtered, "{case:?}");
                }
            }
        }
    }
}
