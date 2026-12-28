//! Windows metafiles of the older kind: what each record draws.

use super::{bare_wmf, bytes, emf, i16s, left_out, number, steps, wmf};
use crate::{Error, Limits, Metafile};

type Record = (u16, Vec<u8>);

const RED: u32 = 0xFF;

/// A picture of 200 by 100 units at 144 units an inch, so that a pixel is a unit.
fn open(records: &[Record]) -> Metafile {
    Metafile::from_bytes(&wmf([0, 0, 200, 100], 144, records), &Limits::default())
        .expect("a picture")
}

/// What `records` draw, with nothing left out.
fn draw(records: &[Record]) -> Vec<String> {
    let picture = open(records);
    assert_eq!(left_out(&picture), [""; 0]);
    steps(&picture)
}

fn select(place: i16) -> Record {
    (0x012D, i16s(&[place]))
}

fn pen(style: i16, width: i16, color: u32) -> Record {
    (0x02FA, bytes().i16(&[style, width, 0]).u32(&[color]).0)
}

fn brush(style: i16, color: u32) -> Record {
    (0x02FC, bytes().i16(&[style]).u32(&[color]).i16(&[0]).0)
}

/// Draws without a line, filled with red.
fn filled() -> [Record; 4] {
    [pen(5, 0, 0), brush(0, RED), select(0), select(1)]
}

fn with(before: &[Record], records: &[Record]) -> Vec<Record> {
    [before, records].concat()
}

#[test]
fn a_box_is_a_pixel_smaller_at_its_right_and_bottom() {
    // Word's PDF of E-barcode-pictures: with 1,440 units an inch, bars of 61 and 31 units
    // are drawn 51 and 21 units wide.
    let bars = with(
        &filled(),
        &[
            (0x041B, i16s(&[500, 161, 0, 100])),
            (0x041B, i16s(&[500, 231, 0, 200])),
        ],
    );
    let picture = Metafile::from_bytes(&wmf([0, 0, 2000, 500], 1440, &bars), &Limits::default())
        .expect("a picture");
    assert_eq!((picture.width(), picture.height()), (2000.0, 500.0));
    assert_eq!(
        steps(&picture),
        [
            "fill #FF0000: M100,0 L151,0 L151,490 L100,490 Z",
            "fill #FF0000: M200,0 L221,0 L221,490 L200,490 Z"
        ]
    );
    // A box of less than a pixel shrinks to nothing, and not past it.
    assert_eq!(
        draw(&with(&filled(), &[(0x041B, bytes().i16(&[1, 1, 0, 0]).0)])),
        ["fill #FF0000: M0,0 L0,0 L0,0 L0,0 Z"]
    );
}

#[test]
fn the_window_is_drawn_into_the_frame() {
    let line = || (0x0213, i16s(&[50, 100]));
    // Without a window of its own the frame is it, wherever it starts.
    let file = wmf([-100, -50, 100, 50], 144, &[line()]);
    let picture = Metafile::from_bytes(&file, &Limits::default()).expect("a picture");
    assert_eq!(steps(&picture), ["stroke #000000 1: M100,50 L200,100"]);
    // Nor does it matter which of its corners stands first.
    let file = wmf([100, 50, -100, -50], 144, &[line()]);
    let turned = Metafile::from_bytes(&file, &Limits::default()).expect("a picture");
    assert_eq!(steps(&turned), steps(&picture));
    // One twice as large is drawn at half its size.
    let window = [(0x020B, i16s(&[0, 0])), (0x020C, i16s(&[200, 400]))];
    assert_eq!(
        draw(&with(&window, &[line()])),
        ["stroke #000000 1: M0,0 L50,25"]
    );
    let moved = [
        window[0].clone(),
        window[1].clone(),
        (0x020F, i16s(&[-40, 0])),
        line(),
    ];
    assert_eq!(draw(&moved), ["stroke #000000 1: M0,20 L50,45"]);
    let scaled = [(0x0410, i16s(&[1, 2, 1, 4])), line()];
    assert_eq!(draw(&scaled), ["stroke #000000 1: M0,0 L25,25"]);
    // Twentieths of a point, ten of which are a unit of 1/144 in here, growing upwards.
    let twips = [(0x0103, i16s(&[6])), line()];
    assert_eq!(draw(&twips), ["stroke #000000 1: M0,0 L10,-5"]);
    // A viewport is not in the frame's units, and changes nothing.
    let viewport = [(0x020D, i16s(&[9, 9])), (0x020E, i16s(&[9, 9])), line()];
    assert_eq!(draw(&viewport), ["stroke #000000 1: M0,0 L100,50"]);
}

#[test]
fn a_picture_without_a_place_takes_its_first_window() {
    let records = [
        (0x020B, i16s(&[10, 20])),
        (0x020C, i16s(&[50, 100])),
        (0x0214, i16s(&[10, 20])),
        (0x0213, i16s(&[60, 120])),
    ];
    let read = |records: &[Record]| Metafile::from_bytes(&bare_wmf(records), &Limits::default());
    let picture = read(&records).expect("a picture");
    assert_eq!((picture.width(), picture.height()), (100.0, 50.0));
    assert_eq!(steps(&picture), ["stroke #000000 1: M0,0 L100,50"]);
    // Without a window: as large as what is drawn, inside the clips, a line with its width.
    let clip = (0x0416, i16s(&[80, 150, 0, 30]));
    let picture = read(&records[2..]).expect("a picture");
    assert_eq!((picture.width(), picture.height()), (101.0, 51.0));
    assert_eq!(steps(&picture), ["stroke #000000 1: M0.5,0.5 L100.5,50.5"]);
    let picture = read(&[&[clip], &records[2..]].concat()).expect("a picture");
    assert_eq!((picture.width(), picture.height()), (90.5, 51.0));
    assert_eq!(
        steps(&picture),
        [
            "clip nonzero: M0,-9.5 L120,-9.5 L120,70.5 L0,70.5 Z",
            "stroke #000000 1: M-10,0.5 L90,50.5",
            "unclip"
        ]
    );
    // A window whose extents go up and to the left.
    let picture = read(&[(0x020C, i16s(&[-50, -100])), (0x0213, i16s(&[-50, -100]))]);
    let picture = picture.expect("a picture");
    assert_eq!((picture.width(), picture.height()), (100.0, 50.0));
    assert_eq!(steps(&picture), ["stroke #000000 1: M0,0 L100,50"]);
    // What follows the end is not read.
    let line = (0x0213, i16s(&[7, 9]));
    let late = (0x020C, i16s(&[1, 1]));
    let ended = [line.clone(), (0, Vec::new()), late, line];
    for records in [&ended[..], &ended[1..]] {
        let size = read(records).map(|picture| (picture.width(), picture.height()));
        assert_eq!(size.ok(), (records.len() == 4).then_some((10.0, 8.0)));
    }
    // A text is about as long as it has characters.
    let texts = read(&[(0x0521, i16s(&[2, 0x4141, 0, 0]))]).expect("a picture");
    assert_eq!((texts.width(), texts.height()), (16.0, 16.0));
    assert_eq!(
        read(&[]).expect_err("no size").to_string(),
        "metafile: a WMF picture that does not say its size at byte 0"
    );
}

