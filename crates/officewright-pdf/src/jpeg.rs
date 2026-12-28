//! Cutting parts out of a JPEG file, so that the PDF holds nothing of the rest.
//!
//! The file is not decoded into pixels and encoded again, which would change all of the
//! picture. Its quantized DCT coefficients are read (ITU-T T.81: Huffman coding, sequential
//! and progressive), once for all the parts, and the MCUs around each part are written as they
//! are into a sequential file of its own. Only at the edges of a part are blocks changed, those
//! that hold samples outside it: each such sample takes the value of the nearest one inside.

use crate::blocks::{Placed, SideBySide};
use crate::parts::{CutAllowance, ImagePart, Uncut};

/// The most blocks that are kept at a time, 256 MiB of coefficients. A part that needs more is
/// not cut out: one of about 134 million pixels in grey, 90 million in colour with a colour
/// sample for four pixels, and 45 million with one for each.
const MAX_KEPT_BLOCKS: usize = 1 << 21;

/// The most blocks of an image a part is cut out of; a progressive file takes 8 bytes for
/// each.
const MAX_BLOCKS: usize = 1 << 23;

/// The work of reading, as a [`CutAllowance`] counts it: that of a byte of the file, one of a
/// progressive file above that, whose scans go over the coefficients of the scans before, of
/// going over a block in a scan, in a sequential file and in a progressive one, and of keeping
/// one.
const BYTE: u64 = 200;
const PROGRESSIVE_BYTE: u64 = 250;
const BLOCK: u64 = 200;
const PROGRESSIVE_BLOCK: u64 = 100;
const KEPT_BLOCK: u64 = 400;

/// The work of cutting a part, whatever it is, of a block of it, one that an edge may cut above
/// that, and of a byte of its file.
const PART: u64 = 100_000;
const PART_BLOCK: u64 = 1300;
const EDGE_BLOCK: u64 = 9000;
const WRITTEN: u64 = 200;

/// The bytes of the file of a part above which it is written side by side with others, where they
/// are written to the end of a PDF.
const SIDE_BY_SIDE: usize = 1 << 20;

/// The blocks kept that are given back at a time once they are written, 4 MiB.
const GIVEN_BACK: usize = 1 << 15;

/// The place in a block, row by row, of each coefficient in the order of the file (T.81,
/// Figure 5).
const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// A part cut out of a JPEG file.
pub(crate) struct Cut {
    /// The JPEG file, which begins at the MCU that holds the part's upper left corner and
    /// ends with the part, or what follows the blocks of it in `placed`.
    pub(crate) data: Vec<u8>,
    /// The blocks that the file begins with, if they are in the PDF already.
    pub(crate) placed: Option<Placed>,
    /// The size of its image, in pixels.
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// The columns and rows of its image before the part, at most 31 each. They repeat the
    /// part's first column and row.
    pub(crate) left: u32,
    pub(crate) top: u32,
}

impl Cut {
    /// The bytes of the file.
    pub(crate) fn len(&self) -> usize {
        self.placed.map_or(0, Placed::len) + self.data.len()
    }
}

/// Cuts `parts` out of the JPEG file `data`, and takes the work and the room that needs off
/// `allowance`. The file is read once for all of them, or again for those that are more than is
/// kept at a time beside the others. Once those that are cut take `held` bytes of memory, the
/// others are `None`. If `blocks` is the end of a PDF in memory, the files are written there, and
/// the memory of what is kept of the image goes to the large ones as they are written.
///
/// A part is cut or not whatever the others are, as long as the allowance lasts, which is
/// spent on them in their order:
///
/// - [`Uncut::Jpeg`] when it is empty or reaches past the image, or the file is damaged where
///   the part needs it, or is of a kind that is not read here (arithmetic coding, lossless,
///   hierarchical, other than 8 bits a sample, with components that have more than 10
///   blocks in an MCU together, as those of several scans can, and once what divides the
///   blocks of all of them is taken out, or with several components of one identifier that
///   are not all in one scan);
/// - [`Uncut::Allowance`] when it is larger than the limits above, or `allowance` is not enough.
///   T.81 allows hundreds of scans, and one of a few hundred bytes can go over all blocks, so
///   that a small file could take long. All but the writing of the part is counted from the
///   headers, before the coded data is read.
pub(crate) fn cut(
    data: &[u8],
    parts: &[ImagePart],
    held: usize,
    blocks: Option<&mut SideBySide>,
    allowance: &mut CutAllowance,
) -> Vec<Option<Result<Cut, Uncut>>> {
    let blocks = blocks.map(|blocks| (blocks, SIDE_BY_SIDE));
    cut_keeping(MAX_KEPT_BLOCKS, data, parts, held, blocks, allowance)
}

/// [`cut`] with at most `most` blocks kept at a time. `blocks` comes with the bytes of a file
/// above which it is written side by side with others.
fn cut_keeping(
    most: usize,
    data: &[u8],
    parts: &[ImagePart],
    held: usize,
    blocks: Option<(&mut SideBySide, usize)>,
    allowance: &mut CutAllowance,
) -> Vec<Option<Result<Cut, Uncut>>> {
    let (mut blocks, side_by_side) =
        blocks.map_or((None, usize::MAX), |(blocks, above)| (Some(blocks), above));
    let mut parts: Vec<Part> = parts.iter().map(|&part| Part::new(part)).collect();
    let mut work = Work {
        left: &mut allowance.work,
        refused: false,
    };
    // The parts of a smaller file take less too, and are all written whole.
    let large = data.len() > side_by_side;
    let whole_memory = if allowance.anyway {
        usize::MAX
    } else {
        allowance.memory
    };
    // What the parts that are cut take.
    let mut taken = 0_usize;
    // Each reading is the last for the first part that waits for it.
    while taken < held && parts.iter().any(|part| part.cut.is_none()) {
        let mut reader = Reader::new(data, &mut parts, most, &mut work);
        reader.last_first = large;
        // The PDF has the parts that the readings before this one cut.
        let pdf = blocks.as_deref().map_or(0, SideBySide::taken);
        reader.memory = whole_memory.saturating_sub(pdf);
        let mut frame = reader.read();
        let colours = reader.colours;
        let why = work.why();
        // Those that are written once the others are.
        let mut begun = Vec::new();
        for (place, part) in parts.iter_mut().enumerate() {
            if part.cut.is_some() {
                continue;
            }
            part.cut = match &mut frame {
                Some(frame) if part.kept && taken < held => {
                    let (area, room) = (part.area, &mut allowance.room);
                    let blocks = blocks.as_deref_mut();
                    let above = if large { side_by_side } else { usize::MAX };
                    match frame.cut(area, colours, &mut work, room, blocks, above) {
                        Some(Written::Begun(file)) => {
                            begun.push((place, file));
                            continue;
                        }
                        Some(Written::Cut(cut)) => {
                            taken = taken.saturating_add(cut.data.len());
                            Some(Ok(cut))
                        }
                        None => Some(Err(work.why())),
                    }
                }
                Some(_) => None,
                None => Some(Err(why)),
            };
        }
        if let (Some(frame), Some(blocks), true) = (frame, blocks.as_deref_mut(), large) {
            let (places, files): (Vec<_>, Vec<_>) = begun.into_iter().unzip();
            let files = frame.write_side_by_side(files, blocks, &mut allowance.room);
            for (place, cut) in places.into_iter().zip(files) {
                taken = taken.saturating_add(cut.as_ref().map_or(0, |cut| cut.data.len()));
                if let Some(part) = parts.get_mut(place) {
                    part.cut = Some(cut);
                }
            }
        }
    }
    parts.into_iter().map(|part| part.cut).collect()
}

/// A part to cut, and what became of it.
struct Part {
    area: Area,
    /// Whether the blocks it needs are kept as the file is read.
    kept: bool,
    cut: Option<Result<Cut, Uncut>>,
}

impl Part {
    fn new(part: ImagePart) -> Self {
        Self {
            area: Area {
                x: part.x(),
                y: part.y(),
                right: part.x().saturating_add(part.width()),
                bottom: part.y().saturating_add(part.height()),
            },
            kept: false,
            cut: None,
        }
    }
}

/// The work that is left for cutting, and whether what failed did for want of it, or of room.
struct Work<'a> {
    left: &'a mut u64,
    refused: bool,
}

impl Work<'_> {
    /// Takes the work of `count` things that take `each`; `None` when that is more than is
    /// left, which then stays for others.
    fn take(&mut self, count: usize, each: u64) -> Option<()> {
        self.take_all(work_of(count, each))
    }

    /// Takes the work `needed`, or nothing as [`take`](Self::take) does.
    fn take_all(&mut self, needed: u64) -> Option<()> {
        let left = self.left.checked_sub(needed);
        self.refused = left.is_none();
        *self.left = left?;
        Some(())
    }

    /// Why what was tried last failed, if it did.
    fn why(&mut self) -> Uncut {
        if std::mem::take(&mut self.refused) {
            Uncut::Allowance
        } else {
            Uncut::Jpeg
        }
    }
}

/// The work of `count` things that take `each`.
fn work_of(count: usize, each: u64) -> u64 {
    let count = u64::try_from(count).unwrap_or(u64::MAX);
    count.saturating_mul(each)
}

/// An area of the image in pixels, `right` and `bottom` past its last ones.
#[derive(Clone, Copy, Debug)]
struct Area {
    x: u32,
    y: u32,
    right: u32,
    bottom: u32,
}

/// The coefficients of a block in the order of the file, the DC coefficient first.
type Block = [i16; 64];

/// A component of the frame, with the blocks of it that are kept.
struct Component {
    id: u8,
    /// Its blocks in an MCU, across and down.
    h: u32,
    v: u32,
    /// Its quantization table: the number, and the values once its first scan has begun,
    /// which is when libjpeg takes them.
    table: u8,
    quantization: Option<[u16; 64]>,
    /// The blocks that hold its samples; an MCU at the right or lower edge has more.
    across: u32,
    down: u32,
    /// The blocks of the kept MCUs, one MCU after another, the rows of MCUs as [`Kept`] says,
    /// those of each MCU row by row.
    kept: Vec<Block>,
    /// For a progressive file, which AC coefficients of each block of all MCUs up to the
    /// last kept row are not 0: what the bits of a later scan mean depends on it.
    nonzero: Vec<u64>,
    /// Whether a scan has held it.
    read: bool,
}

struct Frame {
    progressive: bool,
    width: u32,
    height: u32,
    /// The most blocks of a component in an MCU, across and down.
    h: u32,
    v: u32,
    /// What the blocks in an MCU of all components can be divided by, across and down: the
    /// files of the parts have MCUs so many times smaller.
    common: (u32, u32),
    /// The work of reading the file, and that of an MCU in all its scans.
    reading: u64,
    passes: u64,
    kept: Kept,
    /// The rows of MCUs, from the first on, that no scan so far was damaged in.
    whole: u32,
    components: Vec<Component>,
}

/// What a file says of how its components make colours ([`colours`]), in its JFIF header and in
/// Adobe's segment.
#[derive(Clone, Copy, Default)]
struct Colours<'a> {
    jfif: Option<&'a [u8]>,
    adobe: Option<&'a [u8]>,
}

/// The marker of a JFIF header, and that of Adobe's segment.
const JFIF: u8 = 0xE0;
const ADOBE: u8 = 0xEE;

/// What a segment of application data, `segment` after its length and of the marker `code`, says
/// of how the components of the file make colours: a JFIF header its name, version, units and
/// density, and Adobe's segment all of its fields. libjpeg takes the colours from the presence of
/// the one and the transform of the other, and only if they are not shorter than those two are.
/// `None` for all other application data, which does not change how a decoder draws the file.
pub(crate) fn colours(code: u8, segment: &[u8]) -> Option<&[u8]> {
    let (name, least): (&[u8], usize) = match code {
        // The size of a thumbnail follows, which is left out with the thumbnail.
        JFIF => (b"JFIF\0", 14),
        ADOBE => (b"Adobe", 12),
        _ => return None,
    };
    segment
        .get(..12)
        .filter(|_| segment.len() >= least && segment.starts_with(name))
}

/// What goes before and after the [`colours`] of a segment with the marker `code` in a file that
/// holds nothing else of it: the marker with the length, and for a JFIF header the size of no
/// thumbnail.
pub(crate) fn around_colours(code: u8) -> (&'static [u8], &'static [u8]) {
    match code {
        JFIF => (&[0xFF, JFIF, 0, 16], &[0, 0]),
        _ => (&[0xFF, ADOBE, 0, 14], &[]),
    }
}

/// A Huffman table for reading (T.81, F.2.2.3).
#[derive(Clone)]
struct Huffman {
    /// For the next 9 bits, the length of the code they start with and its symbol; length 0
    /// for a longer code.
    short: Vec<(u8, u8)>,
    /// For each length, one past its last code, and what turns a code into the place of its
    /// symbol.
    ends: [i32; 17],
    offsets: [i32; 17],
    symbols: Vec<u8>,
}

const SHORT: u32 = 9;

impl Huffman {
    /// The table with `counts` codes of each length from 1 to 16 bits for `symbols`.
    fn new(counts: &[u8], symbols: &[u8]) -> Option<Self> {
        let mut table = Self {
            short: vec![(0, 0); 1 << SHORT],
            ends: [0; 17],
            offsets: [0; 17],
            symbols: symbols.to_vec(),
        };
        let (mut code, mut place) = (0_i32, 0_i32);
        let lengths = table.ends.iter_mut().zip(&mut table.offsets).skip(1);
        for ((length, &count), (end, offset)) in (1_u32..).zip(counts).zip(lengths) {
            *offset = place - code;
            for _ in 0..count {
                let symbol = *symbols.get(usize::try_from(place).ok()?)?;
                if length <= SHORT {
                    let first = usize::try_from(code).ok()? << (SHORT - length);
                    let entries = table
                        .short
                        .get_mut(first..first + (1 << (SHORT - length)))?;
                    entries.fill((length as u8, symbol));
                }
                code += 1;
                place += 1;
            }
            *end = code;
            // No code is all ones, so that the bits that fill the last byte are none.
            if count > 0 && code >= 1 << length {
                return None;
            }
            code <<= 1;
        }
        Some(table)
    }
}

/// The bits of a scan's coded data, up to the next marker.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    /// The bits read ahead, the next one highest.
    ahead: u64,
    count: u32,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8], at: usize) -> Self {
        Self {
            data,
            at,
            ahead: 0,
            count: 0,
        }
    }

    /// Reads ahead what fits, up to a marker or the end.
    fn fill(&mut self) {
        while self.count <= 56 {
            let Some(&byte) = self.data.get(self.at) else {
                return;
            };
            if byte == 0xFF {
                // A byte FF of the data is followed by a zero.
                if self.data.get(self.at + 1) != Some(&0) {
                    return;
                }
                self.at += 1;
            }
            self.at += 1;
            self.ahead |= u64::from(byte) << (56 - self.count);
            self.count += 8;
        }
    }

    /// The next `count` bits, at most 16; `None` when the data ends before them.
    fn take(&mut self, count: u32) -> Option<i32> {
        if count == 0 {
            return Some(0);
        }
        if self.count < count {
            self.fill();
            if self.count < count {
                return None;
            }
        }
        let value = (self.ahead >> (64 - count)) as i32;
        self.ahead <<= count;
        self.count -= count;
        Some(value)
    }

    fn bit(&mut self) -> Option<bool> {
        self.take(1).map(|bit| bit == 1)
    }

    /// A value of `size` bits as T.81 codes it (F.2.2.1): those that begin with 0 are
    /// negative.
    fn value(&mut self, size: u32) -> Option<i32> {
        let value = self.take(size)?;
        Some(if size > 0 && value < 1 << (size - 1) {
            value - (1 << size) + 1
        } else {
            value
        })
    }

    fn symbol(&mut self, table: &Huffman) -> Option<u8> {
        if self.count < 16 {
            self.fill();
        }
        let short = usize::try_from(self.ahead >> (64 - SHORT)).ok()?;
        let &(length, symbol) = table.short.get(short)?;
        if length > 0 {
            self.take(u32::from(length))?;
            return Some(symbol);
        }
        let lengths = (1_u32..).zip(table.ends.iter().zip(&table.offsets).skip(1));
        for (length, (&end, &offset)) in lengths.skip(SHORT as usize) {
            let code = (self.ahead >> (64 - length)) as i32;
            if code < end {
                self.take(length)?;
                let place = usize::try_from(code + offset).ok()?;
                return table.symbols.get(place).copied();
            }
        }
        None
    }

    /// Leaves the rest of the byte and reads the restart marker `number` (T.81, E.2.4).
    fn restart(&mut self, number: u8) -> Option<()> {
        self.fill();
        // The bits read ahead that are whole bytes were coded data the scan did not use.
        if self.count >= 8 {
            return None;
        }
        (self.ahead, self.count) = (0, 0);
        while self.data.get(self.at..self.at + 2)? == [0xFF, 0xFF] {
            self.at += 1;
        }
        if self.data.get(self.at..self.at + 2)? != [0xFF, 0xD0 + number] {
            return None;
        }
        self.at += 2;
        Some(())
    }
}

