//! Parts cut out of an image while it is read, so that an image of which a document shows many
//! parts is decompressed once: a PDF that draws a part holds no pixel beside it. The parts of
//! JPEG files are cut in `jpeg.rs`, those of PNG files here.
//!
//! A PNG filter works out each byte of a row from the pixels to the left, above and above to
//! the left (PNG specification, 9.2). The filtered rows of a part are therefore those of the
//! file but for the part's first pixel and its first row, where a neighbour is cut off: they
//! are filtered again, with the filter type the file's encoder chose for what the row shows.

use std::fmt;

use crate::blocks::SideBySide;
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
    /// The work that is kept beside `work` for files that one part alone is cut out of, and the
    /// most that may be.
    pub(crate) kept: u64,
    pub(crate) most_kept: u64,
    /// The bytes of the compressed parts and of the files of JPEG parts.
    pub(crate) room: usize,
    /// The work that each byte of a file adds, and the room, in parts of a byte
    /// ([`OF_A_BYTE`](Self::OF_A_BYTE)).
    pub(crate) by_byte: (u64, usize),
    /// The bytes of the parts of a file that are in memory beside the PDF while a document is
    /// written, but for those of the last part.
    pub(crate) held: usize,
    /// The bytes that the files of the images, the PDF and the reading of a file may take
    /// together, if the PDF is made in memory: where the files take at most `large` bytes, and
    /// where they take more.
    pub(crate) together: [usize; 2],
    pub(crate) large: usize,
    /// The bytes that the PDF and the reading of a file may take together.
    pub(crate) memory: usize,
    /// The room that no file takes that several parts are cut out of: where the files take at most
    /// `large` bytes, and where they take more.
    pub(crate) aside: [usize; 2],
    /// The room of the files that one part alone is cut out of.
    pub(crate) one_part: OnePart,
    /// Whether the file is one of those.
    pub(crate) alone: bool,
    /// Whether the file is read even where the memory is short.
    pub(crate) anyway: bool,
    /// The bytes of the file and the room that they added, once they have.
    pub(crate) added: (usize, usize),
}

/// The room of the files that one part alone is cut out of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct OnePart {
    /// What is left that is for them alone.
    pub(crate) room: usize,
    /// What each byte of them adds, if they have nothing but that and what is for them alone;
    /// else they take what there is for all files first.
    pub(crate) apart: Option<usize>,
}

/// The bytes of the files of the images of a document: of those that the PDF holds whole, of
/// those that one part alone is cut out of, and several.
#[derive(Clone, Copy, Default)]
pub(crate) struct Files {
    pub(crate) whole: usize,
    pub(crate) in_one_part: usize,
    pub(crate) in_parts: usize,
}

impl Default for CutAllowance {
    fn default() -> Self {
        Self {
            work: Self::WORK,
            kept: 0,
            most_kept: Self::KEPT,
            room: Self::ROOM,
            by_byte: (Self::WORK_BY_BYTE, Self::ROOM_BY_BYTE),
            held: Self::HELD,
            together: Self::TOGETHER,
            large: Self::LARGE,
            memory: usize::MAX,
            aside: Self::ASIDE,
            one_part: OnePart::default(),
            alone: false,
            anyway: false,
            added: (0, 0),
        }
    }
}

impl CutAllowance {
    /// The work of a document beside that of its files: nine seconds.
    const WORK: u64 = 90_000_000_000;

    /// The work for each byte of a file, 125 nanoseconds, so that a document with 100 MB of
    /// cropped pictures takes at most 21.5 seconds. Photos of 12 million pixels take 45 to 80
    /// for each byte of a JPEG file of 3.3 to 0.9 MB, and 20 of a PNG file, counted as 25;
    /// screenshots of 8 million pixels take 40, 55 with an alpha, counted as 75 and 100.
    /// Pictures that compress better take more, but are small: the work beside that of the files
    /// is enough for a hundred charts of 12 million pixels with an alpha.
    const WORK_BY_BYTE: u64 = 1250;

    /// The most work that is kept for the files that one part alone is cut out of, half of that
    /// of a document: the many crops of one picture must not make grey boxes of the pictures
    /// after it.
    const KEPT: u64 = Self::WORK / 2;

    /// About the work of such a file, however small it is, and of each of its pixels: a little
    /// more than that of a chart with an alpha.
    const OF_A_FILE: u64 = 1_500_000;
    const OF_A_PIXEL: u64 = 100;

    /// The room of a document beside that of its files, 96 MiB.
    const ROOM: usize = 96 << 20;

    /// The room for each byte of a file that is not in the PDF as a whole too, two bytes: one
    /// part of a photo takes no more than the file as a rule, and one of a screenshot half as
    /// much again.
    const ROOM_BY_BYTE: usize = 2 * Self::OF_A_BYTE;

    /// The parts of a byte that the room for each byte of a file is counted in.
    pub(crate) const OF_A_BYTE: usize = 256;

    /// The files, the PDF and the reading of a file, 900 MiB, and 1200 MiB where the files are
    /// large. A program that has a PDF made in memory holds the document it is made of too, and
    /// converting takes 30 to 100 MiB beside them: a document takes no more than 1 GiB for the
    /// sake of its parts, and a large one no more than 1.3 GiB for the sake of several parts of a
    /// file.
    const TOGETHER: [usize; 2] = [900 << 20, 1200 << 20];

    /// The files of the images of a document that are large together, more than 300 MB.
    const LARGE: usize = 300_000_000;

    /// The files of the images of a document that takes more than 1.3 GiB when each of them is
    /// in the PDF once, 640 MiB.
    const VERY_LARGE: usize = 640 << 20;

    /// What such a document may take more for reading a file: what a JPEG file takes at most,
    /// 256 MiB, but for what is known of the blocks of a progressive one.
    const READING: usize = 256 << 20;

    /// The room for files that one part is cut out of, 16 MiB, and 256 MiB where the files are
    /// large. Parts are compressed quickly: what is cut out of a picture of few colours, such as
    /// a chart, takes 1.3 to 5 times as much as its file, and up to 13 times where its palette
    /// has transparent colours. What other files take must not make a grey box of it.
    const ASIDE: [usize; 2] = [16 << 20, 256 << 20];

    /// The parts held at a time, 48 MiB, which few pictures fill: each further reading takes
    /// time again.
    const HELD: usize = 48 << 20;

    /// The work of a byte of a compressed part, as long as that of rows of two values, of which
    /// each byte is written in two bits. No more of them count than take `COMPRESSED` for each
    /// byte of the part's rows, as long as rows without a repetition take: the bytes of a photo
    /// take half as long.
    const WRITTEN: u64 = 270;
    const COMPRESSED: u64 = 75;

    /// The work of writing `written` bytes that `rows` bytes of a part are compressed to.
    fn writing(written: usize, rows: u64) -> u64 {
        let written = u64::try_from(written).unwrap_or(u64::MAX);
        let most = rows.saturating_mul(Self::COMPRESSED);
        written.saturating_mul(Self::WRITTEN).min(most)
    }

    /// How many bytes of a part whose rows have `rows` bytes can be written with `work`.
    fn affordable(work: u64, rows: u64) -> usize {
        if Self::writing(usize::MAX, rows) <= work {
            return usize::MAX;
        }
        usize::try_from(work / Self::WRITTEN).unwrap_or(usize::MAX)
    }

    /// Exactly `work` and `room`, whatever the size of the files.
    pub(crate) fn fixed(work: u64, room: usize) -> Self {
        Self {
            work,
            kept: 0,
            most_kept: 0,
            room,
            by_byte: (0, 0),
            held: Self::HELD,
            together: [usize::MAX; 2],
            large: Self::LARGE,
            memory: usize::MAX,
            aside: [0; 2],
            one_part: OnePart::default(),
            alone: false,
            anyway: false,
            added: (0, 0),
        }
    }