#[test]
fn a_window_that_comes_late_is_the_pictures_all_the_same() {
    let read = |records: &[Record]| {
        let picture = Metafile::from_bytes(&bare_wmf(records), &Limits::default());
        let picture = picture.expect("a picture");
        assert_eq!(left_out(&picture), [""; 0]);
        let size = (picture.width(), picture.height());
        (size, steps(&picture))
    };
    let mode = |mode: i16| (0x0103, i16s(&[mode]));
    let window = |down: i16, across: i16| (0x020C, i16s(&[down, across]));
    let line = |down: i16, across: i16| (0x0213, i16s(&[down, across]));
    let origin = (0x020B, i16s(&[10, 20]));

    // What is drawn before a picture without a place sets its window is in that window.
    let early = [
        line(50, 100),
        origin.clone(),
        window(50, 100),
        line(60, 120),
    ];
    assert_eq!(
        read(&early),
        (
            (100.0, 50.0),
            vec![
                "stroke #000000 1: M-20,-10 L80,40".to_owned(),
                "stroke #000000 1: M80,40 L100,50".to_owned()
            ]
        )
    );
    // So it is after a box, and after a text that draws nothing.
    let black = bytes().u32(&[0x0000_0042]).i16(&[10, 10, 0, 0]).0;
    let nothing = (0x0521, i16s(&[0, 0, 0]));
    for first in [(0x061D, black), nothing] {
        let late = [first, mode(8), window(1000, 1000), line(1000, 1000)];
        let (size, drawn) = read(&late);
        assert_eq!(size, (1000.0, 1000.0));
        assert_eq!(
            drawn.last().map(String::as_str),
            Some("stroke #000000 1: M0,0 L1000,1000")
        );
    }

    // A window with an extent below nothing turns the axis around its origin, whether that is
    // set or not, for what is drawn before it too.
    let across = |line: &str| ((1000.0, 500.0), vec![format!("stroke #000000 1: {line}")]);
    let (whole_line, zero) = (across("M0,0 L1000,500"), (0x020B, i16s(&[0, 0])));
    let (down, back) = (line(-500, 1000), line(500, -1000));
    for records in [
        &[window(-500, 1000), down.clone()][..],
        &[zero, window(-500, 1000), down.clone()],
        &[down, window(-500, 1000)],
        &[window(500, -1000), back.clone()],
        &[back, window(500, -1000)],
        &[
            (0x020F, i16s(&[100, 200])),
            window(-500, 1000),
            (0x0214, i16s(&[100, 200])),
            line(-400, 1200),
        ],
    ] {
        assert_eq!(read(&with(&[mode(8)], records)), whole_line);
    }

    // The modes that have a scale of their own take no extent: the picture is as large as what
    // it draws, before and after the drawing, or has the extent of another mode.
    let drawn = |scale: &str| vec![format!("stroke #000000 1: {scale}")];
    let whole = ((101.0, 51.0), drawn("M0.5,0.5 L100.5,50.5"));
    assert_eq!(read(&[mode(1), window(1, 1), line(50, 100)]), whole);
    assert_eq!(read(&[mode(1), line(50, 100), window(1, 1)]), whole);
    // Twentieths of a point, ten of which are a pixel of 1/144 in.
    let twips = read(&[mode(6), window(1, 1), line(500, 1000)]);
    assert_eq!(twips, ((101.0, 51.0), drawn("M0.5,50.5 L100.5,0.5")));
    for scaled in [7, 8] {
        let records = [mode(1), window(1, 1), mode(scaled), window(50, 100)];
        let (size, _) = read(&with(&records, &[line(50, 100)]));
        assert_eq!(size, (100.0, 50.0), "{scaled}");
    }

    // They ignore it, so it is not there either when the mode changes; nor is an empty one.
    for ignored in [
        &[mode(1), window(900, 900), mode(8)][..],
        &[mode(1), window(-900, 900), mode(7)],
        &[mode(8), window(0, 900)],
        &[mode(8), window(900, 0)],
    ] {
        assert_eq!(read(&with(ignored, &[line(50, 100)])), whole);
        // The one after it is the picture's.
        let own = [window(100, 200), line(50, 100)];
        let scaled = ((200.0, 100.0), drawn("M0,0 L100,50"));
        assert_eq!(read(&with(ignored, &own)), scaled);
    }

    // Nor do they take a change of its scale.
    let scale = (0x0410, i16s(&[1, 2, 1, 2]));
    for (scaled, line_drawn) in [(1, "M0,0 L100,50"), (8, "M0,0 L50,25")] {
        let records = [window(50, 100), mode(scaled), scale.clone(), mode(8)];
        let expected = ((100.0, 50.0), drawn(line_drawn));
        assert_eq!(read(&with(&records, &[line(50, 100)])), expected);
    }

    // A state that is restored brings back the mode and the origin the window is set with.
    let (save, restore) = ((0x001E, Vec::new()), |index: i16| (0x0127, i16s(&[index])));
    let own = [window(900, 900), line(50, 100)];
    let nothing_changed = ((900.0, 900.0), drawn("M0,0 L100,50"));
    for between in [
        &[mode(1), restore(-1)][..],
        &[origin.clone(), restore(-1)],
        &[mode(1), save.clone(), mode(8), restore(1)],
        &[mode(1), save.clone(), save.clone(), restore(-3)],
        // The states saved after the one it goes back to are gone.
        &[mode(1), save.clone(), restore(-2), restore(-1)],
    ] {
        let records = [std::slice::from_ref(&save), between, &own].concat();
        assert_eq!(read(&records), nothing_changed);
    }
    // A damaged origin, which is named, leaves the one before it, for what is drawn first too.
    let damaged = [origin.clone(), (0x020B, i16s(&[7])), window(50, 100)];
    let damaged = bare_wmf(&with(&[line(60, 120)], &damaged));
    let picture = Metafile::from_bytes(&damaged, &Limits::default()).expect("a picture");
    assert_eq!(steps(&picture), ["stroke #000000 1: M-20,-10 L100,50"]);
    assert_eq!(left_out(&picture), ["damaged records"]);
    // One that is not there changes nothing: the mode still takes no extent.
    for index in [0, -2] {
        let records = [&[save.clone(), mode(1), restore(index)][..], &own].concat();
        assert_eq!(read(&records), whole, "{index}");
    }
    // Nor does a mode that does not exist, which is named.
    let unknown = bare_wmf(&[mode(1), mode(9), window(1, 1), line(50, 100)]);
    let picture = Metafile::from_bytes(&unknown, &Limits::default()).expect("a picture");
    assert_eq!((picture.width(), picture.height()), whole.0);
    assert_eq!(left_out(&picture).len(), 1);
}