/// What a scan reads of its components (T.81, B.2.3 and G.1.1.1).
#[derive(Clone, Copy)]
struct Scan {
    first: usize,
    last: usize,
    /// Whether an earlier scan has read the higher bits.
    refines: bool,
    /// The bit it reads up to.
    low: u32,
}

#[cfg(test)]
thread_local! {
    /// How many times a [`Reader`] has read a file on this thread.
    pub(crate) static READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

struct Reader<'a, 'p, 'w> {
    data: &'a [u8],
    at: usize,
    parts: &'p mut [Part],
    /// The most blocks that are kept.
    most: usize,
    /// The most bytes of memory that they and what is known of each block take.
    memory: usize,
    /// Whether the last row of what is kept comes first ([`Kept`]).
    last_first: bool,
    quantization: [Option<[u16; 64]>; 4],
    dc: [Option<Huffman>; 4],
    ac: [Option<Huffman>; 4],
    /// The MCUs between two restart markers; 0 for none.
    restarts: u32,
    frame: Option<Frame>,
    work: &'p mut Work<'w>,
    colours: Colours<'a>,
}

impl<'a, 'p, 'w> Reader<'a, 'p, 'w> {
    /// A reader that keeps what as many of `parts` need as fit into `most` blocks.
    fn new(data: &'a [u8], parts: &'p mut [Part], most: usize, work: &'p mut Work<'w>) -> Self {
        Self {
            data,
            at: 0,
            parts,
            most,
            memory: usize::MAX,
            last_first: false,
            quantization: [None; 4],
            dc: [const { None }; 4],
            ac: [const { None }; 4],
            restarts: 0,
            frame: None,
            work,
            colours: Colours::default(),
        }
    }

    /// Reads the file up to its end of image, or to its end. `None` when none of the parts
    /// that wait can be cut out of it.
    fn read(&mut self) -> Option<Frame> {
        #[cfg(test)]
        READ.with(|times| times.set(times.get() + 1));
        if self.data.get(..2)? != [0xFF, 0xD8] {
            return None;
        }
        self.at = 2;
        while let Some(marker) = self.marker() {
            match marker {
                0xD9 => break,
                // Markers without a segment.
                0x01 | 0xD0..=0xD7 => continue,
                _ => {}
            }
            let length = usize::from(u16_at(self.data, self.at)?);
            let segment = self.data.get(self.at + 2..self.at.checked_add(length)?)?;
            self.at += length;
            match marker {
                0xC0..=0xC2 => {
                    if self.frame.is_some() {
                        return None;
                    }
                    let mut frame = Frame::new(segment, marker == 0xC2)?;
                    (frame.reading, frame.passes) = self.reading(&frame);
                    for part in self.parts.iter_mut().filter(|part| part.cut.is_none()) {
                        let most = (self.most, self.memory);
                        if frame.keep(part, most, self.work).is_none() {
                            part.cut = Some(Err(self.work.why()));
                        }
                    }
                    if frame.kept.count == 0 {
                        return None;
                    }
                    frame.allocate(self.last_first);
                    self.frame = Some(frame);
                }
                0xC4 => self.huffman_tables(segment)?,
                0xDB => self.quantization_tables(segment)?,
                0xDD => self.restarts = u16_at(segment, 0)?.into(),
                0xDA => self.scan(segment)?,
                // Other kinds of frames, and what belongs to them.
                0xC3 | 0xC5..=0xCF | 0xDC | 0xDE | 0xDF => return None,
                JFIF => self.colours.jfif = colours(marker, segment).or(self.colours.jfif),
                ADOBE => self.colours.adobe = colours(marker, segment).or(self.colours.adobe),
                _ => {}
            }
        }
        let read = |frame: &Frame| frame.components.iter().all(|component| component.read);
        self.frame.take().filter(read)
    }

    /// The work of reading the file's bytes, and that of going over the blocks of an MCU in all
    /// the scans to come, whose headers are looked for.
    fn reading(&self, frame: &Frame) -> (u64, u64) {
        let (byte, block) = if frame.progressive {
            (BYTE + PROGRESSIVE_BYTE, PROGRESSIVE_BLOCK)
        } else {
            (BYTE, BLOCK)
        };
        let mut blocks = 0;
        let mut rest = self.data.get(self.at..).unwrap_or_default();
        while let Some(at) = rest.iter().position(|&byte| byte == 0xFF) {
            rest = rest.get(at + 1..).unwrap_or_default();
            // The length of a scan's header, the number of its components, and each with its
            // tables.
            let &[0xDA, _, _, count, ..] = rest else {
                continue;
            };
            let selectors = rest.get(4..).unwrap_or_default().chunks(2);
            for (named, selector) in selectors.take(count.into()).enumerate() {
                let id = selector.first().copied().unwrap_or(0);
                let component = frame.component(named, id);
                let component = component.and_then(|place| frame.components.get(place));
                blocks += component.map_or(0, Component::in_mcu);
            }
        }
        (work_of(self.data.len(), byte), work_of(blocks, block))
    }

    /// The code of the next marker, past any bytes before it.
    fn marker(&mut self) -> Option<u8> {
        loop {
            let (byte, next) = (*self.data.get(self.at)?, *self.data.get(self.at + 1)?);
            self.at += 1;
            if byte == 0xFF && next != 0 && next != 0xFF {
                self.at += 1;
                return Some(next);
            }
        }
    }

    fn quantization_tables(&mut self, mut segment: &[u8]) -> Option<()> {
        while let Some((&kind, rest)) = segment.split_first() {
            let bytes = match kind >> 4 {
                0 => 1,
                1 => 2,
                _ => return None,
            };
            let (values, rest) = rest.split_at_checked(64 * bytes)?;
            let mut table = [0; 64];
            for (value, bytes) in table.iter_mut().zip(values.chunks_exact(bytes)) {
                *value = bytes
                    .iter()
                    .fold(0, |value, &byte| value << 8 | u16::from(byte));
                if *value == 0 {
                    return None;
                }
            }
            *self.quantization.get_mut(usize::from(kind & 15))? = Some(table);
            segment = rest;
        }
        Some(())
    }

    fn huffman_tables(&mut self, mut segment: &[u8]) -> Option<()> {
        while let Some((&kind, rest)) = segment.split_first() {
            let (counts, rest) = rest.split_at_checked(16)?;
            let symbols = counts.iter().map(|&count| usize::from(count)).sum();
            let (symbols, rest) = rest.split_at_checked(symbols)?;
            let tables = match kind >> 4 {
                0 => &mut self.dc,
                1 => &mut self.ac,
                _ => return None,
            };
            *tables.get_mut(usize::from(kind & 15))? = Some(Huffman::new(counts, symbols)?);
            segment = rest;
        }
        Some(())
    }

    /// Reads a scan: its header `segment`, and the coded data after it, as far as the parts
    /// need it. When that is damaged, the rows of MCUs before the damage are whole still.
    fn scan(&mut self, segment: &[u8]) -> Option<()> {
        let frame = self.frame.as_mut()?;
        let (&count, rest) = segment.split_first()?;
        let (selectors, rest) = rest.split_at_checked(2 * usize::from(count))?;
        let &[first, last, bits] = rest else {
            return None;
        };
        let scan = if frame.progressive {
            Scan {
                first: first.into(),
                last: last.into(),
                refines: bits >> 4 > 0,
                low: (bits & 15).into(),
            }
        } else {
            Scan {
                first: 0,
                last: 63,
                refines: false,
                low: 0,
            }
        };
        if scan.first > scan.last || scan.last > 63 || scan.low > 13 {
            return None;
        }
        // Only a sequential scan reads the DC coefficient and others.
        if frame.progressive && (scan.first == 0) != (scan.last == 0) {
            return None;
        }
        if count == 0 || (frame.progressive && scan.first > 0 && count > 1) {
            return None;
        }
        let mut parts = Vec::new();
        for (named, selector) in selectors.chunks_exact(2).enumerate() {
            let &[id, tables] = selector else {
                return None;
            };
            let place = frame.component(named, id)?;
            if parts.iter().any(|part: &ScanPart| part.component == place) {
                return None;
            }
            let component = frame.components.get_mut(place)?;
            component.read |= scan.first == 0;
            if component.quantization.is_none() {
                let table = self.quantization.get(usize::from(component.table))?;
                component.quantization = Some((*table)?);
            }
            // A scan that refines the DC coefficient reads bits and no codes.
            let [dc, ac] = [
                (&self.dc, tables >> 4, scan.first == 0 && !scan.refines),
                (&self.ac, tables & 15, scan.last > 0),
            ]
            .map(|(tables, number, needed)| {
                needed.then(|| tables.get(usize::from(number))?.as_ref())
            });
            parts.push(ScanPart {
                component: place,
                dc: match dc {
                    Some(table) => Some(table?),
                    None => None,
                },
                ac: match ac {
                    Some(table) => Some(table?),
                    None => None,
                },
                before: 0,
            });
        }
        let mut coded = Coded {
            bits: Bits::new(self.data, self.at),
            scan,
            progressive: frame.progressive,
            ends: 0,
        };
        // A scan of one component has an MCU of one block, and none that only fill up an
        // MCU of the frame (T.81, A.2.2).
        let alone = parts.len() == 1;
        let (columns, rows, in_whole) = match (alone, parts.first()) {
            (true, Some(part)) => {
                let component = frame.components.get(part.component)?;
                let rows = component.down.min(frame.whole * component.v);
                (component.across, rows, component.v)
            }
            _ => (frame.kept.mcus, frame.whole, 1),
        };
        let mut left = self.restarts;
        let mut number = 0;
        let mut read = |row: u32| {
            for column in 0..columns {
                if self.restarts > 0 {
                    if left == 0 {
                        coded.bits.restart(number)?;
                        number = (number + 1) % 8;
                        left = self.restarts;
                        coded.ends = 0;
                        for part in &mut parts {
                            part.before = 0;
                        }
                    }
                    left -= 1;
                }
                if let (true, [part]) = (alone, &mut parts[..]) {
                    let component = frame.components.get_mut(part.component)?;
                    let place = component.place(column, row, &frame.kept);
                    coded.block(component, part, place)?;
                    continue;
                }
                let mcu = frame.kept.place(column, row);
                for part in &mut parts {
                    let component = frame.components.get_mut(part.component)?;
                    let across = frame.kept.mcus * component.h;
                    for y in 0..component.v {
                        let of_all = (row * component.v + y) as usize * across as usize;
                        for x in 0..component.h {
                            let in_mcu = (y * component.h + x) as usize;
                            let place = Place {
                                of_all: of_all + (column * component.h + x) as usize,
                                kept: mcu.map(|mcu| mcu * component.in_mcu() + in_mcu),
                            };
                            coded.block(component, part, place)?;
                        }
                    }
                }
            }
            Some(())
        };
        if let Some(damaged) = (0..rows).find(|&row| read(row).is_none()) {
            frame.whole = damaged / in_whole;
        }
        self.at = coded.bits.at;
        Some(())
    }
}

/// A component in a scan.
struct ScanPart<'a> {
    component: usize,
    /// The Huffman tables the scan reads it with, those it needs.
    dc: Option<&'a Huffman>,
    ac: Option<&'a Huffman>,
    /// The DC coefficient of its last block, which the next one is told from.
    before: i32,
}

/// The coded data of a scan.
struct Coded<'a> {
    bits: Bits<'a>,
    scan: Scan,
    progressive: bool,
    /// The blocks to come that have no more coefficients in this scan (T.81, G.1.2.2).
    ends: u32,
}

impl Coded<'_> {
    /// Reads the next block, which is block `place` of `component`.
    fn block(
        &mut self,
        component: &mut Component,
        part: &mut ScanPart<'_>,
        place: Place,
    ) -> Option<()> {
        // A block that is not kept is read all the same, to come to the next one.
        let mut unkept = [0; 64];
        let block = match place.kept {
            Some(at) => component.kept.get_mut(at)?,
            None => &mut unkept,
        };
        if !self.progressive {
            return self.sequential(block, part);
        }
        if self.scan.first == 0 {
            let dc = block.first_mut()?;
            if let Some(table) = part.dc {
                part.before += self.difference(table)?;
                *dc = i16::try_from(part.before << self.scan.low).ok()?;
            } else if self.bits.bit()? {
                *dc |= 1 << self.scan.low;
            }
            return Some(());
        }
        let nonzero = component.nonzero.get_mut(place.of_all)?;
        if self.scan.refines {
            self.refine(block, nonzero, part.ac?)
        } else {
            self.first(block, nonzero, part.ac?)
        }
    }

    /// The difference of a DC coefficient to the one before it.
    fn difference(&mut self, table: &Huffman) -> Option<i32> {
        let size = u32::from(self.bits.symbol(table)?);
        // Of 8 bits a sample (T.81, Table F.1).
        if size > 11 {
            return None;
        }
        self.bits.value(size)
    }

    fn sequential(&mut self, block: &mut Block, part: &mut ScanPart<'_>) -> Option<()> {
        let (dc, ac) = (part.dc?, part.ac?);
        part.before += self.difference(dc)?;
        *block = [0; 64];
        *block.first_mut()? = i16::try_from(part.before).ok()?;
        let mut k = 1;
        while k < 64 {
            let symbol = self.bits.symbol(ac)?;
            let (run, size) = (usize::from(symbol >> 4), u32::from(symbol & 15));
            if size == 0 {
                if run < 15 {
                    break;
                }
                k += 16;
                continue;
            }
            k += run;
            *block.get_mut(k)? = i16::try_from(self.bits.value(size)?).ok()?;
            k += 1;
        }
        Some(())
    }

    /// Reads AC coefficients for the first time (T.81, G.1.2.2).
    fn first(&mut self, block: &mut Block, nonzero: &mut u64, table: &Huffman) -> Option<()> {
        if self.ends > 0 {
            self.ends -= 1;
            return Some(());
        }
        let mut k = self.scan.first;
        while k <= self.scan.last {
            let symbol = self.bits.symbol(table)?;
            let (run, size) = (u32::from(symbol >> 4), u32::from(symbol & 15));
            if size == 0 {
                if run < 15 {
                    self.ends = (1 << run) + self.bits.take(run)?.unsigned_abs() - 1;
                    break;
                }
                k += 16;
                continue;
            }
            k += run as usize;
            if k > self.scan.last {
                return None;
            }
            let value = self.bits.value(size)? << self.scan.low;
            *block.get_mut(k)? = i16::try_from(value).ok()?;
            *nonzero |= 1 << k;
            k += 1;
        }
        Some(())
    }

    /// Reads the next bit of AC coefficients (T.81, G.1.2.3): of those that are not 0
    /// already, and which others become 1 or -1 at that bit.
    fn refine(&mut self, block: &mut Block, nonzero: &mut u64, table: &Huffman) -> Option<()> {
        let one = 1_i16 << self.scan.low;
        let mut k = self.scan.first;
        while self.ends == 0 && k <= self.scan.last {
            let symbol = self.bits.symbol(table)?;
            let (mut run, size) = (usize::from(symbol >> 4), symbol & 15);
            let new = match size {
                0 if run < 15 => {
                    self.ends = (1 << run) + self.bits.take(run as u32)?.unsigned_abs();
                    break;
                }
                // Sixteen that stay 0.
                0 => None,
                1 => Some(if self.bits.bit()? { one } else { -one }),
                _ => return None,
            };
            loop {
                if k > self.scan.last {
                    // A new coefficient has to have a place.
                    if new.is_some() {
                        return None;
                    }
                    break;
                }
                // Those that are 0, up to the next that is not or to the end of the band, are
                // passed over at once: a scan may ask for it four times a block with a bit
                // each.
                let zeros = (*nonzero >> k).trailing_zeros() as usize;
                let zeros = zeros.min(self.scan.last + 1 - k);
                if run < zeros {
                    k += run;
                    if let Some(new) = new {
                        *block.get_mut(k)? = new;
                        *nonzero |= 1 << k;
                    }
                    break;
                }
                run -= zeros;
                k += zeros;
                if k <= self.scan.last {
                    self.correct(block.get_mut(k)?, one)?;
                    k += 1;
                }
            }
            k += 1;
        }
        if self.ends > 0 {
            let from = u64::MAX.checked_shl(k as u32).unwrap_or(0);
            let mut left = *nonzero & from & (u64::MAX >> (63 - self.scan.last));
            while left != 0 {
                self.correct(block.get_mut(left.trailing_zeros() as usize)?, one)?;
                left &= left - 1;
            }
            self.ends -= 1;
        }
        Some(())
    }

    fn correct(&mut self, coefficient: &mut i16, one: i16) -> Option<()> {
        if self.bits.bit()? && *coefficient & one == 0 {
            let step = if *coefficient < 0 { -one } else { one };
            *coefficient = coefficient.checked_add(step)?;
        }
        Some(())
    }
}

