//! Puts the input into a small font with CFF outlines, as the charstring of one glyph with a
//! global and a local subroutine, and checks the box of its ink against a second reading of
//! the outline, written from the Type 2 charstring format (Adobe Technical Note 5177) alone:
//! no point of what is filled is outside the box, none of its edges is farther out than the
//! outline comes or than its control points are, and an outline that fits a box has one. A
//! glyph with a box can go into a subset, and asked for again the box is the same.
//! An outline has a box unless its subroutines make it long for the size of its table, so the
//! second reading stops there too.
//!
//! The first byte picks the units of the em and the font's matrix, the second is the length of
//! the global subroutine, which follows it, then the same for the local one; the rest is the
//! glyph's.
#![no_main]

use libfuzzer_sys::fuzz_target;
use officewright_font::{FontFace, GlyphId};

/// A font of five glyphs.
const FONT: &[u8] = include_bytes!("../../crates/officewright-font/tests/data/minimal.ttf");

const UNITS: [u16; 4] = [1000, 2048, 16, 16384];

/// FontMatrix operators, as real numbers of a DICT, and what they say.
const MATRICES: [(&[&str; 4], [f64; 4]); 4] = [
    (&["0.001", "0", "0", "0.001"], [0.001, 0.0, 0.0, 0.001]),
    (&["0.0005", "0", "0", "0.0005"], [0.0005, 0.0, 0.0, 0.0005]),
    (
        &["0.001", "0", "0.0002", "0.001"],
        [0.001, 0.0, 0.0002, 0.001],
    ),
    (&["0", "0.001", "-0.002", "0"], [0.0, 0.001, -0.002, 0.0]),
];

/// How far an edge may be on the wrong side of a whole number and still count as on it.
const ROUNDING: f64 = 0.0101;

fuzz_target!(|data: &[u8]| {
    let Some((&options, rest)) = data.split_first() else {
        return;
    };
    let (global, rest) = counted(rest);
    let (local, glyph) = counted(rest);
    let units = UNITS[usize::from(options & 3)];
    let matrix = match usize::from(options >> 2 & 7) {
        0 => None,
        n => MATRICES.get(n - 1),
    };
    let cff = cff(matrix.map(|(entries, _)| *entries), global, local, glyph);
    let font = FontFace::from_bytes(sfnt(units, &cff), 0).expect("a font");
    let id = GlyphId::new(1);
    let found = font.glyph_bounding_box(id);
    assert_eq!(font.clone().glyph_bounding_box(id), found);
    if found.is_some() {
        font.check_subset_glyph(id).expect("a glyph with a box");
    }

    // The outline in the units of the face.
    let mut outline = Outline::default();
    // Half of what the box may take, since that counts the bytes of hint masks as well.
    let mut left = 8 * cff.len();
    if outline.run(glyph, [global, local], 0, &mut left).is_none() {
        return;
    }
    outline.close();
    let [a, b, c, d] = matrix.map_or([0.001, 0.0, 0.0, 0.001], |(_, entries)| *entries);
    let place = |[x, y]: [f64; 2]| [a * x + c * y, b * x + d * y].map(|n| n * f64::from(units));
    let mut ink = Around::default();
    let mut hull = Around::default();
    let mut bend = 0.0_f64;
    for curve in outline.filled {
        let points = curve.map(place);
        for point in points {
            hull.take(point);
        }
        for [from, a, b, to] in [0, 1].map(|axis| points.map(|point| point[axis])) {
            bend = bend
                .max((from - 2.0 * a + b).abs())
                .max((a - 2.0 * b + to).abs());
        }
        for i in 0..=SAMPLES {
            ink.take(at(points, f64::from(i) / f64::from(SAMPLES)));
        }
    }
    let Some(([left, bottom], [right, top])) = ink.0 else {
        let found = found.expect("the box of a glyph that draws nothing");
        let edges = [found.x_min(), found.y_min(), found.x_max(), found.y_max()];
        assert_eq!(edges, [0; 4]);
        return;
    };
    let (least, most) = hull.0.expect("the points of the ink");
    let Some(found) = found else {
        // It is past the numbers of a box, unless only points between the samples are.
        let far = |edge: f64| !(f64::from(i16::MIN)..=f64::from(i16::MAX)).contains(&edge);
        assert!(
            least.into_iter().chain(most).any(far),
            "{least:?} {most:?} has no box"
        );
        return;
    };
    // Between two samples a curve goes at most this much farther than they are.
    let between = 6.0 * bend / 8.0 / f64::from(SAMPLES * SAMPLES);
    let low = [
        (found.x_min(), left, least[0]),
        (found.y_min(), bottom, least[1]),
    ];
    let high = [
        (found.x_max(), right, most[0]),
        (found.y_max(), top, most[1]),
    ];
    let signed = low.map(|(edge, ink, hull)| (-f64::from(edge), -ink, -hull));
    let high = high.map(|(edge, ink, hull)| (f64::from(edge), ink, hull));
    for (edge, ink, hull) in signed.into_iter().chain(high) {
        assert!(ink <= edge + ROUNDING, "{found:?} leaves out {ink}");
        assert!(
            edge < ink + between + 1.0,
            "{found:?} ends past {ink} by more than {between}"
        );
        assert!(
            edge < hull + 1.0,
            "{found:?} ends past the control point at {hull}"
        );
    }
});