#[test]
fn a_picture_without_a_size_is_as_large_as_all_it_draws() {
    let read = |records: &[Record]| Metafile::from_bytes(&bare_wmf(records), &Limits::default());
    let size = |records: &[Record]| {
        let picture = read(records).expect("a picture");
        (number(picture.width()), number(picture.height()))
    };
    let line = |from: [i16; 2], to: [i16; 2]| [(0x0214, i16s(&from)), (0x0213, i16s(&to))];
    let box_of = |lines: &[[Record; 2]]| size(&lines.concat());
    let (near, far) = (line([10, 20], [12, 24]), line([40, 90], [44, 97]));
    let both = ("78".to_owned(), "35".to_owned());
    assert_eq!(box_of(&[near.clone(), far.clone()]), both);
    assert_eq!(box_of(&[far.clone(), near.clone()]), both);
    // An arc reaches past its ends, here the upper part of a circle in a box that ends a pixel
    // early, but not as far as the points its curve is made of.
    let (_, height) = size(&[(0x0817, i16s(&[0, 10, 0, 90, 100, 100, 0, 0]))]);
    // The same to the right.
    let (width, _) = size(&[(0x0817, i16s(&[10, 100, 90, 100, 100, 100, 0, 0]))]);
    for (reach, slope) in [(height, 49.5_f64 / 40.5), (width, 50.5 / 40.5)] {
        let reach: f64 = reach.parse().expect("a number");
        let expected = 49.5 - 49.5 * slope.atan().sin() + 1.0;
        assert!((reach - expected).abs() < 0.05, "{reach} {expected}");
    }
    // Only what clips let through counts, and nothing that has no area.
    let clip = (0x0416, i16s(&[30, 50, 0, 0]));
    let clipped = [
        &[(0x001E, Vec::new()), clip][..],
        &far,
        &near,
        &[(0x0127, i16s(&[-1]))],
    ];
    assert_eq!(size(&clipped.concat()), ("5".into(), "3".into()));
    let after = [&clipped.concat()[..], &far].concat();
    assert_eq!(size(&after), both);
    let copy = |height: i16, width: i16| {
        let data = bytes().u32(&[0x0000_0042]).i16(&[height, width, 500, 500]);
        (0x061D, data.0)
    };
    for flat in [copy(0, 9), copy(9, 0)] {
        assert_eq!(
            size(&[&near[..], &[flat]].concat()),
            ("5".into(), "3".into())
        );
    }
    // A unit stays one, whatever scales the window the picture does not have.
    for by in [[1000, 1, 1000, 1], [1, 1000, 1, 1000], [0, 1, 0, 1]] {
        let scale = [(0x0410, i16s(&by))];
        assert_eq!(
            size(&[&scale[..], &near].concat()),
            ("5".into(), "3".into())
        );
    }
}

/// A comment of a WMF picture with a part of an enhanced metafile, after which `left` bytes
/// follow.
fn comment(part: &[u8], left: usize) -> Record {
    let left = u32::try_from(left).expect("a small file");
    let size = u32::try_from(part.len()).expect("a small part");
    let numbers = bytes()
        .i16(&[15, 0])
        .u32(&[0x4346_4D57, 1, 0x1_0000])
        .i16(&[0, 0, 0])
        .u32(&[2, size, left, size + left]);
    (0x0626, numbers.raw(part).0)
}

#[test]
fn an_enhanced_metafile_in_a_picture_is_drawn_in_its_place() {
    let whole = emf((0, 0), (20, 10), &[(54, bytes().i32(&[7, 8]).0)]);
    let (first, second) = whole.split_at(60);
    let own = [
        (0x020C, i16s(&[50, 100])),
        comment(first, second.len()),
        (0x0213, i16s(&[50, 100])),
        comment(second, 0),
    ];
    let draw = |records: &[Record]| {
        let picture = Metafile::from_bytes(&bare_wmf(records), &Limits::default());
        let picture = picture.expect("a picture");
        (picture.width(), steps(&picture))
    };
    let enhanced = (20.0, vec!["stroke #000000 1: M0,0 L7,8".to_owned()]);
    assert_eq!(draw(&own), enhanced);
    // One after the end is not of the picture, and what is no enhanced metafile is not read.
    let plain_first = [
        &own[..1],
        &own[2..3],
        &[(0, Vec::new())],
        &[comment(&whole, 0)],
    ]
    .concat();
    let plain = (100.0, vec!["stroke #000000 1: M0,0 L100,50".to_owned()]);
    assert_eq!(draw(&plain_first), plain);
    let mut other = whole.clone();
    other[40] = 0;
    assert_eq!(
        draw(&[own[0].clone(), own[2].clone(), comment(&other, 0)]),
        plain
    );
    // Not all of it, a damaged one, or another comment: the picture's own records.
    assert_eq!(draw(&own[..3]), plain);
    let damaged = [&own[..3], &[comment(&second[..60], 0)]].concat();
    assert_eq!(draw(&damaged), plain);
    for (at, byte) in [(0, 14), (4, 0), (8, 2), (12, 1)] {
        let mut other = own.clone();
        other[1].1[at] = byte;
        assert_eq!(draw(&other), plain, "{at}");
    }
}

