//! Enhanced metafiles: what each record draws, on a device whose units are the picture's.

use super::{bytes, emf, i16s, i32s, left_out, steps};
use crate::{Error, Limits, Metafile};

const RED: i32 = 0xFF;
const BLUE: i32 = 0xFF_0000;
const NULL_BRUSH: i32 = i32::MIN + 5;
const BLACK_BRUSH: i32 = i32::MIN + 4;
const NULL_PEN: i32 = i32::MIN + 8;

type Record = (u32, Vec<u8>);

fn open(records: &[Record]) -> Metafile {
    let file = emf((0, 0), (200, 100), records);
    Metafile::from_bytes(&file, &Limits::default()).expect("a picture")
}

/// What `records` draw, with nothing left out.
fn draw(records: &[Record]) -> Vec<String> {
    let picture = open(records);
    assert_eq!(left_out(&picture), [""; 0]);
    steps(&picture)
}

fn select(handle: i32) -> Record {
    (37, i32s(&[handle]))
}

/// Selects a brush of `color` as object 1.
fn brush(color: i32) -> [Record; 2] {
    [(39, i32s(&[1, 0, color, 0])), select(1)]
}

/// Selects a pen as object 2.
fn pen(style: i32, width: i32, color: i32) -> [Record; 2] {
    [(38, i32s(&[2, style, width, 0, color])), select(2)]
}

/// `records` after others that make and select objects.
fn after(before: &[&[Record]], records: &[Record]) -> Vec<Record> {
    let mut all = before.concat();
    all.extend_from_slice(records);
    all
}

fn poly(kind: u32, points: &[i32]) -> Record {
    let count = i32::try_from(points.len() / 2).expect("few points");
    (kind, bytes().i32(&[0; 4]).i32(&[count]).i32(points).0)
}

#[test]
fn the_frame_gives_the_size_and_the_origin() {
    let file = emf((20, 10), (200, 100), &[(43, i32s(&[20, 10, 120, 60]))]);
    let picture = Metafile::from_bytes(&file, &Limits::default()).expect("a picture");
    assert_eq!((picture.width(), picture.height()), (200.0, 100.0));
    assert_eq!(
        steps(&picture),
        [
            "fill #FFFFFF: M0,0 L100,0 L100,50 L0,50 Z",
            "stroke #000000 1: M0,0 L100,0 L100,50 L0,50 Z"
        ]
    );
}

#[test]
fn shapes_take_the_selected_pen_and_brush() {
    let bars = after(
        &[&[select(BLACK_BRUSH), select(NULL_PEN)]],
        &[(43, i32s(&[10, 0, 14, 50]))],
    );
    assert_eq!(draw(&bars), ["fill #000000: M10,0 L14,0 L14,50 L10,50 Z"]);
    let lines = after(
        &[&pen(0, 4, BLUE), &[select(NULL_BRUSH)]],
        &[(43, i32s(&[0, 0, 10, 10]))],
    );
    assert_eq!(
        draw(&lines),
        ["stroke #0000FF 4: M0,0 L10,0 L10,10 L0,10 Z"]
    );
    // Deleted, an object is gone for the next selection; the one selected stays.
    let gone = after(&[&brush(RED)], &[(40, i32s(&[1])), select(1)]);
    assert_eq!(left_out(&open(&gone)), ["damaged records"]);
}

#[test]
fn polygons_and_lines_in_both_sizes_of_numbers() {
    let triangle = [0, 0, 10, 0, 10, 10];
    let filled = after(&[&brush(RED), &[select(NULL_PEN)]], &[poly(3, &triangle)]);
    assert_eq!(draw(&filled), ["fill #FF0000: M0,0 L10,0 L10,10 Z"]);
    let short = bytes().i32(&[0, 0, 0, 0, 3]).i16(&[0, 0, 10, 0, 10, 10]).0;
    assert_eq!(
        draw(&after(
            &[&brush(RED), &[select(NULL_PEN)]],
            &[(86, short.clone())]
        )),
        ["fill #FF0000: M0,0 L10,0 L10,10 Z"]
    );
    assert_eq!(
        draw(&[poly(4, &triangle)]),
        ["stroke #000000 1: M0,0 L10,0 L10,10"]
    );
    assert_eq!(
        draw(&[(87, short)]),
        ["stroke #000000 1: M0,0 L10,0 L10,10"]
    );
    assert_eq!(
        draw(&[poly(2, &[0, 0, 1, 2, 3, 4, 5, 6])]),
        ["stroke #000000 1: M0,0 C1,2 3,4 5,6"]
    );
}