const SAMPLES: i32 = 32;

/// The point at `share` of a curve, by its polynomial.
fn at([from, a, b, to]: [[f64; 2]; 4], share: f64) -> [f64; 2] {
    let rest = 1.0 - share;
    let parts = [
        rest * rest * rest,
        3.0 * rest * rest * share,
        3.0 * rest * share * share,
        share * share * share,
    ];
    [0, 1].map(|axis| {
        let points = [from[axis], a[axis], b[axis], to[axis]];
        points
            .iter()
            .zip(parts)
            .map(|(point, part)| point * part)
            .sum()
    })
}

/// The box around points.
#[derive(Default)]
struct Around(Option<([f64; 2], [f64; 2])>);

impl Around {
    fn take(&mut self, [x, y]: [f64; 2]) {
        let (least, most) = self.0.get_or_insert(([x, y], [x, y]));
        *least = [least[0].min(x), least[1].min(y)];
        *most = [most[0].max(x), most[1].max(y)];
    }
}

/// Bytes after their length, as many as there are, and what follows them.
fn counted(data: &[u8]) -> (&[u8], &[u8]) {
    let Some((&count, rest)) = data.split_first() else {
        return (&[], &[]);
    };
    rest.split_at(usize::from(count).min(rest.len()))
}

/// `None` past the numbers a charstring can have.
fn within(numbers: &[f64]) -> Option<()> {
    let near = |n: &f64| (-32768.0..32768.0).contains(n);
    numbers.iter().all(near).then_some(())
}

/// What a charstring draws: every line as a curve.
#[derive(Default)]
struct Outline {
    stack: Vec<f64>,
    stems: usize,
    /// Whether the operator that may have the width before its operands has been.
    wide: bool,
    /// Whether the hints are over, which come before the first mask and the outline.
    begun: bool,
    at: [f64; 2],
    contour: Vec<[[f64; 2]; 4]>,
    filled: Vec<[[f64; 2]; 4]>,
}