#[test]
fn a_new_object_takes_the_first_free_place() {
    let line = |x| (0x0213, i16s(&[0, x]));
    let records = [
        pen(0, 1, 0x11),
        pen(0, 1, 0x22),
        pen(0, 1, 0x33),
        (0x01F0, i16s(&[2])),
        (0x01F0, i16s(&[0])),
        pen(0, 1, 0x44),       // takes the first place
        (0x02FB, vec![0; 18]), // a font, which takes the third
        pen(0, 1, 0x55),       // the fourth
        select(0),
        line(1),
        select(1),
        line(2),
        select(3),
        line(3),
    ];
    let drawn = draw(&records);
    let colours: Vec<_> = drawn.iter().map(|step| &step[7..14]).collect();
    assert_eq!(colours, ["#440000", "#220000", "#550000"]);
    // Deleted twice, or never made.
    let picture = open(&[(0x01F0, i16s(&[0])), line(1)]);
    assert_eq!(
        (steps(&picture).len(), left_out(&picture)),
        (1, vec!["damaged records".into()])
    );
}

#[test]
fn lines_polygons_and_round_shapes() {
    let triangle = [3, 0, 0, 10, 0, 10, 10];
    assert_eq!(
        draw(&with(&filled(), &[(0x0324, i16s(&triangle))])),
        ["fill #FF0000: M0,0 L10,0 L10,10 Z"]
    );
    assert_eq!(
        draw(&[(0x0325, i16s(&triangle))]),
        ["stroke #000000 1: M0,0 L10,0 L10,10"]
    );
    let two = i16s(&[2, 3, 2, 0, 0, 10, 0, 10, 10, 50, 50, 60, 60]);
    let winding = [(0x0106, i16s(&[2])), (0x0538, two)];
    assert_eq!(
        draw(&with(&filled(), &winding)),
        ["fill #FF0000 nonzero: M0,0 L10,0 L10,10 Z M50,50 L60,60 Z"]
    );
    // A pixel smaller, 21 units are 20.
    let circle = draw(&with(&filled(), &[(0x0418, i16s(&[21, 21, 0, 0]))]));
    assert_eq!(
        circle,
        [
            "fill #FF0000: M20,10 C20,15.523 15.523,20 10,20 C4.477,20 0,15.523 0,10 \
                         C0,4.477 4.477,0 10,0 C15.523,0 20,4.477 20,10 Z"
        ]
    );
    // From the right, against the clock, to the top.
    let quarter = i16s(&[0, 10, 10, 20, 21, 21, 0, 0]);
    let arc = "M20,10 C20,4.477 15.523,0 10,0";
    assert_eq!(
        draw(&[(0x0817, quarter.clone())]),
        [format!("stroke #000000 1: {arc}")]
    );
    let shape = |kind| draw(&with(&filled(), &[(kind, quarter.clone())]));
    assert_eq!(shape(0x0830), [format!("fill #FF0000: {arc} Z")]);
    assert_eq!(shape(0x081A), [format!("fill #FF0000: {arc} L10,10 Z")]);
    let round = draw(&with(&filled(), &[(0x061C, i16s(&[10, 20, 31, 41, 0, 0]))]));
    assert!(round[0].starts_with("fill #FF0000: M"), "{round:?}");
    assert_eq!(round[0].matches('C').count(), 4);
    let dot = (0x041F, bytes().u32(&[RED]).i16(&[7, 5]).0);
    assert_eq!(
        draw(&[dot]),
        ["fill #FF0000 nonzero: M5,7 L6,7 L6,8 L5,8 Z"]
    );
}

#[test]
fn clips_and_saved_states() {
    let line = || (0x0213, i16s(&[0, 50]));
    let clip = (0x0416, i16s(&[40, 40, 0, 0]));
    let records = [
        (0x001E, Vec::new()),
        clip.clone(),
        line(),
        (0x0127, i16s(&[-1])),
        line(),
    ];
    assert_eq!(
        draw(&records),
        [
            "clip nonzero: M0,0 L40,0 L40,40 L0,40 Z",
            "stroke #000000 1: M0,0 L50,0",
            "unclip",
            "stroke #000000 1: M0,0 L50,0"
        ]
    );
    let moved = draw(&[clip.clone(), (0x0220, i16s(&[7, 5])), line()]);
    assert_eq!(moved[0], "clip nonzero: M5,7 L45,7 L45,47 L5,47 Z");
    let hole = draw(&[(0x0415, i16s(&[20, 20, 10, 10])), line()]);
    assert!(
        hole[0].ends_with("Z M10,10 L20,10 L20,20 L10,20 Z"),
        "{hole:?}"
    );
    // No region is no clip, wherever the first object is.
    let none = [clip.clone(), (0x012C, i16s(&[0])), line()];
    assert_eq!(draw(&none), ["stroke #000000 1: M0,0 L50,0"]);
    let object = with(&[pen(0, 1, 0)], &none);
    assert_eq!(draw(&object), ["stroke #000000 1: M0,0 L50,0"]);
}

#[test]
fn a_clip_that_is_not_carried_out_exactly_is_named() {
    let named = |records: &[Record], damaged: bool| {
        let picture = open(records);
        let mut names = vec!["clips that are not followed"];
        names.extend(damaged.then_some("damaged records"));
        assert_eq!(left_out(&picture), names, "{records:?}");
    };
    let clip = || (0x0416, i16s(&[40, 40, 0, 0]));
    let region = || (0x06FF, vec![0; 20]);
    let choose = |place: i16| (0x012C, i16s(&[place]));
    // Whether it hides anything makes no difference: nothing is drawn in any of these.
    //
    // A region of its own, chosen by either record, and a place without one.
    named(&[region(), choose(0)], false);
    named(&[region(), clip(), choose(0)], false);
    named(&[pen(0, 1, 0), region(), select(1)], false);
    named(&[pen(0, 1, 0), region(), choose(1)], false);
    named(&[pen(0, 1, 0), pen(0, 1, 0), choose(1)], false);
    named(&[choose(9)], false);
    // A saved state that is not there, and rectangles whose corners change sides.
    for index in [-1, 0, 1, 7] {
        named(&[clip(), (0x0127, i16s(&[index]))], false);
        assert_eq!(draw(&[(0x0127, i16s(&[index])), clip()]), [""; 0]);
    }
    for [bottom, right, top, left] in [[10, 20, 20, 10], [20, 10, 10, 20]] {
        named(&[(0x0415, i16s(&[bottom, right, top, left]))], false);
        let text = i16s(&[0, 0, 1, 4, left, top, right, bottom, 0x41]);
        named(&[(0x0A32, text)], false);
        let any = draw(&[(0x0416, i16s(&[bottom, right, top, left])), a_line()]);
        assert_eq!(any[0], "clip nonzero: M10,10 L20,10 L20,20 L10,20 Z");
    }
    // One of a picture whose layout is from right to left, before it or after it: something else
    // may be in it.
    let layout = || (0x0149, i16s(&[1, 0]));
    for records in [[clip(), layout()], [layout(), clip()]] {
        let names = ["clips that are not followed", "some drawing records"];
        assert_eq!(left_out(&open(&records)), names);
    }
    // Records that end early.
    for (kind, numbers) in [(0x0220, 1), (0x0415, 3), (0x0416, 3), (0x012C, 0)] {
        named(&[(kind, i16s(&[0; 3][..numbers]))], true);
    }
}