#[test]
fn several_polygons_are_one_shape_by_the_fill_mode() {
    let two = bytes()
        .i32(&[0, 0, 0, 0, 2, 7, 4, 3])
        .i32(&[0, 0, 9, 0, 9, 9, 0, 9, 2, 2, 4, 2, 4, 4])
        .0;
    let records = after(
        &[&[select(BLACK_BRUSH), select(NULL_PEN)]],
        &[(8, two.clone())],
    );
    assert_eq!(
        draw(&records),
        ["fill #000000: M0,0 L9,0 L9,9 L0,9 Z M2,2 L4,2 L4,4 Z"]
    );
    let winding = after(&[&[(19, i32s(&[2])), select(NULL_PEN)]], &[(8, two)]);
    assert_eq!(
        draw(&winding),
        ["fill #FFFFFF nonzero: M0,0 L9,0 L9,9 L0,9 Z M2,2 L4,2 L4,4 Z"]
    );
}

#[test]
fn lines_go_on_from_the_current_position() {
    let records = [
        (27, i32s(&[5, 5])),
        (54, i32s(&[10, 5])),
        poly(6, &[10, 9, 20, 9]),
        poly(5, &[21, 9, 22, 9, 23, 9]),
        (54, i32s(&[0, 0])),
    ];
    assert_eq!(
        draw(&records),
        [
            "stroke #000000 1: M5,5 L10,5",
            "stroke #000000 1: M10,5 L10,9 L20,9",
            "stroke #000000 1: M20,9 C21,9 22,9 23,9",
            "stroke #000000 1: M23,9 L0,0"
        ]
    );
}

#[test]
fn a_poly_draw_mixes_lines_curves_and_moves() {
    let points = [1, 1, 9, 1, 9, 5, 9, 7, 7, 9, 0, 9, 50, 50, 60, 50];
    let kinds = [6, 2, 4, 4, 5, 2, 6, 2];
    let data = bytes().i32(&[0, 0, 0, 0, 8]).i32(&points).raw(&kinds).0;
    assert_eq!(
        draw(&[(56, data), (54, i32s(&[60, 60]))]),
        [
            "stroke #000000 1: M0,0 M1,1 L9,1 C9,5 9,7 7,9 Z L0,9 M50,50 L60,50",
            "stroke #000000 1: M60,50 L60,60"
        ]
    );
    // A curve of two points, and a kind that does not exist.
    for kinds in [[4, 4], [2, 9]] {
        let data = bytes().i32(&[0, 0, 0, 0, 2, 1, 1, 2, 2]).raw(&kinds).0;
        let picture = open(&[(56, data)]);
        assert_eq!((steps(&picture).len(), left_out(&picture).len()), (0, 1));
    }
}