    /// Shares the room and the memory out among the `files` of images.
    ///
    /// Files that one part alone is cut out of have [some room](Self::ASIDE) that the others do
    /// not take.
    ///
    /// If the PDF is made `in_memory`, only what is left up to [`together`](Self::together)
    /// beside the files is left of the memory and of the room. The PDF may take as much as the
    /// files all the same, and has the reading of one of them beside it where they are
    /// [very large](Self::VERY_LARGE).
    ///
    /// Of files that are large together, those that one part alone is cut out of have their room
    /// there whatever the others take, and are read however much the PDF takes, so that no such
    /// picture is given up for want of memory. The limit is for the files that several parts are
    /// cut out of, whose parts can take many times as much as they do.
    pub(crate) fn beside(&mut self, files: Files, in_memory: bool) {
        let Files {
            whole,
            in_one_part,
            mut in_parts,
        } = files;
        let all = whole.saturating_add(in_one_part).saturating_add(in_parts);
        let is_large = all > self.large;
        let pick = |[small, large]: [usize; 2]| if is_large { large } else { small };
        self.one_part.room = pick(self.aside);
        if !in_memory {
            return;
        }
        let pdf = pick(self.together).saturating_sub(all).max(all);
        let reading = if all > Self::VERY_LARGE {
            Self::READING
        } else {
            0
        };
        self.memory = pdf.saturating_add(reading);
        let mut left = pdf.saturating_sub(whole);
        if is_large && self.one_part.room > 0 {
            self.one_part.apart = Some(self.by_byte.1);
            left = left.saturating_sub(in_one_part);
        } else {
            in_parts = in_parts.saturating_add(in_one_part);
        }
        let of_a_byte = Self::scaled(left, Self::OF_A_BYTE, in_parts.max(1));
        self.by_byte.1 = self.by_byte.1.min(of_a_byte);
        let by_files = Self::scaled(in_parts, self.by_byte.1, Self::OF_A_BYTE);
        self.room = self.room.min(left.saturating_sub(by_files));
    }

    /// About the work that cutting one part out of an image of `pixels` pixels takes beside what
    /// the `length` bytes of its file add.
    pub(crate) fn beside_its_bytes(&self, pixels: u64, length: usize) -> u64 {
        let length = u64::try_from(length).unwrap_or(u64::MAX);
        let added = length.saturating_mul(self.by_byte.0);
        let work = pixels.saturating_mul(Self::OF_A_PIXEL);
        work.saturating_add(Self::OF_A_FILE).saturating_sub(added)
    }

    /// Keeps `work`, or as much of it as may be kept, from the files that several parts are cut
    /// out of, for those with one part alone that are still to come.
    pub(crate) fn keep(&mut self, work: u64) {
        self.give_kept();
        self.kept = work.min(self.most_kept).min(self.work);
        self.work -= self.kept;
    }

    /// Gives all that is kept back, before a file that one part alone is cut out of.
    pub(crate) fn give_kept(&mut self) {
        self.work = self.work.saturating_add(std::mem::take(&mut self.kept));
    }

    /// Begins a file that `parts` parts are cut out of: each of its bytes adds the room
    /// `by_byte`, and none if the document shows it `whole` too. If it has one part alone, it
    /// has the room of [`one_part`](Self::one_part). Returns the room of the others.
    pub(crate) fn begin_file(&mut self, by_byte: usize, parts: usize, whole: bool) -> usize {
        let others = self.room;
        self.alone = parts == 1 && !whole;
        let apart = self.one_part.apart.filter(|_| self.alone);
        self.by_byte.1 = apart.unwrap_or(if whole { 0 } else { by_byte });
        self.anyway = apart.is_some();
        if self.alone {
            let shared = if self.anyway { 0 } else { others };
            self.room = shared.saturating_add(self.one_part.room);
        }
        self.added = (0, 0);
        others
    }

    /// Ends a file, beside which there is the room `others`. What the only part of one takes
    /// comes out of the room for all files first; where the two are apart, only what it takes
    /// above the bytes of its file is taken off that of the others.
    pub(crate) fn end_file(&mut self, others: usize) {
        if !self.alone {
            return;
        }
        let (left, own) = (self.room, &mut self.one_part.room);
        if self.anyway {
            let (length, added) = self.added;
            let taken = own.saturating_add(added).saturating_sub(left);
            *own = left;
            self.room = others.saturating_sub(taken.saturating_sub(length));
        } else {
            *own = left.min(*own);
            self.room = left - *own;
        }
    }

    /// `length` times `factor` through `divisor`.
    fn scaled(length: usize, factor: usize, divisor: usize) -> usize {
        let wide = |number: usize| u128::try_from(number).unwrap_or(u128::MAX);
        let scaled = wide(length).saturating_mul(wide(factor)) / wide(divisor).max(1);
        usize::try_from(scaled).unwrap_or(usize::MAX)
    }

    /// The bytes of memory that reading a file may take beside the PDF that `blocks` are the end
    /// of.
    pub(crate) fn memory_beside(&self, blocks: Option<&SideBySide>) -> usize {
        self.memory
            .saturating_sub(blocks.map_or(0, SideBySide::taken))
    }

    /// Adds what a file of `length` bytes allows, which parts are cut out of.
    pub(crate) fn add_file(&mut self, length: usize) {
        let (work, room) = self.by_byte;
        let bytes = u64::try_from(length).unwrap_or(u64::MAX);
        self.work = self.work.saturating_add(bytes.saturating_mul(work));
        let room = Self::scaled(length, room, Self::OF_A_BYTE);
        self.room = self.room.saturating_add(room);
        self.added = (length, room);
    }

    /// The compressed rows of `part` of an image whose rows are `data`, as `rows` says, and,
    /// if `check_set` asks for that, whether every bit of its pixels is set. Their blocks go to
    /// `blocks`, if there are any.
    fn cut(
        &mut self,
        rows: PixelRows,
        data: &[u8],
        part: ImagePart,
        check_set: bool,
        mut blocks: Option<&mut SideBySide>,
    ) -> Result<(Kept, bool), Uncut> {
        let work = rows.cost(part, check_set, Some(data));
        let work = work.ok_or(Uncut::Allowance)?;
        self.work = self.work.checked_sub(work).ok_or(Uncut::Allowance)?;
        let raw = rows.of_part(part).ok_or(Uncut::Allowance)?;
        let room = self.room.min(Self::affordable(self.work, raw));
        let mut out = Zlib::new(CUT_LEVEL, room).placed_in(blocks.as_deref_mut());
        let placed = out.placed();
        let cut = rows
            .cut(data, part, check_set, &mut out, blocks.as_deref_mut())
            .and_then(|all_set| Some((out.finish(blocks.as_deref_mut())?, all_set)));
        if let (None, Some(blocks), Some(placed)) = (&cut, blocks, placed) {
            blocks.discard(placed);
        }
        // A part that takes more than the room has taken the time of filling it.
        let written = cut.as_ref().map_or(room, |(kept, _)| kept.room());
        self.work = self.work.saturating_sub(Self::writing(written, raw));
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
    /// The bytes of memory that its rows take, and the colours and the alpha that are taken
    /// apart, all at once.
    pub(crate) memory: usize,
    /// How many rows the image has.
    pub(crate) height: u32,
    /// The work of taking its pixels apart.
    pub(crate) apart: u64,
}

impl Reading {
    /// The work of a byte of the file, whose checksums are worked out, and of one of its rows,
    /// which are mostly copied where they repeat.
    const BYTE: u64 = 20;
    const ROW_BYTE: u64 = 3;

    /// The work of a byte of the rows that is not one of many that are copied together, and the
    /// most that a byte of the file has of such work: matches of three bytes in two bits.
    const DECODED: u64 = 39;
    const PACKED: u64 = 220;

    /// The work of a pixel of an interlaced image, which is decoded, one that takes longer
    /// counted more often.
    pub(crate) const PIXEL: u64 = 65;

    /// The work of copying the colours and the alpha of `rows` bytes apart.
    pub(crate) fn split(rows: usize) -> u64 {
        u64::try_from(rows).unwrap_or(u64::MAX).saturating_mul(5)
    }