const CLIPS: &str = "clips that are not followed";

/// `records` before a clip and after it: whether it is followed then and then, in a picture that
/// has a header or takes its place from its first window.
fn follows(records: &[Record], placed: bool) -> (bool, bool) {
    let clip = [(0x0416, i16s(&[40, 40, 0, 0]))];
    let followed = |records: &[Record]| {
        let picture = if placed {
            open(records)
        } else {
            let last = (0x020C, i16s(&[100, 200]));
            let all = [records, &[(0x012C, i16s(&[0])), last]].concat();
            let file = bare_wmf(&all);
            Metafile::from_bytes(&file, &Limits::default()).expect("a picture")
        };
        !left_out(&picture).iter().any(|name| name == CLIPS)
    };
    assert!(followed(records), "{records:?}");
    let after = [records, &clip].concat();
    let before = [&clip, records].concat();
    (followed(&after), followed(&before))
}

/// Records that place what is drawn next, a clip before them and after them.
#[test]
fn a_clip_stays_where_it_is_when_the_units_move() {
    let mode = |mode: i16| (0x0103, i16s(&[mode]));
    let window = |x: i16, y: i16| (0x020C, i16s(&[y, x]));
    let origin = (0x020B, i16s(&[5, 7]));
    let scale = |ratios: [i16; 4]| (0x0410, i16s(&ratios));
    let (always, before, never) = ((true, true), (true, false), (false, false));
    for (records, expected) in [
        // The viewport of a device whose units are not those of the picture.
        (vec![(0x020D, i16s(&[700, 0]))], before),
        (vec![(0x020E, i16s(&[50, 100]))], before),
        (vec![(0x0211, i16s(&[0, 700]))], before),
        (vec![(0x0412, i16s(&[2, 1, 2, 1]))], before),
        // Units of the device in place of parts of the frame, and back again.
        (vec![mode(1)], before),
        (vec![mode(2)], before),
        (vec![mode(7)], before),
        (vec![mode(8)], always),
        (vec![mode(1), mode(8)], before),
        // The window of the picture.
        (vec![origin.clone()], always),
        (vec![window(400, 300)], always),
        (vec![window(-400, 300)], always),
        (vec![scale([4, 1, 2, 1])], always),
        // By numbers that the two documents give in other units.
        (vec![(0x020F, i16s(&[5, 0]))], before),
        (vec![(0x020F, i16s(&[0, 5]))], before),
        (vec![(0x020F, i16s(&[0, 0]))], always),
        // An extent of nothing, and a scale of nothing or by nothing.
        (vec![window(0, 100)], never),
        (vec![window(100, 0)], never),
        (vec![scale([1, 0, 1, 1])], never),
        (vec![scale([1, 1, 1, 0])], never),
        (vec![scale([0, 1, 1, 1])], never),
        // Records that end early, a mode there is none of, and layouts there are none of.
        (vec![(0x020B, Vec::new())], never),
        (vec![(0x020C, Vec::new())], never),
        (vec![(0x020F, Vec::new())], never),
        (vec![(0x0410, Vec::new())], never),
        (vec![(0x020D, i16s(&[5]))], never),
        (vec![(0x020E, i16s(&[5]))], never),
        (vec![(0x0211, i16s(&[5]))], never),
        (vec![(0x0412, i16s(&[1, 1, 1]))], never),
        (vec![(0x0103, Vec::new())], never),
        (vec![(0x0127, Vec::new())], never),
        (vec![(0x0149, Vec::new())], never),
        (vec![mode(9)], never),
        (vec![(0x0149, i16s(&[2, 0]))], never),
        (vec![(0x0149, i16s(&[8, 0]))], always),
        // In fixed units the extents change nothing; for the same on both axes the viewport is
        // adjusted to them.
        (vec![mode(1), window(0, 9)], before),
    ] {
        assert_eq!(follows(&records, true), expected, "{records:?}");
    }
    let clip = || (0x0416, i16s(&[40, 40, 0, 0]));
    let named = |records: &[Record]| {
        assert_eq!(left_out(&open(records)), [CLIPS], "{records:?}");
    };
    // What moves against a clip by an origin or an extent that is not known.
    let moved = || (0x020F, i16s(&[5, 0]));
    let shape = || (0x041B, i16s(&[40, 40, 0, 0]));
    for (before, change, followed) in [
        (vec![moved()], origin.clone(), false),
        (vec![moved()], window(400, 300), false),
        (vec![moved()], scale([4, 1, 2, 1]), false),
        (vec![moved(), origin.clone()], origin.clone(), true),
        (vec![moved(), origin.clone()], window(400, 300), true),
        (vec![moved(), window(9, 9)], window(400, 300), false),
        (vec![mode(1), mode(8)], window(400, 300), false),
        (vec![mode(1), mode(8)], origin.clone(), true),
        (vec![mode(1), mode(8)], scale([4, 1, 2, 1]), true),
        (vec![mode(1), mode(8), window(9, 9)], window(400, 300), true),
    ] {
        let records = [before, vec![clip(), change, shape()]].concat();
        let expected: &[&str] = if followed { &[] } else { &[CLIPS] };
        assert_eq!(left_out(&open(&records)), expected, "{records:?}");
    }
    // A box cut out by its upper left and lower right corners, which are others where the axes of
    // the device run the other way.
    let viewport = |x: i16, y: i16| (0x020E, i16s(&[y, x]));
    let hole = || (0x0415, i16s(&[40, 40, 0, 0]));
    for (before, followed) in [
        (vec![mode(1)], true),
        (vec![mode(2)], false),
        (vec![mode(1), mode(8)], false),
        (vec![mode(1), mode(8), window(9, 9)], false),
        (vec![mode(1), mode(8), viewport(9, 9)], false),
        (vec![mode(1), mode(8), window(9, 9), viewport(9, 9)], true),
        (vec![mode(7), window(9, 9), viewport(9, 9)], true),
        (vec![viewport(9, 9)], true),
        (vec![viewport(-9, 9)], false),
        (vec![viewport(9, 0)], false),
        (vec![(0x0412, i16s(&[1, 1, 1, 2]))], true),
        (vec![(0x0412, i16s(&[1, 1, -1, 2]))], false),
        (vec![(0x0412, i16s(&[0, 1, 1, 2]))], false),
        // A mode of fixed units ignores the extents.
        (vec![mode(1), viewport(-9, 9)], true),
        (vec![mode(1), (0x0412, i16s(&[1, 1, -1, 2]))], true),
    ] {
        let records = [before, vec![hole(), shape()]].concat();
        let named = left_out(&open(&records)).iter().any(|name| name == CLIPS);
        assert_eq!(named, !followed, "{records:?}");
    }
    for (set, expected) in [(1, true), (7, false)] {
        for extent in [window(400, 300), scale([4, 1, 2, 1])] {
            let picture = open(&[mode(set), clip(), extent, a_line()]);
            assert_eq!(left_out(&picture).is_empty(), expected, "{set}");
        }
        assert_eq!(
            left_out(&open(&[mode(set), clip(), mode(set)])).is_empty(),
            expected
        );
        assert_eq!(
            left_out(&open(&[mode(set), clip(), origin.clone()])),
            [""; 0]
        );
    }
    // The clip and the units of a saved state belong together.
    let save = || (0x001E, Vec::new());
    let restore = || (0x0127, i16s(&[-1]));
    let viewport = || (0x020D, i16s(&[700, 0]));
    let within = [save(), viewport(), clip(), restore(), a_line()];
    assert_eq!(left_out(&open(&within)), [""; 0]);
    let around = [clip(), save(), (0x012C, i16s(&[0])), viewport(), restore()];
    assert_eq!(left_out(&open(&around)), [""; 0]);
    named(&[clip(), save(), viewport(), restore()]);
    // How far the area GDI starts with reaches into the picture is not known once it has moved.
    let by = || (0x0220, i16s(&[10, 0]));
    assert_eq!(left_out(&open(&[clip(), by()])), [""; 0]);
    assert_eq!(left_out(&open(&[mode(1), clip(), by()])), [CLIPS]);
    named(&[viewport(), clip(), by()]);
    named(&[viewport(), clip(), (0x012C, i16s(&[0])), clip(), by()]);
    let nowhere = [viewport(), clip(), (0x0220, i16s(&[0, 0]))];
    assert_eq!(left_out(&open(&nowhere)), [""; 0]);
    named(&[by()]);
    named(&[(0x0415, i16s(&[20, 20, 10, 10])), by()]);
}