#[test]
fn ellipses_arcs_and_round_corners() {
    let none = [select(NULL_BRUSH)];
    // A quarter of a circle is the cubic of 0.5523 of its radius.
    assert_eq!(
        draw(&after(&[&none], &[(42, i32s(&[0, 0, 20, 20]))])),
        [
            "stroke #000000 1: M20,10 C20,15.523 15.523,20 10,20 C4.477,20 0,15.523 0,10 \
          C0,4.477 4.477,0 10,0 C15.523,0 20,4.477 20,10 Z"
        ]
    );
    // From the right, against the clock, to the top.
    let quarter = i32s(&[0, 0, 20, 20, 20, 10, 10, 0]);
    let arc = "M20,10 C20,4.477 15.523,0 10,0";
    assert_eq!(
        draw(&[(45, quarter.clone())]),
        [format!("stroke #000000 1: {arc}")]
    );
    let shape = |kind| {
        draw(&after(
            &[&brush(RED), &[select(NULL_PEN)]],
            &[(kind, quarter.clone())],
        ))
    };
    assert_eq!(shape(46), [format!("fill #FF0000: {arc} Z")]);
    assert_eq!(shape(47), [format!("fill #FF0000: {arc} L10,10 Z")]);
    // With the clock it is the other three quarters.
    let clockwise = draw(&[(57, i32s(&[2])), (45, quarter.clone())]);
    assert_eq!(
        clockwise,
        ["stroke #000000 1: M20,10 C20,15.523 15.523,20 10,20 \
                            C4.477,20 0,15.523 0,10 C0,4.477 4.477,0 10,0"]
    );
    // From the current position, which moves to the arc's end.
    assert_eq!(
        draw(&[(55, quarter), (54, i32s(&[0, 0]))]),
        [
            "stroke #000000 1: M0,0 L20,10 C20,4.477 15.523,0 10,0",
            "stroke #000000 1: M10,0 L0,0"
        ]
    );
    let angle = bytes().i32(&[10, 10, 10]).f32(&[0.0, 90.0]).0;
    assert_eq!(
        draw(&[(41, angle)]),
        ["stroke #000000 1: M0,0 L20,10 C20,4.477 15.523,0 10,0"]
    );
    let round = draw(&after(&[&none], &[(44, i32s(&[0, 0, 40, 30, 20, 20]))]));
    assert_eq!(round.len(), 1);
    assert_eq!(round[0].matches('C').count(), 4);
    assert_eq!(round[0].matches('L').count(), 4);
}

#[test]
fn windows_viewports_and_transforms_place_what_is_drawn() {
    let line = || (54, i32s(&[100, 100]));
    // Each axis for itself: 1000 by 1000 units are the picture's 200 by 100.
    let window = [
        (17, i32s(&[8])),
        (10, i32s(&[-100, 0])),
        (9, i32s(&[1000, 1000])),
        (11, i32s(&[200, 100])),
    ];
    assert_eq!(
        draw(&after(&[&window], &[line()])),
        ["stroke #000000 1: M20,0 L40,10"]
    );
    // The same on both axes: the smaller of the two scales.
    let same = after(&[&window, &[(17, i32s(&[7]))]], &[line()]);
    assert_eq!(draw(&same), ["stroke #000000 1: M10,0 L20,10"]);
    // The window twice as wide, by its extent and by a ratio.
    let wider = after(&[&window, &[(32, i32s(&[2, 1, 1, 1]))]], &[line()]);
    assert_eq!(draw(&wider), ["stroke #000000 1: M10,0 L20,10"]);
    // Tenths of a millimetre, a unit each here, growing upwards from the viewport's origin.
    let up = [(17, i32s(&[2])), (12, i32s(&[0, 100])), line()];
    assert_eq!(draw(&up), ["stroke #000000 1: M0,100 L100,0"]);
    // A quarter turn, then moved; a pen of two units keeps its width.
    let turn = bytes().f32(&[0.0, 1.0, -1.0, 0.0, 50.0, 0.0]).0;
    let turned = after(&[&pen(0, 2, 0)], &[(35, turn), (54, i32s(&[30, 0]))]);
    assert_eq!(draw(&turned), ["stroke #000000 2: M50,0 L50,30"]);
    // Twice as large before what is set, and after it.
    let double = |mode: i32| {
        (
            36,
            bytes().f32(&[2.0, 0.0, 0.0, 2.0, 0.0, 0.0]).i32(&[mode]).0,
        )
    };
    let moved = (35, bytes().f32(&[1.0, 0.0, 0.0, 1.0, 10.0, 0.0]).0);
    let place = |mode| draw(&[moved.clone(), double(mode), (54, i32s(&[5, 0]))]);
    assert_eq!(place(1), ["stroke #000000 1: M0,0 L5,0"]);
    assert_eq!(place(2), ["stroke #000000 1: M10,0 L20,0"]);
    assert_eq!(place(3), ["stroke #000000 1: M20,0 L30,0"]);
    assert_eq!(place(4), ["stroke #000000 1: M0,0 L10,0"]);
}