/// Where a block of a component is.
struct Place {
    /// Among the blocks of all MCUs.
    of_all: usize,
    /// Among those of the kept MCUs, if it is one of them.
    kept: Option<usize>,
}

impl Component {
    /// The place of the block in column `x` and row `y` of the component.
    fn place(&self, x: u32, y: u32, kept: &Kept) -> Place {
        let mcu = kept.place(x / self.h, y / self.v);
        let in_mcu = (y % self.v * self.h + x % self.h) as usize;
        Place {
            of_all: y as usize * (kept.mcus * self.h) as usize + x as usize,
            kept: mcu.map(|mcu| mcu * self.in_mcu() + in_mcu),
        }
    }

    /// Its blocks in an MCU.
    fn in_mcu(&self) -> usize {
        (self.h * self.v) as usize
    }
}

/// Which MCUs of the frame are kept.
struct Kept {
    /// The MCUs across the image.
    mcus: u32,
    /// The rows of MCUs up to the last one with a part. Where files are written side by side, what
    /// is kept of the last row comes first, so that the rows that are written before it can be
    /// given back. Elsewhere the rows are in order, which is faster to fill.
    rows: Vec<KeptRow>,
    /// The MCUs that are kept.
    count: usize,
}

/// What is kept of a row of MCUs.
#[derive(Clone, Copy, Default)]
struct KeptRow {
    /// From the first column that a part needs to the one past the last; none if they are the
    /// same.
    columns: (u32, u32),
    /// The MCUs kept in the rows whose blocks come before.
    before: usize,
}

impl KeptRow {
    /// The columns it keeps when it keeps `more` too.
    fn with(self, more: (u32, u32)) -> (u32, u32) {
        let (from, end) = self.columns;
        if from == end {
            more
        } else {
            (from.min(more.0), end.max(more.1))
        }
    }
}

impl Kept {
    /// The place of an MCU among those kept, if it is one of them.
    fn place(&self, column: u32, row: u32) -> Option<usize> {
        let row = self.rows.get(row as usize)?;
        let (from, end) = row.columns;
        (from..end)
            .contains(&column)
            .then(|| row.before + (column - from) as usize)
    }
}

/// The MCUs a part lies in: columns and rows, the ends past the last.
#[derive(Clone, Copy)]
struct Mcus {
    columns: (u32, u32),
    rows: (u32, u32),
}

impl Mcus {
    /// How many there are, and how many of them an edge of the part may cut.
    fn count(self) -> (usize, usize) {
        let columns = self.columns.1 - self.columns.0;
        let rows = self.rows.1 - self.rows.0;
        let all = columns as usize * rows as usize;
        let inner = columns.saturating_sub(2) as usize * rows.saturating_sub(2) as usize;
        (all, all - inner)
    }
}

/// The largest number that divides `a` and `b`, which is `b` when `a` is 0.
fn common_factor(a: u32, b: u32) -> u32 {
    if a == 0 { b } else { common_factor(b % a, a) }
}

impl Frame {
    /// Reads the frame header `segment`.
    fn new(segment: &[u8], progressive: bool) -> Option<Self> {
        let (header, rest) = segment.split_at_checked(6)?;
        let &[8, .., count @ 1..=4] = header else {
            return None;
        };
        let (height, width): (u32, u32) = (u16_at(header, 1)?.into(), u16_at(header, 3)?.into());
        let mut sizes: Vec<(u8, u32, u32, u8)> = Vec::new();
        for component in rest.get(..3 * usize::from(count))?.chunks_exact(3) {
            let &[id, size, table @ 0..=3] = component else {
                return None;
            };
            let (h, v) = (u32::from(size >> 4), u32::from(size & 15));
            if !(1..=4).contains(&h) || !(1..=4).contains(&v) {
                return None;
            }
            // The blocks of an only component go one after another whatever it says of the
            // blocks in an MCU (T.81, A.2.2).
            let (h, v) = if count == 1 { (1, 1) } else { (h, v) };
            sizes.push((id, h, v, table));
        }
        let h = sizes.iter().map(|&(_, h, ..)| h).max()?;
        let v = sizes.iter().map(|&(_, _, v, _)| v).max()?;
        let common = sizes.iter().fold((0, 0), |(across, down), &(_, h, v, _)| {
            (common_factor(across, h), common_factor(down, v))
        });
        // More blocks do not go into one MCU (T.81, B.2.3); such a file has several scans, and
        // here one is written.
        let blocks = sizes.iter().map(|&(_, h, v, _)| h * v).sum::<u32>();
        if blocks / (common.0 * common.1) > 10 {
            return None;
        }
        let components = sizes.iter().map(|&(id, h_of, v_of, table)| Component {
            id,
            h: h_of,
            v: v_of,
            table,
            quantization: None,
            across: (width * h_of).div_ceil(8 * h),
            down: (height * v_of).div_ceil(8 * v),
            kept: Vec::new(),
            nonzero: Vec::new(),
            read: false,
        });
        Some(Self {
            progressive,
            width,
            height,
            h,
            v,
            common,
            reading: 0,
            passes: 0,
            kept: Kept {
                mcus: width.div_ceil(8 * h),
                rows: Vec::new(),
                count: 0,
            },
            whole: 0,
            components: components.collect(),
        })
    }

    /// The place of the component that a scan header names as its number `named`, from 0, by
    /// `id`. Some files give several components one identifier: libjpeg tells them by their
    /// order.
    fn component(&self, named: usize, id: u8) -> Option<usize> {
        let mut components = self.components.iter().enumerate().skip(named);
        let (place, _) = components.find(|(_, component)| component.id == id)?;
        Some(place)
    }

    /// The blocks in an MCU.
    fn in_mcu(&self) -> usize {
        self.components.iter().map(Component::in_mcu).sum()
    }

    /// The MCUs that hold `part`.
    fn mcus(&self, part: Area) -> Mcus {
        let (width, height) = (8 * self.h, 8 * self.v);
        Mcus {
            columns: (part.x / width, part.right.div_ceil(width)),
            rows: (part.y / height, part.bottom.div_ceil(height)),
        }
    }

    /// Has the MCUs of `part` kept too, unless more blocks are kept then than the first of `most`,
    /// or they take more bytes than the second: it has to wait for the next reading. Takes the work of keeping them, that of reading the file
    /// included if no other part has it read. `None` when it is not cut in any reading, as when
    /// the work left after that is not enough for [`cutting`](Self::cutting) it.
    fn keep(
        &mut self,
        part: &mut Part,
        (most, memory): (usize, usize),
        work: &mut Work<'_>,
    ) -> Option<()> {
        let area = part.area;
        if area.x >= area.right || area.right > self.width {
            return None;
        }
        if area.y >= area.bottom || area.bottom > self.height {
            return None;
        }
        let mcus = self.mcus(area);
        let Mcus { columns, rows } = mcus;
        let (first, end) = (rows.0 as usize, rows.1 as usize);
        let to_its_end = end * self.kept.mcus as usize * self.in_mcu();
        let (all, _) = mcus.count();
        let fit = |frame: &Self, mcus: usize, rows: usize| {
            let kept = mcus * frame.in_mcu();
            kept <= most && frame.taking(kept, rows) <= memory
        };
        work.refused = to_its_end > MAX_BLOCKS || !fit(self, all, end);
        if work.refused {
            return None;
        }
        let count = |(from, end): (u32, u32)| (end - from) as usize;
        let more = (first..end).map(|row| {
            let row = self.kept.rows.get(row).copied().unwrap_or_default();
            count(row.with(columns)) - count(row.columns)
        });
        let more = more.sum::<usize>();
        if !fit(self, self.kept.count + more, end.max(self.kept.rows.len())) {
            return Some(());
        }
        let rows = end.saturating_sub(self.kept.rows.len());
        let reading = if self.kept.count == 0 {
            self.reading
        } else {
            0
        };
        let keeping = [
            reading,
            work_of(rows * self.kept.mcus as usize, self.passes),
            work_of(more * self.in_mcu(), KEPT_BLOCK),
        ];
        let keeping = keeping.into_iter().fold(0, u64::saturating_add);
        work.refused = *work.left < keeping.saturating_add(self.cutting(mcus));
        if work.refused {
            return None;
        }
        work.take_all(keeping)?;
        self.kept.count += more;
        if self.kept.rows.len() < end {
            self.kept.rows.resize(end, KeptRow::default());
        }
        for row in self.kept.rows.iter_mut().take(end).skip(first) {
            row.columns = row.with(columns);
        }
        part.kept = true;
        Some(())
    }

    /// The bytes that `kept` blocks take, with what is known of each block of `rows` rows of MCUs
    /// of a progressive file ([`allocate`](Self::allocate)).
    fn taking(&self, kept: usize, rows: usize) -> usize {
        let known = if self.progressive {
            rows * self.kept.mcus as usize * self.in_mcu() * size_of::<u64>()
        } else {
            0
        };
        kept * size_of::<Block>() + known
    }

    /// The work of cutting the part in `mcus`, which are kept, but for writing its file.
    fn cutting(&self, mcus: Mcus) -> u64 {
        PART.saturating_add(work_of(mcus.count().0 * self.in_mcu(), PART_BLOCK))
            .saturating_add(self.edges(mcus))
    }

    /// The work of hiding once what the blocks at the edges of the part in `mcus` hold beyond it.
    fn edges(&self, mcus: Mcus) -> u64 {
        work_of(mcus.count().1 * self.in_mcu(), EDGE_BLOCK)
    }

    /// Makes room for the blocks that are kept, those of the last row first if `last_first`.
    fn allocate(&mut self, last_first: bool) {
        let mut before = 0;
        let mut place = |row: &mut KeptRow| {
            row.before = before;
            before += (row.columns.1 - row.columns.0) as usize;
        };
        match last_first {
            true => self.kept.rows.iter_mut().rev().for_each(&mut place),
            false => self.kept.rows.iter_mut().for_each(&mut place),
        }
        self.whole = self.kept.rows.len() as u32;
        let all = self.kept.rows.len() * self.kept.mcus as usize;
        for component in &mut self.components {
            component.kept = vec![[0; 64]; self.kept.count * component.in_mcu()];
            if self.progressive {
                component.nonzero = vec![0; all * component.in_mcu()];
            }
        }
    }

    /// Cuts `part`, whose MCUs are kept, and takes the work of that and the room of its file off
    /// `work` and `room`. The kept blocks are the same afterwards. Its blocks go to `blocks`, if
    /// there are any. A file of more than `side_by_side` bytes is only begun
    /// ([`write_side_by_side`](Self::write_side_by_side)).
    fn cut(
        &mut self,
        part: Area,
        colours: Colours,
        work: &mut Work<'_>,
        room: &mut usize,
        blocks: Option<&mut SideBySide>,
        side_by_side: usize,
    ) -> Option<Written> {
        let mcus = self.mcus(part);
        if mcus.rows.1 > self.whole {
            return None;
        }
        work.take_all(self.cutting(mcus))?;
        self.hiding(part, mcus.rows, |frame| {
            let mut file = frame.begin(part, colours, work, *room)?;
            if file.size > side_by_side {
                // Its edges are hidden again as its rows are written.
                work.take_all(frame.edges(mcus))?;
                *room = room.checked_sub(file.size)?;
                return Some(Written::Begun(file));
            }
            file.bits
                .data
                .reserve_exact(file.coded + file.coded / 64 + 2);
            for row in mcus.rows.0..mcus.rows.1 {
                frame.write_row(&mut file, row)?;
            }
            let mut cut = file.finish();
            cut.data.shrink_to_fit();
            work.refused = cut.data.capacity() > *room;
            *room = room.checked_sub(cut.data.capacity())?;
            if let Some(blocks) = blocks {
                let mut placed = blocks.stream();
                blocks.take(&mut placed, &mut cut.data);
                cut.data.shrink_to_fit();
                cut.placed = Some(placed);
            }
            Some(Written::Cut(cut))
        })
    }

    /// Writes the rest of `files`, whose room is taken off `room`, one row of MCUs of all of them
    /// after another, their blocks to `blocks`. The rows that are written are given back, so that
    /// the memory they take goes to the files. A file that turns out to take more than is left of
    /// `room` is not cut.
    fn write_side_by_side(
        mut self,
        files: Vec<Begun>,
        blocks: &mut SideBySide,
        room: &mut usize,
    ) -> Vec<Result<Cut, Uncut>> {
        let mut files: Vec<(Begun, Placed, bool)> = files
            .into_iter()
            .map(|file| (file, blocks.stream(), true))
            .collect();
        for component in &mut self.components {
            component.nonzero = Vec::new();
        }
        for row in 0..self.kept.rows.len() as u32 {
            for (file, placed, whole) in &mut files {
                let rows = self.mcus(file.part).rows;
                if *whole && (rows.0..rows.1).contains(&row) {
                    let written = self.hiding(file.part, (row, row + 1), |frame| {
                        frame.write_row(file, row)
                    });
                    *whole = written.is_some();
                    blocks.take(placed, &mut file.bits.data);
                }
            }
            let after = self.kept.rows.get(row as usize).map_or(0, |row| row.before);
            for component in &mut self.components {
                component.kept.truncate(after * component.in_mcu());
                if component.kept.capacity() - component.kept.len() >= GIVEN_BACK {
                    component.kept.shrink_to_fit();
                }
            }
        }
        let files = files.into_iter();
        files
            .map(|(file, mut placed, whole)| {
                let size = file.size;
                if !whole {
                    *room = room.saturating_add(size);
                    return Err(Uncut::Jpeg);
                }
                let mut cut = file.finish();
                blocks.take(&mut placed, &mut cut.data);
                cut.data.shrink_to_fit();
                cut.placed = Some(placed);
                // The zeros after bytes of all ones were not counted.
                let more = cut.len().saturating_sub(size);
                let Some(left) = room.checked_sub(more) else {
                    *room = room.saturating_add(size);
                    return Err(Uncut::Allowance);
                };
                *room = left;
                Ok(cut)
            })
            .collect()
    }

    /// What `then` returns while what the blocks in the `rows` of MCUs of `part` hold beyond it is
    /// hidden ([`hide`](Self::hide)).
    fn hiding<T>(
        &mut self,
        part: Area,
        rows: (u32, u32),
        then: impl FnOnce(&Self) -> Option<T>,
    ) -> Option<T> {
        let mut hidden = Vec::new();
        let done = self.hide(part, rows, &mut hidden).and_then(|()| then(self));
        for (component, place, block) in hidden {
            let component = self.components.get_mut(component);
            if let Some(kept) = component.and_then(|component| component.kept.get_mut(place)) {
                *kept = block;
            }
        }
        done
    }

    /// Which samples of a component with `h` by `v` blocks in an MCU show a pixel of
    /// `part`: columns and rows, the ends past the last. A side of the part that is one of
    /// the image has nothing to hide beyond it.
    fn shown(&self, part: Area, h: u32, v: u32) -> [(u32, u32); 2] {
        let range = |from: u32, to: u32, size: u32, blocks: u32, most: u32| {
            let end = if to == size {
                u32::MAX
            } else {
                (to * blocks).div_ceil(most)
            };
            (from * blocks / most, end)
        };
        [
            range(part.x, part.right, self.width, h, self.h),
            range(part.y, part.bottom, self.height, v, self.v),
        ]
    }

    /// Replaces what the blocks of its MCUs in `rows_of_mcus` hold beyond `part`: left of it and
    /// above it, which stay in the image, each sample becomes the nearest one of the part, so
    /// that a viewer that blends pixels at the part's edge blends in nothing else; a block wholly
    /// to the right of it or below becomes blank. The blocks as they were go to `hidden`, each
    /// with its component and place.
    fn hide(
        &mut self,
        part: Area,
        rows_of_mcus: (u32, u32),
        hidden: &mut Vec<(usize, usize, Block)>,
    ) -> Option<()> {
        let mcus = self.mcus(part);
        let shown = self.components.iter().map(|c| self.shown(part, c.h, c.v));
        let shown: Vec<_> = shown.collect();
        let components = self.components.iter_mut().enumerate();
        for ((c, component), [columns, rows]) in components.zip(shown) {
            let quantization = component.quantization?;
            let across = Edge::new(columns, component.across);
            let down = Edge::new(rows, component.down);
            for y in rows_of_mcus.0 * component.v..rows_of_mcus.1 * component.v {
                for x in mcus.columns.0 * component.h..mcus.columns.1 * component.h {
                    let block = match (across.block(x), down.block(y)) {
                        (Source::Whole, Source::Whole) => continue,
                        (Source::Blank, _) | (_, Source::Blank) => BLANK,
                        // A block is read before it is replaced: the nearest one of the part
                        // is to its right or below in the same MCU, or is itself.
                        _ => {
                            let (columns, rows) = (across.nearest(x), down.nearest(y));
                            let nearest = component.place(columns[0] / 8, rows[0] / 8, &self.kept);
                            let samples =
                                samples(component.kept.get(nearest.kept?)?, &quantization);
                            let samples = pick(&samples, columns, rows);
                            coefficients(&samples, &quantization)
                        }
                    };
                    let place = component.place(x, y, &self.kept).kept?;
                    let kept = component.kept.get_mut(place)?;
                    hidden.push((c, place, std::mem::replace(kept, block)));
                }
            }
        }
        Some(())
    }