    /// The work of finding the alpha of `pixels` in a table, or by comparing them to a colour,
    /// in `rows` bytes whose filters are undone, each by the slowest one. It takes less where
    /// the pixels are `bytes`, and so is the alpha.
    pub(crate) fn keyed(pixels: u64, rows: usize, bytes: bool) -> u64 {
        let rows = u64::try_from(rows).unwrap_or(u64::MAX);
        let unfiltered = rows.saturating_mul(PixelRows::UNFILTERED);
        let each = if bytes { 5 } else { 20 };
        pixels.saturating_mul(each).saturating_add(unfiltered)
    }

    /// The work of a block of compressed data, which is known once the data is decompressed.
    const BLOCK: u64 = 43_000;

    fn of_blocks(blocks: usize) -> u64 {
        let blocks = u64::try_from(blocks).unwrap_or(u64::MAX);
        blocks.saturating_mul(Self::BLOCK)
    }

    fn cost(self) -> u64 {
        let of = |count: usize, each: u64| {
            let count = u64::try_from(count).unwrap_or(u64::MAX);
            count.saturating_mul(each)
        };
        of(self.file, Self::BYTE)
            .saturating_add(of(self.rows, Self::ROW_BYTE))
            .saturating_add(of(self.rows, Self::DECODED).min(of(self.file, Self::PACKED)))
            .saturating_add(self.apart)
    }
}

/// How a file is read for its parts.
pub(crate) struct Turn<'a> {
    /// Whether the header of the file was read before, and its chunks checked.
    pub(crate) checked: bool,
    /// Whether parts were cut out of the file before, so that what it adds to the allowance is
    /// added already.
    pub(crate) again: bool,
    /// Once the parts that are cut take as many bytes of memory beside the PDF, those after them
    /// wait for another reading.
    pub(crate) held: usize,
    /// The end of the PDF in memory that the parts are written to as they are cut, if it is one.
    pub(crate) blocks: Option<&'a mut SideBySide>,
}

impl Turn<'static> {
    /// The first reading of a file, which cuts all parts.
    pub(crate) const ALL: Self = Self {
        checked: false,
        again: false,
        held: usize::MAX,
        blocks: None,
    };
}

/// The parts to cut out of an image, each with what is cut of it so far.
pub(crate) struct Cuts<'t> {
    parts: Vec<(ImagePart, Cut)>,
    turn: Turn<'t>,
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

impl Cut {
    /// The bytes that what is cut of a part of a PNG file takes.
    fn room(&self) -> usize {
        let Self::Planes { samples, alpha } = self else {
            return 0;
        };
        let planes = [samples, alpha].into_iter().flatten();
        planes.map(|plane| plane.data.room()).sum()
    }
}

impl<'t> Cuts<'t> {
    /// How many times the pixels of an image with an alpha the parts have that one reading
    /// cuts. The colours and the alphas are cut one after the other, so that the work of the
    /// first is spent for nothing when there is none left for the second.
    const TIMES_WITH_ALPHA: u64 = 4;

    /// `parts` of an image `width` by `height`, nothing of them cut yet.
    pub(crate) fn new(parts: Vec<ImagePart>, width: u32, height: u32, turn: Turn<'t>) -> Self {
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
    /// nothing is taken. `planes` are the rows of the colours and of the alpha, if the image may
    /// have one, and `pixels` those of the image.
    ///
    /// Of an image with an alpha, the parts that there may be no work for beside those before
    /// them wait: one plane of all parts is cut before the other.
    pub(crate) fn read_png(
        &mut self,
        reading: Reading,
        planes: [Option<PixelRows>; 2],
        pixels: u64,
        allowance: &mut CutAllowance,
    ) {
        if !self.wanted() {
            return;
        }
        if !self.turn.again {
            allowance.add_file(reading.file);
        }
        let [samples, alpha] = planes;
        let alpha = alpha.filter(|_| self.turn.held < usize::MAX);
        let most = alpha.map_or(u64::MAX, |_| pixels.saturating_mul(Self::TIMES_WITH_ALPHA));
        let mut before = 0_u64;
        let mut together = reading.cost();
        let cuts = self.parts.iter_mut();
        let cuts = cuts.filter(|(_, cut)| matches!(cut, Cut::Planes { .. }));
        let mut any = false;
        for (part, cut) in cuts {
            if before >= most {
                *cut = Cut::Waits;
                continue;
            }
            let of_samples = samples.and_then(|rows| rows.cost(*part, false, None));
            let of_alpha = alpha.map_or(Some(0), |rows| rows.cost(*part, true, None));
            let Some((of_samples, of_alpha)) = of_samples.zip(of_alpha) else {
                *cut = Cut::Uncut(Uncut::Allowance);
                continue;
            };
            // Whether the alpha is opaque everywhere, and takes nothing, shows once it is read.
            let known = if self.turn.again { of_alpha } else { 0 };
            let alone = reading.cost().saturating_add(of_samples);
            if alone.saturating_add(known) > allowance.work {
                *cut = Cut::Uncut(Uncut::Allowance);
                continue;
            }
            // At least about half of what the file's own bytes let expect is written.
            let written = Self::about(*part, planes, reading) / 2;
            let written = usize::try_from(written).unwrap_or(usize::MAX);
            let raw = planes.into_iter().flatten().map(|rows| rows.of_part(*part));
            let raw = raw.fold(0, |all, of_plane| {
                of_plane.map_or(u64::MAX, |raw| raw.saturating_add(all))
            });
            let written = CutAllowance::writing(written, raw);
            let with_others = [of_samples, of_alpha, written]
                .into_iter()
                .fold(together, u64::saturating_add);
            if alpha.is_some() && any && with_others > allowance.work {
                *cut = Cut::Waits;
                before = most;
                continue;
            }
            (together, any) = (with_others, true);
            let pixels = u64::from(part.width) * u64::from(part.height);
            before = before.saturating_add(pixels);
        }
        if any {
            allowance.work = allowance.work.saturating_sub(reading.cost());
        }
    }

    /// About what the part takes that has `raw` bytes of the image's rows, if it compresses as
    /// the file does, with the memory of the rows it is cut from.
    fn about(part: ImagePart, planes: [Option<PixelRows>; 2], reading: Reading) -> u64 {
        let bytes = |length: usize| u64::try_from(length).unwrap_or(u64::MAX);
        let planes = planes.into_iter().flatten();
        let of_plane = planes.map(|rows| {
            let row = rows.row(part.width).map_or(u64::MAX, bytes);
            let raw = row.saturating_mul(part.height.into());
            let compressed = raw.saturating_mul(bytes(reading.file)) / bytes(reading.rows).max(1);
            compressed.saturating_add(4 * rows.row(rows.width).map_or(0, bytes))
        });
        of_plane.fold(0, u64::saturating_add)
    }

    /// Whether the parts are to be cut row by row, when the image has no more than
    /// [`ByRows::MOST_ROWS`]:
    ///
    /// - when the rows of the image take more memory than the parts that are held, and so do its
    ///   parts, those before this reading included;
    /// - when the parts are written to the end of the PDF, all of them are cut in one reading and
    ///   fit into the `room` that is left, and the rows take more than
    ///   [`ByRows::ROWS_BESIDE_A_PDF`] or what is held beside it. Not those of an image with an
    ///   alpha, which takes no cutting where it turns out to be opaque;
    /// - when there is not enough `memory` for all rows.
    pub(crate) fn go_by_rows(
        &self,
        planes: [Option<PixelRows>; 2],
        reading: Reading,
        room: usize,
        memory: usize,
    ) -> bool {
        let wanted = self
            .parts
            .iter()
            .filter(|(_, cut)| matches!(cut, Cut::Planes { .. } | Cut::Waits));
        let (mut count, mut about) = (0, 0_u64);
        for (part, _) in wanted {
            count += 1;
            about = about.saturating_add(Self::about(*part, planes, reading));
        }
        let as_bytes = |length: usize| u64::try_from(length).unwrap_or(u64::MAX);
        let beside_a_pdf = self.turn.blocks.is_some()
            && planes[1].is_none()
            && reading.rows > ByRows::ROWS_BESIDE_A_PDF.min(self.turn.held)
            && count <= ByRows::MOST
            && about <= as_bytes(room);
        let beside_parts =
            reading.rows > self.turn.held && (self.turn.again || about > as_bytes(self.turn.held));
        let too_large = reading.memory > memory;
        reading.height <= ByRows::MOST_ROWS && (beside_a_pdf || beside_parts || too_large)
    }

    /// The bytes of memory that are left for reading the file.
    pub(crate) fn memory(&self, allowance: &CutAllowance) -> usize {
        allowance.memory_beside(self.turn.blocks.as_deref())
    }

    /// Cuts none of the parts that are still to be cut.
    pub(crate) fn refuse(&mut self) {
        for (_, cut) in &mut self.parts {
            if matches!(cut, Cut::Planes { .. } | Cut::Waits) {
                *cut = Cut::Uncut(Uncut::Allowance);
            }
        }
    }

    /// The parts to cut row by row in this reading, whose work is taken off `allowance` but for
    /// that of writing them: so many of the first as take about as much as is held, or if they
    /// are written to the end of the PDF, as fit about into the room. The others wait. `planes`
    /// are the rows of the colours and of the alpha, if there is one.
    pub(crate) fn by_rows<'a>(
        &'a mut self,
        planes: [Option<PixelRows>; 2],
        reading: Reading,
        allowance: &'a mut CutAllowance,
    ) -> ByRows<'a, 't> {
        let of_all = u64::try_from(allowance.room).unwrap_or(u64::MAX);
        let held = u64::try_from(self.turn.held).unwrap_or(u64::MAX);
        let mut before = 0_u64;
        let mut parts = Vec::new();
        for (place, (part, cut)) in self.parts.iter_mut().enumerate() {
            if !matches!(cut, Cut::Planes { .. }) {
                continue;
            }
            let about = Self::about(*part, planes, reading);
            let enough = match self.turn.blocks {
                Some(_) => before > 0 && before.saturating_add(about) > of_all,
                None => before >= held,
            };
            if enough || parts.len() >= ByRows::MOST {
                *cut = Cut::Waits;
                continue;
            }
            let [samples, alpha] = planes;
            let work = samples
                .and_then(|rows| rows.cost(*part, false, None))
                .zip(alpha.map_or(Some(0), |rows| rows.cost(*part, true, None)));
            let work = work.map(|(samples, alpha)| samples.saturating_add(alpha));
            let left = work.and_then(|work| allowance.work.checked_sub(work));
            // The room of the part alone.
            let mut cutter = |rows: PixelRows, check_set| {
                let affordable = CutAllowance::affordable(left?, rows.of_part(*part)?);
                PlaneCutter::new(
                    rows,
                    *part,
                    check_set,
                    allowance.room.min(affordable),
                    self.turn.blocks.as_deref_mut(),
                )
            };
            let row_part = left.and(samples).and_then(|samples| {
                Some(RowPart {
                    place,
                    samples: cutter(samples, false)?,
                    alpha: match alpha {
                        Some(alpha) => Some(cutter(alpha, true)?),
                        None => None,
                    },
                })
            });
            let (Some(row_part), Some(left)) = (row_part, left) else {
                *cut = Cut::Uncut(Uncut::Allowance);
                continue;
            };
            allowance.work = left;
            before = before.saturating_add(about);
            parts.push(row_part);
        }
        ByRows {
            cuts: self,
            allowance,
            parts,
        }
    }

