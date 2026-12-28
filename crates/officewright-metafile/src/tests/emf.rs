//! Enhanced metafiles: what each record draws, on a device whose units are the picture's.

use super::{bytes, emf, i16s, i32s, left_out, steps};
use crate::{Error, Limits, Metafile, Step};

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
            "stroke #000000 1: M1,1 L9,1 C9,5 9,7 7,9 Z M1,1 L0,9 M50,50 L60,50",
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
    let same = after(&[&[(17, i32s(&[7]))], &window[1..]], &[line()]);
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
        [
            "stroke #FFFFFF 1: M0,0 L50,0",
            "stroke #000000 1 [18 6]: M0,0 L50,0"
        ]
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
    assert_eq!(left_out(&joined), ["clips that are not followed"]);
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
    let data = bytes()
        .i32(&[0, 0, 0, 0, 1])
        .f32(&[1.0, 1.0])
        .i32(&[0, 0, 0, 76, 2, 10, 20, 40, 60, 0]);
    assert_eq!(
        draw(&[(25, i32s(&[BLUE])), (84, data.0)]),
        [format!("fill #0000FF nonzero: {area}")]
    );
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
    let default = Limits::default();
    assert_eq!(
        (default.max_segments(), default.max_saved_states()),
        (2_097_152, 1024)
    );
}

#[test]
fn holes_are_cut_out_together_and_do_not_overlap() {
    let line = || (54, i32s(&[50, 0]));
    let hole =
        |left: i32, top: i32, right: i32, bottom: i32| (29, i32s(&[left, top, right, bottom]));
    let around = "clip: M-200,-100 L400,-100 L400,200 L-200,200 Z";
    // The second only by what the first leaves of it, the third not at all; a rectangle to
    // draw in between them stays a clip of its own.
    let records = [
        hole(10, 10, 30, 30),
        (30, i32s(&[0, 0, 90, 90])),
        hole(20, 20, 40, 25),
        hole(12, 12, 28, 28),
        line(),
    ];
    assert_eq!(
        draw(&records)[..2],
        [
            format!("{around} M10,10 L30,10 L30,30 L10,30 Z M30,20 L40,20 L40,25 L30,25 Z"),
            "clip nonzero: M0,0 L90,0 L90,90 L0,90 Z".into(),
        ]
    );
    // One around another: what is above, left, right and below.
    let records = [hole(20, 20, 30, 30), hole(10, 10, 40, 40), line()];
    assert_eq!(
        draw(&records)[0],
        format!(
            "{around} M20,20 L30,20 L30,30 L20,30 Z M10,10 L40,10 L40,20 L10,20 Z \
             M10,20 L20,20 L20,30 L10,30 Z M30,20 L40,20 L40,30 L30,30 Z \
             M10,30 L40,30 L40,40 L10,40 Z"
        )
    );
    // What was drawn before keeps its holes, and so does a saved state.
    let records = [
        hole(0, 0, 1, 1),
        line(),
        (33, Vec::new()),
        hole(2, 2, 3, 3),
        (30, i32s(&[0, 0, 60, 60])),
        (26, i32s(&[5, 7])),
        line(),
        (34, i32s(&[-1])),
        line(),
    ];
    let first = format!("{around} M0,0 L1,0 L1,1 L0,1 Z");
    let clips: Vec<_> = draw(&records)
        .into_iter()
        .filter(|step| step.starts_with("clip"))
        .collect();
    let both = format!("{around} M5,7 L6,7 L6,8 L5,8 Z M7,9 L8,9 L8,10 L7,10 Z");
    let inside = "clip nonzero: M5,7 L65,7 L65,67 L5,67 Z".into();
    assert_eq!(clips, [first.clone(), both, inside, first]);
    // Hundreds, as those of the lines of a text around a picture: 256 in a clip.
    let row = |y: i32| hole(10, y, 20 + y % 7, y + 1);
    for (rows, clips) in [(256, 1), (257, 2), (600, 3)] {
        let mut records: Vec<_> = (0..rows).map(row).collect();
        records.push(line());
        let picture = open(&records);
        assert_eq!(left_out(&picture), [""; 0]);
        assert_eq!(picture.steps().len(), 2 * clips + 1, "{rows}");
    }
}

#[test]
fn more_clips_than_can_hold_are_not_followed_and_named() {
    let figure = [
        (59, Vec::new()),
        (27, i32s(&[0, 0])),
        (54, i32s(&[50, 0])),
        (54, i32s(&[0, 50])),
        (61, Vec::new()),
        (60, Vec::new()),
        (67, i32s(&[1])),
    ];
    for (count, left) in [(64, vec![]), (65, vec!["clips that are not followed"])] {
        let mut records: Vec<_> = figure.iter().cloned().cycle().take(7 * count).collect();
        records.push((54, i32s(&[9, 9])));
        let picture = open(&records);
        assert_eq!(picture.steps().len(), 2 * 64 + 1);
        assert_eq!(left_out(&picture), left);
    }
}