impl Outline {
    /// Follows `program`. `Some(true)` once the glyph has ended; `None` for one that is not as
    /// the format has it, or is long, of which this reading says nothing.
    fn run(
        &mut self,
        program: &[u8],
        subrs: [&[u8]; 2],
        depth: usize,
        left: &mut usize,
    ) -> Option<bool> {
        let mut bytes = program.iter().copied();
        while let Some(byte) = bytes.next() {
            *left = left.checked_sub(1)?;
            let mut next = || bytes.next().map(f64::from);
            let number = match byte {
                28 => f64::from(i16::from_be_bytes([bytes.next()?, bytes.next()?])),
                32..=246 => f64::from(byte) - 139.0,
                247..=250 => (f64::from(byte) - 247.0) * 256.0 + next()? + 108.0,
                251..=254 => -(f64::from(byte) - 251.0) * 256.0 - next()? - 108.0,
                255 => {
                    let mut all = [0; 4];
                    for one in &mut all {
                        *one = bytes.next()?;
                    }
                    f64::from(i32::from_be_bytes(all)) / 65536.0
                }
                10 | 29 => {
                    // One subroutine, whose bias is 107.
                    if self.stack.pop()? != -107.0 || depth == 9 {
                        return None;
                    }
                    let subr = subrs[usize::from(byte == 10)];
                    if self.run(subr, subrs, depth + 1, left)? {
                        return Some(true);
                    }
                    continue;
                }
                11 => return (depth > 0).then_some(false),
                14 => {
                    self.clear(0)?;
                    return Some(true);
                }
                1 | 3 | 18 | 23 => {
                    self.hints()?;
                    continue;
                }
                19 | 20 => {
                    if !self.stack.is_empty() || !self.wide {
                        self.hints()?;
                    }
                    self.begun = true;
                    for _ in 0..self.stems.div_ceil(8) {
                        bytes.next()?;
                    }
                    continue;
                }
                12 => {
                    let operator = bytes.next()?;
                    self.flex(operator)?;
                    continue;
                }
                _ => {
                    self.draw(byte)?;
                    continue;
                }
            };
            if self.stack.len() == 48 {
                return None;
            }
            self.stack.push(number);
        }
        // Only a glyph may end without an operator that says so.
        (depth == 0).then_some(true)
    }

    fn hints(&mut self) -> Option<()> {
        let odd = self.stack.len() % 2;
        if odd == 1 && self.wide || self.begun || self.stems > 1000 {
            return None;
        }
        self.stems += self.stack.len() / 2;
        self.stack.clear();
        self.wide = true;
        Some(())
    }

    /// Takes the operands of the first operator that may have the width before `count` others.
    fn clear(&mut self, count: usize) -> Option<Vec<f64>> {
        let mut operands = std::mem::take(&mut self.stack);
        if operands.len() == count + 1 && !self.wide {
            operands.remove(0);
        }
        self.wide = true;
        (operands.len() == count).then_some(operands)
    }

    fn go(&mut self, x: f64, y: f64) -> Option<()> {
        self.close();
        self.begun = true;
        self.at = [self.at[0] + x, self.at[1] + y];
        within(&self.at)
    }

    fn curve(&mut self, ways: [f64; 6]) -> Option<()> {
        let mut points = [self.at; 4];
        for i in 0..3 {
            points[i + 1] = [points[i][0] + ways[2 * i], points[i][1] + ways[2 * i + 1]];
        }
        self.contour.push(points);
        self.at = points[3];
        within(points.as_flattened())
    }

    fn line(&mut self, x: f64, y: f64) -> Option<()> {
        self.curve([0.0, 0.0, x, y, 0.0, 0.0])
    }

    /// Fills the contour, unless all its points are on one line.
    fn close(&mut self) {
        let contour = std::mem::take(&mut self.contour);
        let Some([start, ..]) = contour.first().copied() else {
            return;
        };
        let ways: Vec<[f64; 2]> = contour
            .iter()
            .flatten()
            .map(|point| [point[0] - start[0], point[1] - start[1]])
            .collect();
        let Some(&[x, y]) = ways.iter().find(|way| **way != [0.0, 0.0]) else {
            return;
        };
        // Exact: each number has 33 bits at most.
        let exact = |n: f64| (n * 65536.0) as i128;
        if ways
            .iter()
            .any(|way| exact(way[0]) * exact(y) != exact(way[1]) * exact(x))
        {
            self.filled.extend(contour);
        }
    }

