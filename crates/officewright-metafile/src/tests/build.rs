//! Writes small metafiles, and what they draw as text. The tests of `tests/files.rs` use it too.

use super::{FillRule, FontSize, LineCap, LineJoin, Metafile, Outline, Point, Segment, Step, Text};
use officewright_core::Color;

/// Little-endian bytes of the numbers of a record.
#[derive(Clone, Default)]
pub struct Bytes(pub Vec<u8>);

impl Bytes {
    pub fn i32(mut self, numbers: &[i32]) -> Self {
        self.0.extend(numbers.iter().flat_map(|n| n.to_le_bytes()));
        self
    }

    pub fn i16(mut self, numbers: &[i16]) -> Self {
        self.0.extend(numbers.iter().flat_map(|n| n.to_le_bytes()));
        self
    }

    pub fn u32(mut self, numbers: &[u32]) -> Self {
        self.0.extend(numbers.iter().flat_map(|n| n.to_le_bytes()));
        self
    }

    pub fn f32(mut self, numbers: &[f32]) -> Self {
        self.0.extend(numbers.iter().flat_map(|n| n.to_le_bytes()));
        self
    }

    pub fn raw(mut self, bytes: &[u8]) -> Self {
        self.0.extend_from_slice(bytes);
        self
    }
}

pub fn bytes() -> Bytes {
    Bytes::default()
}

/// The numbers of a record, all of 32 bits.
pub fn i32s(numbers: &[i32]) -> Vec<u8> {
    bytes().i32(numbers).0
}

/// The numbers of a record, all of 16 bits.
pub fn i16s(numbers: &[i16]) -> Vec<u8> {
    bytes().i16(numbers).0
}

/// An EMF picture of `size` units, on a device of 10 units a millimetre, whose frame starts
/// at `origin`.
pub fn emf(origin: (i32, i32), size: (i32, i32), records: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let (left, top) = origin;
    let header = bytes()
        .i32(&[left, top, left + size.0 - 1, top + size.1 - 1])
        .i32(&[
            left * 10,
            top * 10,
            (left + size.0) * 10,
            (top + size.1) * 10,
        ])
        .u32(&[0x464D_4520, 0x1_0000, 0, 0, 0, 0, 0, 0])
        .i32(&[1000, 2000, 100, 200])
        .0;
    let mut file = Vec::new();
    let end = (14, vec![0; 12]);
    for (kind, data) in std::iter::once(&(1, header)).chain(records).chain([&end]) {
        let size = u32::try_from(data.len() + 8).expect("a small record");
        file.extend(kind.to_le_bytes());
        file.extend(size.to_le_bytes());
        file.extend(data);
    }
    file
}

/// A WMF picture whose header places it at `frame`: left, top, right and bottom.
pub fn wmf(frame: [i16; 4], inch: i16, records: &[(u16, Vec<u8>)]) -> Vec<u8> {
    bytes()
        .u32(&[0x9AC6_CDD7])
        .i16(&[0])
        .i16(&frame)
        .i16(&[inch, 0, 0, 0])
        .raw(&bare_wmf(records))
        .0
}

/// A WMF picture without the header that places it.
pub fn bare_wmf(records: &[(u16, Vec<u8>)]) -> Vec<u8> {
    let mut file = i16s(&[1, 9, 0x300, 0, 0, 0, 0, 0, 0]);
    for (kind, data) in records.iter().chain([&(0, Vec::new())]) {
        let words = u32::try_from(data.len() / 2 + 3).expect("a small record");
        file.extend(words.to_le_bytes());
        file.extend(kind.to_le_bytes());
        file.extend(data);
    }
    file
}

/// What a picture draws, a line for each step.
pub fn steps(picture: &Metafile) -> Vec<String> {
    picture.steps().iter().map(step).collect()
}