#[test]
fn a_picture_without_a_header_has_no_units_before_its_first_window() {
    let window = || (0x020C, i16s(&[100, 200]));
    let origin = || (0x020B, i16s(&[5, 7]));
    let scale = || (0x0410, i16s(&[4, 1, 2, 1]));
    for records in [vec![window()], vec![origin()], vec![scale()]] {
        assert_eq!(follows(&records, false), (true, false), "{records:?}");
        let set = [&[window()], &records[..]].concat();
        let clip = (0x0416, i16s(&[40, 40, 0, 0]));
        let file = bare_wmf(&[&[window(), clip.clone()], &records[..]].concat());
        let picture = Metafile::from_bytes(&file, &Limits::default()).expect("a picture");
        assert_eq!(left_out(&picture), [""; 0], "{records:?}");
        assert!(follows(&set, false).0, "{set:?}");
        // Back to a state without a window.
        let saved = [
            (0x001E, Vec::new()),
            window(),
            (0x0127, i16s(&[-1])),
            clip,
            records[0].clone(),
        ];
        let picture = Metafile::from_bytes(&bare_wmf(&saved), &Limits::default());
        assert_eq!(left_out(&picture.expect("a picture")), [CLIPS]);
    }
    // Where the edge of the picture is, and so how far a clip can be moved, is known from its first
    // window on, but not where the viewport is another one than all of the frame.
    let clip = || (0x0416, i16s(&[40, 40, 0, 0]));
    let by = || (0x0220, i16s(&[10, 0]));
    let viewport = || (0x020D, i16s(&[0, 0]));
    for (records, names) in [
        (vec![window(), clip(), by()], &[][..]),
        (vec![viewport(), window(), clip(), by()], &[CLIPS]),
        (vec![window(), viewport(), clip(), by()], &[CLIPS]),
        (vec![viewport(), window(), clip()], &[]),
    ] {
        let picture = Metafile::from_bytes(&bare_wmf(&records), &Limits::default());
        assert_eq!(left_out(&picture.expect("a picture")), names, "{records:?}");
    }
    // One whose size no record gives: nothing says where its edge is.
    let clip = (0x0416, i16s(&[40, 40, 0, 0]));
    let shape = (0x041B, i16s(&[30, 30, 0, 0]));
    let still = bare_wmf(&[clip.clone(), shape.clone()]);
    let moved = bare_wmf(&[clip, (0x0220, i16s(&[5, 5])), shape]);
    for (file, names) in [(still, &[][..]), (moved, &[CLIPS])] {
        let picture = Metafile::from_bytes(&file, &Limits::default()).expect("a picture");
        assert_eq!(left_out(&picture), names);
    }
}

/// Excel puts such brackets into the pictures of its workbooks (docProps/thumbnail.wmf of
/// LibreOffice's `tdf110440.xlsx`): messages to a PostScript printer that save its clip, set it
/// to a path and restore it ([MS-WMF] 2.3.6.6), which change no clip of the picture.
#[test]
fn a_clip_of_postscript_alone_changes_nothing() {
    let message = |function: i16| (0x0626, i16s(&[0x1001, 4, function, 0]));
    let clip = (0x0416, i16s(&[40, 40, 0, 0]));
    let bracket = [
        message(0),
        a_line(),
        message(2),
        clip.clone(),
        a_line(),
        message(1),
    ];
    assert_eq!(draw(&bracket), draw(&[a_line(), clip, a_line()]));
}

fn a_line() -> Record {
    (0x0213, i16s(&[0, 50]))
}