#[test]
fn a_size_in_micrometres_is_read_only_where_the_header_has_one() {
    // A device of 1,000 by 2,000 units, 100 by 200 mm large, or by the micrometres twice as
    // large; a frame of 20 by 10 mm.
    let file = |more: &[u32], description: u32, pixel_format: u32| {
        let mut data = emf((0, 0), (200, 100), &[]);
        let header: Vec<u8> = more.iter().flat_map(|n| n.to_le_bytes()).collect();
        data.splice(88..88, header);
        let size = u32::try_from(88 + more.len() * 4).expect("a small header");
        data[4..8].copy_from_slice(&size.to_le_bytes());
        data[64..68].copy_from_slice(&description.to_le_bytes());
        if pixel_format > 0 {
            data[92..96].copy_from_slice(&pixel_format.to_le_bytes());
        }
        let picture = Metafile::from_bytes(&data, &Limits::default()).expect("a picture");
        (picture.width(), picture.height())
    };
    let more = [0, 0, 0, 200_000, 400_000];
    assert_eq!(file(&more, 0, 0), (100.0, 50.0));
    assert_eq!(
        file(&[more.as_slice(), &[65]].concat(), 108, 0),
        (100.0, 50.0)
    );
    // The description or the pixel format stands where the numbers would be.
    assert_eq!(file(&more, 88, 0), (200.0, 100.0));
    assert_eq!(file(&more, 100, 0), (200.0, 100.0));
    assert_eq!(file(&more, 0, 100), (200.0, 100.0));
    assert_eq!(file(&more[..3], 0, 0), (200.0, 100.0));
    assert_eq!(file(&[0, 0, 0, 0, 400_000], 0, 0), (200.0, 100.0));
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

/// A red pen as object 2, `width` wide with dashes of its own, selected.
fn styled(width: i32, dashes: &[i32]) -> [Record; 2] {
    let count = i32::try_from(dashes.len()).expect("few dashes");
    let pen = bytes()
        .i32(&[2, 0, 0, 0, 0, 0x1_0007, width, 0, RED, 0, count])
        .i32(dashes);
    [(95, pen.0), select(2)]
}

/// Sets the transform (kind 35), or changes it as the last number says (kind 36).
fn world(kind: u32, numbers: [f32; 6], mode: &[i32]) -> Record {
    (kind, bytes().f32(&numbers).i32(mode).0)
}

const DOUBLE: [f32; 6] = [2.0, 0.0, 0.0, 2.0, 0.0, 0.0];

#[test]
fn windows_has_pens_and_brushes_of_its_own() {
    let own = after(&[&brush(RED), &pen(0, 3, BLUE)], &[]);
    let box_with = |handle: i32| {
        let shape = [select(i32::MIN + handle), (43, i32s(&[0, 0, 9, 9]))];
        let drawn = draw(&after(&[&own], &shape));
        let looks: Vec<_> = drawn
            .iter()
            .map(|step| step.split(": ").next().expect("a look").to_owned())
            .collect();
        looks.join(", ")
    };
    for (handle, fill) in [
        (0, "#FFFFFF"),
        (1, "#C0C0C0"),
        (2, "#808080"),
        (3, "#404040"),
        (4, "#000000"),
        (18, "#FFFFFF"),
    ] {
        assert_eq!(
            box_with(handle),
            format!("fill {fill}, stroke #0000FF 3"),
            "{handle}"
        );
    }
    assert_eq!(box_with(5), "stroke #0000FF 3");
    for (handle, line) in [(6, "#FFFFFF"), (7, "#000000"), (19, "#000000")] {
        assert_eq!(
            box_with(handle),
            format!("fill #FF0000, stroke {line} 1"),
            "{handle}"
        );
    }
    assert_eq!(box_with(8), "fill #FF0000");
    // A font of Windows changes neither.
    assert_eq!(box_with(13), "fill #FF0000, stroke #0000FF 3");
}

#[test]
fn records_that_change_nothing_leave_nothing_out() {
    let settings = [13, 16, 21, 23, 48, 65, 98, 100, 101, 119, 121];
    let ranges = [50..=52, 104..=106, 109..=113];
    for kind in settings.into_iter().chain(ranges.into_iter().flatten()) {
        assert_eq!(left_out(&open(&[(kind, Vec::new())])), [""; 0], "{kind}");
    }
    // Palettes and colour spaces are objects, which can be selected.
    for kind in [49, 99, 122] {
        assert_eq!(
            left_out(&open(&[(kind, i32s(&[3])), select(3)])),
            [""; 0],
            "{kind}"
        );
    }
}

#[test]
fn each_record_that_is_not_drawn_is_named() {
    for (name, kinds) in [
        ("bitmaps", &[79, 80, 81, 114, 116][..]),
        ("colours mixed with what lies under them", &[73]),
        ("some drawing records", &[53, 66, 72, 102, 103]),
    ] {
        for &kind in kinds {
            assert_eq!(left_out(&open(&[(kind, vec![0; 100])])), [name], "{kind}");
        }
    }
    // Brushes made of a bitmap.
    for kind in [93, 94] {
        let filled = [
            (kind, i32s(&[3])),
            select(3),
            select(NULL_PEN),
            (43, i32s(&[0, 0, 9, 9])),
        ];
        let picture = open(&filled);
        assert_eq!(left_out(&picture), ["hatched and patterned fills"]);
        assert_eq!(steps(&picture), [""; 0]);
    }
    // A layout from right to left; the other flags turn nothing around.
    assert_eq!(
        left_out(&open(&[(115, i32s(&[1]))])),
        ["some drawing records"]
    );
    assert_eq!(left_out(&open(&[(115, i32s(&[2]))])), [""; 0]);
}

#[test]
fn every_kind_of_polygon_and_line_is_drawn() {
    let figures = [0, 0, 5, 5, 6, 6, 7, 7];
    let lines = ["stroke #000000 1: M0,0 L5,5 M6,6 L7,7"];
    let long = bytes().i32(&[0, 0, 0, 0, 2, 4, 2, 2]);
    assert_eq!(draw(&[(7, long.clone().i32(&figures).0)]), lines);
    let short = long.i16(&figures.map(|n| i16::try_from(n).expect("a small number")));
    assert_eq!(draw(&[(90, short.clone().0)]), lines);
    assert_eq!(
        draw(&[select(NULL_PEN), (91, short.0)]),
        ["fill #FFFFFF: M0,0 L5,5 Z M6,6 L7,7 Z"]
    );
    let three = bytes().i32(&[0, 0, 0, 0, 3]).i16(&[1, 2, 3, 4, 5, 6]).0;
    assert_eq!(
        draw(&[(88, three.clone())]),
        ["stroke #000000 1: M0,0 C1,2 3,4 5,6"]
    );
    assert_eq!(
        draw(&[(89, three)]),
        ["stroke #000000 1: M0,0 L1,2 L3,4 L5,6"]
    );
    assert_eq!(
        draw(&[(15, i32s(&[5, 7, RED]))]),
        ["fill #FF0000 nonzero: M5,7 L6,7 L6,8 L5,8 Z"]
    );
}

#[test]
fn round_corners_are_quarters_of_an_ellipse() {
    let round = |corner: [i32; 2]| {
        let [across, down] = corner;
        let shape = (44, i32s(&[0, 0, 40, 30, across, down]));
        draw(&[select(NULL_BRUSH), shape])
    };
    assert_eq!(
        round([20, 10]),
        [
            "stroke #000000 1: M10,0 L30,0 C35.523,0 40,2.239 40,5 L40,25 C40,27.761 35.523,30 \
          30,30 L10,30 C4.477,30 0,27.761 0,25 L0,5 C0,2.239 4.477,0 10,0 Z"
        ]
    );
    // Corners larger than the box are as large as it.
    assert_eq!(
        round([100, 200]),
        [
            "stroke #000000 1: M20,0 L20,0 C31.046,0 40,6.716 40,15 L40,15 C40,23.284 31.046,30 \
          20,30 L20,30 C8.954,30 0,23.284 0,15 L0,15 C0,6.716 8.954,0 20,0 Z"
        ]
    );
    // Corners without a width or without a height are none.
    for corner in [[0, 10], [20, 0]] {
        assert_eq!(
            round(corner),
            ["stroke #000000 1: M0,0 L40,0 L40,30 L0,30 Z"]
        );
    }
}

#[test]
fn an_arc_starts_and_ends_on_the_rays_through_its_points() {
    // With the clock from the ray to the lower right corner of the box to that to the lower
    // left one, which cut the ellipse at 45 degrees of its own.
    let clockwise = (57, i32s(&[2]));
    let arc = (45, i32s(&[0, 0, 40, 20, 40, 20, 0, 20]));
    assert_eq!(
        draw(&[clockwise, arc]),
        ["stroke #000000 1: M34.142,17.071 C26.332,20.976 13.668,20.976 5.858,17.071"]
    );
    // In a box without a width or a height there is none.
    for flat in [[5, 5, 5, 20], [5, 5, 20, 5]] {
        let arc = bytes().i32(&flat).i32(&[40, 20, 0, 20]).0;
        assert_eq!(draw(&[(45, arc)]), [""; 0]);
    }
}

#[test]
fn mapping_modes_have_units_of_their_own() {
    // On a device of 10 units a millimetre.
    let far = |mode: i32| draw(&[(17, i32s(&[mode])), (54, i32s(&[100, -100]))]);
    for (mode, end) in [
        (1, "100,-100"),
        (2, "100,100"),
        (3, "10,10"),
        (4, "254,254"),
        (5, "25.4,25.4"),
        (6, "17.639,17.639"),
    ] {
        assert_eq!(far(mode), [format!("stroke #000000 1: M0,0 L{end}")]);
    }
    assert_eq!(left_out(&open(&[(17, i32s(&[9]))])), ["damaged records"]);
    // The extents of the window and of the viewport by a ratio for each axis.
    let mapped = [
        (17, i32s(&[8])),
        (10, i32s(&[-100, 0])),
        (9, i32s(&[1000, 1000])),
        (11, i32s(&[200, 100])),
    ];
    let scaled = |kind, ratio: [i32; 4]| {
        let line = (54, i32s(&[100, 100]));
        draw(&after(&[&mapped], &[(kind, i32s(&ratio)), line]))
    };
    assert_eq!(scaled(32, [1, 2, 1, 4]), ["stroke #000000 1: M40,0 L80,40"]);
    assert_eq!(scaled(31, [3, 2, 3, 2]), ["stroke #000000 1: M30,0 L60,15"]);
    for ratio in [[1, 0, 1, 1], [1, 1, 1, 0]] {
        assert_eq!(left_out(&open(&[(32, i32s(&ratio))])), ["damaged records"]);
    }
}

/// tdf133448 of LibreOffice's documents sets the window alone.
#[test]
fn a_mapping_mode_comes_with_extents() {
    // On a device of 1000 by 2000 units, 10 to a millimetre.
    let mode = |mode: i32| (17, i32s(&[mode]));
    let window = |x: i32, y: i32| (9, i32s(&[x, y]));
    let far = |records: &[Record]| draw(&after(&[records], &[(54, i32s(&[100, -100]))]));
    let ends = |end: &str| [format!("stroke #000000 1: M0,0 L{end}")];
    // The same units on both axes: tenths of a millimetre upwards, and the viewport is that
    // of the device until a record sets it.
    assert_eq!(far(&[mode(7)]), ends("100,100"));
    assert_eq!(far(&[mode(7), window(4000, 4000)]), ends("25,25"));
    assert_eq!(far(&[mode(7), window(1000, 8000)]), ends("25,25"));
    let viewport = (11, i32s(&[1000, 1000]));
    assert_eq!(far(&[mode(7), viewport.clone()]), ends("50,-50"));
    // The viewport is adjusted to the window at once, and what is set after it starts from there:
    // 1000 by 1000 for a window of 1000 by 2000 is 500 by 1000.
    let late = [mode(7), viewport.clone(), window(4000, 4000)];
    assert_eq!(far(&late), ends("12.5,-12.5"));
    assert_eq!(far(&[&late[..2], &[mode(8)]].concat()), ends("50,-50"));
    let scaled = [&late[..2], &[(31, i32s(&[4, 1, 1, 1]))]].concat();
    assert_eq!(far(&scaled), ends("50,-50"));
    let ordered = [mode(7), window(4000, 4000), viewport.clone()];
    assert_eq!(far(&ordered), ends("25,-25"));
    // Each axis for itself: what the mode before had, and what is set since.
    assert_eq!(far(&[mode(3), mode(8)]), ends("10,10"));
    assert_eq!(far(&[mode(3), mode(1), mode(8)]), ends("100,-100"));
    assert_eq!(far(&[mode(3), mode(8), window(2000, 2000)]), ends("50,100"));
    let left = [mode(8), window(50, 20), mode(7)];
    assert_eq!(far(&left), ends("100,100"));
    // A mode of fixed units takes no extents, then or later.
    let ignored = [
        window(10, 10),
        (11, i32s(&[50, 50])),
        (31, i32s(&[3, 1, 3, 1])),
        (32, i32s(&[1, 2, 1, 2])),
    ];
    assert_eq!(far(&ignored), ends("100,-100"));
    assert_eq!(far(&after(&[&ignored], &[mode(8)])), ends("100,-100"));
    assert_eq!(far(&after(&[&[mode(2)], &ignored], &[])), ends("100,100"));
    assert_eq!(
        far(&after(&[&[mode(2)], &ignored], &[mode(8)])),
        ends("100,100")
    );
}

#[test]
fn transforms_are_applied_one_after_the_other() {
    let line = || (54, i32s(&[10, 20]));
    let first = world(35, [1.0, 2.0, 3.0, 4.0, 5.0, 6.0], &[]);
    let change = |mode| world(36, [2.0, 1.0, -1.0, 1.0, 10.0, 20.0], &[mode]);
    let drawn = |mode| draw(&[first.clone(), change(mode), line()]);
    assert_eq!(
        draw(&[first.clone(), line()]),
        ["stroke #000000 1: M5,6 L75,106"]
    );
    assert_eq!(drawn(2), ["stroke #000000 1: M75,106 L165,226"]);
    assert_eq!(drawn(3), ["stroke #000000 1: M14,31 L54,201"]);
    // A pen is as wide as the root of the area a unit square becomes: 3 here.
    let skewed = world(35, [2.0, 1.0, 1.0, 2.0, 0.0, 0.0], &[]);
    assert_eq!(
        draw(&after(&[&pen(0, 2, RED)], &[skewed, (54, i32s(&[10, 0]))])),
        ["stroke #FF0000 3.464: M0,0 L20,10"]
    );
}

#[test]
fn dashes_of_a_pen_s_own_grow_with_the_picture() {
    let line = |pen: &[Record]| {
        let double = world(35, DOUBLE, &[]);
        draw(&after(&[pen], &[double, (54, i32s(&[50, 0]))]))
    };
    assert_eq!(
        line(&styled(2, &[5, 3])),
        ["stroke #FF0000 4 [10 6]: M0,0 L100,0"]
    );
    // Those of a pen of one pixel are pixels.
    assert_eq!(
        line(&styled(0, &[5, 3])),
        ["stroke #FF0000 1 [5 3]: M0,0 L100,0"]
    );
    assert_eq!(line(&styled(2, &[0, 0])), ["stroke #FF0000 4: M0,0 L100,0"]);
    let most = format!("stroke #FF0000 4 [{}]: M0,0 L100,0", ["2"; 16].join(" "));
    assert_eq!(line(&styled(2, &[1; 16])), [most]);
    // Every other pixel.
    assert_eq!(
        line(&pen(8, 0, 0))[1],
        "stroke #000000 1 [1 1]: M0,0 L100,0"
    );
}

#[test]
fn a_pen_inside_the_frame_stays_in_it() {
    // One wider than the box draws at its middle.
    let shape = (43, i32s(&[0, 0, 20, 10]));
    let wide = after(
        &[&pen(6, 40, 0), &[select(NULL_BRUSH)]],
        std::slice::from_ref(&shape),
    );
    assert_eq!(
        draw(&wide),
        ["stroke #000000 40: M10,5 L10,5 L10,5 L10,5 Z"]
    );
    // In a path there is only the box. What is drawn once the path is done is no part of it.
    let path = after(
        &[&pen(6, 4, 0)],
        &[
            (59, Vec::new()),
            shape,
            (60, Vec::new()),
            (54, i32s(&[7, 0])),
            (64, vec![0; 16]),
        ],
    );
    assert_eq!(
        draw(&path),
        [
            "stroke #000000 4: M0,0 L7,0",
            "stroke #000000 4: M0,0 L20,0 L20,10 L0,10 Z"
        ]
    );
}

#[test]
fn a_saved_state_comes_back_by_its_number() {
    let at = |place: i32| (27, i32s(&[place, place]));
    let start = |index: i32| {
        let saved = [at(5), (33, Vec::new()), at(6), (33, Vec::new()), at(7)];
        let line = [(34, i32s(&[index])), (54, i32s(&[9, 9]))];
        draw(&after(&[&saved], &line))
    };
    for (index, place) in [(1, 5), (2, 6), (-1, 6), (-2, 5), (0, 7), (3, 7), (-3, 7)] {
        let drawn = format!("stroke #000000 1: M{place},{place} L9,9");
        assert_eq!(start(index), [drawn], "{index}");
    }
}

#[test]
fn mixes_that_ignore_what_lies_under_them() {
    let mixed = |mix: i32| {
        let line = [(20, i32s(&[mix])), (54, i32s(&[9, 0]))];
        draw(&after(&[&pen(0, 1, RED)], &line))
    };
    for (mix, color) in [(1, "#000000"), (13, "#FF0000"), (16, "#FFFFFF")] {
        assert_eq!(mixed(mix), [format!("stroke {color} 1: M0,0 L9,0")]);
    }
}

#[test]
fn clips_are_cut_and_moved_wherever_they_are() {
    let line = || (54, i32s(&[50, 0]));
    let clip = |rect: [i32; 4]| (30, i32s(&rect));
    let first = |records: &[Record]| {
        let drawn = draw(&after(&[records], &[line()]));
        let clips: Vec<_> = drawn
            .into_iter()
            .take_while(|step| step.starts_with("clip"))
            .collect();
        clips
    };
    assert_eq!(
        first(&[clip([0, 0, 40, 40]), clip([20, 10, 90, 90])]),
        ["clip nonzero: M20,10 L40,10 L40,40 L20,40 Z"]
    );
    // Moved by a distance, wherever the origin is, and then cut by a larger one.
    let moved = [
        (12, i32s(&[20, 10])),
        clip([0, 0, 40, 40]),
        (26, i32s(&[5, 7])),
        clip([-100, -100, 180, 180]),
    ];
    assert_eq!(
        first(&moved),
        ["clip nonzero: M25,17 L65,17 L65,57 L25,57 Z"]
    );
    // Turned by a quarter, rectangles are cut as rectangles still.
    let turned = [
        world(35, [0.0, 1.0, -1.0, 0.0, 50.0, 0.0], &[]),
        clip([0, 0, 40, 40]),
        clip([10, 0, 90, 90]),
    ];
    assert_eq!(
        first(&turned),
        ["clip nonzero: M10,10 L50,10 L50,40 L10,40 Z"]
    );
    // Skewed they are none.
    for (skew, area) in [
        ([1.0, 0.0, 1.0, 1.0], "M0,0 L10,0 L20,10 L10,10 Z"),
        ([1.0, 1.0, 0.0, 1.0], "M0,0 L10,10 L10,20 L0,10 Z"),
        ([0.0, 1.0, -1.0, 1.0], "M0,0 L0,10 L-10,20 L-10,10 Z"),
        ([1.0, 1.0, -1.0, 0.0], "M0,0 L10,10 L0,10 L-10,0 Z"),
    ] {
        let [m11, m12, m21, m22] = skew;
        let skewed = [
            world(35, [m11, m12, m21, m22, 0.0, 0.0], &[]),
            clip([0, 0, 10, 10]),
        ];
        assert_eq!(first(&skewed), [format!("clip nonzero: {area}")]);
    }
}

#[test]
fn regions_are_in_units_of_the_device_not_of_the_frame() {
    let region = |before: &[i32]| {
        let boxes = [20, 10, 30, 25];
        bytes()
            .i32(before)
            .i32(&[32, 1, 1, 16, 20, 10, 30, 25])
            .i32(&boxes)
            .0
    };
    let area = "M0,0 L10,0 L10,15 L0,15 Z";
    let framed = |records: &[Record]| {
        let file = emf((20, 10), (200, 100), records);
        steps(&Metafile::from_bytes(&file, &Limits::default()).expect("a picture"))
    };
    let painted = [select(BLACK_BRUSH), (74, region(&[0, 0, 0, 0, 48]))];
    assert_eq!(framed(&painted), [format!("fill #000000 nonzero: {area}")]);
    let clipped = [(75, region(&[48, 5])), (54, i32s(&[30, 10]))];
    assert_eq!(framed(&clipped)[0], format!("clip nonzero: {area}"));
}

#[test]
fn operations_that_need_no_bitmap_are_drawn_without_it() {
    let blit = |operation: u32, bitmap: u32| {
        let data = bytes()
            .i32(&[0, 0, 0, 0, 10, 20, 30, 40])
            .u32(&[operation])
            .raw(&[0; 40])
            .u32(&[0, bitmap, 0, 0]);
        after(&[&brush(RED)], &[(76, data.0)])
    };
    let area = "M10,20 L40,20 L40,60 L10,60 Z";
    for (operation, color) in [
        (0x0000_0042, "#000000"),
        (0x00F0_0021, "#FF0000"),
        (0x00FF_0062, "#FFFFFF"),
    ] {
        for bitmap in [0, 40] {
            let filled = [format!("fill {color} nonzero: {area}")];
            assert_eq!(draw(&blit(operation, bitmap)), filled, "{operation:X}");
        }
    }
    // One leaves everything as it was, one inverts it.
    assert_eq!(draw(&blit(0x00AA_0029, 40)), [""; 0]);
    assert_eq!(
        left_out(&open(&blit(0x005A_0049, 0))),
        ["colours mixed with what lies under them"]
    );
}

#[test]
fn a_text_has_a_box_only_when_it_says_so() {
    let text = |kind: u32, options: i32| {
        let data = bytes()
            .i32(&[0, 0, 0, 0, 1])
            .f32(&[1.0, 1.0])
            .i32(&[0, 0, 1, 76, options, 10, 20, 40, 60, 0])
            .i16(&[0x41]);
        draw(&[(18, i32s(&[1])), (kind, data.0)])
    };
    let area = "M10,20 L40,20 L40,60 L10,60 Z";
    let letter = "text \"A\" line 16 at 0,0";
    for kind in [83, 84] {
        let filled = format!("fill #FFFFFF nonzero: {area}");
        assert_eq!(text(kind, 2), [filled, letter.into()]);
        // Cut to the box, which is not filled.
        assert_eq!(
            text(kind, 5),
            [
                format!("clip nonzero: {area}"),
                letter.into(),
                "unclip".into()
            ]
        );
    }
}

#[test]
fn drawing_too_large_for_numbers_is_left_out() {
    let grown = |by: [f32; 2]| {
        let [across, down] = by;
        vec![world(36, [across, 0.0, 0.0, down, 0.0, 0.0], &[3]); 8]
    };
    let refused = |records: &[Record]| {
        let picture = open(records);
        assert_eq!(steps(&picture), [""; 0]);
        assert_eq!(left_out(&picture), ["damaged records"]);
    };
    // A unit across is 1e304, so that 100,000 of them are more than a number holds.
    let wide = grown([1e38, 1.0]);
    refused(&after(&[&wide], &[poly(4, &[0, 0, 100_000, 1])]));
    for far in 1..4 {
        let mut points = [0, 0, 1, 1, 1, 1, 1, 1];
        points[2 * far] = 100_000;
        refused(&after(&[&wide], &[poly(2, &points)]));
    }
    // The line fits, its width does not.
    let both = grown([1e38, 1e38]);
    refused(&after(&[&pen(0, 2, 0), &both], &[(54, i32s(&[1, 0]))]));
}

#[test]
fn the_header_says_how_large_the_device_is() {
    let good = emf((0, 0), (200, 100), &[]);
    let size = |data: &[u8]| {
        Metafile::from_bytes(data, &Limits::default())
            .map(|picture| (picture.width(), picture.height()))
            .map_err(|error| error.to_string())
    };
    assert_eq!(size(&good), Ok((200.0, 100.0)));
    // A longer header gives the size in micrometres too, which counts when it is one.
    let micrometres = |across: i32, down: i32| {
        let mut data = good.clone();
        data[4] = 108;
        data.splice(88..88, i32s(&[0, 0, 0, across, down]));
        size(&data)
    };
    assert_eq!(micrometres(50_000, 400_000), Ok((400.0, 50.0)));
    assert_eq!(micrometres(0, 400_000), Ok((200.0, 100.0)));
    assert_eq!(micrometres(50_000, 0), Ok((200.0, 100.0)));
    // Without pixels or millimetres, across or down.
    let refused = |message: &str| Err(format!("metafile: {message} at byte 0"));
    for at in [72, 76, 80, 84] {
        let mut data = good.clone();
        data[at..at + 4].fill(0);
        assert_eq!(size(&data), refused("a damaged EMF header"), "{at}");
    }
    assert_eq!(
        size(&emf((0, 0), (200, 0), &[])),
        refused("an EMF picture without a size")
    );
    let mut unsigned = good;
    unsigned[40] = 0;
    assert_eq!(size(&unsigned), refused("neither an EMF nor a WMF header"));
}

/// A path between BeginPath and EndPath, used by the record `end`.
fn path(records: &[Record], end: Record) -> Vec<Record> {
    let mut all = vec![(59, Vec::new())];
    all.extend_from_slice(records);
    all.extend([(60, Vec::new()), end]);
    all
}

fn go(x: i32, y: i32) -> Record {
    (27, i32s(&[x, y]))
}

fn line_to(x: i32, y: i32) -> Record {
    (54, i32s(&[x, y]))
}

const CLOSE: Record = (61, Vec::new());

/// The path `records` make, as StrokePath draws it.
fn outlined(records: &[Record]) -> String {
    let steps = draw(&path(records, (64, i32s(&[0; 4]))));
    assert_eq!(steps.len(), 1, "{steps:?}");
    steps[0].replace("stroke #000000 1: ", "")
}

#[test]
fn a_figure_of_a_path_goes_on_until_a_move_a_close_or_a_shape() {
    // A move to the very point where the last figure ends starts another one.
    let corner = [go(0, 0), line_to(10, 0), line_to(10, 10)];
    let next = [go(10, 10), line_to(20, 10), line_to(20, 20), CLOSE];
    assert_eq!(
        outlined(&[&corner[..], &next].concat()),
        "M0,0 L10,0 L10,10 M10,10 L20,10 L20,20 Z"
    );
    // A line after a close starts one where the position is; a second close closes nothing.
    let closed = [&corner[..], &[CLOSE, CLOSE, line_to(9, 9)]].concat();
    assert_eq!(outlined(&closed), "M0,0 L10,0 L10,10 Z M10,10 L9,9");
    // A polyline is a figure of its own, wherever it ends, and so is what follows it.
    let after_shape = [
        go(5, 5),
        line_to(7, 7),
        poly(4, &[1, 1, 7, 7]),
        line_to(8, 8),
    ];
    assert_eq!(outlined(&after_shape), "M5,5 L7,7 M1,1 L7,7 M7,7 L8,8");
    // Lines, curves and arcs go on with one figure.
    let on = [
        go(0, 0),
        poly(6, &[5, 0, 5, 5]),
        poly(5, &[6, 5, 7, 5, 8, 5]),
        line_to(9, 5),
    ];
    assert_eq!(outlined(&on), "M0,0 L5,0 L5,5 C6,5 7,5 8,5 L9,5");
    // A transformation in between moves the point, and the figure ends.
    let moved = [
        go(1, 1),
        line_to(2, 2),
        world(35, [1.0, 0.0, 0.0, 1.0, 5.0, 0.0], &[]),
        line_to(3, 3),
    ];
    assert_eq!(outlined(&moved), "M1,1 L2,2 M7,2 L8,3");
}

#[test]
fn a_poly_draw_goes_on_with_a_figure_of_a_path_unless_it_moves() {
    let drawn = |points: &[i32], kinds: &[u8]| {
        let count = i32::try_from(kinds.len()).expect("few points");
        (
            56,
            bytes().i32(&[0, 0, 0, 0, count]).i32(points).raw(kinds).0,
        )
    };
    let line = [go(0, 0), line_to(5, 0)];
    let with = |record| [&line[..], &[record, line_to(9, 9)]].concat();
    assert_eq!(outlined(&with(drawn(&[5, 5], &[2]))), "M0,0 L5,0 L5,5 L9,9");
    assert_eq!(
        outlined(&with(drawn(&[5, 0, 5, 5], &[6, 2]))),
        "M0,0 L5,0 M5,0 L5,5 L9,9"
    );
    // One that only moves, and one that ends in a move.
    assert_eq!(outlined(&with(drawn(&[5, 0], &[6]))), "M0,0 L5,0 M5,0 L9,9");
    assert_eq!(
        outlined(&with(drawn(&[5, 5, 5, 5], &[2, 6]))),
        "M0,0 L5,0 L5,5 M5,5 L9,9"
    );
}

#[test]
fn a_path_that_is_filled_and_stroked_is_closed() {
    let corner = [go(0, 0), line_to(10, 0), line_to(10, 10)];
    let more = [&corner[..], &[go(20, 0), line_to(30, 0), CLOSE], &corner].concat();
    let open = "M0,0 L10,0 L10,10";
    assert_eq!(
        draw(&path(&more, (63, i32s(&[0; 4])))),
        [
            format!("fill #FFFFFF: {open} M20,0 L30,0 Z {open}"),
            format!("stroke #000000 1: {open} Z M20,0 L30,0 Z {open} Z")
        ]
    );
    assert_eq!(
        draw(&path(&corner, (64, i32s(&[0; 4])))),
        [format!("stroke #000000 1: {open}")]
    );
}

#[test]
fn a_long_figure_takes_time_in_proportion_to_its_length() {
    // Each line that looked for the start of its figure made this take minutes.
    let lines: Vec<_> = (0..400_000).map(|at| line_to(at % 199, at % 97)).collect();
    let picture = open(&path(&lines, (64, i32s(&[0; 4]))));
    let [Step::Stroke { path, .. }] = picture.steps() else {
        panic!("not one line");
    };
    assert_eq!(path.segments().len(), 400_001);
}

#[test]
fn a_cosmetic_pen_is_a_pixel_wide_whatever_the_scale() {
    // A window of 20 by 10 on a viewport of 200 by 100.
    let scaled = [
        (17, i32s(&[8])),
        (9, i32s(&[20, 10])),
        (11, i32s(&[200, 100])),
    ];
    let extended = |style: i32, dashes: &[i32]| {
        let count = i32::try_from(dashes.len()).expect("few dashes");
        let pen = bytes()
            .i32(&[2, 0, 0, 0, 0, style, 1, 0, RED, 0, count])
            .i32(dashes)
            .0;
        draw(&after(
            &[&scaled, &[(95, pen), select(2)]],
            &[line_to(10, 0)],
        ))
    };
    assert_eq!(extended(0, &[]), ["stroke #FF0000 1: M0,0 L100,0"]);
    assert_eq!(extended(1, &[]), ["stroke #FF0000 1 [18 6]: M0,0 L100,0"]);
    assert_eq!(
        extended(7, &[4, 2]),
        ["stroke #FF0000 1 [4 2]: M0,0 L100,0"]
    );
    assert_eq!(
        extended(0x1_0007, &[4, 2]),
        ["stroke #FF0000 10 [40 20]: M0,0 L100,0"]
    );
}

#[test]
fn gaps_between_dashes_have_the_colour_of_an_opaque_background() {
    let line = |before: &[Record]| draw(&after(&[&pen(2, 1, 0), before], &[line_to(9, 0)]));
    let dots = "stroke #000000 1 [3 3]: M0,0 L9,0";
    let yellow = (25, i32s(&[0xFFFF]));
    assert_eq!(
        line(std::slice::from_ref(&yellow)),
        ["stroke #FFFF00 1: M0,0 L9,0", dots]
    );
    assert_eq!(line(&[yellow.clone(), (18, i32s(&[1]))]), [dots]);
    assert_eq!(line(&[yellow, (18, i32s(&[1])), (18, i32s(&[2]))]).len(), 2);
    // Nothing is drawn where the mix leaves everything as it was.
    assert_eq!(line(&[(20, i32s(&[11]))]), [""; 0]);
}

#[test]
fn an_arc_turns_with_the_world_but_not_with_the_window() {
    // A quarter of a pie from the right to the top.
    let pie = || (47, i32s(&[0, 0, 40, 40, 40, 20, 20, 0]));
    let shape = |before: &[Record]| {
        let steps = draw(&after(&[&[select(NULL_PEN)], before], &[pie()]));
        let [step] = &steps[..] else {
            panic!("not one shape");
        };
        (step.matches('C').count(), step.clone())
    };
    let (curves, plain) = shape(&[]);
    assert_eq!(curves, 1);
    assert!(plain.starts_with("fill #FFFFFF: M40,20 C40,"), "{plain}");
    assert!(plain.ends_with(" 20,0 L20,20 Z"), "{plain}");
    let mirror = world(35, [1.0, 0.0, 0.0, -1.0, 0.0, 100.0], &[]);
    let (curves, mirrored) = shape(std::slice::from_ref(&mirror));
    assert_eq!(curves, 1);
    assert!(mirrored.ends_with(" 20,100 L20,80 Z"), "{mirrored}");
    assert_eq!(shape(&[mirror, (57, i32s(&[2]))]).0, 3);
    assert_eq!(shape(&[(57, i32s(&[2]))]).0, 3);
    // Turned around by the window alone it stays against the clock on the device: the other
    // three quarters.
    let window = [
        (17, i32s(&[8])),
        (9, i32s(&[200, -100])),
        (11, i32s(&[200, 100])),
    ];
    assert_eq!(shape(&window).0, 3);
    // An arc whose rays are one is the whole ellipse.
    let whole = (45, i32s(&[0, 0, 40, 40, 40, 20, 50, 20]));
    for direction in [1, 2] {
        let steps = draw(&[(57, i32s(&[direction])), whole.clone()]);
        assert_eq!(steps[0].matches('C').count(), 4);
    }
}

#[test]
fn clips_hold_until_they_change() {
    let line = |x| line_to(x, 0);
    let clip = |right: i32| (30, i32s(&[0, 0, right, 50]));
    let count = |records: &[Record], start: &str| {
        let steps = draw(records);
        steps.iter().filter(|step| step.starts_with(start)).count()
    };
    let hole = |left: i32| (29, i32s(&[left, 0, left + 5, 5]));
    let triangle = |x: i32| {
        path(
            &[go(x, 0), line_to(50, 0), line_to(0, 50), CLOSE],
            (67, i32s(&[1])),
        )
    };
    let twice =
        |clip: &[Record], other: &[Record]| [clip, &[line(1), line(2)], other, &[line(3)]].concat();
    assert_eq!(
        draw(&twice(&[clip(90)], &[clip(80)])),
        [
            "clip nonzero: M0,0 L90,0 L90,50 L0,50 Z",
            "stroke #000000 1: M0,0 L1,0",
            "stroke #000000 1: M1,0 L2,0",
            "unclip",
            "clip nonzero: M0,0 L80,0 L80,50 L0,50 Z",
            "stroke #000000 1: M2,0 L3,0",
            "unclip"
        ]
    );
    assert_eq!(count(&twice(&[hole(9)], &[hole(20)]), "clip"), 2);
    // A hole in a hole changes nothing.
    assert_eq!(count(&twice(&[hole(9)], &[hole(9)]), "clip"), 1);
    let one = triangle(0);
    assert_eq!(count(&twice(&one, &[]), "clip"), 1);
    let other = [&[(33, Vec::new())][..], &one, &[line(1)]].concat();
    let back = [&[(34, i32s(&[-1]))][..], &triangle(9)].concat();
    assert_eq!(count(&[&other[..], &back, &[line(2)]].concat(), "clip"), 2);
}

#[test]
fn holes_need_room_in_their_clip() {
    // Small boxes in a row, and one around all of them: two pieces above and below, and one
    // more than boxes between them.
    let clips = |boxes: i32| {
        let mut records: Vec<_> = (0..boxes)
            .map(|at| (29, i32s(&[at * 10 + 5, 5, at * 10 + 10, 10])))
            .collect();
        records.extend([(29, i32s(&[0, 0, 190, 20])), line_to(9, 9)]);
        let steps = draw(&records);
        steps.iter().filter(|step| step.starts_with("clip")).count()
    };
    assert_eq!((clips(13), clips(14)), (1, 2));
    // Boxes beside, above and below each other, and one that only some pieces meet.
    let around = "clip: M-200,-100 L400,-100 L400,200 L-200,200 Z";
    let holes = |boxes: &[[i32; 4]]| {
        let mut records: Vec<_> = boxes.iter().map(|at| (29, i32s(at))).collect();
        records.push(line_to(9, 9));
        draw(&records)[0].replace(around, "")
    };
    assert_eq!(
        holes(&[[0, 0, 10, 10], [20, 5, 30, 15], [5, 20, 15, 30]]),
        " M0,0 L10,0 L10,10 L0,10 Z M20,5 L30,5 L30,15 L20,15 Z M5,20 L15,20 L15,30 L5,30 Z"
    );
    assert_eq!(
        holes(&[[20, 20, 30, 30], [12, 0, 15, 15], [10, 10, 30, 30]]),
        " M20,20 L30,20 L30,30 L20,30 Z M12,0 L15,0 L15,15 L12,15 Z \
         M10,10 L12,10 L12,15 L10,15 Z M15,10 L30,10 L30,15 L15,15 Z \
         M10,15 L30,15 L30,20 L10,20 Z M10,20 L20,20 L20,30 L10,30 Z"
    );
}

/// ExtSelectClipRgn with `boxes`.
fn region(mode: i32, boxes: &[[i32; 4]]) -> Record {
    let count = i32::try_from(boxes.len()).expect("few boxes");
    let data = bytes()
        .i32(&[32 + count * 16, mode, 32, 1, count, count * 16, 0, 0, 0, 0])
        .i32(boxes.as_flattened());
    (75, data.0)
}

const UPRIGHT: [f32; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

fn triangle_at_1() -> [Record; 4] {
    [go(1, 1), line_to(9, 1), line_to(1, 9), CLOSE]
}

#[test]
fn a_clip_that_is_not_carried_out_exactly_is_named() {
    let named = |records: &[Record], damaged: bool| {
        let picture = open(records);
        let mut names = vec!["clips that are not followed"];
        names.extend(damaged.then_some("damaged records"));
        assert_eq!(left_out(&picture), names, "{records:?}");
    };
    let save = || (33, Vec::new());
    let restore = |index: i32| (34, i32s(&[index]));
    let clip = || (30, i32s(&[0, 0, 40, 40]));
    let select = |mode: i32| (67, i32s(&[mode]));
    let shape = triangle_at_1();
    // Whether it hides anything makes no difference: nothing is drawn in any of these.
    //
    // Modes that join areas, RGN_OR and RGN_XOR, and modes there are none of.
    for mode in [0, 2, 3, 6] {
        named(&[region(mode, &[[0, 0, 200, 100]])], false);
        named(&[clip(), region(mode, &[[1, 1, 5, 5]])], false);
        named(&path(&shape, select(mode)), false);
        // No region goes with none of them, nor with RGN_AND and RGN_DIFF.
        named(&[(75, i32s(&[0, mode]))], false);
    }
    named(&[(75, i32s(&[0, 1]))], false);
    named(&[clip(), (75, i32s(&[0, 4]))], false);
    // The outside of a path by the other fill mode.
    let winding = path(&shape, select(4));
    named(&[&[(19, i32s(&[2]))][..], &winding].concat(), false);
    // No path, one that has not ended, one without lines, and one that something is left out of.
    named(&[select(1)], false);
    named(
        &[&[(59, Vec::new())], &shape[..], &[select(5)]].concat(),
        false,
    );
    named(&path(&[], select(5)), false);
    named(&path(&[], select(4)), false);
    named(&path(&[go(50, 50)], select(5)), false);
    named(
        &path(&[&shape[..], &[(54, vec![0; 4])]].concat(), select(5)),
        true,
    );
    // A saved state of another number than there are, once there was a clip.
    for index in [0, 1, 2, 9, -2, i32::MIN] {
        named(&[clip(), save(), restore(index)], false);
        named(
            &[save(), clip(), (75, i32s(&[0, 5])), restore(index)],
            false,
        );
    }
    // Rectangles whose corners change sides, but for IntersectClipRect.
    for corners in [[20, 10, 10, 20], [10, 20, 20, 10]] {
        named(&[(29, i32s(&corners))], false);
        named(&[text(4, corners)], false);
        named(&[region(5, &[[1, 1, 2, 2], corners])], true);
    }
    // One that becomes its own outline, which is not read (WidenPath).
    let widened = [path(&shape, (66, Vec::new())), vec![select(5)]].concat();
    let left = ["clips that are not followed", "some drawing records"];
    assert_eq!(left_out(&open(&widened)), left);
    // A path that a saved state may have had before.
    let whole = path(&shape, restore(-1));
    named(&[&[save()], &whole[..], &[select(5)]].concat(), false);
    // One of a picture whose units are mirrored, or in which a record is damaged, before it or
    // after it: something else may be in it.
    for (record, other) in [
        ((115, i32s(&[1])), "some drawing records"),
        ((10, vec![0; 4]), "damaged records"),
    ] {
        for records in [[clip(), record.clone()], [record.clone(), clip()]] {
            let picture = open(&records);
            let names = left_out(&picture);
            assert_eq!(names, ["clips that are not followed", other]);
        }
        assert_eq!(left_out(&open(&[record])), [other]);
    }
    // A text that is cut to a rectangle it does not have.
    named(&[text(4 | 0x100, [0, 0, 100, 50])], false);
    // Damaged ones: records that end early, and regions whose header has another size than it
    // can have, a kind there is none of, or not the number or the size of the boxes.
    for (kind, whole) in [(26, 8), (29, 16), (30, 16), (67, 4), (75, 8)] {
        named(&[(kind, vec![0; whole - 4])], true);
    }
    named(&[clip(), (34, Vec::new())], true);
    named(&[(34, Vec::new()), clip()], true);
    assert_eq!(left_out(&open(&[(34, Vec::new())])), ["damaged records"]);
    let good = region(5, &[[1, 1, 5, 5]]).1;
    for (at, value) in [
        (0, 11),
        (8, 28),
        (8, 36),
        (8, 0),
        (12, 2),
        (16, 2),
        (20, 15),
        (20, 32),
    ] {
        let mut data = good.clone();
        data[at] = value;
        // Room for a header or boxes that are larger.
        data.extend([0; 32]);
        if at != 0 {
            data[0] += 32;
        }
        named(&[(75, data)], true);
    }
}

/// `records` before a clip and after it: it is not followed, whatever it hides.
fn doubtful(records: &[Record]) {
    let clip = (30, i32s(&[0, 0, 40, 40]));
    let alone = left_out(&open(records));
    assert!(!alone.iter().any(|name| name == CLIPS), "{records:?}");
    for with in [
        [std::slice::from_ref(&clip), records].concat(),
        [records, std::slice::from_ref(&clip)].concat(),
    ] {
        let mut names = left_out(&open(&with));
        assert_eq!(names.remove(0), CLIPS, "{with:?}");
        assert_eq!(names, alone, "{with:?}");
    }
}

const CLIPS: &str = "clips that are not followed";

#[test]
fn a_value_that_a_record_cannot_have_leaves_no_clip_sure() {
    let mapped = || (17, i32s(&[8]));
    // An extent of nothing, which leaves no scale; where the mode takes none, it is ignored.
    for kind in [9, 11] {
        for extent in [[0, 50], [50, 0], [0, 0]] {
            doubtful(&[mapped(), (kind, i32s(&extent))]);
            let ignored = [(30, i32s(&[0, 0, 40, 40])), (kind, i32s(&extent))];
            assert_eq!(left_out(&open(&ignored)), [""; 0]);
        }
    }
    // A scale by nothing, or of nothing.
    for kind in [31, 32] {
        for at in 0..4 {
            let mut ratios = [1; 4];
            ratios[at] = 0;
            let scaled = [mapped(), (kind, i32s(&ratios))];
            assert_eq!(left_out(&open(&scaled)), ["damaged records"]);
            doubtful(&scaled);
        }
    }
    // A state by a number that is not below 0, whether there is one or not.
    for index in [0, 1, 2, i32::MAX] {
        doubtful(&[(33, Vec::new()), (34, i32s(&[index]))]);
    }
    // A transformation that leaves nothing of an area, or has numbers past all; one that is not
    // looked at (MWT_IDENTITY) changes nothing.
    for numbers in [
        [0.0; 6],
        [1.0, 2.0, 2.0, 4.0, 0.0, 0.0],
        [f32::NAN, 0.0, 0.0, 1.0, 0.0, 0.0],
        [f32::INFINITY, 0.0, 0.0, 1.0, 0.0, 0.0],
    ] {
        doubtful(&[world(35, numbers, &[])]);
        for mode in 2..=4 {
            doubtful(&[world(36, numbers, &[mode])]);
        }
        if numbers.iter().all(|number| number.is_finite()) {
            let identity = [world(36, numbers, &[1]), (30, i32s(&[0, 0, 40, 40]))];
            assert_eq!(left_out(&open(&identity)), [""; 0]);
        }
    }
    // Modes there are none of, and records that end early.
    doubtful(&[(17, i32s(&[9]))]);
    doubtful(&[world(36, UPRIGHT, &[5])]);
    for (kind, whole) in [
        (9, 8),
        (10, 8),
        (11, 8),
        (12, 8),
        (17, 4),
        (31, 16),
        (32, 16),
        (35, 24),
        (36, 28),
        (115, 4),
    ] {
        doubtful(&[(kind, vec![0; whole - 4])]);
    }
    // Layouts there are none of; that bitmaps are not mirrored is no matter of clips.
    for layout in [1, 2, 4, 9] {
        doubtful(&[(115, i32s(&[layout]))]);
    }
    for layout in [0, 8] {
        let records = [(115, i32s(&[layout])), (30, i32s(&[0, 0, 40, 40]))];
        assert_eq!(left_out(&open(&records)), [""; 0]);
    }
}

#[test]
fn a_clip_is_moved_only_where_its_edge_is_known() {
    // In a picture of 200 by 100 units.
    let clip = |area: [i32; 4]| (30, i32s(&area));
    let hole = || (29, i32s(&[0, 0, 10, 10]));
    let by = |x: i32, y: i32| (26, i32s(&[x, y]));
    let triangle = |mode: i32| path(&triangle_at_1(), (67, i32s(&[mode])));
    let aside = || (28, Vec::new());
    let named = |records: &[Record]| {
        assert_eq!(left_out(&open(records)), [CLIPS], "{records:?}");
    };
    let exact = |records: &[Record]| {
        assert_eq!(left_out(&open(records)), [""; 0], "{records:?}");
    };
    // With no clip, or only something cut out, the edge of the area GDI starts with moves into
    // the picture.
    let turned = [
        world(35, [0.0, 1.0, -1.0, 0.0, 50.0, 0.0], &[]),
        hole(),
        world(35, UPRIGHT, &[]),
    ];
    for before in [
        &[][..],
        &[hole()],
        &turned,
        &[region(4, &[[1, 1, 5, 5]])],
        &triangle(4),
        &[clip([0, 0, 40, 40]), (75, i32s(&[0, 5]))],
        &[clip([0, 0, 180, 80]), aside(), hole()],
    ] {
        for (x, y) in [(30, 0), (-30, 0), (0, 30), (0, -30)] {
            named(&[before, &[by(x, y)]].concat());
        }
        exact(&[before, &[by(0, 0)]].concat());
    }
    // One that reaches past the picture, on the side it comes from.
    for (area, (x, y)) in [
        ([-50, 10, 150, 90], (30, 0)),
        ([10, -50, 150, 90], (0, 30)),
        ([10, 10, 250, 90], (-30, 0)),
        ([10, 10, 150, 190], (0, -30)),
    ] {
        named(&[clip(area), by(x, y)]);
        exact(&[clip(area), by(-x, -y)]);
        exact(&[clip(area), by(-x, -y), by(x, y)]);
        named(&[clip(area), by(-x, -y), by(x, y), by(x, y)]);
        // A region that becomes the clip is all there is of it.
        exact(&[region(5, &[area]), by(x, y)]);
        exact(&[clip([20, 20, 60, 60]), region(5, &[area]), by(x, y)]);
        named(&[region(1, &[area]), by(x, y)]);
    }
    let long = [go(1, 1), line_to(900, 1), line_to(1, 9), CLOSE];
    named(&[&path(&long, (67, i32s(&[1])))[..], &[by(-30, 0)]].concat());
    exact(&[&path(&long, (67, i32s(&[5])))[..], &[by(-30, 0)]].concat());
    // Clips inside of the picture, moved in any way, and those that hide what comes in.
    for (x, y) in [(30, 0), (-900, 0), (0, 30), (0, -30)] {
        exact(&[clip([0, 0, 200, 100]), clip([20, 0, 90, 60]), by(x, y)]);
        exact(&[&triangle(1)[..], &[hole(), by(x, y)]].concat());
    }
    exact(&[clip([60, 0, 90, 60]), aside(), hole(), by(30, 0)]);
    // A saved state has the edge where it was.
    let saved = [
        clip([-50, 0, 90, 60]),
        (33, Vec::new()),
        by(-60, 0),
        (34, i32s(&[-1])),
    ];
    exact(&saved);
    named(&[&saved[..], &[by(30, 0)]].concat());
}

#[test]
fn a_clip_past_all_numbers_is_named_and_not_drawn() {
    let grown = |by: [f32; 6]| vec![world(36, by, &[2]); 9];
    for by in [
        [1e38, 0.0, 0.0, 1e38, 0.0, 0.0],
        [0.0, 1e38, -1e38, 0.0, 0.0, 0.0],
        [1e38, 1e38, -1e38, 1e38, 0.0, 0.0],
    ] {
        for kind in [29, 30] {
            let clip = [(kind, i32s(&[1, 1, 5, 5])), world(35, UPRIGHT, &[])];
            let picture = open(&[&grown(by)[..], &clip, &[line_to(9, 9)]].concat());
            assert_eq!(left_out(&picture), [CLIPS, "damaged records"], "{by:?}");
            assert_eq!(steps(&picture), ["stroke #000000 1: M0,0 L9,9"]);
        }
        for mode in [1, 4, 5] {
            let shape = [&grown(by)[..], &triangle_at_1()].concat();
            let clip = [world(35, UPRIGHT, &[]), (67, i32s(&[mode]))];
            let picture = open(&[&path(&shape, clip[0].clone())[..], &clip[1..]].concat());
            assert_eq!(left_out(&picture), [CLIPS, "damaged records"], "{by:?}");
        }
    }
    // A scale that is a number itself, and corners far enough away.
    let large = vec![world(36, [1e38, 0.0, 0.0, 1e38, 0.0, 0.0], &[2]); 8];
    for kind in [29, 30] {
        let clip = [(kind, i32s(&[1, 1, i32::MAX, i32::MAX]))];
        let picture = open(&[&large[..], &clip].concat());
        assert_eq!(left_out(&picture), [CLIPS, "damaged records"], "{kind}");
    }
}

/// A clip that takes the place of another in the list is another one.
#[test]
fn an_area_cut_out_after_a_saved_state_is_not_the_one_before() {
    let turn = || world(35, [0.0, 1.0, -1.0, 1.0, 50.0, 0.0], &[]);
    let hole = |at: i32| (29, i32s(&[at, 0, at + 5, 5]));
    let cut = |hole: Record| [vec![turn(), hole, line_to(9, 9)]].concat();
    let records = [
        &[(33, Vec::new())][..],
        &cut(hole(1)),
        &[(34, i32s(&[-1])), (33, Vec::new())],
        &cut(hole(20)),
    ]
    .concat();
    let mut clips = draw(&records);
    clips.retain(|step| step.starts_with("clip"));
    let around = "clip: M-200,-100 L400,-100 L400,200 L-200,200 Z";
    assert_eq!(
        clips,
        [
            format!("{around} M50,1 L50,6 L45,11 L45,6 Z"),
            format!("{around} M50,20 L50,25 L45,30 L45,25 Z"),
        ]
    );
}

#[test]
fn a_clip_that_is_carried_out_exactly_is_not_named() {
    let save = || (33, Vec::new());
    let clip = || (30, i32s(&[0, 0, 40, 40]));
    let cut = |records: &[Record]| {
        let mut steps = draw(&[records, &[line_to(9, 9)]].concat());
        steps.retain(|step| step.starts_with("clip"));
        steps
    };
    // IntersectClipRect takes any two opposite corners.
    for corners in [
        [0, 0, 40, 40],
        [40, 40, 0, 0],
        [40, 0, 0, 40],
        [0, 40, 40, 0],
    ] {
        assert_eq!(cut(&[(30, i32s(&corners))]), cut(&[clip()]), "{corners:?}");
    }
    // The order is that of the page: where its units go up, the upper corner has the larger one.
    let up = [
        (17, i32s(&[8])),
        (9, i32s(&[200, 100])),
        (11, i32s(&[200, -100])),
        (12, i32s(&[0, 100])),
    ];
    let hole = [&up[..], &[(29, i32s(&[10, 90, 20, 80]))]].concat();
    assert_eq!(cut(&hole), cut(&[(29, i32s(&[10, 10, 20, 20]))]));
    let picture = open(&[&up[..], &[(29, i32s(&[10, 80, 20, 90]))]].concat());
    assert_eq!(left_out(&picture), ["clips that are not followed"]);
    // Where they go to the left, the left corner has.
    let left = [(17, i32s(&[8])), (9, i32s(&[-200, 100]))];
    let left = |hole: [i32; 4]| {
        let viewport = [(11, i32s(&[200, 100])), (12, i32s(&[200, 0]))];
        [&left[..], &viewport, &[(29, i32s(&hole))]].concat()
    };
    assert_eq!(
        cut(&left([190, 10, 180, 20])),
        cut(&[(29, i32s(&[10, 10, 20, 20]))])
    );
    let picture = open(&left([180, 10, 190, 20]));
    assert_eq!(left_out(&picture), ["clips that are not followed"]);
    // A turn of the world changes the order of none.
    let half = [-1.0, 0.0, 0.0, -1.0, 100.0, 50.0];
    let turned = [world(35, half, &[]), (29, i32s(&[80, 30, 90, 40]))];
    assert_eq!(cut(&turned), cut(&[(29, i32s(&[10, 10, 20, 20]))]));
    // Saved states, and one that is not there where there was never a clip.
    let restore = |index: i32| (34, i32s(&[index]));
    assert_eq!(cut(&[save(), clip(), restore(-1)]), [""; 0]);
    assert_eq!(cut(&[clip(), save(), restore(-1)]), cut(&[clip()]));
    assert_eq!(cut(&[save(), save(), clip(), restore(-2)]), [""; 0]);
    assert_eq!(cut(&[save(), restore(-7), clip()]), cut(&[clip()]));
    // Messages to a PostScript printer that save its clip, set it to a path and restore it
    // ([MS-WMF] 2.3.6.6): no clip of the picture.
    for kind in [105, 106] {
        let message = |function: i32| (kind, i32s(&[0x1001, 4, function]));
        let bracket = [message(0), clip(), message(2), message(1)];
        assert_eq!(cut(&bracket), cut(&[clip()]));
        assert_eq!(cut(&[message(0), message(2), message(1)]), [""; 0]);
    }
    // A region may leave out how large its boxes are.
    let mut unsized_boxes = region(5, &[[0, 0, 40, 40]]);
    unsized_boxes.1[20..24].fill(0);
    assert_eq!(cut(&[unsized_boxes]), cut(&[clip()]));
    // No region with RGN_COPY takes the clip away.
    assert_eq!(cut(&[clip(), (75, i32s(&[0, 5]))]), [""; 0]);
}

/// ExtTextOutW of a letter with `options` and its rectangle.
fn text(options: i32, rect: [i32; 4]) -> Record {
    let data = bytes()
        .i32(&[0, 0, 0, 0, 1])
        .f32(&[1.0, 1.0])
        .i32(&[0, 0, 1, 76, options])
        .i32(&rect)
        .i32(&[0])
        .i16(&[0x41, 0]);
    (84, data.0)
}

#[test]
fn a_mode_says_what_a_new_clip_does_to_the_old_ones() {
    let old = || (30, i32s(&[0, 0, 40, 40]));
    let clips = |records: &[Record]| {
        let mut steps = draw(&[records, &[line_to(9, 9)]].concat());
        steps.retain(|step| step.starts_with("clip"));
        steps
    };
    let one = "clip nonzero: M0,0 L40,0 L40,40 L0,40 Z";
    // RGN_COPY.
    assert_eq!(
        clips(&[old(), region(5, &[[50, 0, 60, 10]])]),
        ["clip nonzero: M50,0 L60,0 L60,10 L50,10 Z"]
    );
    // RGN_DIFF, of a region and of a path by either fill mode.
    let around = "clip: M-200,-100 L400,-100 L400,200 L-200,200 Z";
    assert_eq!(
        clips(&[old(), region(4, &[[1, 1, 5, 5], [7, 1, 9, 5]])]),
        [
            one.into(),
            format!("{around} M1,1 L5,1 L5,5 L1,5 Z M7,1 L9,1 L9,5 L7,5 Z")
        ]
    );
    let triangle = [go(1, 1), line_to(9, 1), line_to(1, 9), CLOSE];
    assert_eq!(
        clips(&path(&triangle, (67, i32s(&[4])))),
        [format!("{around} M1,1 L9,1 L1,9 Z")]
    );
    let winding = [
        &[(19, i32s(&[2]))][..],
        &path(&triangle, (67, i32s(&[4]))),
        &[line_to(9, 9)],
    ]
    .concat();
    let picture = open(&winding);
    assert_eq!(steps(&picture).len(), 1);
    assert_eq!(left_out(&picture), ["clips that are not followed"]);
    // A path has its fill mode as a clip too.
    let winding = [&[(19, i32s(&[2]))][..], &path(&triangle, (67, i32s(&[1])))].concat();
    assert_eq!(clips(&winding), ["clip nonzero: M1,1 L9,1 L1,9 Z"]);
    // Nothing is inside of an empty region.
    let nothing = ["clip nonzero: M0,0 L0,0 L0,0 L0,0 Z"];
    assert_eq!(clips(&[region(1, &[])]), nothing);
    // SetMetaRgn puts the clips aside; what comes later adds to them.
    assert_eq!(
        clips(&[old(), (28, Vec::new()), region(5, &[[1, 1, 5, 5]])]),
        [one, "clip nonzero: M1,1 L5,1 L5,5 L1,5 Z"]
    );
}

#[test]
fn clips_that_are_turned_moved_or_far_away() {
    let clips = |records: &[Record]| {
        let mut steps = draw(&[records, &[line_to(9, 9)]].concat());
        steps.retain(|step| step.starts_with("clip"));
        steps
    };
    // A box that a transformation turns is a path, cut out or not.
    let turned = world(35, [0.0, 1.0, -1.0, 0.5, 50.0, 0.0], &[]);
    let boxed = |kind| [turned.clone(), (kind, i32s(&[0, 0, 10, 20]))];
    let shape = "M50,0 L50,10 L30,20 L30,10 Z";
    assert_eq!(clips(&boxed(30)), [format!("clip nonzero: {shape}")]);
    let around = "clip: M-200,-100 L400,-100 L400,200 L-200,200 Z";
    assert_eq!(clips(&boxed(29)), [format!("{around} {shape}")]);
    // OffsetClipRgn moves a path too.
    let triangle = path(&triangle_at_1(), (67, i32s(&[1])));
    let moved = [&triangle[..], &[(26, i32s(&[20, 3]))]].concat();
    assert_eq!(clips(&moved), ["clip: M21,4 L29,4 L21,12 Z"]);
    // What is around an area that is cut out does not move with it, in a clip that hides the
    // edge of the area GDI starts with.
    for clip in [&boxed(29)[..], &path(&triangle_at_1(), (67, i32s(&[4])))] {
        let inside = (30, i32s(&[0, 0, 60, 60]));
        let by = (26, i32s(&[100, 0]));
        let moved = [&[inside], clip, &[world(35, UPRIGHT, &[]), by]].concat();
        let [inside, clip] = &clips(&moved)[..] else {
            panic!("two clips");
        };
        assert_eq!(inside, "clip nonzero: M100,0 L160,0 L160,60 L100,60 Z");
        assert!(clip.starts_with(&format!("{around} M1")), "{clip}");
    }
    // Too far on either axis, and the clips stay where they are.
    for by in [[i32::MAX, 0], [0, i32::MAX]] {
        let far = [
            (30, i32s(&[0, 0, 40, 40])),
            world(35, [1e4, 0.0, 0.0, 1e4, 0.0, 0.0], &[]),
            (26, i32s(&by)),
            line_to(0, 9),
        ];
        let picture = open(&far);
        let left = ["clips that are not followed", "damaged records"];
        assert_eq!(left_out(&picture), left, "{by:?}");
        assert_eq!(
            steps(&picture)[0],
            "clip nonzero: M0,0 L40,0 L40,40 L0,40 Z"
        );
    }
    // The region of the device moves with the frame.
    let file = emf(
        (20, 10),
        (200, 100),
        &[region(4, &[[25, 15, 30, 20]]), line_to(20, 10)],
    );
    let picture = Metafile::from_bytes(&file, &Limits::default()).expect("a picture");
    assert!(steps(&picture)[0].ends_with(" M5,5 L10,5 L10,10 L5,10 Z"));
}

#[test]
fn every_segment_counts_once_drawn_moved_or_set() {
    let fits = |records: &[Record], most: usize| {
        let file = emf((0, 0), (200, 100), records);
        let limits = |most| Limits::new().with_max_segments(most);
        assert!(
            Metafile::from_bytes(&file, &limits(most)).is_ok(),
            "{most} are too few"
        );
        assert!(
            Metafile::from_bytes(&file, &limits(most - 1)).is_err(),
            "{} are enough",
            most - 1
        );
    };
    let line = || line_to(9, 9);
    let hole = || (29, i32s(&[1, 1, 5, 5]));
    fits(&[line()], 2);
    // The box of the clip has five, and the frame around a hole as many.
    fits(&[(30, i32s(&[0, 0, 5, 5])), line()], 7);
    fits(&[hole(), line()], 12);
    // Moved, a hole counts as one more, and a path as all of it.
    fits(&[hole(), (26, i32s(&[1, 1])), line()], 13);
    let triangle = path(&[go(1, 1), line_to(9, 1), line_to(1, 9)], (67, i32s(&[1])));
    // Two lines of two segments each, one that goes on; the clip of three; the line.
    fits(&[&triangle[..], &[line()]].concat(), 4 + 3 + 2);
    fits(
        &[&triangle[..], &[(26, i32s(&[1, 1])), line()]].concat(),
        4 + 3 + 3 + 2,
    );
    let shape = path(&[poly(4, &[0, 0, 5, 5, 9, 9])], (64, i32s(&[0; 4])));
    fits(&shape, 6);
}

#[test]
fn stock_brushes_fill_regions() {
    let fill = |handle: i32| {
        let data = bytes()
            .i32(&[0, 0, 0, 0, 48, handle])
            .i32(&[32, 1, 1, 16, 0, 0, 9, 9])
            .i32(&[0, 0, 9, 9]);
        (71, data.0)
    };
    assert_eq!(
        draw(&[fill(BLACK_BRUSH)]),
        ["fill #000000 nonzero: M0,0 L9,0 L9,9 L0,9 Z"]
    );
    assert_eq!(left_out(&open(&[fill(7)])), ["damaged records"]);
}