#[test]
fn pens_have_dashes_ends_and_corners() {
    let line = || (54, i32s(&[50, 0]));
    // A pen of one pixel has dashes of its own; a wider one of the same kind has none.
    assert_eq!(
        draw(&after(&[&pen(1, 1, 0)], &[line()])),
        ["stroke #000000 1 [18 6]: M0,0 L50,0"]
    );
    assert_eq!(
        draw(&after(&[&pen(1, 3, 0)], &[line()])),
        ["stroke #000000 3: M0,0 L50,0"]
    );
    // An extended pen: dashes in its widths, flat ends, mitred corners with a limit that
    // Windows writes as a floating-point number.
    let extended = |style: i32, dashes: &[i32]| {
        let count = i32::try_from(dashes.len()).expect("few dashes");
        let pen = bytes()
            .i32(&[2, 0, 0, 0, 0, style, 2, 0, RED, 0, count])
            .i32(dashes)
            .0;
        after(&[&[(95, pen), select(2)]], &[line()])
    };
    let limit = (58, bytes().f32(&[4.0]).0);
    assert_eq!(
        draw(&after(
            &[std::slice::from_ref(&limit)],
            &extended(0x1_2201, &[])
        )),
        ["stroke #FF0000 2 [6 2] flat miter 4: M0,0 L50,0"]
    );
    assert_eq!(
        draw(&extended(0x1_1107, &[5, 3])),
        ["stroke #FF0000 2 [5 3] square bevel: M0,0 L50,0"]
    );
    // More dashes than a pen can have.
    let picture = open(&extended(0x1_0007, &[1; 17]));
    assert_eq!(steps(&picture), ["stroke #000000 1: M0,0 L50,0"]);
    assert_eq!(left_out(&picture), ["damaged records"]);
    // Inside the frame: half the width further in, and the fill up to the frame.
    let inside = after(&[&pen(6, 4, 0)], &[(43, i32s(&[0, 0, 20, 10]))]);
    assert_eq!(
        draw(&inside),
        [
            "fill #FFFFFF: M0,0 L20,0 L20,10 L0,10 Z",
            "stroke #000000 4: M2,2 L18,2 L18,8 L2,8 Z"
        ]
    );
}

#[test]
fn a_path_is_drawn_when_it_is_done() {
    let figure = [
        (59, Vec::new()),
        (27, i32s(&[0, 0])),
        (54, i32s(&[10, 0])),
        (54, i32s(&[10, 10])),
        (61, Vec::new()),
        (60, Vec::new()),
    ];
    let done = |kind| draw(&after(&[&brush(RED), &figure], &[(kind, vec![0; 16])]));
    let path = "M0,0 L10,0 L10,10 Z";
    assert_eq!(done(62), [format!("fill #FF0000: {path}")]);
    assert_eq!(done(64), [format!("stroke #000000 1: {path}")]);
    assert_eq!(
        done(63),
        [
            format!("fill #FF0000: {path}"),
            format!("stroke #000000 1: {path}")
        ]
    );
    assert_eq!(done(68), [""; 0]);
    // As a clip it cuts what follows, until the state from before is back.
    let clipped = after(
        &[&[(33, Vec::new())], &figure, &[(67, i32s(&[5]))]],
        &[(54, i32s(&[99, 9])), (34, i32s(&[-1])), (54, i32s(&[7, 7]))],
    );
    assert_eq!(
        draw(&clipped),
        [
            format!("clip: {path}"),
            "stroke #000000 1: M10,10 L99,9".into(),
            "unclip".into(),
            "stroke #000000 1: M0,0 L7,7".into()
        ]
    );
}