    /// Takes the work of the `blocks` of the PNG file's data off `allowance`.
    pub(crate) fn read_blocks(&self, blocks: usize, allowance: &mut CutAllowance) {
        if self.wanted() {
            let work = Reading::of_blocks(blocks);
            allowance.work = allowance.work.saturating_sub(work);
        }
    }

    /// Takes the work of undoing the filters of the `rows` of the alpha, of `length` bytes each,
    /// to see whether it is opaque, off `allowance`.
    pub(crate) fn looked_at(&self, rows: &[u8], length: usize, allowance: &mut CutAllowance) {
        if self.wanted() {
            let work = PixelRows::undoing(rows.chunks_exact(length.max(1)), length);
            allowance.work = allowance.work.saturating_sub(work);
        }
    }

    /// Gives `allowance` back what undoing the filters of `rows`, of `length` bytes each, takes
    /// less than [`Reading::keyed`] says.
    pub(crate) fn undone(&self, rows: &[u8], length: usize, allowance: &mut CutAllowance) {
        if self.wanted() {
            let most = u64::try_from(rows.len()).unwrap_or(u64::MAX);
            let most = most.saturating_mul(PixelRows::UNFILTERED);
            let work = PixelRows::undoing(rows.chunks_exact(length.max(1)), length);
            let less = most.saturating_sub(work);
            allowance.work = allowance.work.saturating_add(less);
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
        let blocks = self.turn.blocks.as_deref_mut();
        let files = jpeg::cut(data, &parts, held, blocks, allowance);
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
        // What the parts before take beside the PDF.
        let mut held = 0;
        for (part, cut) in &mut self.parts {
            let Cut::Planes { samples, alpha } = cut else {
                continue;
            };
            let room = |plane: &Option<CutPlane>| plane.as_ref().map_or(0, |cut| cut.data.room());
            let own = |plane: &Option<CutPlane>| plane.as_ref().map_or(0, |cut| cut.data.held());
            if held >= self.turn.held {
                // What is cut of it is cut again.
                let cut_so_far = room(samples) + room(alpha);
                allowance.room = allowance.room.saturating_add(cut_so_far);
                *cut = Cut::Waits;
                continue;
            }
            let filtered = rows.filtered;
            let blocks = self.turn.blocks.as_deref_mut();
            match allowance.cut(rows, data, *part, is_alpha, blocks) {
                Ok((data, opaque)) if is_alpha => {
                    *alpha = (!opaque).then_some(CutPlane { data, filtered });
                }
                Ok((data, _)) => *samples = Some(CutPlane { data, filtered }),
                Err(why) => {
                    *cut = Cut::Uncut(why);
                    continue;
                }
            }
            held += own(samples) + own(alpha);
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

    /// The work of a row, however short it is, and of a byte of the part, which is compressed:
    /// where it repeats the bytes before it, that takes no more.
    const ROW: u64 = 210;
    const CUT: u64 = 5;

    /// The work of undoing the filter of a byte, for each type of filter, and for the slowest.
    const UNFILTERED_BY: [u64; 5] = [4, 8, 4, 15, Self::UNFILTERED];
    const UNFILTERED: u64 = 25;

    /// The work of undoing the filters of `bytes` bytes of each of `rows`.
    fn undoing<'a>(rows: impl Iterator<Item = &'a [u8]>, bytes: usize) -> u64 {
        let of_row = |row: &[u8]| {
            let filter = row.first().map(|&filter| usize::from(filter));
            let work = filter.and_then(|filter| Self::UNFILTERED_BY.get(filter));
            work.copied().unwrap_or(Self::UNFILTERED)
        };
        let of_a_byte = rows.map(of_row).fold(0, u64::saturating_add);
        of_a_byte.saturating_mul(u64::try_from(bytes).unwrap_or(u64::MAX))
    }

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

    /// The bytes of `rows` rows of the image.
    pub(crate) fn all(self, rows: u32) -> usize {
        let row = self.row(self.width).unwrap_or(usize::MAX);
        row.saturating_mul(usize::try_from(rows).unwrap_or(usize::MAX))
    }

    /// The bytes of the rows of `part`; `None` if they are too long.
    fn of_part(self, part: ImagePart) -> Option<u64> {
        let row = u64::try_from(self.row(part.width)?).ok()?;
        Some(row.saturating_mul(part.height.into()))
    }

    /// Whether the rows of a part below its first are taken from the file as they are, all but
    /// the first pixel: the pixels to the right of it need not be unfiltered, unless
    /// `check_set` asks for what they are. Pixels of less than a byte share theirs with others.
    fn as_they_are(self, check_set: bool) -> bool {
        self.filtered && self.bits_per_pixel % 8 == 0 && !check_set
    }

    /// The work of cutting `part`, but for what the bytes of the compressed part take; `None` if
    /// the rows are too long. The filters are those of `data`, the rows of the image, or the
    /// slowest where it is not read yet.
    fn cost(self, part: ImagePart, check_set: bool, data: Option<&[u8]>) -> Option<u64> {
        let row = self.row(self.width).filter(|&row| row <= Self::LONGEST)?;
        let (above, own) = (u64::from(part.y), u64::from(part.height));
        let undoing = |from: u64, rows: u64, bytes: usize| match data {
            Some(data) => {
                let count = |rows: u64| usize::try_from(rows).unwrap_or(usize::MAX);
                let all = data.chunks_exact(row.max(1));
                Self::undoing(all.skip(count(from)).take(count(rows)), bytes)
            }
            None => u64::try_from(bytes)
                .unwrap_or(u64::MAX)
                .saturating_mul(rows)
                .saturating_mul(Self::UNFILTERED),
        };
        let (rows, unfiltering) = if self.as_they_are(check_set) {
            let to_first_pixel = self.row(part.x.checked_add(1)?)?;
            let below = undoing(above + 1, own.saturating_sub(1), to_first_pixel);
            (
                above + own,
                undoing(0, above + 1, row).saturating_add(below),
            )
        } else if self.filtered {
            (above + own, undoing(0, above + own, row))
        } else {
            (own, 0)
        };
        Some(
            (Self::PART + rows * Self::ROW)
                .saturating_add(unfiltering)
                .saturating_add(self.of_part(part)?.saturating_mul(Self::CUT)),
        )
    }

    /// Writes the rows of `part` of the image whose rows are `data` to `out`, whose blocks go to
    /// `blocks`, and says whether every bit of the part's pixels is set, if `check_set` asks for
    /// that. `None` once `out` is full, and if `data` is not the rows of such an image, which
    /// reading the file has checked.
    fn cut(
        self,
        data: &[u8],
        part: ImagePart,
        check_set: bool,
        out: &mut Zlib,
        mut blocks: Option<&mut SideBySide>,
    ) -> Option<bool> {
        let mut cutter = RowCutter::new(self, part, check_set)?;
        for bytes in data.chunks_exact(self.row(self.width)?).take(cutter.end) {
            cutter.row(bytes, out)?;
            out.move_to(blocks.as_deref_mut());
        }
        Some(cutter.all_set)
    }
}

/// Cuts a part out of the rows of an image, which come one by one from its top.
struct RowCutter {
    filtered: bool,
    as_they_are: bool,
    bytes_per_pixel: usize,
    /// The bytes of a row of the image and of one of the part, without that of the filter type.
    length: usize,
    cut_length: usize,
    /// The rows of the part, and the byte and the bit its pixels begin at.
    first: usize,
    end: usize,
    from: usize,
    shift: usize,
    /// The bits of the last byte past the part, which would show the pixels beside it.
    past: usize,
    /// The next row of the image.
    y: usize,
    /// A row and the one before it, without their filters. A byte of 0 follows them.
    row: Vec<u8>,
    previous: Vec<u8>,
    /// A row of the part and the one above it, a pixel of 0 before each.
    cut: Vec<u8>,
    above: Vec<u8>,
    part_row: Vec<u8>,
    /// Whether every bit of the part's pixels so far is set, if that is asked for.
    all_set: bool,
}

impl RowCutter {
    fn new(rows: PixelRows, part: ImagePart, check_set: bool) -> Option<Self> {
        let length = rows.bits(rows.width)?.div_ceil(8);
        let cut_length = rows.bits(part.width)?.div_ceil(8);
        let bytes_per_pixel = rows.bits_per_pixel.div_ceil(8);
        let first = usize::try_from(part.y).ok()?;
        let from = rows.bits(part.x)?;
        Some(Self {
            filtered: rows.filtered,
            as_they_are: rows.as_they_are(check_set),
            bytes_per_pixel,
            length,
            cut_length,
            first,
            end: first.checked_add(usize::try_from(part.height).ok()?)?,
            from: from / 8,
            shift: from % 8,
            past: 8 * cut_length - rows.bits(part.width)?,
            y: 0,
            row: vec![0; length + 1],
            previous: vec![0; length + 1],
            cut: vec![0; bytes_per_pixel + cut_length],
            above: vec![0; bytes_per_pixel + cut_length],
            part_row: Vec::with_capacity(1 + cut_length),
            all_set: check_set,
        })
    }

    /// Writes what the part has of the next row to `out`; `None` once `out` is full, and for a
    /// row that is not as long as those of the image.
    fn row(&mut self, bytes: &[u8], out: &mut Zlib) -> Option<()> {
        let &mut Self {
            bytes_per_pixel,
            length,
            cut_length,
            first,
            from,
            shift,
            past,
            y,
            ..
        } = self;
        self.y += 1;
        // Filters are undone from the top; without them the rows above are not looked at.
        if y >= self.end || (y < first && !self.filtered) {
            return Some(());
        }
        let Self {
            row,
            previous,
            cut,
            above,
            part_row,
            ..
        } = self;
        part_row.clear();
        if self.as_they_are && y > first {
            let first_pixel = from..from + bytes_per_pixel;
            let (&filter, bytes) = bytes.split_first()?;
            let row = row.get_mut(..first_pixel.end)?;
            row.copy_from_slice(bytes.get(..first_pixel.end)?);
            unfilter(filter, row, previous, bytes_per_pixel);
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
            out.write(part_row)?;
            previous.get_mut(..first_pixel.end)?.copy_from_slice(row);
            return Some(());
        }
        let filter = if self.filtered {
            let (&filter, bytes) = bytes.split_first()?;
            let row = row.get_mut(..length)?;
            row.copy_from_slice(bytes.get(..length)?);
            unfilter(filter, row, previous, bytes_per_pixel);
            Some(filter)
        } else {
            row.get_mut(..length)?.copy_from_slice(bytes.get(..length)?);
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
                self.all_set = self.all_set
                    && *last == 0xFF >> past << past
                    && others.iter().all(|&b| b == 0xFF);
            }
            match filter {
                Some(filter) => {
                    part_row.push(filter);
                    filter_row(filter, cut, above, bytes_per_pixel, part_row)?;
                    out.write(part_row)?;
                }
                None => out.write(pixels)?,
            }
            std::mem::swap(above, cut);
        }
        std::mem::swap(previous, row);
        Some(())
    }
}

/// The colours or the alpha of a part that is cut row by row.
struct PlaneCutter {
    rows: RowCutter,
    /// The bytes of the rows of the part.
    raw: u64,
    out: Zlib,
}

impl PlaneCutter {
    fn new(
        rows: PixelRows,
        part: ImagePart,
        check_set: bool,
        room: usize,
        blocks: Option<&mut SideBySide>,
    ) -> Option<Self> {
        Some(Self {
            rows: RowCutter::new(rows, part, check_set)?,
            raw: rows.of_part(part)?,
            out: Zlib::new(CUT_LEVEL, room).placed_in(blocks),
        })
    }