    /// Begins the sequential file of the MCUs of `part`, whose image ends with it, and takes the
    /// work of writing it. Its blocks are written after that ([`write_row`](Self::write_row)).
    /// `None` if it takes more than `room`.
    fn begin(
        &self,
        part: Area,
        colours: Colours,
        work: &mut Work<'_>,
        room: usize,
    ) -> Option<Begun> {
        let mcus = self.mcus(part);
        let mut data = vec![0xFF, 0xD8];
        for (code, colours) in [(JFIF, colours.jfif), (ADOBE, colours.adobe)] {
            if let Some(colours) = colours {
                let (head, tail) = around_colours(code);
                data.extend([head, colours, tail].concat());
            }
        }
        let mut tables: Vec<[u16; 64]> = Vec::new();
        let mut header = Vec::new();
        // The components' identifiers, or their numbers where some have the same one.
        let mut ids: Vec<u8> = self.components.iter().map(|c| c.id).collect();
        if (1..)
            .zip(&ids)
            .any(|(next, id)| ids.iter().skip(next).any(|other| other == id))
        {
            ids = (1..).take(ids.len()).collect();
        }
        for (component, &id) in self.components.iter().zip(&ids) {
            let table = component.quantization?;
            let place = tables.iter().position(|other| *other == table);
            let place = place.unwrap_or_else(|| {
                tables.push(table);
                tables.len() - 1
            });
            let size = (component.h / self.common.0) << 4 | (component.v / self.common.1);
            header.extend([id, size as u8, place as u8]);
        }
        let mut extended = false;
        for (number, table) in tables.iter().enumerate() {
            let wide = table.iter().any(|&value| value > 255);
            extended |= wide;
            let mut body = vec![number as u8 | u8::from(wide) << 4];
            for value in table {
                let bytes = value.to_be_bytes();
                body.extend(if wide { &bytes[..] } else { &bytes[1..] });
            }
            segment(&mut data, 0xDB, &[&body])?;
        }
        let (left, top) = (part.x % (8 * self.h), part.y % (8 * self.v));
        let (width, height) = (part.right - part.x + left, part.bottom - part.y + top);
        let size = [u16::try_from(height).ok()?, u16::try_from(width).ok()?];
        let size = size.map(u16::to_be_bytes);
        let count = self.components.len() as u8;
        // Baseline files have quantization tables of 8 bits only (T.81, B.2.4.1).
        let kind = if extended { 0xC1 } else { 0xC0 };
        segment(
            &mut data,
            kind,
            &[&[8], size.as_flattened(), &[count], &header],
        )?;
        // The first component, brightness as a rule, has Huffman tables of its own, which
        // are made for the symbols that are written.
        let mut used = [const { [0_u64; 256] }; 4];
        let mut before = vec![0; self.components.len()];
        for row in mcus.rows.0..mcus.rows.1 {
            let size = (width, height);
            self.code(mcus, size, row, &mut before, |table, symbol, _, _| {
                *used.get_mut(table)?.get_mut(usize::from(symbol))? += 1;
                Some(())
            })?;
        }
        let mut codes = Vec::new();
        for (number, used) in (0_u8..).zip(&used).take(if count > 1 { 4 } else { 2 }) {
            let (counts, symbols) = huffman_lengths(used);
            // Tables 0 to 3 are DC 0, AC 0, DC 1 and AC 1.
            let kind = (number & 1) << 4 | number >> 1;
            segment(&mut data, 0xC4, &[&[kind], &counts, &symbols])?;
            codes.push(huffman_codes(&counts, &symbols));
        }
        let selectors = ids.iter().enumerate();
        let selectors: Vec<_> = selectors
            .flat_map(|(place, &id)| [id, if place == 0 { 0 } else { 0x11 }])
            .collect();
        segment(&mut data, 0xDA, &[&[count], &selectors, &[0, 63, 0]])?;
        // How long the file will be, but for the zeros after its bytes of all ones. The last
        // four bits of a symbol are the number of the bits after its code.
        let symbols = used.iter().zip(&codes).flat_map(|(used, codes)| {
            let symbols = (0_u64..).zip(used.iter().zip(codes));
            symbols
                .map(|(symbol, (&count, &(_, length)))| count * (u64::from(length) + symbol % 16))
        });
        let coded = usize::try_from(symbols.sum::<u64>().div_ceil(8)).ok()?;
        let size = data.len() + coded + 2;
        work.refused = size > room;
        if work.refused {
            return None;
        }
        work.take(size, WRITTEN)?;
        Some(Begun {
            part,
            width,
            height,
            left,
            top,
            size,
            coded,
            codes,
            before: vec![0; self.components.len()],
            bits: BitWriter {
                data,
                bits: 0,
                count: 0,
            },
        })
    }

    /// Writes what `file` has of the `row` of MCUs.
    fn write_row(&self, file: &mut Begun, row: u32) -> Option<()> {
        let Begun {
            part,
            width,
            height,
            codes,
            before,
            bits,
            ..
        } = file;
        let (mcus, size) = (self.mcus(*part), (*width, *height));
        // Kept at hand, since it changes with every symbol.
        let mut out = BitWriter {
            data: std::mem::take(&mut bits.data),
            ..*bits
        };
        let written = self.code(mcus, size, row, before, |table, symbol, value, size| {
            let &(code, length) = codes.get(table)?.get(usize::from(symbol))?;
            out.push(u32::from(code) << size | value, length + size);
            Some(())
        });
        *bits = out;
        written
    }

    /// Calls `put` for each symbol that an image of `size` pixels, which begins with the first of
    /// `mcus`, has of the `row` of MCUs, which is kept, in the order of the file, with the number
    /// of its Huffman table (DC 0, AC 0, DC 1, AC 1), and the bits after it with their count.
    /// `before` are the DC coefficients of the components' blocks before the row. `None` when a
    /// coefficient is larger than a file of 8 bits a sample can hold.
    fn code(
        &self,
        mcus: Mcus,
        (width, height): (u32, u32),
        row: u32,
        before: &mut [i32],
        mut put: impl FnMut(usize, u8, u32, u32) -> Option<()>,
    ) -> Option<()> {
        let (across, down) = self.common;
        let first = (row - mcus.rows.0) * down;
        for row in first..(first + down).min(height.div_ceil(8 * self.v / down)) {
            for column in 0..width.div_ceil(8 * self.h / across) {
                // The MCU of the file read that holds this one, and which of its own it is.
                let (x, y) = (column / across, row / down);
                let mcu = self.kept.place(mcus.columns.0 + x, mcus.rows.0 + y)?;
                let (x, y) = (column - x * across, row - y * down);
                let components = self.components.iter().zip(before.iter_mut()).enumerate();
                for (place, (component, before)) in components {
                    let tables = if place == 0 { 0 } else { 2 };
                    let blocks = component.kept.get(mcu * component.in_mcu()..)?;
                    let (h, v) = (component.h / across, component.v / down);
                    for y in y * v..(y + 1) * v {
                        for x in x * h..(x + 1) * h {
                            let block = blocks.get((y * component.h + x) as usize)?;
                            code_block(block, before, tables, &mut put)?;
                        }
                    }
                }
            }
        }
        Some(())
    }
}

/// What [`Frame::cut`] makes of a part.
enum Written {
    Cut(Cut),
    /// Its file, whose blocks are still to be written.
    Begun(Begun),
}

/// The file of a part whose blocks are written row by row.
struct Begun {
    part: Area,
    /// The size of its image, and what of that is before the part ([`Cut`]).
    width: u32,
    height: u32,
    left: u32,
    top: u32,
    /// How long the file will be, but for the zeros after its bytes of all ones, and the coded
    /// data in it.
    size: usize,
    coded: usize,
    /// The code of each symbol of each Huffman table, with its length.
    codes: Vec<[(u16, u32); 256]>,
    /// The DC coefficient of the last block of each component.
    before: Vec<i32>,
    bits: BitWriter,
}

impl Begun {
    /// The part, once all its rows are written.
    fn finish(self) -> Cut {
        let mut data = self.bits.finish();
        data.extend([0xFF, 0xD9]);
        Cut {
            data,
            placed: None,
            width: self.width,
            height: self.height,
            left: self.left,
            top: self.top,
        }
    }
}

/// A block that is written in one colour, that of the block before it in the file. No valid
/// file holds its DC coefficient.
const BLANK: Block = {
    let mut block = [0; 64];
    block[0] = i16::MIN;
    block
};

/// Which samples of a component's rows, or of its columns, are shown.
struct Edge {
    first: u32,
    last: u32,
}

/// What a block is made of, along one side.
enum Source {
    /// All of its samples are shown.
    Whole,
    /// The nearest samples shown.
    Nearest,
    Blank,
}

impl Edge {
    /// For the samples `shown`, the end past the last, in `blocks` blocks; the blocks after
    /// those only fill up an MCU.
    fn new(shown: (u32, u32), blocks: u32) -> Self {
        Self {
            first: shown.0,
            last: (shown.1 - 1).min(8 * blocks - 1),
        }
    }

    fn block(&self, at: u32) -> Source {
        if 8 * at > self.last {
            Source::Blank
        } else if 8 * at >= self.first && 8 * at + 7 <= self.last {
            Source::Whole
        } else {
            Source::Nearest
        }
    }

    /// The samples shown that are nearest to the eight of block `at`; they are in one block.
    fn nearest(&self, at: u32) -> [u32; 8] {
        std::array::from_fn(|k| (8 * at + k as u32).clamp(self.first, self.last))
    }
}

/// The factors of the DCT of eight samples (T.81, A.3.3): half the cosine of
/// (2x + 1)uπ/16 in row `u` and column `x`, and √½ of that in row 0. Written out, so that
/// every machine cuts a file into the same bytes.
const COSINES: Samples = {
    const A: f64 = 0.490_392_640_201_615_2;
    const B: f64 = 0.461_939_766_255_643_4;
    const C: f64 = 0.415_734_806_151_272_6;
    const D: f64 = 0.353_553_390_593_273_8;
    const E: f64 = 0.277_785_116_509_801_1;
    const F: f64 = 0.191_341_716_182_544_9;
    const G: f64 = 0.097_545_161_008_064_12;
    [
        [D, D, D, D, D, D, D, D],
        [A, C, E, G, -G, -E, -C, -A],
        [B, F, -F, -B, -B, -F, F, B],
        [C, -G, -A, -E, E, A, G, -C],
        [D, -D, -D, D, D, -D, -D, D],
        [E, -A, G, C, -C, -G, A, -E],
        [F, -B, B, -F, -F, B, -B, F],
        [G, -E, C, -A, A, -C, E, -G],
    ]
};

/// The samples of a block, rows of eight, as a decoder clips them (T.81, A.3.1).
fn samples(block: &Block, quantization: &[u16; 64]) -> Samples {
    let mut values = [[0.0; 8]; 8];
    for ((&coefficient, &step), &place) in block.iter().zip(quantization).zip(&ZIGZAG) {
        let row = values.get_mut(usize::from(place / 8));
        if let Some(value) = row.and_then(|row| row.get_mut(usize::from(place % 8))) {
            *value = f64::from(coefficient) * f64::from(step);
        }
    }
    let columns = transposed(&values.map(|row| inverse(&row)));
    let samples = transposed(&columns.map(|column| inverse(&column)));
    samples.map(|row| row.map(|sample| sample.clamp(-128.0, 127.0)))
}

/// The coefficients of a block of `samples`, rounded to the steps of `quantization`.
fn coefficients(samples: &Samples, quantization: &[u16; 64]) -> Block {
    let columns = transposed(&samples.map(|row| forward(&row)));
    let values = transposed(&columns.map(|column| forward(&column)));
    let mut block = [0; 64];
    for ((coefficient, &step), &place) in block.iter_mut().zip(quantization).zip(&ZIGZAG) {
        let row = values.get(usize::from(place / 8));
        if let Some(value) = row.and_then(|row| row.get(usize::from(place % 8))) {
            *coefficient = (value / f64::from(step)).round() as i16;
        }
    }
    block
}

type Samples = [[f64; 8]; 8];

/// The samples in `columns` and `rows` of a block, which are counted from any block on.
fn pick(samples: &Samples, columns: [u32; 8], rows: [u32; 8]) -> Samples {
    rows.map(|row| {
        let row = samples.get((row % 8) as usize).copied().unwrap_or_default();
        columns.map(|column| row.get((column % 8) as usize).copied().unwrap_or(0.0))
    })
}

fn transposed(values: &Samples) -> Samples {
    std::array::from_fn(|y| {
        std::array::from_fn(|x| {
            values
                .get(x)
                .and_then(|row| row.get(y))
                .copied()
                .unwrap_or(0.0)
        })
    })
}

/// Eight samples from their DCT coefficients.
fn inverse(coefficients: &[f64; 8]) -> [f64; 8] {
    let mut samples = [0.0; 8];
    for (coefficient, factors) in coefficients.iter().zip(&COSINES) {
        for (sample, factor) in samples.iter_mut().zip(factors) {
            *sample += coefficient * factor;
        }
    }
    samples
}

/// The DCT coefficients of eight samples.
fn forward(samples: &[f64; 8]) -> [f64; 8] {
    COSINES.map(|factors| {
        let products = samples.iter().zip(factors);
        products.map(|(sample, factor)| sample * factor).sum()
    })
}

/// Calls `put` for the symbols of a block, as [`Frame::code`] says; `tables` is the number
/// of its DC table, and `before` the DC coefficient of the component's block before it.
fn code_block(
    block: &Block,
    before: &mut i32,
    tables: usize,
    put: &mut impl FnMut(usize, u8, u32, u32) -> Option<()>,
) -> Option<()> {
    let dc = *block.first()?;
    let dc = if *block == BLANK { *before } else { dc.into() };
    let (size, bits) = coded(dc - *before);
    // The largest there are with 8 bits a sample (T.81, Tables F.1 and F.2).
    if size > 11 {
        return None;
    }
    *before = dc;
    put(tables, size as u8, bits, size)?;
    // The places from 1 on whose coefficient is not 0, which few are as a rule.
    let mut left = block.chunks_exact(8).rev().fold(0_u64, |places, eight| {
        let places_of = eight.iter().rev();
        let places_of = places_of.fold(0, |places, &c| places << 1 | u64::from(c != 0));
        places << 8 | places_of
    }) & !1;
    // The place after the last coefficient that was put.
    let mut next = 1;
    while left != 0 {
        let k = left.trailing_zeros();
        left &= left - 1;
        let mut run = k - next;
        next = k + 1;
        while run > 15 {
            put(tables + 1, 0xF0, 0, 0)?;
            run -= 16;
        }
        let (size, bits) = coded((*block.get(k as usize)?).into());
        if size > 10 {
            return None;
        }
        put(tables + 1, (run << 4 | size) as u8, bits, size)?;
    }
    if next < 64 {
        put(tables + 1, 0, 0, 0)?;
    }
    Some(())
}

/// The number of bits `value` takes and those bits (T.81, F.1.2.1).
fn coded(value: i32) -> (u32, u32) {
    let size = 32 - value.unsigned_abs().leading_zeros();
    let bits = if value < 0 {
        value + (1 << size) - 1
    } else {
        value
    };
    (size, bits.unsigned_abs())
}