fn step(step: &Step) -> String {
    let rule = |rule: FillRule| {
        if rule == FillRule::NonZero {
            " nonzero"
        } else {
            ""
        }
    };
    match step {
        Step::Fill {
            path,
            rule: how,
            color,
            ..
        } => format!("fill {}{}: {}", hex(*color), rule(*how), outline(path)),
        Step::Stroke { path, pen, .. } => {
            let mut look = format!("stroke {} {}", hex(pen.color), number(pen.width));
            if !pen.dashes.is_empty() {
                let dashes: Vec<_> = pen.dashes.iter().map(|&length| number(length)).collect();
                look += &format!(" [{}]", dashes.join(" "));
            }
            match pen.cap {
                LineCap::Square => look += " square",
                LineCap::Flat => look += " flat",
                _ => {}
            }
            match pen.join {
                LineJoin::Bevel => look += " bevel",
                LineJoin::Miter => look += &format!(" miter {}", number(pen.miter_limit)),
                _ => {}
            }
            format!("{look}: {}", outline(path))
        }
        Step::PushClip {
            path, rule: how, ..
        } => format!("clip{}: {}", rule(*how), outline(path)),
        Step::Text(text) => written(text),
        _ => "unclip".into(),
    }
}

/// A line of text: what differs from an upright one in black, placed by the left end of the
/// top of its line.
fn written(text: &Text) -> String {
    let mut size = String::new();
    if let FontSize::Em(em) = text.size {
        size = format!("em {}", number(em));
    }
    if let FontSize::Line(line) = text.size {
        size = format!("line {}", number(line));
    }
    let at = format!("{},{}", number(text.at.x), number(text.at.y));
    let mut look = format!("text {:?} {size} at {at}", text.text);
    if text.color != Color::BLACK {
        look += &format!(" {}", hex(text.color));
    }
    if let Some(color) = text.background {
        look += &format!(" on {}", hex(color));
    }
    let place = format!("{:?} {:?}", text.align, text.origin);
    if place != "Left Top" {
        look += &format!(" {place}");
    }
    if !text.advances.is_empty() {
        let advances: Vec<_> = text.advances.iter().map(|&by| number(by)).collect();
        look += &format!(" [{}]", advances.join(" "));
    }
    for (name, value, usual) in [
        ("average", text.average_width.unwrap_or_default(), 0.0),
        ("stretch", text.stretch, 1.0),
        ("spacing", text.character_spacing, 0.0),
        ("spaces", text.word_spacing, 0.0),
        ("angle", text.angle, 0.0),
    ] {
        if number(value) != number(usual) {
            look += &format!(" {name} {}", number(value));
        }
    }
    for (name, set) in [
        ("from the right", text.right_to_left),
        ("goes on", text.follows),
    ] {
        if set {
            look += &format!(" {name}");
        }
    }
    look
}

fn hex(color: Color) -> String {
    format!(
        "#{:02X}{:02X}{:02X}",
        color.red(),
        color.green(),
        color.blue()
    )
}

/// A path as an SVG path writes it.
pub fn outline(path: &Outline) -> String {
    let at = |point: &Point| format!("{},{}", number(point.x), number(point.y));
    let parts: Vec<_> = path
        .segments()
        .iter()
        .map(|segment| match segment {
            Segment::Move(to) => format!("M{}", at(to)),
            Segment::Line(to) => format!("L{}", at(to)),
            Segment::Curve(a, b, to) => format!("C{} {} {}", at(a), at(b), at(to)),
            _ => "Z".into(),
        })
        .collect();
    parts.join(" ")
}

/// A number to a thousandth, without needless zeros.
pub fn number(value: f64) -> String {
    let value = (value * 1000.0).round() / 1000.0;
    if value == 0.0 {
        "0".into()
    } else {
        value.to_string()
    }
}

/// What a picture says it leaves out.
pub fn left_out(picture: &Metafile) -> Vec<String> {
    picture.omissions().map(|what| what.to_string()).collect()
}