    /// Writes what the part has of the next row, `None` once it takes more than its room.
    fn row(&mut self, bytes: &[u8], blocks: Option<&mut SideBySide>) -> Option<()> {
        self.rows.row(bytes, &mut self.out)?;
        self.out.move_to(blocks);
        Some(())
    }

    /// The plane, and whether every bit of its pixels is set, if that was asked for.
    fn finish(self, blocks: Option<&mut SideBySide>) -> Option<(CutPlane, bool)> {
        let filtered = self.rows.filtered;
        let data = self.out.finish(blocks)?;
        Some((CutPlane { data, filtered }, self.rows.all_set))
    }
}

/// A part that is cut row by row: its place among those of the image, its colours and its
/// alpha.
struct RowPart {
    place: usize,
    samples: PlaneCutter,
    alpha: Option<PlaneCutter>,
}

impl RowPart {
    /// The bytes of its compressed rows so far.
    fn written(&self) -> usize {
        let alpha = self.alpha.as_ref().map_or(0, |alpha| alpha.out.written());
        self.samples.out.written() + alpha
    }

    /// The work of writing them.
    fn work(&self) -> u64 {
        let of = |plane: &PlaneCutter| CutAllowance::writing(plane.out.written(), plane.raw);
        let alpha = self.alpha.as_ref().map_or(0, of);
        of(&self.samples).saturating_add(alpha)
    }