    fn draw(&mut self, operator: u8) -> Option<()> {
        match operator {
            21 => {
                let to = self.clear(2)?;
                return self.go(to[0], to[1]);
            }
            22 => {
                let to = self.clear(1)?;
                return self.go(to[0], 0.0);
            }
            4 => {
                let to = self.clear(1)?;
                return self.go(0.0, to[0]);
            }
            _ => {}
        }
        // A line or curve before any move is not as the format has it, nor one before the width
        // could be told.
        if !self.wide {
            return None;
        }
        let all = std::mem::take(&mut self.stack);
        let count = all.len();
        let mut args = all.into_iter();
        let mut next = || args.next().unwrap_or(f64::NAN);
        match operator {
            5 if count >= 2 && count % 2 == 0 => {
                for _ in 0..count / 2 {
                    self.line(next(), next())?;
                }
            }
            6 | 7 if count >= 1 => {
                for i in 0..count {
                    if (i % 2 == 0) == (operator == 6) {
                        self.line(next(), 0.0)?;
                    } else {
                        self.line(0.0, next())?;
                    }
                }
            }
            8 | 24 | 25 => {
                let (before, curves, after) = match operator {
                    8 if count >= 6 && count % 6 == 0 => (0, count / 6, 0),
                    24 if count >= 8 && count % 6 == 2 => (0, count / 6, 1),
                    25 if count >= 8 && count % 2 == 0 => ((count - 6) / 2, 1, 0),
                    _ => return None,
                };
                for _ in 0..before {
                    self.line(next(), next())?;
                }
                for _ in 0..curves {
                    self.curve(std::array::from_fn(|_| next()))?;
                }
                for _ in 0..after {
                    self.line(next(), next())?;
                }
            }
            26 | 27 if count >= 4 && count % 4 < 2 => {
                let mut off = if count % 4 == 1 { next() } else { 0.0 };
                for _ in 0..count / 4 {
                    let [a, bx, by, to] = std::array::from_fn(|_| next());
                    self.curve(if operator == 27 {
                        [a, off, bx, by, to, 0.0]
                    } else {
                        [off, a, bx, by, 0.0, to]
                    })?;
                    off = 0.0;
                }
            }
            30 | 31 if count >= 4 && count % 4 < 2 => {
                for i in 0..count / 4 {
                    let [a, bx, by, to] = std::array::from_fn(|_| next());
                    let last = i + 1 == count / 4 && count % 4 == 1;
                    let off = if last { next() } else { 0.0 };
                    self.curve(if (i % 2 == 0) == (operator == 31) {
                        [a, 0.0, bx, by, off, to]
                    } else {
                        [0.0, a, bx, by, to, off]
                    })?;
                }
            }
            _ => return None,
        }
        Some(())
    }

    fn flex(&mut self, operator: u8) -> Option<()> {
        if !self.wide {
            return None;
        }
        let a = std::mem::take(&mut self.stack);
        let (first, second): ([f64; 6], [f64; 6]) = match (operator, a.len()) {
            (34, 7) => (
                [a[0], 0.0, a[1], a[2], a[3], 0.0],
                [a[4], 0.0, a[5], -a[2], a[6], 0.0],
            ),
            (35, 13) => (
                std::array::from_fn(|i| a[i]),
                std::array::from_fn(|i| a[i + 6]),
            ),
            (36, 9) => (
                [a[0], a[1], a[2], a[3], a[4], 0.0],
                [a[5], 0.0, a[6], a[7], a[8], -(a[1] + a[3] + a[7])],
            ),
            (37, 11) => {
                let sum = |from: usize| a[from..10].iter().step_by(2).sum::<f64>();
                let (x, y) = (sum(0), sum(1));
                let end = if x.abs() > y.abs() {
                    [a[10], -y]
                } else {
                    [-x, a[10]]
                };
                (
                    std::array::from_fn(|i| a[i]),
                    [a[6], a[7], a[8], a[9], end[0], end[1]],
                )
            }
            _ => return None,
        };
        self.curve(first)?;
        self.curve(second)
    }
}