#[test]
fn fills_without_a_bitmap_and_boxes_behind_texts() {
    let area = "M10,20 L40,20 L40,60 L10,60 Z";
    let place = [40, 30, 20, 10];
    let red = |record| draw(&with(&filled(), &[record]));
    let brushed = [format!("fill #FF0000 nonzero: {area}")];
    let copy = bytes().u32(&[0x00F0_0021]);
    assert_eq!(red((0x061D, copy.clone().i16(&place).0)), brushed);
    // Bitmap records without a bitmap, which hold a number more.
    assert_eq!(
        red((0x0940, copy.clone().i16(&[0, 0, 0]).i16(&place).0)),
        brushed
    );
    assert_eq!(
        red((0x0922, copy.clone().i16(&[0, 0, 0]).i16(&place).0)),
        brushed
    );
    assert_eq!(
        red((0x0B41, copy.clone().i16(&[0; 5]).i16(&place).0)),
        brushed
    );
    // With one, for an operation that does not look at it, and for one that does.
    let black = bytes()
        .u32(&[0x0000_0042])
        .i16(&[0, 0])
        .i16(&place)
        .raw(&[0; 44])
        .0;
    assert_eq!(
        red((0x0940, black)),
        [format!("fill #000000 nonzero: {area}")]
    );
    let copied = bytes()
        .u32(&[0x00CC_0020])
        .i16(&[0, 0])
        .i16(&place)
        .raw(&[0; 44])
        .0;
    let picture = open(&[(0x0940, copied)]);
    assert_eq!(
        (steps(&picture).len(), left_out(&picture)),
        (0, vec!["bitmaps".into()])
    );
    // The box behind a text.
    let text = |count: i16| {
        let blue = (0x0201, bytes().u32(&[0xFF_0000]).0);
        [
            blue,
            (0x0A32, i16s(&[0, 0, count, 2, 10, 20, 40, 60, 0x4141])),
        ]
    };
    assert_eq!(draw(&text(0)), [format!("fill #0000FF nonzero: {area}")]);
    assert_eq!(
        draw(&text(2)),
        [
            format!("fill #0000FF nonzero: {area}"),
            "text \"AA\" line 16 at 0,0 on #0000FF".into()
        ]
    );
}

#[test]
fn what_is_left_out_is_named() {
    let named = |record: Record| left_out(&open(&[record]));
    assert_eq!(named((0x0F43, vec![0; 60])), ["bitmaps"]);
    assert_eq!(
        named((0x012A, i16s(&[0]))),
        ["colours mixed with what lies under them"]
    );
    assert_eq!(named((0x0419, vec![0; 8])), ["some drawing records"]);
    assert_eq!(named((0x7777, Vec::new())), ["some drawing records"]);
    assert_eq!(named((0x041B, i16s(&[1, 1, 0]))), ["damaged records"]);
    assert_eq!(named((0x0626, vec![0; 12])), [""; 0]);
    let patterned = with(
        &filled()[..1],
        &[(0x0142, vec![0; 50]), select(0), select(1)],
    );
    let picture = open(&with(&patterned, &[(0x041B, i16s(&[9, 9, 0, 0]))]));
    assert_eq!(
        (steps(&picture).len(), left_out(&picture)),
        (0, vec!["hatched and patterned fills".into()])
    );
}

#[test]
fn damaged_pictures_are_refused_and_never_panic() {
    let read = |data: &[u8]| Metafile::from_bytes(data, &Limits::default());
    let malformed = |data: &[u8], at: usize| match read(data) {
        Err(Error::Malformed { offset, .. }) => assert_eq!(offset, at),
        other => panic!("{other:?}"),
    };
    let records = with(
        &filled(),
        &[(0x041B, i16s(&[9, 9, 0, 0])), (0x0325, i16s(&[1, 5, 5]))],
    );
    let good = wmf([0, 0, 200, 100], 144, &records);
    assert!(read(&good).is_ok());
    let first = 22 + 18;
    for words in [1_000_000_u32, u32::MAX, 2, 0] {
        let mut data = good.clone();
        data.splice(first..first + 4, words.to_le_bytes());
        malformed(&data, first);
    }
    malformed(&good[..first + 3], first);
    malformed(&good[..30], 0);
    malformed(&wmf([0, 0, 0, 100], 144, &records), 0);
    malformed(&wmf([0, 0, 200, 100], 0, &records), 0);
    for at in 0..good.len() {
        for byte in [0, 1, 0x7F, 0x80, 0xFF] {
            let mut data = good.clone();
            data[at] = byte;
            let _ = read(&data);
        }
    }
}

#[test]
fn errors_say_what_and_where() {
    let refused = Metafile::from_bytes(b"GIF89a", &Limits::default()).expect_err("no metafile");
    assert_eq!(
        refused.to_string(),
        "metafile: neither an EMF nor a WMF header at byte 0"
    );
    assert!(matches!(
        officewright_core::Error::from(refused),
        officewright_core::Error::Malformed(_)
    ));
    let limits = Limits::new().with_max_segments(1);
    let file = wmf([0, 0, 200, 100], 144, &[(0x0213, i16s(&[0, 50]))]);
    let limited = Metafile::from_bytes(&file, &limits).expect_err("two segments");
    assert_eq!(
        limited.to_string(),
        "metafile: more than 1 path segments at byte 40, a limit of the reader"
    );
    assert!(matches!(
        officewright_core::Error::from(limited),
        officewright_core::Error::LimitExceeded(_)
    ));
}

#[test]
fn records_that_change_nothing_leave_nothing_out() {
    for kind in [
        0x020D, 0x020E, 0x0211, 0x0412, 0x0035, 0x0037, 0x0105, 0x0107, 0x0108, 0x012E, 0x0139,
        0x0209, 0x020A, 0x0231, 0x0234, 0x0436, 0x0626,
    ] {
        assert_eq!(left_out(&open(&[(kind, vec![0; 8])])), [""; 0], "{kind:X}");
    }
    // A layout from right to left; the other flags turn nothing around.
    let layout = |flags| left_out(&open(&[(0x0149, i16s(&[flags, 0]))]));
    assert_eq!(layout(1), ["some drawing records"]);
    assert_eq!(layout(2), [""; 0]);
}

#[test]
fn every_kind_of_object_takes_a_place() {
    // A palette, a brush made of a bitmap, and a pen in the third place.
    let records = [
        (0x00F7, vec![0; 8]),
        (0x01F9, vec![0; 40]),
        pen(5, 0, 0),
        select(2),
        select(0),
        select(1),
        (0x041B, i16s(&[9, 9, 0, 0])),
    ];
    let picture = open(&records);
    assert_eq!(steps(&picture), [""; 0]);
    assert_eq!(left_out(&picture), ["hatched and patterned fills"]);
}