#[test]
fn clips_are_rectangles_regions_and_holes() {
    let line = || (54, i32s(&[50, 0]));
    // Two rectangles, one inside the other, are the smaller.
    let both = [
        (30, i32s(&[0, 0, 40, 40])),
        (30, i32s(&[20, 0, 90, 90])),
        line(),
    ];
    assert_eq!(
        draw(&both),
        [
            "clip nonzero: M20,0 L40,0 L40,40 L20,40 Z",
            "stroke #000000 1: M0,0 L50,0",
            "unclip"
        ]
    );
    // Moved.
    let moved = [both[0].clone(), (26, i32s(&[5, 7])), line()];
    assert_eq!(draw(&moved)[0], "clip nonzero: M5,7 L45,7 L45,47 L5,47 Z");
    // A hole: everything around it, which is well past the picture.
    let hole = [(29, i32s(&[10, 10, 20, 20])), line()];
    assert_eq!(
        draw(&hole)[0],
        "clip: M-200,-100 L400,-100 L400,200 L-200,200 Z M10,10 L20,10 L20,20 L10,20 Z"
    );
    // A region of two boxes, in the device's units, whatever the mapping; and none.
    let region = |mode: i32| {
        let boxes = [0, 0, 5, 5, 10, 0, 15, 5];
        (
            75,
            bytes()
                .i32(&[64, mode, 32, 1, 2, 32, 0, 0, 15, 5])
                .i32(&boxes)
                .0,
        )
    };
    let mapped = [
        (35, bytes().f32(&[2.0, 0.0, 0.0, 2.0, 0.0, 0.0]).0),
        region(5),
        line(),
    ];
    assert_eq!(
        draw(&mapped)[0],
        "clip nonzero: M0,0 L5,0 L5,5 L0,5 Z M10,0 L15,0 L15,5 L10,5 Z"
    );
    let reset = [region(5), (75, i32s(&[0, 5])), line()];
    assert_eq!(draw(&reset), ["stroke #000000 1: M0,0 L50,0"]);
    // Joined with what there is: not drawn that way, and said so.
    let joined = open(&[both[0].clone(), region(2), line()]);
    assert_eq!(steps(&joined), ["stroke #000000 1: M0,0 L50,0"]);
    assert_eq!(left_out(&joined), ["clips joined out of several areas"]);
}

#[test]
fn fills_without_a_bitmap_and_boxes_behind_texts() {
    let blit = |operation: u32, bitmap: u32| {
        let data = bytes()
            .i32(&[0, 0, 0, 0, 10, 20, 30, 40])
            .u32(&[operation])
            .raw(&[0; 40])
            .u32(&[0, bitmap, 0, 0]);
        (76, data.0)
    };
    let area = "M10,20 L40,20 L40,60 L10,60 Z";
    let red = |record| draw(&after(&[&brush(RED)], &[record]));
    assert_eq!(
        red(blit(0x00F0_0021, 0)),
        [format!("fill #FF0000 nonzero: {area}")]
    );
    assert_eq!(
        red(blit(0x0000_0042, 40)),
        [format!("fill #000000 nonzero: {area}")]
    );
    assert_eq!(
        red(blit(0x00FF_0062, 0)),
        [format!("fill #FFFFFF nonzero: {area}")]
    );
    // A region is filled box by box, one without boxes not at all.
    let region = |boxes: &[i32]| {
        let count = i32::try_from(boxes.len() / 4).expect("few boxes");
        let data = bytes()
            .i32(&[0, 0, 0, 0, 32 + 16 * count, 1])
            .i32(&[32, 1, count, 16 * count, 0, 0, 90, 90])
            .i32(boxes);
        (71, data.0)
    };
    assert_eq!(
        red(region(&[10, 20, 40, 60])),
        [format!("fill #FF0000 nonzero: {area}")]
    );
    assert_eq!(red(region(&[])), [""; 0]);
    let copied = open(&[blit(0x00CC_0020, 40)]);
    assert_eq!(
        (steps(&copied).len(), left_out(&copied)),
        (0, vec!["bitmaps".into()])
    );
    // The box behind a text without characters is drawn, and nothing is missing then.
    let text = |count: i32| {
        let data = bytes()
            .i32(&[0, 0, 0, 0, 1])
            .f32(&[1.0, 1.0])
            .i32(&[0, 0, count, 76, 2, 10, 20, 40, 60, 0]);
        [(25, i32s(&[BLUE])), (84, data.0)]
    };
    assert_eq!(draw(&text(0)), [format!("fill #0000FF nonzero: {area}")]);
    assert_eq!(left_out(&open(&text(3))), ["text"]);
}

