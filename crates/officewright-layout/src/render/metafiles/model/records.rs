//! The files of the random pictures.

use super::device::{Op, Own, SIZE, Unit};
use crate::testing::emf;

/// How the records of each shape are told apart in the PDF: by their colour.
pub(super) const GREEN: u8 = 77;
pub(super) const BLUE: u8 = 200;

/// The colour of shape `number` as a COLORREF ([MS-WMF] 2.2.2.8).
fn color(number: u8) -> i32 {
    i32::from_le_bytes([number, GREEN, BLUE, 0])
}

/// The name of the test font.
const FAMILY: &str = "Officewright Test";
/// A pen that draws nothing: a stock object ([MS-EMF] 2.1.31).
const NO_PEN: i32 = i32::MIN | 8;

type Emf = (u32, Vec<i32>);

/// An EMF picture of these records.
pub(super) fn emf_of(ops: &[Op]) -> Vec<u8> {
    let mut shapes = 0;
    // A text has no background, and its point is on the baseline.
    let mut records = vec![(18, vec![1]), (22, vec![24])];
    for op in ops {
        if matches!(
            op,
            Op::Fill(_) | Op::Box(_) | Op::Line(..) | Op::Letter { .. }
        ) {
            shapes += 1;
        }
        emf_record(op, color(shapes), &mut records);
    }
    let records: Vec<(u32, &[i32])> = records.iter().map(|(k, n)| (*k, &n[..])).collect();
    emf(SIZE as i32, SIZE as i32, &records)
}

/// The points of a polygon, a polyline or another shape of that kind, after its bounds.
fn many(points: &[Unit]) -> Vec<i32> {
    let mut data = vec![0, 0, 0, 0, points.len() as i32];
    data.extend(points.iter().flatten());
    data
}

fn emf_record(op: &Op, color: i32, records: &mut Vec<Emf>) {
    let mut add = |kind: u32, numbers: &[i32]| records.push((kind, numbers.to_vec()));
    match op {
        Op::Fill(_) | Op::Box(_) => {
            add(39, &[1, 0, color, 0]);
            add(37, &[1]);
            add(37, &[NO_PEN]);
            match op {
                Op::Fill(points) => add(3, &many(points)),
                Op::Box(corners) => add(43, corners),
                _ => {}
            }
            add(40, &[1]);
        }
        Op::Line(points, width) => {
            add(38, &[2, 0, *width, 0, color]);
            add(37, &[2]);
            add(4, &many(points));
            add(40, &[2]);
        }
        Op::Letter {
            at,
            size,
            advanced,
            own,
        } => {
            let mut font = [0; 24];
            (font[0], font[1], font[5]) = (3, -size, 400);
            for (at, unit) in FAMILY.encode_utf16().enumerate() {
                font[8 + at / 2] |= i32::from(unit) << (16 * (at % 2));
            }
            add(82, &font);
            add(37, &[3]);
            add(24, &[color]);
            let mut text = vec![0, 0, 0, 0, 1 + i32::from(*advanced), 0, 0];
            text.extend([at[0], at[1], 1, 76]);
            let (options, corners) = match own {
                Own::None => (0, [0; 4]),
                Own::Box(corners) => (4, *corners),
                Own::Missing => (0x104, [0; 4]),
            };
            text.push(options);
            text.extend(corners);
            text.extend([0, i32::from(b'A')]);
            add(84, &text);
            add(40, &[3]);
        }
        Op::Intersect(corners) => add(30, corners),
        Op::Exclude(corners) => add(29, corners),
        Op::OffsetClip(by) => add(26, by),
        Op::ClipPath {
            figure,
            winding,
            mode,
        } => {
            add(19, &[1 + i32::from(*winding)]);
            if let Some((first, rest)) = figure.split_first() {
                add(59, &[]);
                add(27, first);
                rest.iter().for_each(|point| add(54, point));
                add(61, &[]);
                add(60, &[]);
            }
            add(67, &[*mode as i32]);
        }
        Op::Region {
            boxes,
            mode,
            header: [size, kind, all],
        } => {
            let count = boxes.len() as i32;
            let mut data = vec![32 + 16 * count, *mode as i32, *size, *kind, count, *all];
            data.extend([0, 0, SIZE as i32, SIZE as i32]);
            data.extend(boxes.iter().flatten());
            add(75, &data);
        }
        Op::NoRegion(mode) => add(75, &[0, *mode as i32]),
        Op::MetaRegion => add(28, &[]),
        Op::Save => add(33, &[]),
        Op::Restore(index) => add(34, &[*index]),
        Op::MapMode(mode) => add(17, &[*mode as i32]),
        Op::WindowExtent(extent) => add(9, extent),
        Op::WindowOrigin(at) => add(10, at),
        Op::ViewportExtent(extent) => add(11, extent),
        Op::ViewportOrigin(at) => add(12, at),
        Op::ScaleViewport(by) => add(31, by),
        Op::ScaleWindow(by) => add(32, by),
        Op::World(matrix) => add(35, &matrix.map(|number| number.to_bits() as i32)),
        Op::Modify(matrix, mode) => {
            let mut data = matrix.map(|number| number.to_bits() as i32).to_vec();
            data.push(*mode as i32);
            add(36, &data);
        }
        Op::Layout(layout) => add(115, &[*layout]),
        Op::Escape(message) => add(105, &[*message, 4, 0]),
        Op::Short(kind) => add(*kind, &[]),
        // There are none of these in an EMF picture.
        Op::OffsetWindow(_) | Op::OffsetViewport(_) => {}
    }
}