#[test]
fn a_box_ends_a_pixel_early_whatever_the_window() {
    let shape = |window: &[Record]| {
        let shape = [(0x041B, i16s(&[40, 40, 0, 0]))];
        draw(&[window, &filled(), &shape].concat())
    };
    // A quarter as large across, half as large down.
    assert_eq!(
        shape(&[(0x020C, i16s(&[200, 800]))]),
        ["fill #FF0000: M0,0 L9,0 L9,19 L0,19 Z"]
    );
    // Turned around on both axes, the right and the bottom are those of the picture.
    let around = [(0x020B, i16s(&[100, 200])), (0x020C, i16s(&[-100, -200]))];
    assert_eq!(
        shape(&around),
        ["fill #FF0000: M199,99 L160,99 L160,60 L199,60 Z"]
    );
}

#[test]
fn a_window_moves_and_scales_on_each_axis() {
    let line = || (0x0213, i16s(&[50, 100]));
    assert_eq!(
        draw(&[(0x020F, i16s(&[10, -20])), line()]),
        ["stroke #000000 1: M20,-10 L120,40"]
    );
    assert_eq!(
        draw(&[(0x0410, i16s(&[4, 1, 2, 3])), line()]),
        ["stroke #000000 1: M0,0 L66.667,200"]
    );
    for ratio in [[0, 1, 1, 1], [1, 1, 0, 1]] {
        assert_eq!(
            left_out(&open(&[(0x0410, i16s(&ratio))])),
            ["damaged records"]
        );
    }
}

#[test]
fn dashes_of_a_thin_pen_are_pixels() {
    let records = [pen(1, 0, 0), select(0), (0x0213, i16s(&[0, 50]))];
    let file = wmf([0, 0, 2000, 500], 1440, &records);
    let picture = Metafile::from_bytes(&file, &Limits::default()).expect("a picture");
    assert_eq!(
        steps(&picture),
        [
            "stroke #FFFFFF 10: M0,0 L50,0",
            "stroke #000000 10 [180 60]: M0,0 L50,0"
        ]
    );
}

#[test]
fn a_transparent_background_leaves_the_gaps_between_dashes_open() {
    let line = (0x0213, i16s(&[0, 50]));
    let drawn = |mode: i16| {
        let mode = (0x0102, i16s(&[mode]));
        draw(&[pen(1, 0, 0), select(0), mode, line.clone()]).len()
    };
    assert_eq!((drawn(1), drawn(2)), (1, 2));
}

#[test]
fn a_box_with_round_corners_has_their_height_first() {
    // Corners 20 high and 40 wide: straight from 20 to 79 across, from 10 to 39 down.
    let steps = draw(&with(
        &filled(),
        &[(0x061C, i16s(&[20, 40, 50, 100, 0, 0]))],
    ));
    for straight in ["L79,0", "L99,39", "L20,49", "L0,10"] {
        assert!(steps[0].contains(straight), "{straight} {}", steps[0]);
    }
}

#[test]
fn a_raster_operation_does_not_mix() {
    let copy = bytes().u32(&[0x0000_0042]).i16(&[9, 9, 0, 0]).0;
    let records = [(0x0104, i16s(&[11])), (0x061D, copy)];
    assert_eq!(
        draw(&records),
        ["fill #000000 nonzero: M0,0 L9,0 L9,9 L0,9 Z"]
    );
}

#[test]
fn bitmaps_drawn_larger_or_smaller() {
    let place = [40, 30, 20, 10];
    let area = "M10,20 L40,20 L40,60 L10,60 Z";
    // Without a bitmap, and with one the operation does not look at.
    let brushed = bytes().u32(&[0x00F0_0021]).i16(&[0; 5]).i16(&place).0;
    let black = bytes()
        .u32(&[0x0000_0042])
        .i16(&[0; 4])
        .i16(&place)
        .raw(&[0; 44])
        .0;
    for kind in [0x0B23, 0x0B41] {
        let drawn = |data: &[u8]| draw(&with(&filled(), &[(kind, data.to_vec())]));
        assert_eq!(drawn(&brushed), [format!("fill #FF0000 nonzero: {area}")]);
        assert_eq!(drawn(&black), [format!("fill #000000 nonzero: {area}")]);
    }
    for kind in [0x0D33, 0x0F43] {
        assert_eq!(left_out(&open(&[(kind, vec![0; 60])])), ["bitmaps"]);
    }
}

#[test]
fn a_text_counts_from_its_first_character() {
    let clear = (0x0102, i16s(&[1]));
    let draw = |record| draw(&[clear.clone(), record]);
    let plain = |count| draw((0x0521, i16s(&[count, 0x41, 5, 7])));
    assert_eq!(plain(0), [""; 0]);
    assert_eq!(plain(1), ["text \"A\" line 16 at 7,5"]);
    // Cut to a box, which is not filled.
    assert_eq!(
        draw((0x0A32, i16s(&[5, 7, 1, 5, 10, 20, 40, 60, 0x41]))),
        [
            "clip nonzero: M10,20 L40,20 L40,60 L10,60 Z",
            "text \"A\" line 16 at 7,5",
            "unclip"
        ]
    );
}

#[test]
fn the_header_is_that_of_a_metafile() {
    let good = bare_wmf(&[(0x020C, i16s(&[50, 100]))]);
    let read = |at: usize, value: i16| {
        let mut data = good.clone();
        data[at..at + 2].copy_from_slice(&value.to_le_bytes());
        Metafile::from_bytes(&data, &Limits::default())
            .map(|picture| (picture.width(), picture.height()))
            .map_err(|error| error.to_string())
    };
    // In memory or on a disk, of Windows 1 or 3.
    for (at, value) in [(0, 1), (0, 2), (4, 0x100), (4, 0x300)] {
        assert_eq!(read(at, value), Ok((100.0, 50.0)), "{at} {value}");
    }
    let refused = "metafile: neither an EMF nor a WMF header at byte 0";
    for (at, value) in [(0, 0), (0, 3), (2, 8), (4, 0x200)] {
        assert_eq!(read(at, value), Err(refused.into()), "{at} {value}");
    }
    let flat = Metafile::from_bytes(&wmf([0, 0, 200, 0], 144, &[]), &Limits::default());
    assert_eq!(
        flat.expect_err("no height").to_string(),
        "metafile: a WMF picture without a size at byte 0"
    );
}