/// An INDEX of these objects.
fn index(objects: &[&[u8]]) -> Vec<u8> {
    let mut out = (objects.len() as u16).to_be_bytes().to_vec();
    if objects.is_empty() {
        return out;
    }
    out.push(4);
    let mut end = 1_u32;
    out.extend(end.to_be_bytes());
    for object in objects {
        end += object.len() as u32;
        out.extend(end.to_be_bytes());
    }
    out.extend(objects.concat());
    out
}

/// A `CFF ` table whose glyph 1 has the program `glyph`, and the four others draw nothing.
fn cff(matrix: Option<&[&str; 4]>, global: &[u8], local: &[u8], glyph: &[u8]) -> Vec<u8> {
    let number = |n: usize| [&[29][..], &(n as u32).to_be_bytes()].concat();
    let start = [&[1, 0, 4, 4][..], &index(&[b"F"])].concat();
    let strings = [index(&[]), index(&[global])].concat();
    let glyphs = index(&[&[14], glyph, &[14], &[14], &[14]]);
    // The Private DICT says that the local subroutines follow it.
    let private = [&number(6)[..], &[19]].concat();
    let mut top = Vec::new();
    // The offsets take as many bytes whatever they are.
    let mut at = 0;
    for _ in 0..2 {
        top.clear();
        for entry in matrix
            .into_iter()
            .flat_map(|entries| entries.iter().chain(["0"; 2].iter()))
        {
            let nibble = |byte: u8| match byte {
                b'.' => 0xA,
                b'-' => 0xE,
                digit => digit - b'0',
            };
            let nibbles: Vec<u8> = entry.bytes().map(nibble).chain([0xF, 0xF]).collect();
            top.push(30);
            top.extend(
                nibbles
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| pair[0] << 4 | pair[1]),
            );
        }
        if matrix.is_some() {
            top.extend([12, 7]);
        }
        top.extend([&number(at)[..], &[17]].concat());
        let sizes = [number(private.len()), number(at + glyphs.len())].concat();
        top.extend([&sizes[..], &[18]].concat());
        at = start.len() + index(&[&top]).len() + strings.len();
    }
    [
        start,
        index(&[&top]),
        strings,
        glyphs,
        private,
        index(&[local]),
    ]
    .concat()
}

/// [`FONT`] of `units` units with `cff` as its outlines.
fn sfnt(units: u16, cff: &[u8]) -> Vec<u8> {
    let word = |at: usize| u32::from_be_bytes(FONT[at..at + 4].try_into().expect("four bytes"));
    let count = usize::from(u16::from_be_bytes([FONT[4], FONT[5]]));
    let mut tables = vec![(b"CFF ".to_vec(), cff.to_vec())];
    for record in (0..count).map(|n| 12 + 16 * n) {
        let tag = FONT[record..record + 4].to_vec();
        let (at, len) = (word(record + 8) as usize, word(record + 12) as usize);
        let mut table = FONT[at..at + len].to_vec();
        match &tag[..] {
            b"glyf" | b"loca" => continue,
            b"head" => table[18..20].copy_from_slice(&units.to_be_bytes()),
            _ => {}
        }
        tables.push((tag, table));
    }
    let mut out = [&b"OTTO"[..], &(tables.len() as u16).to_be_bytes(), &[0; 6]].concat();
    let mut at = out.len() + 16 * tables.len();
    for (tag, table) in &tables {
        out.extend([&tag[..], &[0; 4]].concat());
        out.extend((at as u32).to_be_bytes());
        out.extend((table.len() as u32).to_be_bytes());
        at += table.len().next_multiple_of(4);
    }
    for (_, table) in &tables {
        out.extend(table);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}