/// A WMF picture of these records, with a header that says where it is or without one.
pub(super) fn wmf_of(ops: &[Op], placed: bool) -> Vec<u8> {
    let mut words = Vec::new();
    if placed {
        let size = SIZE as i16;
        words.extend([0x9AC6_CDD7_u32 as i16, (0x9AC6_CDD7_u32 >> 16) as i16]);
        words.extend([0, 0, 0, size, size, 144, 0, 0, 0]);
    }
    words.extend([1, 9, 0x300, 0, 0, 0, 0, 0, 0]);
    // The pen that draws nothing is object 0, so that every other one is object 1.
    let mut records = vec![
        (0x0102, vec![1, 0]),
        (0x012E, vec![24]),
        (0x02FA, vec![5, 0, 0, 0, 0]),
    ];
    let mut shapes = 0;
    for op in ops {
        if matches!(
            op,
            Op::Fill(_) | Op::Box(_) | Op::Line(..) | Op::Letter { .. }
        ) {
            shapes += 1;
        }
        wmf_record(op, color(shapes), &mut records);
    }
    records.push((0, Vec::new()));
    for (kind, numbers) in records {
        words.extend([numbers.len() as i16 + 3, 0, kind as i16]);
        words.extend(numbers);
    }
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

fn wmf_record(op: &Op, color: i32, records: &mut Vec<(u32, Vec<i16>)>) {
    let short = |number: i32| i16::try_from(number).expect("16 bits");
    // The numbers of most records are in the other order.
    let reversed = |numbers: &[i32]| -> Vec<i16> {
        numbers.iter().rev().map(|&number| short(number)).collect()
    };
    let many = |points: &[Unit]| -> Vec<i16> {
        let numbers = points.iter().flatten().map(|&number| short(number));
        [points.len() as i16].into_iter().chain(numbers).collect()
    };
    let (low, high) = (color as i16, (color >> 16) as i16);
    let mut add = |kind: u32, numbers: Vec<i16>| records.push((kind, numbers));
    const SELECT: u32 = 0x012D;
    const DELETE: u32 = 0x01F0;
    match op {
        Op::Fill(_) | Op::Box(_) => {
            add(0x02FC, vec![0, low, high, 0]);
            add(SELECT, vec![1]);
            add(SELECT, vec![0]);
            match op {
                Op::Fill(points) => add(0x0324, many(points)),
                Op::Box(corners) => add(0x041B, reversed(corners)),
                _ => {}
            }
            add(DELETE, vec![1]);
        }
        Op::Line(points, width) => {
            add(0x02FA, vec![0, short(*width), 0, low, high]);
            add(SELECT, vec![1]);
            add(0x0325, many(points));
            add(DELETE, vec![1]);
        }
        Op::Letter { at, size, own, .. } => {
            let mut font = vec![0; 25];
            (font[0], font[4]) = (-short(*size), 400);
            for (at, byte) in FAMILY.bytes().enumerate() {
                font[9 + at / 2] |= i16::from(byte) << (8 * (at % 2));
            }
            add(0x02FB, font);
            add(SELECT, vec![1]);
            add(0x0209, vec![low, high]);
            let mut text = vec![short(at[1]), short(at[0]), 1];
            if let Own::Box(corners) = own {
                text.push(4);
                text.extend(corners.map(short));
            } else {
                text.push(0);
            }
            text.push(i16::from(b'A'));
            add(0x0A32, text);
            add(DELETE, vec![1]);
        }
        Op::Intersect(corners) => add(0x0416, reversed(corners)),
        Op::Exclude(corners) => add(0x0415, reversed(corners)),
        Op::OffsetClip(by) => add(0x0220, reversed(by)),
        Op::Region { boxes, .. } => {
            // A region of one box, as object 1 ([MS-WMF] 2.2.1.5).
            let [left, top, right, bottom] = boxes[0].map(short);
            let mut region = vec![0, 6, 0, 0, 28, 1, 2, left, top, right, bottom];
            region.extend([2, top, bottom, left, right, 2]);
            add(0x06FF, region);
            add(0x012C, vec![1]);
            add(DELETE, vec![1]);
        }
        Op::NoRegion(_) => add(0x012C, vec![0]),
        Op::Save => add(0x001E, Vec::new()),
        Op::Restore(index) => add(0x0127, vec![short(*index)]),
        Op::MapMode(mode) => add(0x0103, vec![*mode as i16]),
        Op::WindowOrigin(at) => add(0x020B, reversed(at)),
        Op::WindowExtent(extent) => add(0x020C, reversed(extent)),
        Op::ViewportOrigin(at) => add(0x020D, reversed(at)),
        Op::ViewportExtent(extent) => add(0x020E, reversed(extent)),
        Op::OffsetWindow(by) => add(0x020F, reversed(by)),
        Op::OffsetViewport(by) => add(0x0211, reversed(by)),
        Op::ScaleWindow(by) => add(0x0410, reversed(by)),
        Op::ScaleViewport(by) => add(0x0412, reversed(by)),
        Op::Layout(layout) => add(0x0149, vec![short(*layout), 0]),
        Op::Escape(message) => add(0x0626, vec![short(*message), 2, 0]),
        Op::Short(kind) => add(*kind, Vec::new()),
        // There are none of these in a WMF picture.
        Op::ClipPath { .. } | Op::MetaRegion | Op::World(_) | Op::Modify(..) => {}
    }
}