    fn row(
        &mut self,
        samples: &[u8],
        alpha: Option<&[u8]>,
        mut blocks: Option<&mut SideBySide>,
    ) -> Option<()> {
        self.samples.row(samples, blocks.as_deref_mut())?;
        match (&mut self.alpha, alpha) {
            (Some(plane), Some(alpha)) => plane.row(alpha, blocks),
            _ => Some(()),
        }
    }

    /// The part, and the work of writing it.
    fn finish(self, mut blocks: Option<&mut SideBySide>) -> Option<(Cut, u64)> {
        let mut work = 0_u64;
        let mut finish = |plane: PlaneCutter| {
            let raw = plane.raw;
            let (plane, all_set) = plane.finish(blocks.as_deref_mut())?;
            work = work.saturating_add(CutAllowance::writing(plane.data.room(), raw));
            Some((plane, all_set))
        };
        let (samples, _) = finish(self.samples)?;
        let alpha = match self.alpha {
            Some(alpha) => {
                let (alpha, opaque) = finish(alpha)?;
                (!opaque).then_some(alpha)
            }
            None => None,
        };
        let planes = Cut::Planes {
            samples: Some(samples),
            alpha,
        };
        Some((planes, work))
    }
}

/// The parts that a reading cuts row by row, side by side, so that the rows of the image are
/// not in memory together ([`Cuts::by_rows`]).
pub(crate) struct ByRows<'a, 't> {
    cuts: &'a mut Cuts<'t>,
    allowance: &'a mut CutAllowance,
    parts: Vec<RowPart>,
}

impl ByRows<'_, '_> {
    /// The most parts side by side: each has a compressor or two.
    const MOST: usize = 64;

    /// The most rows of an image whose parts are cut row by row. Each row takes time however
    /// short it is, which is little beside that of its bytes where it has a kilobyte or more:
    /// as many rows of that length take what is held of the parts of a file
    /// ([`CutAllowance::HELD`]). An image of more rows, and so of shorter ones, is cut from
    /// memory.
    const MOST_ROWS: u32 = 48 << 10;

    /// The bytes of the rows of an image without an alpha that may be in memory beside a PDF
    /// that its parts are written to.
    const ROWS_BESIDE_A_PDF: usize = 8 << 20;

    /// Cuts the next row of the image, given its colours and its alpha, after `blocks` of the
    /// file's compressed data.
    pub(crate) fn row(&mut self, samples: &[u8], alpha: Option<&[u8]>, blocks: usize) {
        let mut at = 0;
        while let Some(part) = self.parts.get_mut(at) {
            let blocks = self.cuts.turn.blocks.as_deref_mut();
            if part.row(samples, alpha, blocks).is_some() {
                at += 1;
            } else {
                // It takes more than is left for all of them.
                let part = self.parts.remove(at);
                self.leave(&part, Cut::Uncut(Uncut::Allowance));
            }
        }
        // The last parts wait when all together take too much, and the first is not cut when it
        // alone does.
        while let Some((_, others)) = self.parts.split_last() {
            let written = self.parts.iter().map(RowPart::written).sum::<usize>();
            let work = self.work().saturating_add(Reading::of_blocks(blocks));
            let too_much = written > self.allowance.room || work > self.allowance.work;
            let first = others.is_empty();
            let held = self.cuts.turn.blocks.is_some() || written / 2 <= self.cuts.turn.held;
            if !too_much && (first || held) {
                break;
            }
            let cut = if first {
                Cut::Uncut(Uncut::Allowance)
            } else {
                Cut::Waits
            };
            if let Some(part) = self.parts.pop() {
                self.leave(&part, cut);
            }
        }
    }

    /// The work of writing what is written of the parts.
    fn work(&self) -> u64 {
        self.parts
            .iter()
            .map(RowPart::work)
            .fold(0, u64::saturating_add)
    }

    /// Gives `part` up, which has taken the work of what is written of it.
    fn leave(&mut self, part: &RowPart, cut: Cut) {
        self.allowance.work = self.allowance.work.saturating_sub(part.work());
        if let Some(blocks) = self.cuts.turn.blocks.as_deref_mut() {
            let planes = [Some(&part.samples), part.alpha.as_ref()];
            let placed = planes.into_iter().flatten();
            for placed in placed.filter_map(|plane| plane.out.placed()) {
                blocks.discard(placed);
            }
        }
        self.set(part.place, cut);
    }

    fn set(&mut self, place: usize, cut: Cut) {
        if let Some((_, of_part)) = self.cuts.parts.get_mut(place) {
            *of_part = cut;
        }
    }

    /// Gives all parts up, since the file is damaged, after `blocks` of its data.
    pub(crate) fn give_up(self, blocks: usize) {
        let work = self.work().saturating_add(Reading::of_blocks(blocks));
        self.allowance.work = self.allowance.work.saturating_sub(work);
    }

    /// Ends the parts after the last row of the image, whose file has `blocks`.
    pub(crate) fn finish(mut self, blocks: usize) {
        let work = Reading::of_blocks(blocks);
        self.allowance.work = self.allowance.work.saturating_sub(work);
        for part in std::mem::take(&mut self.parts) {
            let place = part.place;
            let blocks = self.cuts.turn.blocks.as_deref_mut();
            let cut = part.finish(blocks);
            let (cut, work) = cut.unwrap_or((Cut::Uncut(Uncut::Allowance), 0));
            let work = self.allowance.work.checked_sub(work);
            let left = self.allowance.room.checked_sub(cut.room()).zip(work);
            let Some((room, work)) = left else {
                self.set(place, Cut::Uncut(Uncut::Allowance));
                continue;
            };
            (self.allowance.room, self.allowance.work) = (room, work);
            self.set(place, cut);
        }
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
            memory: 2160 * (1 + 4 * 3840),
            height: 2160,
            apart: Reading::split(2160 * (1 + 4 * 3840)),
        };
        let part = ImagePart::new(384, 0, 3456, 2160);
        let looked_at = 2160 * 3841 * PixelRows::UNFILTERED;
        let written = CutAllowance::writing(1_200_000, rows(3).of_part(part).unwrap());
        assert_eq!(written, 1_200_000 * CutAllowance::WRITTEN);
        let work = rows(3).cost(part, false, None).unwrap() + reading.cost() + looked_at + written;
        for _ in 0..150 {
            allowance.add_file(reading.file);
            allowance.work -= work;
            allowance.room -= 1_200_000;
        }
        // An alpha that is not opaque is cut too, and compresses to little.
        let mut allowance = CutAllowance::default();
        let work = work + rows(1).cost(part, true, None).unwrap();
        for _ in 0..150 {
            allowance.add_file(reading.file);
            allowance.work -= work;
        }
        // A unit is a tenth of a nanosecond: 100 MB of files take at most 21.5 seconds.
        let mut allowance = CutAllowance::default();
        assert!(allowance.work <= 10 * 10_000_000_000 && allowance.room <= 100 << 20);
        allowance.add_file(100_000_000);
        assert!(allowance.work <= 215_000_000_000);
        assert!(allowance.room <= 300_000_000 + (1 << 20));
    }

    #[test]
    fn half_of_the_work_at_most_is_kept_for_files_with_one_part() {
        let mut allowance = CutAllowance::default();
        // A picture of 12 million pixels, whose file adds none, some and enough of the work.
        let of = |length| allowance.beside_its_bytes(12_000_000, length);
        assert_eq!(of(0), 1_201_500_000);
        assert_eq!(of(100_000), 1_201_500_000 - 100_000 * 1250);
        assert_eq!(of(1_000_000), 0);
        // What is kept takes the place of what was, and is given back whole.
        let all = CutAllowance::WORK;
        for (work, kept) in [(5_000, 5_000), (3_000, 3_000), (u64::MAX, all / 2), (0, 0)] {
            allowance.keep(work);
            assert_eq!((allowance.work, allowance.kept), (all - kept, kept));
        }
        allowance.keep(5_000);
        for _ in 0..2 {
            allowance.give_kept();
            assert_eq!((allowance.work, allowance.kept), (all, 0));
        }
        // Not more than there is.
        allowance.work = 7;
        allowance.keep(u64::MAX);
        assert_eq!((allowance.work, allowance.kept), (0, 7));
        // An allowance whatever the files are keeps nothing.
        let mut fixed = CutAllowance::fixed(9, 9);
        fixed.keep(u64::MAX);
        assert_eq!(fixed.work, 9);
    }