#[test]
fn what_is_left_out_is_named_once() {
    let plus = |flags: i16| {
        (
            70,
            bytes()
                .i32(&[16, 0x2B46_4D45])
                .i16(&[0x4001, flags])
                .i32(&[28, 16])
                .0,
        )
    };
    let picture = open(&[
        (81, vec![0; 72]),
        (114, vec![0; 100]),
        (118, vec![0; 28]),
        (999, Vec::new()),
        plus(0),
        (43, i32s(&[1])),
    ]);
    assert_eq!(
        left_out(&picture),
        [
            "bitmaps",
            "colour gradients",
            "EMF+ drawing",
            "damaged records",
            "some drawing records"
        ]
    );
    // A picture in both forms is drawn whole from its EMF records.
    assert_eq!(draw(&[plus(1), (54, i32s(&[1, 1]))]).len(), 1);
    // Drawing that inverts what lies under it is drawn over it instead.
    let inverted = open(&[(20, i32s(&[6])), (54, i32s(&[1, 1]))]);
    assert_eq!(steps(&inverted).len(), 1);
    assert_eq!(
        left_out(&inverted),
        ["colours mixed with what lies under them"]
    );
    // The mix that leaves everything as it was draws nothing.
    assert_eq!(draw(&[(20, i32s(&[11])), (54, i32s(&[1, 1]))]), [""; 0]);
    // A hatched brush.
    let hatched = open(&[
        (39, i32s(&[1, 2, 0, 3])),
        select(1),
        (43, i32s(&[0, 0, 9, 9])),
    ]);
    assert_eq!(left_out(&hatched), ["hatched and patterned fills"]);
    assert_eq!(steps(&hatched), ["stroke #000000 1: M0,0 L9,0 L9,9 L0,9 Z"]);
}

#[test]
fn damaged_pictures_are_refused_and_never_panic() {
    let read = |data: &[u8]| Metafile::from_bytes(data, &Limits::default());
    let malformed = |data: &[u8], at: usize| match read(data) {
        Err(Error::Malformed { offset, .. }) => assert_eq!(offset, at),
        other => panic!("{other:?}"),
    };
    malformed(b"", 0);
    malformed(b"\x01\0\0\0", 0);
    let good = emf(
        (0, 0),
        (200, 100),
        &[(43, i32s(&[0, 0, 9, 9])), poly(3, &[0, 0, 1, 1])],
    );
    assert!(read(&good).is_ok());
    // A record that reaches past the end, one shorter than its own header, and half of one.
    let second = 88;
    for size in [1_000_000_u32, 7, 0] {
        let mut data = good.clone();
        data.splice(second + 4..second + 8, size.to_le_bytes());
        malformed(&data, second);
    }
    malformed(&good[..second + 5], second);
    // A frame without a size.
    malformed(&emf((0, 0), (0, 100), &[]), 0);
    // Every byte of the file changed, one at a time.
    for at in 0..good.len() {
        for byte in [0, 1, 0x7F, 0x80, 0xFF] {
            let mut data = good.clone();
            data[at] = byte;
            let _ = read(&data);
        }
    }
    // A count of points past the record's end.
    let mut points = poly(3, &[0, 0, 1, 1]);
    points.1[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(left_out(&open(&[points])), ["damaged records"]);
    let nan = bytes().f32(&[f32::NAN, 0.0, 0.0, 1.0, 0.0, 0.0]).0;
    assert_eq!(left_out(&open(&[(35, nan)])), ["damaged records"]);
}

#[test]
fn limits_bound_paths_and_saved_states() {
    let limited = |limits: Limits, records: &[Record]| {
        let file = emf((0, 0), (200, 100), records);
        match Metafile::from_bytes(&file, &limits) {
            Err(Error::LimitExceeded {
                maximum, offset, ..
            }) => Some((maximum, offset)),
            other => other.map(|_| None).expect("a picture or its limit"),
        }
    };
    let line = || (54, i32s(&[1, 1]));
    let four = Limits::new().with_max_segments(4);
    assert_eq!(limited(four.clone(), &[line(), line()]), None);
    assert_eq!(
        limited(four, &[line(), line(), line()]),
        Some((4, 88 + 2 * 16))
    );
    let one = Limits::new().with_max_saved_states(1);
    let save = || (33, Vec::new());
    let back = (34, i32s(&[-1]));
    assert_eq!(limited(one.clone(), &[save(), back, save()]), None);
    assert_eq!(limited(one, &[save(), save()]), Some((1, 96)));
}

#[test]
fn short_numbers_have_their_own_records() {
    let two = bytes()
        .i32(&[0, 0, 0, 0, 2, 4, 2, 2])
        .raw(&i16s(&[0, 0, 5, 5, 6, 6, 7, 7]))
        .0;
    assert_eq!(
        draw(&[(90, two)]),
        ["stroke #000000 1: M0,0 L5,5 M6,6 L7,7"]
    );
}