/// The Huffman table for symbols `used` so often (T.81, K.2): how many codes of each length
/// from 1 to 16 bits, and the symbols from the shortest code to the longest.
fn huffman_lengths(used: &[u64; 256]) -> ([u8; 16], Vec<u8>) {
    // The trees that are not joined yet: how often their symbols are used, and each symbol
    // with the length of its code in the tree. The one without a symbol takes the code of
    // all ones, which no symbol may have.
    let mut trees = vec![(1, vec![(None, 0_usize)])];
    let symbols = (0..=u8::MAX).zip(used).filter(|&(_, &count)| count > 0);
    trees.extend(symbols.map(|(symbol, &count)| (count, vec![(Some(symbol), 0)])));
    while trees.len() > 1 {
        // The two used least are joined; of trees used as often, the later ones.
        trees.sort_by_key(|&(count, _)| std::cmp::Reverse(count));
        if let (Some((a, mut leaves)), Some((b, more))) = (trees.pop(), trees.pop()) {
            leaves.extend(more);
            leaves.iter_mut().for_each(|(_, length)| *length += 1);
            trees.push((a + b, leaves));
        }
    }
    let mut leaves = trees.pop().map_or(Vec::new(), |(_, leaves)| leaves);
    // The symbols by the length of their codes, the one without a symbol last of all.
    leaves.sort_by_key(|&(symbol, length)| (symbol.is_none(), length, symbol));
    let mut counts = [0_u32; 258];
    for &(_, length) in &leaves {
        if let Some(count) = counts.get_mut(length) {
            *count += 1;
        }
    }
    // Codes of more than 16 bits are made shorter (T.81, Figure K.3): a pair of them gives
    // way to one a bit shorter, and a shorter code becomes the prefix of two.
    let mut longest = counts.len() - 1;
    while longest > 16 {
        let at = |length: usize| counts.get(length).copied().unwrap_or(0);
        if at(longest) == 0 {
            longest -= 1;
            continue;
        }
        let Some(prefix) = (1..longest - 1).rev().find(|&length| at(length) > 0) else {
            break;
        };
        for (length, change) in [
            (longest, -2),
            (longest - 1, 1),
            (prefix + 1, 2),
            (prefix, -1),
        ] {
            if let Some(count) = counts.get_mut(length) {
                *count = count.saturating_add_signed(change);
            }
        }
    }
    // The one without a symbol goes, with the longest code.
    if let Some(count) = counts.iter_mut().rev().find(|count| **count > 0) {
        *count -= 1;
    }
    let mut lengths = [0; 16];
    for (length, &count) in lengths.iter_mut().zip(counts.iter().skip(1)) {
        *length = u8::try_from(count).unwrap_or(u8::MAX);
    }
    (
        lengths,
        leaves
            .into_iter()
            .filter_map(|(symbol, _)| symbol)
            .collect(),
    )
}

/// The code of each symbol of a Huffman table and its length (T.81, Annex C); length 0 for
/// a symbol the table does not have.
fn huffman_codes(counts: &[u8; 16], symbols: &[u8]) -> [(u16, u32); 256] {
    let mut codes = [(0, 0); 256];
    let mut code = 0_u16;
    let mut symbols = symbols.iter();
    for (length, &count) in (1..).zip(counts) {
        for &symbol in symbols.by_ref().take(count.into()) {
            if let Some(entry) = codes.get_mut(usize::from(symbol)) {
                *entry = (code, length);
            }
            code = code.wrapping_add(1);
        }
        code <<= 1;
    }
    codes
}

/// Writes the coded data of a scan after `data`.
struct BitWriter {
    data: Vec<u8>,
    bits: u64,
    count: u32,
}

impl BitWriter {
    /// Writes the low `size` bits of `value`, at most 32, and no others may be set.
    fn push(&mut self, value: u32, size: u32) {
        self.bits = self.bits << size | u64::from(value);
        self.count += size;
        if self.count >= 32 {
            self.count -= 32;
            self.bytes(((self.bits >> self.count) as u32).to_be_bytes());
        }
    }

    /// Writes `bytes`, with a zero after each of all ones.
    fn bytes(&mut self, bytes: [u8; 4]) {
        if !bytes.contains(&0xFF) {
            self.data.extend(bytes);
            return;
        }
        for byte in bytes {
            self.data.push(byte);
            if byte == 0xFF {
                self.data.push(0);
            }
        }
    }

    /// The data, its last byte filled up with ones.
    fn finish(mut self) -> Vec<u8> {
        let ones = (8 - self.count % 8) % 8;
        let bits = (self.bits << ones) | ((1 << ones) - 1);
        for byte in (0..(self.count + ones) / 8).rev() {
            let byte = (bits >> (8 * byte)) as u8;
            self.data.push(byte);
            if byte == 0xFF {
                self.data.push(0);
            }
        }
        self.data
    }
}