    #[test]
    fn files_and_what_is_written_of_them_leave_less_room_near_a_gibibyte() {
        const MIB: usize = 1 << 20;
        // Files with one part, files with several, files that are whole, the room for parts
        // beside that of the files, that with the files with several, and what the PDF and the
        // reading of a file may take.
        for (one, several, whole, left, all, memory) in [
            (0, 0, 0, 96, 96, 900),
            (0, 100, 0, 96, 296, 800),
            (100, 0, 0, 96, 96, 800),
            (100, 100, 80, 96, 296, 620),
            (0, 286, 0, 42, 614, 614),
            (0, 0, 286, 96, 96, 614),
            // Together they are large: what has one part takes as much as its files.
            (0, 287, 0, 96, 670, 913),
            (287, 0, 0, 96, 96, 913),
            (0, 384, 0, 48, 816, 816),
            (184, 200, 0, 96, 496, 816),
            (300, 84, 0, 96, 264, 816),
            (0, 100, 400, 96, 296, 700),
            (0, 512, 0, 0, 688, 688),
            (400, 112, 0, 64, 288, 688),
            (0, 128, 448, 0, 176, 624),
            // The PDF takes as much as the files.
            (0, 600, 0, 0, 600, 600),
            (600, 0, 0, 0, 0, 600),
            (0, 640, 0, 0, 640, 640),
            (0, 641, 0, 0, 641, 897),
            (500, 300, 0, 0, 300, 1056),
            (0, 64, 800, 0, 64, 1120),
        ] {
            let mut allowance = CutAllowance::default();
            allowance.beside(
                Files {
                    whole: whole * MIB,
                    in_one_part: one * MIB,
                    in_parts: several * MIB,
                },
                true,
            );
            let case = format!("{one} {several} {whole}");
            assert_eq!(allowance.memory, memory * MIB, "{case}");
            let is_large = one + several + whole > 286;
            let one_part = OnePart {
                room: if is_large { 256 } else { 16 } * MIB,
                apart: is_large.then_some(512),
            };
            assert_eq!(allowance.one_part, one_part, "{case}");
            let by_byte = allowance.by_byte.1;
            assert_eq!(allowance.begin_file(by_byte, 2, false), allowance.room);
            allowance.add_file(several * MIB);
            let mut expected = all;
            if !is_large {
                // Those with one part are as the others.
                allowance.add_file(one * MIB);
                expected += 2 * one;
            }
            // Up to a part of a byte for each byte of the files.
            let missing = expected * MIB - allowance.room;
            assert!(missing <= several * MIB / 256, "{case} {missing}");
            assert!(left * MIB <= allowance.room, "{case}");
        }
        // An allowance whatever the size of the files stays as it is.
        let mut fixed = CutAllowance::fixed(1, 2 << 30);
        fixed.beside(
            Files {
                whole: 1000 * MIB,
                in_one_part: 500 * MIB,
                in_parts: 500 * MIB,
            },
            true,
        );
        assert_eq!((fixed.room, fixed.one_part), (2 << 30, OnePart::default()));
        assert!(fixed.memory > 1 << 40);
    }

    #[test]
    fn files_with_one_part_have_room_that_the_others_do_not_take() {
        const MIB: usize = 1 << 20;
        // The bytes of files with one part, and what the part takes: less than its file, more,
        // more than twice as much, nothing of a file that is damaged, and more than there is for
        // all files.
        let files = [(10, 4), (10, 15), (10, 40), (0, 0), (1, 60), (1, 1)];
        // The files of the document, whether the PDF is in memory, and what is left for files
        // with one part alone and for all files, at first and after each. What all files have
        // is taken first, but for large files in memory.
        let shared = [50, 66, 71, 51, 51, 0, 1];
        for (all, in_memory, own, others) in [
            (
                600,
                true,
                [256, 272, 277, 257, 257, 199, 200],
                [50, 50, 45, 15, 15, 0, 0],
            ),
            (600, false, [256, 256, 256, 256, 256, 249, 249], shared),
            (100, true, [16, 16, 16, 16, 16, 9, 9], shared),
            (100, false, [16, 16, 16, 16, 16, 9, 9], shared),
        ] {
            let mut allowance = CutAllowance::default();
            let of_document = Files {
                in_one_part: all / 2 * MIB,
                in_parts: all / 2 * MIB,
                ..Files::default()
            };
            allowance.beside(of_document, in_memory);
            let by_byte = allowance.by_byte.1;
            allowance.room = 50 * MIB;
            let apart = all == 600 && in_memory;
            for (at, (own, others)) in own.into_iter().zip(others).enumerate() {
                let case = format!("{all} {in_memory} {at}");
                assert_eq!(allowance.one_part.room, own * MIB, "{case}");
                assert_eq!(allowance.room, others * MIB, "{case}");
                // A file with several parts, or one the document shows whole too, has only what
                // all of them have.
                for (parts, whole) in [(2, false), (1, true)] {
                    let before = allowance.begin_file(by_byte, parts, whole);
                    assert!(!allowance.anyway && before == allowance.room, "{case}");
                    allowance.room += 7;
                    allowance.end_file(before);
                    assert_eq!(allowance.room, before + 7, "{case}");
                    assert_eq!(allowance.one_part.room, own * MIB, "{case}");
                    allowance.room = before;
                }
                let Some(&(length, taken)) = files.get(at) else {
                    continue;
                };
                let before = allowance.begin_file(by_byte, 1, false);
                assert_eq!(allowance.anyway, apart, "{case}");
                if length > 0 {
                    allowance.add_file(length * MIB);
                }
                let shared = if apart { 0 } else { others };
                assert_eq!(allowance.room, (own + shared + 2 * length) * MIB, "{case}");
                allowance.room -= taken * MIB;
                allowance.end_file(before);
            }
        }
    }

    /// The rows of an image of noise, 1024 by 2048 grey pixels, are cut one by one into `count`
    /// parts of 128 by 2048 pixels, which take about as many bytes compressed. The file is said
    /// to be small, so that the parts look small before they are cut. Returns how many parts
    /// are cut at once at first and after the last row, and how many are cut, uncut and wait.
    fn cut_noise_by_rows(
        count: u32,
        held: usize,
        allowance: &mut CutAllowance,
        blocks: usize,
    ) -> ([usize; 2], [usize; 3]) {
        let turn = Turn { held, ..Turn::ALL };
        cut_noise_in_turn(count, turn, 1000, allowance, blocks)
    }

    /// [`cut_noise_by_rows`] as `turn` says, of a file of `size` bytes.
    fn cut_noise_in_turn(
        count: u32,
        turn: Turn<'_>,
        size: usize,
        allowance: &mut CutAllowance,
        blocks: usize,
    ) -> ([usize; 2], [usize; 3]) {
        let rows = PixelRows {
            width: 1024,
            bits_per_pixel: 8,
            filtered: true,
        };
        let reading = Reading {
            file: size,
            rows: 2048 * 1025,
            memory: 2048 * 1025,
            height: 2048,
            apart: 0,
        };
        let parts = (0..count).map(|x| ImagePart::new(x, 0, 128, 2048));
        let mut cuts = Cuts::new(parts.collect(), 1024, 2048, turn);
        let mut by_rows = cuts.by_rows([Some(rows), None], reading, allowance);
        let at_first = by_rows.parts.len();
        let mut state = 7_u32;
        for _ in 0..2048 {
            let mut row = vec![0; 1025];
            for byte in row.iter_mut().skip(1) {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                *byte = state.to_le_bytes()[1];
            }
            by_rows.row(&row, None, 0);
        }
        let at_last = by_rows.parts.len();
        by_rows.finish(blocks);
        let of =
            |wanted: fn(&Cut) -> bool| cuts.parts.iter().filter(|(_, cut)| wanted(cut)).count();
        let cut = of(|cut| {
            matches!(
                cut,
                Cut::Planes {
                    samples: Some(_),
                    ..
                }
            )
        });
        let uncut = of(|cut| matches!(cut, Cut::Uncut(Uncut::Allowance)));
        (
            [at_first, at_last],
            [cut, uncut, of(|cut| matches!(cut, Cut::Waits))],
        )
    }

    #[test]
    fn parts_are_cut_row_by_row_only_where_a_row_takes_longer_than_getting_to_it() {
        // Rows of `width` pixels of two bytes and their filter, half of them shown, of a file
        // of a megabyte, by the limits of a document.
        let by_rows = |width: u32, height: u32| {
            let rows = PixelRows {
                width,
                bits_per_pixel: 8,
                filtered: true,
            };
            let row = 1 + 2 * width as usize;
            let reading = Reading {
                file: 1_000_000,
                rows: row * height as usize,
                memory: row * height as usize,
                height,
                apart: 0,
            };
            assert!(reading.rows > CutAllowance::HELD && reading.rows <= 256 << 20);
            let turn = Turn {
                held: CutAllowance::HELD,
                ..Turn::ALL
            };
            let part = ImagePart::new(0, 0, width, height / 2);
            let cuts = Cuts::new(vec![part; 100], width, height, turn);
            cuts.go_by_rows([Some(rows), Some(rows)], reading, usize::MAX, usize::MAX)
        };
        assert!(by_rows(10_000, 12_000));
        assert!(by_rows(550, 48 << 10));
        // A kilobyte each is the least.
        assert!(!by_rows(511, 50_000));
        assert!(!by_rows(100, 1_000_000));
        assert!(!by_rows(1, 80_000_000));
    }

    #[test]
    fn parts_written_to_a_pdf_are_cut_row_by_row_where_the_rows_take_much_beside_it() {
        let by_rows = |rows: usize, count: usize, alpha: bool, held: usize, room: usize| {
            let samples = PixelRows {
                width: 1024,
                bits_per_pixel: 8,
                filtered: true,
            };
            let reading = Reading {
                file: rows,
                rows,
                memory: rows,
                height: (rows / 1025) as u32,
                apart: 0,
            };
            let mut blocks = SideBySide::new(Vec::new());
            let turn = Turn {
                held,
                blocks: Some(&mut blocks),
                ..Turn::ALL
            };
            let part = ImagePart::new(0, 0, 1024, reading.height / 2);
            let cuts = Cuts::new(vec![part; count], 1024, reading.height, turn);
            cuts.go_by_rows(
                [Some(samples), alpha.then_some(samples)],
                reading,
                room,
                usize::MAX,
            )
        };
        const MANY: usize = 9 << 20;
        let held = CutAllowance::HELD;
        assert!(by_rows(MANY, 1, false, held, usize::MAX));
        assert!(by_rows(MANY, ByRows::MOST, false, held, usize::MAX));
        // Few rows, unless less is held.
        assert!(!by_rows(7 << 20, 1, false, held, usize::MAX));
        assert!(by_rows(7 << 20, 1, false, 6 << 20, usize::MAX));
        // An alpha, too many parts to cut at once, and too little room for them.
        assert!(!by_rows(MANY, 1, true, held, usize::MAX));
        assert!(!by_rows(MANY, ByRows::MOST + 1, false, held, usize::MAX));
        assert!(!by_rows(MANY, 2, false, held, MANY / 2));
    }

    #[test]
    fn parts_cut_side_by_side_stay_within_what_is_held_and_within_the_allowance() {
        const PART: usize = 128 * 2048;
        let endless = || CutAllowance {
            work: u64::MAX,
            room: usize::MAX,
            ..CutAllowance::default()
        };
        // Noise is compressed to no less, and takes what rows without a repetition take.
        let writing = |bytes: usize| bytes as u64 * CutAllowance::COMPRESSED;
        // Each part has a compressor.
        let (at_once, _) = cut_noise_by_rows(100, 100 * PART, &mut endless(), 0);
        assert_eq!(at_once, [ByRows::MOST; 2]);
        // They take more than they looked to: the last ones wait, and what is written of them
        // is paid for.
        let mut allowance = endless();
        let held = cut_noise_by_rows(6, PART, &mut allowance, 0);
        assert_eq!(held, ([6, 2], [2, 0, 4]));
        let cutting = {
            let mut allowance = endless();
            assert_eq!(
                cut_noise_by_rows(6, 6 * PART, &mut allowance, 0).1,
                [6, 0, 0]
            );
            let written = usize::MAX - allowance.room;
            u64::MAX - allowance.work - writing(written)
        };
        let written = usize::MAX - allowance.room;
        assert!((2 * PART..2 * PART + PART / 10).contains(&written));
        let left = u64::MAX - allowance.work - cutting - writing(written);
        assert!(left > writing(PART), "{left}");
        // The room is that of two parts, then the work.
        let room = CutAllowance {
            room: 5 * PART / 2,
            ..endless()
        };
        let work = CutAllowance {
            work: cutting + writing(5 * PART / 2),
            ..endless()
        };
        for mut allowance in [room, work] {
            let ([_, at_last], [cut, _, _]) = cut_noise_by_rows(6, 6 * PART, &mut allowance, 0);
            assert!(at_last <= 2 && cut == at_last, "{at_last} {cut}");
        }
        // What is written to a PDF is not held: only parts that there is no room for wait.
        let mut pdf = SideBySide::new(Vec::new());
        let mut to_pdf = |size: usize, room: usize| {
            let mut allowance = CutAllowance { room, ..endless() };
            let turn = Turn {
                held: PART,
                blocks: Some(&mut pdf),
                ..Turn::ALL
            };
            cut_noise_in_turn(6, turn, size, &mut allowance, 0)
        };
        assert_eq!(to_pdf(1000, usize::MAX), ([6, 6], [6, 0, 0]));
        assert_eq!(to_pdf(2048 * 1025, 5 * PART / 2), ([2, 2], [2, 0, 4]));
        // The blocks of the file are paid for as well.
        let [none, thousand] = [0, 1000].map(|blocks| {
            let mut allowance = endless();
            cut_noise_by_rows(1, PART, &mut allowance, blocks);
            allowance.work
        });
        assert_eq!(none - thousand, 1000 * Reading::BLOCK);
    }

    #[test]
    fn parts_that_are_given_up_leave_their_blocks_in_a_pdf_to_others() {
        const PART: usize = 128 * 2048;
        // Six parts that look small, and room for some of them.
        let mut pdf = SideBySide::new(Vec::new());
        let turn = Turn {
            blocks: Some(&mut pdf),
            ..Turn::ALL
        };
        let mut allowance = CutAllowance {
            work: u64::MAX,
            room: 7 * PART / 2,
            ..CutAllowance::default()
        };
        let cut = cut_noise_in_turn(6, turn, 1000, &mut allowance, 0);
        assert_eq!(cut, ([6, 3], [3, 0, 3]));
        // Each part is compressed in pieces of a block or so.
        assert!(pdf.taken() <= 4 * PART, "{}", pdf.taken());

        // The same out of rows in memory, where each that there is no room for is tried.
        let mut state = 7_u32;
        let data: Vec<u8> = (0..1024 * 2048)
            .map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (state >> 16) as u8
            })
            .collect();
        let rows = PixelRows {
            width: 1024,
            bits_per_pixel: 8,
            filtered: false,
        };
        let mut pdf = SideBySide::new(Vec::new());
        let turn = Turn {
            blocks: Some(&mut pdf),
            ..Turn::ALL
        };
        let parts = (0..6).map(|x| ImagePart::new(x, 0, 128, 2048));
        let mut cuts = Cuts::new(parts.collect(), 1024, 2048, turn);
        let mut allowance = CutAllowance {
            work: u64::MAX,
            room: 5 * PART / 2,
            ..CutAllowance::default()
        };
        cuts.cut_samples(rows, &data, &mut allowance);
        let uncut = cuts.finish();
        let uncut = uncut.iter().filter(|(_, cut)| matches!(cut, Cut::Uncut(_)));
        assert_eq!(uncut.count(), 4);
        assert!(pdf.taken() <= 5 * PART / 2, "{}", pdf.taken());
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