/// Writes a marker segment with `parts` one after another.
fn segment(data: &mut Vec<u8>, marker: u8, parts: &[&[u8]]) -> Option<()> {
    let length = parts.iter().map(|part| part.len()).sum::<usize>() + 2;
    data.extend([0xFF, marker]);
    data.extend(u16::try_from(length).ok()?.to_be_bytes());
    data.extend(parts.iter().copied().flatten());
    Some(())
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    let bytes = data.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes(bytes.try_into().ok()?))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::parts::OnePart;

    /// Any work and room.
    const ANY: CutAllowance = CutAllowance {
        work: u64::MAX,
        room: usize::MAX,
        by_byte: (0, 0),
        held: usize::MAX,
        together: [usize::MAX; 2],
        large: usize::MAX,
        memory: usize::MAX,
        aside: [0; 2],
        one_part: OnePart {
            room: 0,
            apart: None,
        },
        alone: false,
        anyway: false,
        added: (0, 0),
    };

    /// `parts` of `file`, column, row, width and height of each, cut within `allowance` with at
    /// most `most` blocks kept.
    fn cut_parts(
        most: usize,
        file: &[u8],
        parts: &[[u32; 4]],
        allowance: &mut CutAllowance,
    ) -> Vec<Result<Cut, Uncut>> {
        let parts = parts.iter();
        let parts = parts.map(|&[x, y, w, h]| ImagePart::new(x, y, w, h));
        let cuts = cut_keeping(
            most,
            file,
            &parts.collect::<Vec<_>>(),
            usize::MAX,
            None,
            allowance,
        );
        cuts.into_iter()
            .map(|cut| cut.expect("no part waits"))
            .collect()
    }

    #[test]
    fn files_written_side_by_side_are_those_written_one_after_another() {
        let areas = [
            [0, 0, 100, 90],
            [3, 5, 60, 41],
            [17, 33, 70, 57],
            [40, 0, 8, 16],
            [9, 70, 91, 20],
        ];
        let parts = areas.map(|[x, y, w, h]| ImagePart::new(x, y, w, h));
        // `None` has all files written whole, and 0 none.
        let write = |file: &[u8], most: usize, above: Option<usize>, room: usize| {
            let mut allowance = CutAllowance { room, ..ANY };
            let mut blocks = SideBySide::new(Vec::new());
            let to = above.map(|above| (&mut blocks, above));
            let cuts = cut_keeping(most, file, &parts, usize::MAX, to, &mut allowance);
            let mut objects = Vec::new();
            let mut cut = Vec::new();
            for (id, one) in cuts.into_iter().enumerate() {
                cut.push(one.unwrap().map(|cut| {
                    let size = (cut.width, cut.height, cut.left, cut.top);
                    let length = cut.len();
                    objects.push(crate::blocks::Object {
                        id,
                        before: Vec::new(),
                        placed: cut.placed,
                        after: cut.data,
                    });
                    (size, length)
                }));
            }
            let files = blocks.finish(&objects, |_, _| ());
            // Without a PDF they are in no block.
            let own = objects.iter().map(|object| &object.after[..]);
            let files = match above {
                Some(_) => files,
                None => own.collect::<Vec<_>>().concat(),
            };
            (files, cut, room - allowance.room)
        };
        for sizes in samplings() {
            let picture = Picture::new(100, 90, &sizes, 5);
            let all: usize = picture.blocks.iter().map(Vec::len).sum();
            for coding in CODINGS {
                let mut file = picture.file(coding);
                for what in ["whole", "damaged"] {
                    let expected = write(&file, MAX_KEPT_BLOCKS, None, 1 << 30);
                    // At once, in several readings, and some of each.
                    for (most, above) in [(MAX_KEPT_BLOCKS, 0), (all, 0), (all, 3000)] {
                        let found = write(&file, most, Some(above), 1 << 30);
                        assert!(
                            found == expected,
                            "{sizes:?} {coding:?} {what} {most} {above}"
                        );
                    }
                    file.truncate(file.len() * 3 / 5);
                }
            }
            // The zeros after bytes of all ones take room too, the last of which is short here.
            let file = picture.file(CODINGS[0]);
            let (_, _, room) = write(&file, MAX_KEPT_BLOCKS, None, 1 << 30);
            assert!(write(&file, MAX_KEPT_BLOCKS, Some(0), room).1[4].is_ok());
            let (_, cut, _) = write(&file, MAX_KEPT_BLOCKS, Some(0), room - 1);
            assert_eq!(cut[4], Err(Uncut::Allowance), "{sizes:?}");
            assert!(cut[..4].iter().all(Result::is_ok));
            // It leaves its room to others.
            let short = |above| write(&file, MAX_KEPT_BLOCKS, above, room - 1);
            assert!(short(Some(0)) == short(None), "{sizes:?}");
        }
    }

    #[test]
    fn blocks_are_kept_as_far_as_there_is_memory_beside_the_pdf() {
        // Two halves of 8192 blocks each, whose files take more than a block of a PDF.
        let picture = Picture::new(512, 2048, &[(1, 1)], 3);
        let halves = [[0, 0, 512, 1024], [0, 1024, 512, 1024]];
        let halves = halves.map(|[x, y, w, h]| ImagePart::new(x, y, w, h));
        let cut_of = |halves: &[ImagePart], file: &[u8], memory: usize, pdf: Option<usize>| {
            let mut allowance = CutAllowance { memory, ..ANY };
            let mut blocks = SideBySide::new(vec![0; pdf.unwrap_or(0)]);
            let to = pdf.map(|_| (&mut blocks, 0));
            let before = READ.with(std::cell::Cell::get);
            let most = MAX_KEPT_BLOCKS;
            let cuts = cut_keeping(most, file, halves, usize::MAX, to, &mut allowance);
            let cuts = cuts.into_iter().map(|cut| cut.unwrap().err());
            let read = READ.with(std::cell::Cell::get) - before;
            (cuts.collect::<Vec<_>>(), read, blocks.taken())
        };
        let cut = |file: &[u8], memory, pdf| cut_of(&halves, file, memory, pdf);
        let refused = Some(Uncut::Allowance);
        for coding in CODINGS {
            let file = picture.file(coding);
            // A progressive file takes 8 bytes more for each block down to the end of a part.
            let known = if coding.progressive { 8 } else { 0 };
            let (first, second) = (8192 * (128 + known), 8192 * (128 + 2 * known));
            let both = 2 * first;
            for pdf in [None, Some(0), Some(1000)] {
                let before = pdf.unwrap_or(0);
                let (cuts, read, _) = cut(&file, before + both, pdf);
                assert_eq!((cuts, read), (vec![None; 2], 1), "{coding:?} {pdf:?}");
                let (cuts, _, _) = cut(&file, before + first - 1, pdf);
                assert_eq!(cuts, [refused; 2], "{coding:?} {pdf:?}");
            }
            // In two readings, the second beside what the first wrote.
            let (cuts, read, _) = cut(&file, both - 1, None);
            assert_eq!((cuts, read), (vec![None; 2], 2), "{coding:?}");
            // The same with the lower half first, down to whose end the blocks are known.
            let [upper, lower] = halves;
            for (memory, readings) in [(both, 1), (both - 1, 2)] {
                let (cuts, read, _) = cut_of(&[lower, upper], &file, memory, None);
                assert_eq!((cuts, read), (vec![None; 2], readings), "{coding:?}");
            }
            let (cuts, _, written) = cut(&file, first, Some(0));
            assert!(written >= crate::blocks::BLOCK, "{coding:?} {written}");
            assert_eq!(cuts, [None, refused], "{coding:?}");
            let (cuts, read, _) = cut(&file, second + written, Some(0));
            assert_eq!((cuts, read), (vec![None; 2], 2), "{coding:?}");
        }
    }

    #[test]
    fn the_edges_of_a_part_written_side_by_side_are_counted_twice() {
        let sizes = [(2, 2), (1, 1), (1, 1)];
        let file = Picture::new(80, 80, &sizes, 3).file(CODINGS[0]);
        // The parts of `parts_are_cut_only_within_the_allowance`: 72, 24 and 6 of their blocks are
        // in MCUs at their edges.
        let parts = [[1, 1, 63, 63], [16, 16, 32, 32], [79, 79, 1, 1]];
        let parts = parts.map(|[x, y, w, h]| ImagePart::new(x, y, w, h));
        let cut = |above: Option<usize>, work: u64| {
            let mut allowance = CutAllowance { work, ..ANY };
            let mut blocks = SideBySide::new(Vec::new());
            let to = above.map(|above| (&mut blocks, above));
            let cuts = cut_keeping(
                MAX_KEPT_BLOCKS,
                &file,
                &parts,
                usize::MAX,
                to,
                &mut allowance,
            );
            let cuts = cuts.into_iter().map(|cut| cut.unwrap().err());
            (cuts.collect::<Vec<_>>(), work - allowance.work)
        };
        let (cuts, alone) = cut(None, u64::MAX);
        assert_eq!(cuts, [None; 3]);
        let (cuts, side_by_side) = cut(Some(0), u64::MAX);
        assert_eq!(cuts, [None; 3]);
        assert_eq!(side_by_side - alone, (72 + 24 + 6) * EDGE_BLOCK);
        // A file that is not large enough for that is written whole.
        assert_eq!(cut(Some(file.len()), u64::MAX), (vec![None; 3], alone));
        // Just enough, and a little less: the last part is not cut, and the others are.
        assert_eq!(cut(Some(0), side_by_side).0, [None; 3]);
        assert_eq!(
            cut(Some(0), side_by_side - 1).0,
            [None, None, Some(Uncut::Allowance)]
        );
    }

    /// The part of `file`, whatever it takes.
    fn cut(file: &[u8], x: u32, y: u32, width: u32, height: u32) -> Option<Cut> {
        let parts = [ImagePart::new(x, y, width, height)];
        super::cut(file, &parts, usize::MAX, None, &mut { ANY })
            .remove(0)?
            .ok()
    }

    /// The next pseudo-random number below `end`.
    fn random(state: &mut u64, end: u64) -> u64 {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(0x9E37_79B9);
        (*state >> 33) % end
    }

    /// A picture as its coefficients, to write files from and compare what is read with.
    #[derive(Clone)]
    struct Picture {
        width: u32,
        height: u32,
        /// The blocks of each component in an MCU, across and down.
        sizes: Vec<(u32, u32)>,
        /// Of each component, the blocks of all MCUs, row by row.
        blocks: Vec<Vec<Block>>,
        quantization: [u16; 64],
    }

    /// How a file codes a picture.
    #[derive(Clone, Copy, Debug)]
    struct Coding {
        progressive: bool,
        /// All components in one scan, as far as T.81 allows it: at most ten blocks in an MCU,
        /// and one component for other coefficients than the first of a progressive file.
        together: bool,
        restarts: u16,
    }

    const CODINGS: [Coding; 6] = {
        const fn coding(progressive: bool, together: bool, restarts: u16) -> Coding {
            Coding {
                progressive,
                together,
                restarts,
            }
        }
        [
            coding(false, true, 0),
            coding(false, true, 2),
            coding(false, false, 3),
            coding(true, true, 0),
            coding(true, true, 5),
            coding(true, false, 1),
        ]
    };

    /// The blocks in an MCU of the components of files there are.
    fn samplings() -> Vec<Vec<(u32, u32)>> {
        vec![
            vec![(1, 1)],
            vec![(1, 1); 3],
            vec![(2, 1), (1, 1), (1, 1)],
            vec![(1, 2), (1, 1), (1, 1)],
            vec![(2, 2), (1, 1), (1, 1)],
            vec![(4, 1), (1, 1), (1, 1)],
            vec![(2, 2), (2, 1), (1, 2)],
            vec![(3, 2), (2, 1), (1, 1)],
            vec![(2, 1); 3],
            vec![(2, 2); 3],
            vec![(4, 2), (2, 2), (4, 4)],
            vec![(1, 1); 4],
            vec![(2, 2), (1, 1), (1, 1), (2, 2)],
        ]
    }

    /// A sequential JPEG file of `width` by `height` pixels whose components have `sizes`
    /// blocks in an MCU. The blocks that begin right of column `shown` depend on `beyond`.
    pub(crate) fn file(
        (width, height): (u32, u32),
        sizes: &[(u32, u32)],
        shown: u32,
        beyond: u64,
    ) -> Vec<u8> {
        let mut picture = Picture::new(width, height, sizes, 7);
        let (across, most) = (picture.mcus().0, picture.most().0);
        let mut state = beyond;
        for (blocks, &(h, _)) in picture.blocks.iter_mut().zip(sizes) {
            for (place, block) in blocks.iter_mut().enumerate() {
                if place as u32 % (across * h) * 8 * most / h >= shown {
                    *block = random_block(&mut state);
                }
            }
        }
        picture.file(CODINGS[0])
    }

    /// Files of `width` by `height` pixels in 1, 3 or 4 `components` that hold nothing but what a
    /// decoder needs, one for each way of coding them.
    pub(crate) fn files((width, height): (u32, u32), components: usize) -> Vec<Vec<u8>> {
        let mut sizes = vec![(1, 1); components];
        if components == 3 {
            sizes[0] = (2, 2);
        }
        let picture = Picture::new(width, height, &sizes, 11);
        let files = CODINGS.map(|coding| picture.file(coding));
        let comment = 2..2 + 4 + b"a comment".len();
        let without = |mut file: Vec<u8>| {
            assert!(file[comment.clone()].ends_with(b"a comment"));
            file.drain(comment.clone());
            file
        };
        files.into_iter().map(without).collect()
    }

    impl Picture {
        fn new(width: u32, height: u32, sizes: &[(u32, u32)], seed: u64) -> Self {
            let mut state = seed;
            let mut picture = Self {
                width,
                height,
                sizes: sizes.to_vec(),
                blocks: Vec::new(),
                quantization: std::array::from_fn(|k| 1 + k as u16 / 16),
            };
            let (across, down) = picture.mcus();
            for &(h, v) in sizes {
                let count = (across * h * down * v) as usize;
                let blocks = (0..count).map(|_| random_block(&mut state));
                picture.blocks.push(blocks.collect());
            }
            picture
        }

        fn most(&self) -> (u32, u32) {
            let h = self.sizes.iter().map(|size| size.0).max().unwrap();
            let v = self.sizes.iter().map(|size| size.1).max().unwrap();
            (h, v)
        }

        fn mcus(&self) -> (u32, u32) {
            let (h, v) = self.most();
            (self.width.div_ceil(8 * h), self.height.div_ceil(8 * v))
        }

        /// The blocks of component `c` that hold samples, across and down.
        fn of_samples(&self, c: usize) -> (u32, u32) {
            let ((h, v), most) = (self.sizes[c], self.most());
            (
                (self.width * h).div_ceil(8 * most.0),
                (self.height * v).div_ceil(8 * most.1),
            )
        }

        fn block(&self, c: usize, x: u32, y: u32) -> &Block {
            let width = self.mcus().0 * self.sizes[c].0;
            &self.blocks[c][(y * width + x) as usize]
        }

        /// The blocks of a scan of `components` in the order of the file, a list for each
        /// MCU.
        fn order(&self, components: &[usize]) -> Vec<Vec<(usize, &Block)>> {
            let mut mcus = Vec::new();
            if let &[c] = components {
                let (across, down) = self.of_samples(c);
                for y in 0..down {
                    mcus.extend((0..across).map(|x| vec![(c, self.block(c, x, y))]));
                }
                return mcus;
            }
            let (across, down) = self.mcus();
            for (y, x) in (0..down).flat_map(|y| (0..across).map(move |x| (y, x))) {
                let mut blocks = Vec::new();
                for &c in components {
                    let (h, v) = self.sizes[c];
                    for (j, i) in (0..v).flat_map(|j| (0..h).map(move |i| (j, i))) {
                        blocks.push((c, self.block(c, x * h + i, y * v + j)));
                    }
                }
                mcus.push(blocks);
            }
            mcus
        }

        /// The segment of quantization table 0, its values in 16 bits if one needs them.
        fn quantization_table(&self) -> Vec<u8> {
            let wide = self.quantization.iter().any(|&value| value > 255);
            let mut table = vec![if wide { 0x10 } else { 0 }];
            for value in self.quantization {
                table.extend(&value.to_be_bytes()[usize::from(!wide)..]);
            }
            let mut out = Vec::new();
            segment(&mut out, 0xDB, &[&table]).unwrap();
            out
        }

        /// The file that codes the picture as `coding` says, written from T.81.
        fn file(&self, coding: Coding) -> Vec<u8> {
            let mut out = vec![0xFF, 0xD8];
            segment(&mut out, 0xFE, &[b"a comment"]).unwrap();
            out.extend(self.quantization_table());
            // The same codes for all: 254 of 8 bits and 2 of 9.
            let mut codes = [0; 16];
            (codes[7], codes[8]) = (254, 2);
            let symbols: Vec<u8> = (0..=255).collect();
            for kind in [0x00, 0x10] {
                segment(&mut out, 0xC4, &[&[kind], &codes, &symbols]).unwrap();
            }
            let mut header = vec![8];
            header.extend((self.height as u16).to_be_bytes());
            header.extend((self.width as u16).to_be_bytes());
            header.push(self.sizes.len() as u8);
            for (c, &(h, v)) in (1..).zip(&self.sizes) {
                header.extend([c, (h << 4 | v) as u8, 0]);
            }
            let kind = if coding.progressive { 0xC2 } else { 0xC1 };
            segment(&mut out, kind, &[&header]).unwrap();
            segment(&mut out, 0xDD, &[&coding.restarts.to_be_bytes()]).unwrap();
            let all: Vec<usize> = (0..self.sizes.len()).collect();
            let alone: Vec<Vec<usize>> = all.iter().map(|&c| vec![c]).collect();
            let blocks: u32 = self.sizes.iter().map(|(h, v)| h * v).sum();
            let of_dc = if coding.together && blocks <= 10 {
                vec![all]
            } else {
                alone.clone()
            };
            if !coding.progressive {
                for components in &of_dc {
                    self.scan(&mut out, coding, components, [0, 63, 0, 0]);
                }
            } else {
                // First and last coefficient, the bit read before and the bit read to.
                for components in &of_dc {
                    self.scan(&mut out, coding, components, [0, 0, 0, 1]);
                }
                for components in &alone {
                    for scan in [[1, 5, 0, 2], [6, 63, 0, 2], [1, 9, 2, 1], [10, 63, 2, 1]] {
                        self.scan(&mut out, coding, components, scan);
                    }
                }
                for components in &of_dc {
                    self.scan(&mut out, coding, components, [0, 0, 1, 0]);
                }
                for components in &alone {
                    self.scan(&mut out, coding, components, [1, 63, 1, 0]);
                }
            }
            out.extend([0xFF, 0xD9]);
            out
        }

        fn scan(&self, out: &mut Vec<u8>, coding: Coding, components: &[usize], scan: [u8; 4]) {
            let [first, last, high, low] = scan;
            let mut header = vec![components.len() as u8];
            for &c in components {
                header.extend([c as u8 + 1, 0]);
            }
            header.extend([first, last, high << 4 | low]);
            segment(out, 0xDA, &[&header]).unwrap();
            let mut coder = Coder {
                bits: BitWriter {
                    data: std::mem::take(out),
                    bits: 0,
                    count: 0,
                },
                ends: 0,
                later: Vec::new(),
            };
            let mut before = vec![0; self.sizes.len()];
            let (first, last) = (usize::from(first), usize::from(last));
            let mut number = 0;
            for (n, mcu) in self.order(components).into_iter().enumerate() {
                if n > 0 && coding.restarts > 0 && n % usize::from(coding.restarts) == 0 {
                    coder.end();
                    let mut data = std::mem::replace(
                        &mut coder.bits,
                        BitWriter {
                            data: Vec::new(),
                            bits: 0,
                            count: 0,
                        },
                    )
                    .finish();
                    data.extend([0xFF, 0xD0 + number]);
                    coder.bits.data = data;
                    number = (number + 1) % 8;
                    before.fill(0);
                }
                for (c, block) in mcu {
                    if first == 0 && high > 0 {
                        coder.bits.push((block[0] >> low) as u32 & 1, 1);
                        continue;
                    }
                    if first == 0 {
                        let dc = i32::from(block[0] >> low);
                        let (size, bits) = coded(dc - before[c]);
                        coder.symbol(size as u8);
                        coder.bits.push(bits, size);
                        before[c] = dc;
                    }
                    if last > 0 && high == 0 {
                        coder.first(block, first.max(1), last, low, coding.progressive);
                    } else if last > 0 {
                        coder.refine(block, first, last, low);
                    }
                }
            }
            coder.end();
            *out = coder.bits.finish();
        }
    }

    /// Writes AC coefficients (T.81, G.1.2.2 and G.1.2.3).
    struct Coder {
        bits: BitWriter,
        /// The blocks whose rest is empty since the last symbol, and the bits of their
        /// coefficients, which come after the symbol that counts them.
        ends: u32,
        later: Vec<bool>,
    }

    impl Coder {
        fn symbol(&mut self, symbol: u8) {
            if symbol < 254 {
                self.bits.push(symbol.into(), 8);
            } else {
                self.bits.push(0x1FC + u32::from(symbol) - 254, 9);
            }
        }

        fn corrections(&mut self, bits: Vec<bool>) {
            for bit in bits {
                self.bits.push(bit.into(), 1);
            }
        }

        fn end(&mut self) {
            if self.ends > 0 {
                let size = self.ends.ilog2();
                self.symbol((size << 4) as u8);
                self.bits.push(self.ends - (1 << size), size);
            }
            self.ends = 0;
            let later = std::mem::take(&mut self.later);
            self.corrections(later);
        }

        fn first(&mut self, block: &Block, first: usize, last: usize, low: u8, joined: bool) {
            let mut run = 0;
            for &coefficient in &block[first..=last] {
                // Towards 0, as T.81 has it.
                let value = i32::from(coefficient) / (1 << low);
                if value == 0 {
                    run += 1;
                    continue;
                }
                self.end();
                while run > 15 {
                    self.symbol(0xF0);
                    run -= 16;
                }
                let (size, bits) = coded(value);
                self.symbol(run << 4 | size as u8);
                self.bits.push(bits, size);
                run = 0;
            }
            if run > 0 {
                self.ends += 1;
                if !joined || self.ends == 40 {
                    self.end();
                }
            }
        }

        fn refine(&mut self, block: &Block, first: usize, last: usize, low: u8) {
            let value = |k: usize| block[k].unsigned_abs() >> low;
            // The last coefficient that is new in this scan.
            let newest = (first..=last).rev().find(|&k| value(k) == 1);
            let (mut run, mut bits) = (0, Vec::new());
            for (k, &coefficient) in block.iter().enumerate().take(last + 1).skip(first) {
                let value = value(k);
                if value > 1 {
                    bits.push(value & 1 == 1);
                    continue;
                }
                if newest.is_some_and(|newest| k <= newest) {
                    if value == 0 && run < 15 {
                        run += 1;
                        continue;
                    }
                    self.end();
                    self.symbol(run << 4 | value as u8);
                    if value == 1 {
                        self.bits.push((coefficient > 0).into(), 1);
                    }
                    self.corrections(std::mem::take(&mut bits));
                    run = 0;
                }
            }
            // What is left are corrections, or nothing new at the end.
            if newest != Some(last) {
                self.ends += 1;
                self.later.extend(bits);
                if self.ends == 40 {
                    self.end();
                }
            }
        }
    }

    /// A block of a picture: a few coefficients, some of them far apart, or all, or none.
    fn random_block(state: &mut u64) -> Block {
        let mut block = [0; 64];
        block[0] = random(state, 1000) as i16 - 500;
        let share = [0, 3, 10, 64][random(state, 4) as usize];
        for (k, coefficient) in block.iter_mut().enumerate().skip(1) {
            if random(state, 64) < share {
                let most = 2 + 60 / k as u64;
                *coefficient = random(state, 2 * most + 1) as i16 - most as i16;
            }
        }
        block
    }

    /// What comes before the first scan of `file`, and each scan; the last one ends with the
    /// file.
    fn parts_of(file: &[u8]) -> (&[u8], Vec<&[u8]>) {
        let pairs = file.windows(2).enumerate();
        let starts = pairs.filter(|(_, pair)| pair == &[0xFF, 0xDA]);
        let mut starts: Vec<usize> = starts.map(|(at, _)| at).collect();
        starts.push(file.len());
        let scans = starts.windows(2).map(|pair| &file[pair[0]..pair[1]]);
        (&file[..starts[0]], scans.collect())
    }

    /// The Huffman table of the files of the tests: symbol `n` has the code `n` of 8 bits up
    /// to 253.
    fn table() -> Huffman {
        let mut counts = [0; 16];
        (counts[7], counts[8]) = (254, 2);
        Huffman::new(&counts, &(0..=255).collect::<Vec<u8>>()).unwrap()
    }

    fn coded_as(data: &[u8], first: usize, last: usize) -> Coded<'_> {
        Coded {
            bits: Bits::new(data, 0),
            scan: Scan {
                first,
                last,
                refines: true,
                low: 0,
            },
            progressive: true,
            ends: 0,
        }
    }

    /// The whole image of `file` as the module reads it, if no row of it is damaged.
    fn read(file: &[u8], width: u32, height: u32) -> Option<Frame> {
        let mut parts = [Part::new(ImagePart::new(0, 0, width, height))];
        let mut work = Work {
            left: &mut { u64::MAX },
            refused: false,
        };
        let frame = Reader::new(file, &mut parts, MAX_KEPT_BLOCKS, &mut work).read()?;
        (frame.whole == frame.kept.rows.len() as u32).then_some(frame)
    }

    /// The block in column `x` and row `y` of component `c`.
    fn block_of(frame: &Frame, c: usize, x: u32, y: u32) -> &Block {
        let component = &frame.components[c];
        &component.kept[component.place(x, y, &frame.kept).kept.unwrap()]
    }

    /// The samples of component `c`, those of its blocks, row by row.
    fn samples_of(frame: &Frame, c: usize) -> Vec<Vec<f64>> {
        let component = &frame.components[c];
        let (across, down) = (component.across as usize, component.down as usize);
        let mut rows = vec![vec![0.0; 8 * across]; 8 * down];
        for (y, x) in (0..down).flat_map(|y| (0..across).map(move |x| (y, x))) {
            let block = block_of(frame, c, x as u32, y as u32);
            let block = samples(block, &component.quantization.unwrap());
            for (row, line) in rows[8 * y..].iter_mut().zip(block) {
                row[8 * x..8 * x + 8].copy_from_slice(&line);
            }
        }
        rows
    }

    #[test]
    fn a_file_of_every_kind_reads_as_the_coefficients_it_codes() {
        for (seed, sizes) in (1..).zip(samplings()) {
            let picture = Picture::new(75, 41, &sizes, seed);
            for coding in CODINGS {
                let frame = read(&picture.file(coding), 75, 41)
                    .unwrap_or_else(|| panic!("{sizes:?} {coding:?}"));
                for (c, component) in frame.components.iter().enumerate() {
                    let (across, down) = picture.of_samples(c);
                    assert_eq!((component.across, component.down), (across, down));
                    for (y, x) in (0..down).flat_map(|y| (0..across).map(move |x| (y, x))) {
                        assert_eq!(
                            block_of(&frame, c, x, y),
                            picture.block(c, x, y),
                            "{sizes:?} {coding:?}: component {c}, block {x}, {y}"
                        );
                    }
                }
            }
        }
    }

    /// Parts of an image of 75 by 41 pixels: at MCUs and inside them, one pixel, and those
    /// that reach a side of the image.
    const PARTS: [[u32; 4]; 9] = [
        [0, 0, 75, 40],
        [1, 0, 74, 41],
        [32, 16, 32, 16],
        [13, 9, 41, 20],
        [31, 15, 2, 2],
        [40, 20, 1, 1],
        [0, 0, 1, 1],
        [74, 40, 1, 1],
        [59, 33, 16, 8],
    ];

    #[test]
    fn a_part_keeps_its_blocks_and_repeats_its_edge_before_it() {
        for (seed, sizes) in (20..).zip(samplings()) {
            let picture = Picture::new(75, 41, &sizes, seed);
            let most = picture.most();
            let file = picture.file(CODINGS[0]);
            let whole = read(&file, 75, 41).unwrap();
            for part @ [x, y, width, height] in PARTS {
                let cut = cut(&file, x, y, width, height).unwrap();
                let name = format!("{sizes:?} {part:?}");
                assert_eq!((cut.left, cut.top), (x % (8 * most.0), y % (8 * most.1)));
                let size = (cut.left + width, cut.top + height);
                assert_eq!((cut.width, cut.height), size, "{name}");
                let read = read(&cut.data, size.0, size.1).expect(&name);
                assert_eq!((read.width, read.height), size, "{name}");
                for (c, &(h, v)) in sizes.iter().enumerate() {
                    let (before, after) = (samples_of(&whole, c), samples_of(&read, c));
                    // Where the first block of the cut is in the whole, and the samples of
                    // the part, the end past the last.
                    let at = [
                        ((x / (8 * most.0)) * 8 * h) as usize,
                        ((y / (8 * most.1)) * 8 * v) as usize,
                    ];
                    let shown = |from: u32, size: u32, blocks: u32, most: u32| {
                        let end = ((from + size) * blocks).div_ceil(most) as usize;
                        ((from * blocks / most) as usize, end)
                    };
                    let columns = shown(x, width, h, most.0);
                    let rows = shown(y, height, v, most.1);
                    for (row, line) in (at[1]..rows.1).zip(&after) {
                        for (column, sample) in (at[0]..columns.1).zip(line) {
                            let nearest = before[row.max(rows.0)][column.max(columns.0)];
                            // Half a step of each of 64 coefficients at most, far less as
                            // a rule; a block that no edge cuts is the same.
                            let inside = |at: usize, (from, end): (usize, usize), ends: bool| {
                                let block = at / 8 * 8;
                                block >= from && (block + 8 <= end || ends)
                            };
                            let kept = inside(column, columns, x + width == 75)
                                && inside(row, rows, y + height == 41);
                            let far = if kept { 0.0 } else { 5.0 };
                            assert!(
                                (sample - nearest).abs() <= far,
                                "{name}: component {c}, {column}, {row}: {sample}, not {nearest}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_part_is_the_same_whatever_the_blocks_beyond_it_hold() {
        for (seed, sizes) in (40..).zip(samplings()) {
            let picture = Picture::new(75, 41, &sizes, seed);
            let most = picture.most();
            for part @ [x, y, width, height] in PARTS {
                let mut other = picture.clone();
                let mut state = seed + 1000;
                let mut changed = 0;
                let (across, _) = picture.mcus();
                for (blocks, &(h, v)) in other.blocks.iter_mut().zip(&sizes) {
                    for (place, block) in blocks.iter_mut().enumerate() {
                        let column = place as u32 % (across * h);
                        let row = place as u32 / (across * h);
                        // Whether a pixel of the part lies in the block.
                        let holds = |at: u32, blocks: u32, most: u32, from: u32, size: u32| {
                            let (start, end) = (8 * at * most / blocks, 8 * (at + 1) * most);
                            start < from + size && end.div_ceil(blocks) > from
                        };
                        if !holds(column, h, most.0, x, width) || !holds(row, v, most.1, y, height)
                        {
                            *block = random_block(&mut state);
                            changed += 1;
                        }
                    }
                }
                assert!(changed > 0 || width * height > 74 * 40);
                for coding in CODINGS {
                    let [one, two] = [&picture, &other]
                        .map(|picture| cut(&picture.file(coding), x, y, width, height).unwrap());
                    assert!(one.data == two.data, "{sizes:?} {part:?} {coding:?}");
                }
            }
        }
    }

    #[test]
    fn samples_beyond_the_part_in_the_blocks_it_cuts_leave_no_trace() {
        // A greyscale picture that is bright in the part and dark around it, or bright
        // everywhere. The parts end inside a block, at the end of one, and with the image.
        for [x, y, width, height] in [[11, 5, 5, 11], [3, 2, 7, 9], [8, 0, 3, 8], [9, 9, 1, 1]] {
            let picture = |dark: f64| {
                let mut picture = Picture::new(16, 16, &[(1, 1)], 1);
                for (place, block) in picture.blocks[0].iter_mut().enumerate() {
                    let samples = std::array::from_fn(|down| {
                        std::array::from_fn(|across| {
                            let column = (place % 2 * 8 + across) as u32;
                            let row = (place / 2 * 8 + down) as u32;
                            let shown =
                                (x..x + width).contains(&column) && (y..y + height).contains(&row);
                            if shown { 100.0 } else { dark }
                        })
                    });
                    *block = coefficients(&samples, &picture.quantization);
                }
                cut(&picture.file(CODINGS[0]), x, y, width, height).unwrap()
            };
            let (dark, bright) = (picture(-120.0), picture(100.0));
            assert_eq!((dark.left, dark.top), (x % 8, y % 8));
            for cut in [dark, bright] {
                let frame = read(&cut.data, cut.width, cut.height).unwrap();
                // All samples of the blocks, those past the end of the image too.
                for sample in samples_of(&frame, 0).concat() {
                    assert!((sample - 100.0).abs() < 3.0, "{x}, {y}: {sample}");
                }
            }
        }
    }

    #[test]
    fn a_sample_past_the_range_is_repeated_as_it_is_shown() {
        let mut picture = Picture::new(8, 8, &[(1, 1)], 1);
        picture.quantization = [1; 64];
        // 187.5 in every sample, which is shown as 127.
        picture.blocks[0][0] = [0; 64];
        picture.blocks[0][0][0] = 1500;
        let cut = cut(&picture.file(CODINGS[0]), 3, 0, 5, 8).unwrap();
        let frame = read(&cut.data, cut.width, cut.height).unwrap();
        assert_eq!(frame.components[0].kept[0][0], 127 * 8);
    }

    #[test]
    fn quantization_tables_of_16_bits_stay_what_they_are() {
        let mut picture = Picture::new(16, 8, &[(1, 1)], 3);
        picture.quantization[10] = 300;
        let cut = cut(&picture.file(CODINGS[0]), 8, 0, 8, 8).unwrap();
        let frame = read(&cut.data, cut.width, cut.height).unwrap();
        assert_eq!(
            frame.components[0].quantization,
            Some(picture.quantization),
            "the table"
        );
        // Not baseline, which has none of 16 bits.
        assert!(cut.data.windows(2).any(|pair| pair == [0xFF, 0xC1]));
    }

    #[test]
    fn a_component_keeps_the_quantization_table_its_first_scan_began_with() {
        let sizes = [(1, 1); 3];
        let picture = Picture::new(24, 16, &sizes, 5);
        let mut other = picture.clone();
        other.quantization = [9; 64];
        for coding in [CODINGS[2], CODINGS[5]] {
            let file = picture.file(coding);
            let (head, scans) = parts_of(&file);
            // The other table comes after the first scan of the first two components.
            let (before, after) = scans.split_at(2);
            let changed = [
                head,
                &before.concat(),
                &other.quantization_table(),
                &after.concat(),
            ]
            .concat();
            let frame = read(&changed, 24, 16).unwrap();
            let tables: Vec<_> = frame.components.iter().map(|c| c.quantization).collect();
            let [first, second] = [picture.quantization, other.quantization].map(Some);
            assert!(tables == [first, first, second], "{coding:?}");
        }
    }

    #[test]
    fn an_only_component_has_mcus_of_one_block_whatever_its_size() {
        let file = Picture::new(40, 30, &[(1, 1)], 8).file(CODINGS[1]);
        let frame = file.windows(2).position(|pair| pair == [0xFF, 0xC1]);
        let mut other = file.clone();
        let size = &mut other[frame.unwrap() + 11];
        assert_eq!(*size, 0x11);
        *size = 0x22;
        let [one, two] = [&file, &other].map(|file| cut(file, 9, 9, 20, 12).unwrap());
        assert!(one.data == two.data);
        assert_eq!((two.left, two.top), (1, 1));
    }

    #[test]
    fn a_part_has_at_most_ten_blocks_in_an_mcu_or_is_not_cut() {
        let file = |sizes: &[(u32, u32)]| Picture::new(40, 20, sizes, 2).file(CODINGS[2]);
        assert!(cut(&file(&[(4, 2), (1, 1), (1, 1)]), 0, 0, 9, 9).is_some());
        assert!(cut(&file(&[(4, 2), (2, 1), (1, 1)]), 0, 0, 9, 9).is_none());
        // Sixteen, or four once each has half as many across and down.
        let cut = cut(&file(&[(4, 2), (2, 2), (2, 2)]), 0, 0, 9, 9).unwrap();
        let frame = read(&cut.data, 9, 9).unwrap();
        let sizes = frame.components.iter().map(|c| (c.h, c.v));
        assert_eq!(sizes.collect::<Vec<_>>(), [(2, 1), (1, 1), (1, 1)]);
    }

    #[test]
    fn components_with_one_identifier_are_told_by_their_order() {
        let picture = Picture::new(40, 20, &[(2, 1), (1, 1), (1, 1)], 2);
        for coding in [CODINGS[0], CODINGS[1]] {
            let file = picture.file(coding);
            // The identifiers in the headers of the frame and of its scan.
            let header = |marker: u8| {
                let at = file.windows(2).position(|pair| pair == [0xFF, marker]);
                at.unwrap()
            };
            let (frame, scan) = (header(0xC1) + 10, header(0xDA) + 5);
            for ids in [[0, 0, 0], [1, 1, 2], [7, 9, 9]] {
                let mut other = file.clone();
                for (k, id) in ids.into_iter().enumerate() {
                    assert_eq!(
                        [other[frame + 3 * k], other[scan + 2 * k]],
                        [k as u8 + 1; 2]
                    );
                    (other[frame + 3 * k], other[scan + 2 * k]) = (id, id);
                }
                // The part's have those of the picture before: 1, 2 and 3.
                let [one, two] = [&file, &other].map(|file| cut(file, 9, 3, 20, 12).unwrap());
                assert!(one.data == two.data, "{ids:?}");
            }
        }
    }

    #[test]
    fn a_quantization_table_with_a_step_of_0_gives_no_part() {
        let mut picture = Picture::new(16, 16, &[(1, 1)], 1);
        // A block that no edge cuts, whose coefficients are not worked out again.
        let part = |picture: &Picture| cut(&picture.file(CODINGS[0]), 8, 8, 8, 8).is_some();
        assert!(part(&picture));
        picture.quantization[63] = 0;
        assert!(!part(&picture));
    }

    #[test]
    fn a_component_without_its_dc_coefficients_gives_no_part() {
        let picture = Picture::new(24, 16, &[(1, 1); 3], 4);
        let part = |head: &[u8], scans: &[&[u8]]| {
            let file = [head, &scans.concat(), &[0xFF, 0xD9]].concat();
            cut(&file, 3, 3, 9, 9).is_some()
        };
        let file = picture.file(CODINGS[2]);
        let (head, scans) = parts_of(&file);
        assert!(part(head, &scans));
        assert!(!part(head, &scans[..2]));
        // The last component has scans of other coefficients only.
        let file = picture.file(CODINGS[5]);
        let (head, scans) = parts_of(&file);
        assert!(part(head, &scans));
        let of_dc = |scan: &&&[u8]| scan[5] == 3 && scan[7] == 0;
        let left: Vec<&[u8]> = scans.iter().filter(|scan| !of_dc(scan)).copied().collect();
        assert_eq!(left.len(), scans.len() - 2);
        assert!(!part(head, &left));
    }

    #[test]
    fn restart_markers_are_where_and_what_they_have_to_be() {
        let file = Picture::new(40, 16, &[(1, 1)], 6).file(CODINGS[1]);
        let marker = file.windows(2).position(|pair| pair == [0xFF, 0xD0]);
        let marker = marker.unwrap();
        let part = |file: &[u8]| cut(file, 3, 3, 9, 9).is_some();
        assert!(part(&file));
        let mut other = file.clone();
        other[marker + 1] = 0xD1;
        assert!(!part(&other));
        // A byte FF before a marker fills up; another one is data nothing has read.
        for (byte, read) in [(0xFF, true), (0x00, false)] {
            let mut other = file.clone();
            other.insert(marker, byte);
            assert_eq!(part(&other), read, "{byte:X}");
        }
        // One byte of data before it that nothing has read, and no bit of the byte before.
        for (data, read) in [(&b"\xAA\xFF\xD0"[..], true), (b"\xAA\0\xFF\xD0", false)] {
            let mut bits = Bits::new(data, 0);
            bits.take(8).unwrap();
            assert_eq!(bits.restart(0).is_some(), read);
        }
    }

    #[test]
    fn a_restart_ends_a_run_of_blocks_without_coefficients() {
        // Six blocks, a restart after three.
        let picture = Picture::new(48, 8, &[(1, 1)], 1);
        let file = picture.file(Coding {
            progressive: true,
            together: true,
            restarts: 3,
        });
        let (head, scans) = parts_of(&file);
        let mut file = [head, scans[0]].concat();
        segment(&mut file, 0xDA, &[&[1, 1, 0, 1, 63, 0]]).unwrap();
        // Seven blocks have nothing more, which is more than there are up to the restart.
        file.extend([0x20, 0b1111_1111, 0x00, 0xFF, 0xD0]);
        // A coefficient of 1 in the first block after it; three blocks end.
        let bits = [0x01, 0b1000_0000, 0b0000_0000, 0b0000_0000, 0b0111_1111];
        file.extend(bits);
        file.extend([0xFF, 0xD9]);
        let frame = read(&file, 48, 8).unwrap();
        let second = frame.components[0].kept.iter().map(|block| block[1]);
        assert_eq!(second.collect::<Vec<_>>(), [0, 0, 0, 1, 0, 0]);
    }

    #[test]
    fn a_new_coefficient_needs_a_place_in_the_band() {
        // Three coefficients stay 0, then one becomes 1.
        for (last, read) in [(3, false), (4, true)] {
            let (mut block, mut nonzero) = ([0; 64], 0);
            let mut coded = coded_as(&[0x31, 0b1000_0000, 0x7F], 1, last);
            // The band ends with the coefficient, so that nothing follows it.
            let result = coded.refine(&mut block, &mut nonzero, &table());
            assert_eq!(result.is_some(), read, "{last}");
            assert_eq!(block[4], i16::from(read));
        }
    }

    #[test]
    fn a_bit_a_coefficient_has_already_is_not_added_again() {
        for (before, after) in [(2, 3), (3, 3), (-2, -3), (-3, -3)] {
            let mut coefficient = before;
            coded_as(&[0x80], 1, 63)
                .correct(&mut coefficient, 1)
                .unwrap();
            assert_eq!(coefficient, after, "{before}");
        }
    }

    #[test]
    fn coefficients_are_as_large_as_8_bits_a_sample_make_them() {
        // Read: a DC difference of 11 bits, and one of 12.
        assert!(
            coded_as(&[11, 0xAA, 0xAA], 0, 0)
                .difference(&table())
                .is_some()
        );
        assert!(
            coded_as(&[12, 0xAA, 0xAA], 0, 0)
                .difference(&table())
                .is_none()
        );
        // Written: other coefficients of 10 bits, and one of 11.
        for (coefficient, written) in [(1023, true), (-1023, true), (1024, false)] {
            let mut picture = Picture::new(8, 8, &[(1, 1)], 1);
            picture.blocks[0][0][5] = coefficient;
            let cut = cut(&picture.file(CODINGS[0]), 0, 0, 8, 8);
            assert_eq!(cut.is_some(), written, "{coefficient}");
        }
    }

    #[test]
    fn a_huffman_table_with_a_code_of_all_ones_is_refused() {
        let read = |counts: &[u8]| Huffman::new(counts, &[1, 2, 3, 4]).is_some();
        assert!(read(&[1]) && read(&[1, 1]) && read(&[0, 3]));
        assert!(!read(&[2]) && !read(&[1, 2]) && !read(&[0, 4]) && !read(&[3]));
    }

    #[test]
    fn the_last_byte_is_filled_up_with_ones() {
        let mut bits = BitWriter {
            data: Vec::new(),
            bits: 0,
            count: 0,
        };
        bits.push(0b010, 3);
        assert_eq!(bits.finish(), [0b0101_1111]);
    }

    #[test]
    fn an_image_has_a_most_of_blocks() {
        // 8,192 blocks across, so that 1,024 rows of them are the most.
        let header = [8, 0xFF, 0xFF, 0xFF, 0xFF, 1, 1, 0x11, 0];
        let row = |y: u32| {
            let mut work = Work {
                left: &mut { u64::MAX },
                refused: false,
            };
            let mut part = Part::new(ImagePart::new(0, y, 1, 1));
            let mut frame = Frame::new(&header, false).unwrap();
            let kept = frame
                .keep(&mut part, (MAX_KEPT_BLOCKS, usize::MAX), &mut work)
                .is_some();
            assert_eq!((part.kept, work.refused), (kept, !kept));
            kept
        };
        assert!(row(8 * 1024 - 1) && !row(8 * 1024));
    }

    #[test]
    fn a_part_takes_along_what_makes_its_colours_and_nothing_else() {
        let file = Picture::new(16, 8, &[(1, 1); 3], 1).file(CODINGS[0]);
        let mut with = vec![0xFF, 0xD8];
        let jfif = b"JFIF\0\x01\x02\x01\0\x48\0\x48\x01\x01\xAA\xBB\xCC";
        segment(&mut with, 0xE0, &[jfif]).unwrap();
        segment(&mut with, 0xE1, &[b"Exif\0\0a place and a thumbnail"]).unwrap();
        let adobe = b"Adobe\0\x64\0\0\0\0\x01";
        segment(&mut with, 0xEE, &[adobe, b"more"]).unwrap();
        with.extend(&file[2..]);
        let cut = cut(&with, 8, 0, 8, 8).unwrap().data;
        let mut start = vec![0xFF, 0xD8];
        // The version, units and density, and no thumbnail.
        let jfif = b"JFIF\0\x01\x02\x01\0\x48\0\x48\0\0";
        segment(&mut start, 0xE0, &[jfif]).unwrap();
        segment(&mut start, 0xEE, &[adobe]).unwrap();
        start.extend([0xFF, 0xDB]);
        assert_eq!(cut[..start.len()], start);
        let holds = |text: &[u8]| cut.windows(text.len()).any(|part| part == text);
        assert!(!holds(b"Exif") && !holds(b"comment") && !holds(b"\xAA\xBB\xCC"));
        assert!(with.windows(7).any(|part| part == b"comment"));
        // Segments too short for libjpeg to take colours from are like all other data.
        let mut short = vec![0xFF, 0xD8];
        segment(&mut short, 0xE0, &[&jfif[..13]]).unwrap();
        segment(&mut short, 0xEE, &[&adobe[..11]]).unwrap();
        short.extend(&file[2..]);
        let part = |file: &[u8]| self::cut(file, 8, 0, 8, 8).unwrap().data;
        assert_eq!(part(&short), part(&file));
    }

    #[test]
    fn a_damaged_file_gives_no_part_or_one_that_reads() {
        for (seed, sizes) in (60..).zip([&[(1, 1)][..], &[(2, 2), (1, 1), (1, 1)]]) {
            let picture = Picture::new(40, 20, sizes, seed);
            for coding in CODINGS {
                let file = picture.file(coding);
                let part = |file: &[u8]| {
                    let cut = cut(file, 9, 3, 20, 12)?;
                    assert!(read(&cut.data, cut.width, cut.height).is_some());
                    Some(cut)
                };
                let whole = part(&file).unwrap().data;
                // Cut off anywhere: there is no part, or it is whole; of a progressive file
                // cut off between scans, what the scans before hold.
                for end in (0..file.len()).step_by(7) {
                    if let Some(cut) = part(&file[..end]) {
                        assert!(coding.progressive || cut.data == whole, "{coding:?}: {end}");
                    }
                }
                let mut state = seed;
                for _ in 0..200 {
                    let mut file = file.clone();
                    for _ in 0..=random(&mut state, 3) {
                        let at = random(&mut state, file.len() as u64) as usize;
                        file[at] = random(&mut state, 256) as u8;
                    }
                    part(&file);
                }
            }
        }
    }

    #[test]
    fn a_part_past_the_image_or_of_another_kind_of_file_is_none() {
        let file = Picture::new(40, 20, &[(1, 1)], 1).file(CODINGS[0]);
        let part = |x, y, width, height| cut(&file, x, y, width, height).is_some();
        assert!(part(39, 19, 1, 1));
        assert!(!part(39, 19, 2, 1) && !part(39, 19, 1, 2) && !part(40, 0, 1, 1));
        assert!(!part(0, 0, 0, 1) && !part(0, 0, 1, 0) && !part(1, 0, u32::MAX, 1));
        let frame = file
            .windows(2)
            .position(|pair| pair == [0xFF, 0xC1])
            .unwrap();
        for (kind, read) in [
            (0xC0, true),
            // Lossless, hierarchical and arithmetic coding.
            (0xC3, false),
            (0xC5, false),
            (0xC9, false),
            (0xCA, false),
        ] {
            let mut file = file.clone();
            file[frame + 1] = kind;
            assert_eq!(cut(&file, 1, 1, 9, 9).is_some(), read, "{kind:X}");
        }
        let mut twelve = file.clone();
        twelve[frame + 4] = 12;
        assert!(cut(&twelve, 1, 1, 9, 9).is_none());
    }

    #[test]
    fn a_small_file_cannot_ask_for_any_amount_of_memory_or_time() {
        let picture = Picture::new(8, 8, &[(1, 1)], 1);
        let file = picture.file(CODINGS[3]);
        let frame = file
            .windows(2)
            .position(|pair| pair == [0xFF, 0xC2])
            .unwrap();
        // The image is 65,535 by 65,535 pixels, and the part all but a row of it, or one
        // pixel at its end.
        let mut large = file.clone();
        large[frame + 5..frame + 9].fill(0xFF);
        assert!(cut(&large, 0, 0, 65_535, 65_534).is_none());
        assert!(cut(&large, 65_534, 65_534, 1, 1).is_none());
        // One pixel at its start takes the first row of blocks only, which end too early.
        assert!(cut(&large, 0, 0, 1, 1).is_none());
        // The scan of DC coefficients that comes first, again and again.
        let start = file
            .windows(2)
            .position(|pair| pair == [0xFF, 0xDA])
            .unwrap();
        let length = file[start + 2..]
            .windows(2)
            .position(|pair| pair == [0xFF, 0xDA])
            .unwrap();
        let scans = |count: usize, work: u64| {
            let first = file[start..start + 2 + length].repeat(count);
            let file = [&file[..start], &first, &file[start..]].concat();
            let mut allowance = CutAllowance { work, ..ANY };
            let cut = cut_parts(1, &file, &[[0, 0, 7, 8]], &mut allowance).remove(0);
            let written = cut.map(|cut| cut.data.len() as u64 * WRITTEN);
            (written, work - allowance.work, file.len() as u64)
        };
        // The file has one block, which is kept.
        let (written, once, bytes) = scans(0, u64::MAX);
        let (written, cut) = (written.unwrap(), PART_BLOCK + EDGE_BLOCK);
        let read = |bytes: u64| bytes * (BYTE + PROGRESSIVE_BYTE) + PART + KEPT_BLOCK;
        let passes = once - read(bytes) - cut - written;
        assert!(passes > 0 && passes % PROGRESSIVE_BLOCK == 0, "{passes}");
        let (_, often, bytes) = scans(500, u64::MAX);
        let read = read(bytes) + passes + 500 * PROGRESSIVE_BLOCK;
        assert_eq!(often, read + cut + written);
        assert_eq!(scans(500, often), (Ok(written), often, bytes));
        // With a little less there is no time to write the part; what the rest took is spent.
        let refused = Err(Uncut::Allowance);
        assert_eq!(scans(500, often - 1), (refused, read + cut, bytes));
        // With less than all of the rest nothing is read, and nothing spent.
        assert_eq!(scans(500, read + cut - 1), (refused, 0, bytes));
    }

    /// Each part of `file` cut by itself.
    fn cut_alone(file: &[u8], parts: &[[u32; 4]]) -> Vec<Result<Cut, Uncut>> {
        let parts = parts.iter();
        parts
            .flat_map(|&part| cut_parts(MAX_KEPT_BLOCKS, file, &[part], &mut { ANY }))
            .collect()
    }

    /// Whether the parts are the same files, or not cut for the same reasons.
    fn same(one: &[Result<Cut, Uncut>], two: &[Result<Cut, Uncut>]) -> bool {
        let of = |cuts: &[Result<Cut, Uncut>]| -> Vec<_> {
            let cuts = cuts.iter().map(|cut| cut.as_ref().map_err(|&why| why));
            cuts.map(|cut| cut.map(|c| (c.data.clone(), [c.width, c.height, c.left, c.top])))
                .collect()
        };
        of(one) == of(two)
    }

    #[test]
    fn parts_cut_together_are_those_cut_alone_and_the_file_is_read_once() {
        for (seed, sizes) in (80..).zip(samplings()) {
            let picture = Picture::new(75, 41, &sizes, seed);
            for coding in [CODINGS[1], CODINGS[4]] {
                let file = picture.file(coding);
                // Some of them overlap, and the last two lie at the ends of one row of MCUs.
                let mut parts = [&PARTS[..], &[[0, 20, 1, 1], [74, 20, 1, 1]]].concat();
                for _ in 0..2 {
                    let before = READ.with(std::cell::Cell::get);
                    let together = cut_parts(MAX_KEPT_BLOCKS, &file, &parts, &mut { ANY });
                    assert_eq!(READ.with(std::cell::Cell::get) - before, 1);
                    assert!(together.iter().all(Result::is_ok));
                    let alone = cut_alone(&file, &parts);
                    assert!(same(&together, &alone), "{sizes:?} {coding:?}");
                    parts.reverse();
                }
            }
        }
    }

    #[test]
    fn a_damaged_file_gives_the_parts_above_the_damage_beside_others() {
        let parts = [
            [0, 0, 40, 47],
            [3, 3, 30, 9],
            [20, 17, 9, 9],
            [0, 0, 1, 1],
            [39, 46, 1, 1],
        ];
        let mut state = 9;
        for sizes in [&[(1, 1)][..], &[(2, 2), (1, 1), (1, 1)]] {
            for coding in CODINGS {
                let file = Picture::new(40, 48, sizes, 3).file(coding);
                let mut counts = [0; 6];
                for trial in 0..150 {
                    let mut file = file.clone();
                    let at = random(&mut state, file.len() as u64) as usize;
                    if trial % 2 == 0 {
                        file.truncate(at);
                    } else {
                        file[at] = random(&mut state, 256) as u8;
                    }
                    let together = cut_parts(MAX_KEPT_BLOCKS, &file, &parts, &mut { ANY });
                    let alone = cut_alone(&file, &parts);
                    assert!(same(&together, &alone), "{sizes:?} {coding:?} {trial}");
                    counts[together.iter().filter(|cut| cut.is_ok()).count()] += 1;
                }
                // All, none, and only some of them.
                assert!(counts[0] > 0 && counts[5] > 0, "{counts:?}");
                assert!(counts[1..5].iter().sum::<i32>() > 0, "{counts:?}");
            }
        }
    }

    #[test]
    fn a_file_that_ends_early_gives_only_parts_its_scans_hold_whole() {
        // The last scan is of the last component alone, with two rows of blocks in each of the
        // three rows of MCUs.
        let picture = Picture::new(40, 48, &[(1, 1), (1, 1), (1, 2)], 3);
        let file = picture.file(CODINGS[2]);
        let parts = [[0, 0, 40, 16], [0, 16, 40, 16], [0, 32, 40, 16]];
        let whole = cut_alone(&file, &parts);
        assert!(whole.iter().all(Result::is_ok));
        let mut counts = [0; 4];
        for end in 0..file.len() {
            let cuts = cut_parts(MAX_KEPT_BLOCKS, &file[..end], &parts, &mut { ANY });
            let count = cuts.iter().take_while(|cut| cut.is_ok()).count();
            assert!(cuts[count..].iter().all(Result::is_err), "{end}");
            assert!(same(&cuts[..count], &whole[..count]), "{end}");
            counts[count] += 1;
        }
        assert!(counts[..3].iter().all(|&count| count > 9), "{counts:?}");
    }

    #[test]
    fn parts_that_do_not_fit_in_memory_beside_others_are_cut_in_another_reading() {
        // Ten by six blocks. The first two parts need eight each, the third all, the fourth
        // two of the first, and the last ones two at the ends of a row, which is kept whole.
        let file = Picture::new(80, 48, &[(1, 1)], 3).file(CODINGS[0]);
        let parts = [
            [0, 0, 32, 16],
            [40, 32, 32, 16],
            [0, 0, 80, 47],
            [3, 0, 9, 8],
            [0, 40, 1, 1],
            [79, 40, 1, 1],
        ];
        let alone = cut_alone(&file, &parts);
        for (most, readings) in [(60, 1), (59, 1), (22, 1), (21, 2), (16, 2), (8, 4)] {
            let before = READ.with(std::cell::Cell::get);
            let mut allowance = ANY;
            let mut together = cut_parts(most, &file, &parts, &mut allowance);
            let count = READ.with(std::cell::Cell::get) - before;
            assert_eq!(count, readings, "{most}");
            if most < 60 {
                // More than is kept, whatever else is.
                assert_eq!(together[2].as_ref().err(), Some(&Uncut::Allowance));
                together[2] = cut_alone(&file, &parts[2..3]).remove(0);
            }
            assert!(same(&together, &alone), "{most}");
        }
    }

    #[test]
    fn parts_are_cut_only_within_the_allowance() {
        let sizes = [(2, 2), (1, 1), (1, 1)];
        let file = Picture::new(80, 80, &sizes, 3).file(CODINGS[0]);
        // Five by five MCUs of six blocks: the parts lie in four by four, two by two and one.
        let parts = [[1, 1, 63, 63], [16, 16, 32, 32], [79, 79, 1, 1]];
        let sizes = cut_alone(&file, &parts);
        let sizes: Vec<usize> = sizes
            .iter()
            .map(|c| c.as_ref().unwrap().data.len())
            .collect();
        let cut = |work: u64, room: usize| {
            let mut allowance = CutAllowance::fixed(work, room);
            let cuts = cut_parts(MAX_KEPT_BLOCKS, &file, &parts, &mut allowance);
            let cuts: Vec<_> = cuts.iter().map(|cut| cut.as_ref().err().copied()).collect();
            (cuts, work - allowance.work, room - allowance.room)
        };
        // The room of what the files take.
        let (cuts, all, room) = cut(u64::MAX, usize::MAX);
        assert_eq!((cuts, room), (vec![None; 3], sizes.iter().sum()));
        // Four rows of four MCUs are kept and one of one; the scan is read to its end.
        let reading = file.len() as u64 * BYTE + 3 * PART + 17 * 6 * KEPT_BLOCK + 25 * 6 * BLOCK;
        // The blocks of each part, those of the MCUs at its edges, and its file, whose zeros
        // after bytes of all ones are not counted.
        let zeros = |cut: &Cut| {
            cut.data
                .windows(2)
                .filter(|pair| pair == &[0xFF, 0])
                .count()
        };
        let alone = cut_alone(&file, &parts);
        let of = |part: usize, blocks: u64, at_edges: u64| {
            let written = sizes[part] - zeros(alone[part].as_ref().unwrap());
            blocks * PART_BLOCK + at_edges * EDGE_BLOCK + written as u64 * WRITTEN
        };
        let work = [of(0, 96, 72), of(1, 24, 24), of(2, 6, 6)];
        assert_eq!(all, reading + work.iter().sum::<u64>());
        // Just enough of both, and a little less: the last part is not cut, for want of work or
        // of room.
        let without = |parts: [bool; 3]| -> Vec<_> {
            let refused = parts.map(|refused| refused.then_some(Uncut::Allowance));
            refused.to_vec()
        };
        assert_eq!(cut(all, room), (without([false; 3]), all, room));
        assert_eq!(cut(all - 1, room).0, without([false, false, true]));
        let last = [false, false, true];
        let spent =
            all - sizes[2] as u64 * WRITTEN + zeros(alone[2].as_ref().unwrap()) as u64 * WRITTEN;
        assert_eq!(
            cut(all, room - sizes[2]),
            (without(last), spent, room - sizes[2])
        );
        // A part that is too much leaves what is left to those after it.
        let (cuts, _, taken) = cut(all, sizes[0] - 1);
        assert_eq!(
            (cuts, taken),
            (without([true, false, false]), sizes[1] + sizes[2])
        );
        // Work for the reading and the smallest part alone, but for writing it, and a little
        // less, of which nothing is spent.
        let least = file.len() as u64 * BYTE
            + 25 * 6 * BLOCK
            + PART
            + 6 * (KEPT_BLOCK + PART_BLOCK + EDGE_BLOCK);
        assert_eq!(cut(least, room), (without([true; 3]), least, 0));
        assert_eq!(cut(least - 1, room), (without([true; 3]), 0, 0));
    }

    #[test]
    fn the_zeros_after_bytes_of_all_ones_take_room_too() {
        // Coefficients of 1023, whose bits are all ones.
        let mut picture = Picture::new(64, 64, &[(1, 1)], 3);
        for block in &mut picture.blocks[0] {
            block[1..].fill(1023);
        }
        let file = picture.file(CODINGS[0]);
        let cut = |room: usize| {
            let mut allowance = CutAllowance { room, ..ANY };
            let cut = cut_parts(MAX_KEPT_BLOCKS, &file, &[[0, 0, 63, 64]], &mut allowance);
            (cut.into_iter().next().unwrap(), allowance.room)
        };
        let whole = cut(usize::MAX).0.unwrap().data;
        let zeros = whole.windows(2).filter(|pair| pair == &[0xFF, 0]).count();
        assert!(zeros * 6 > whole.len(), "{zeros} of {}", whole.len());
        assert!(matches!(cut(whole.len()), (Ok(_), 0)));
        for room in [whole.len() - 1, whole.len() - zeros] {
            let (cut, left) = cut(room);
            assert_eq!((cut.err(), left), (Some(Uncut::Allowance), room));
        }
    }

    #[test]
    fn the_codes_written_have_at_most_16_bits_and_none_is_all_ones() {
        // How often each symbol is used grows as the Fibonacci numbers do, the case with the
        // longest codes.
        let mut used = [0; 256];
        let (mut a, mut b) = (1, 1);
        for count in used.iter_mut().skip(3).take(60) {
            *count = a;
            (a, b) = (b, a + b);
        }
        for used in [
            used,
            [0; 256],
            [7; 256],
            std::array::from_fn(|k| u64::from(k == 9)),
        ] {
            let (counts, symbols) = huffman_lengths(&used);
            let sum: usize = counts.iter().map(|&count| usize::from(count)).sum();
            assert_eq!(sum, symbols.len());
            let mut sorted = symbols.clone();
            sorted.sort_unstable();
            let expected = (0..=255).zip(used).filter(|&(_, count)| count > 0);
            assert_eq!(sorted, expected.map(|(k, _)| k).collect::<Vec<u8>>());
            // Read back, which refuses codes that do not fit or are all ones.
            assert!(Huffman::new(&counts, &symbols).is_some());
            let codes = huffman_codes(&counts, &symbols);
            let length = |symbol: usize| codes[symbol].1;
            for (more, less) in (0..256).flat_map(|a| (0..256).map(move |b| (a, b))) {
                if used[more] > used[less] && used[less] > 0 {
                    assert!(length(more) <= length(less), "{more} {less}");
                }
            }
        }
    }
}
