//! Lines of text: what is written, where, how large and in which font.

use super::{bare_wmf, bytes, emf, i16s, i32s, left_out, steps, wmf};
use crate::{Error, FontDesign, FontSize, Limits, Metafile, Step, Text};

const GREEN: i32 = 0xFF00;

/// A record of an EMF picture, and one of a WMF picture.
type Record = (u32, Vec<u8>);
type Short = (u16, Vec<u8>);

/// A picture whose pixel is a unit, with no box behind its texts.
fn open(records: &[Record]) -> Metafile {
    let clear = [(18, i32s(&[1]))];
    let file = emf((0, 0), (200, 100), &[&clear, records].concat());
    Metafile::from_bytes(&file, &Limits::default()).expect("a picture")
}

fn open_wmf(records: &[Short]) -> Metafile {
    let clear = [(0x0102, i16s(&[1]))];
    let file = wmf([0, 0, 200, 100], 144, &[&clear, records].concat());
    Metafile::from_bytes(&file, &Limits::default()).expect("a picture")
}

/// What a picture draws, with nothing left out.
fn whole(picture: &Metafile) -> Vec<String> {
    assert_eq!(left_out(picture), [""; 0]);
    steps(picture)
}

fn draw(records: &[Record]) -> Vec<String> {
    whole(&open(records))
}

fn texts(picture: &Metafile) -> Vec<&Text> {
    let mut texts = Vec::new();
    for step in picture.steps() {
        if let Step::Text(text) = step {
            texts.push(&**text);
        }
    }
    texts
}

/// Makes and selects a font: its height, width and escapement, and its bytes from italic to
/// pitch and family.
fn font(sizes: [i32; 3], weight: i32, look: [u8; 8], family: &str) -> [Record; 2] {
    let mut name: Vec<u8> = family.encode_utf16().flat_map(u16::to_le_bytes).collect();
    name.resize(64, 0);
    let [height, width, escapement] = sizes;
    let data = bytes()
        .i32(&[7, height, width, escapement, escapement, weight])
        .raw(&look)
        .raw(&name);
    [(82, data.0), (37, i32s(&[7]))]
}

fn plain(height: i32, width: i32, escapement: i32) -> [Record; 2] {
    font([height, width, escapement], 400, [0; 8], "Arial")
}

/// A text of EMR_EXTTEXTOUTW in a graphics mode, with the distances of its characters.
fn text_in(mode: i32, at: [i32; 2], text: &str, options: i32, advances: &[i32]) -> Record {
    let mut units: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let count = i32::try_from(units.len() / 2).expect("a short text");
    units.resize(units.len().next_multiple_of(4), 0);
    let end = 76 + i32::try_from(units.len()).expect("a short text");
    let distances = if advances.is_empty() { 0 } else { end };
    let data = bytes()
        .i32(&[0, 0, 0, 0, mode])
        .f32(&[1.0, 1.0])
        .i32(&at)
        .i32(&[count, 76, options, 10, 20, 40, 60, distances])
        .raw(&units)
        .i32(advances);
    (84, data.0)
}

fn text(at: [i32; 2], text: &str, advances: &[i32]) -> Record {
    text_in(1, at, text, 0, advances)
}

/// The window and the viewport of a page of any scales.
fn page(window: [i32; 2], viewport: [i32; 2]) -> [Record; 3] {
    [(17, i32s(&[8])), (9, i32s(&window)), (11, i32s(&viewport))]
}

fn all(parts: &[&[Record]]) -> Vec<Record> {
    parts.concat()
}

#[test]
fn a_font_is_as_high_as_its_em_or_its_line() {
    let at = |height, width| {
        draw(&all(&[
            &plain(height, width, 0),
            &[text([3, 4], "Ab", &[5, 6])],
        ]))
    };
    assert_eq!(at(-20, 0), ["text \"Ab\" em 20 at 3,4 [5 6]"]);
    assert_eq!(at(20, 0), ["text \"Ab\" line 20 at 3,4 [5 6]"]);
    assert_eq!(at(-20, 8), ["text \"Ab\" em 20 at 3,4 [5 6] average 8"]);
    // GDI takes the width without its sign.
    assert_eq!(at(-20, -8), ["text \"Ab\" em 20 at 3,4 [5 6] average 8"]);
    // A height of nothing leaves it to GDI, in pixels.
    assert_eq!(at(0, 0), ["text \"Ab\" line 16 at 3,4 [5 6]"]);
}

/// The text "Ab" of a graphics mode at 3, 4, 10 units high and its characters 5 and 6 units
/// wide, on a page of `viewport` for 100 units, on a device of 10 and `down` units a millimetre.
fn on_page(mode: i32, viewport: [i32; 2], escapement: i32, down: i32) -> Vec<String> {
    let mut file = emf(
        (0, 0),
        (100, 100),
        &all(&[
            &[(18, i32s(&[1]))],
            &page([100, 100], viewport),
            &plain(-10, 4, escapement),
            &[text_in(mode, [3, 4], "Ab", 0, &[5, 6])],
        ]),
    );
    // The height of the device, 200 mm.
    file[76..80].copy_from_slice(&(200 * down).to_le_bytes());
    let picture = Metafile::from_bytes(&file, &Limits::default()).expect("a picture");
    steps(&picture)
}

#[test]
fn the_page_stretches_a_font_of_the_advanced_mode_with_its_distances() {
    let on = |viewport, escapement| on_page(2, viewport, escapement, 10);
    assert_eq!(
        on([200, 300], 0),
        ["text \"Ab\" em 30 at 6,12 [10 12] average 8 stretch 0.667"]
    );
    // Turned, the text runs down the page and takes its scale.
    assert_eq!(
        on([200, 300], 900),
        ["text \"Ab\" em 20 at 6,12 [15 18] average 12 stretch 1.5 angle 90"]
    );
    // Where the units go up the page, a text stands upright all the same, and turns the same
    // way.
    assert_eq!(
        on([200, -300], 0),
        ["text \"Ab\" em 30 at 6,-12 [10 12] average 8 stretch 0.667"]
    );
    assert_eq!(
        on([200, -300], 900),
        ["text \"Ab\" em 20 at 6,-12 [15 18] average 12 stretch 1.5 angle 90"]
    );
}

#[test]
fn the_page_leaves_the_letters_of_the_compatible_mode_their_shapes() {
    let on = |viewport, escapement| on_page(1, viewport, escapement, 10);
    // As high as the scale down the page makes them, however they are turned.
    assert_eq!(
        on([200, 300], 0),
        ["text \"Ab\" em 30 at 6,12 [10 12] average 8"]
    );
    assert_eq!(
        on([200, 300], 900),
        ["text \"Ab\" em 30 at 6,12 [15 18] average 12 angle 90"]
    );
    assert_eq!(
        on([200, -300], 0),
        ["text \"Ab\" em 30 at 6,-12 [10 12] average 8"]
    );
    assert_eq!(
        on([200, -300], 900),
        ["text \"Ab\" em 30 at 6,-12 [15 18] average 12 angle 90"]
    );
}

#[test]
fn a_page_that_makes_up_for_the_shape_of_the_pixels_stretches_the_letters_too() {
    let on = |viewport, down| on_page(1, viewport, 0, down);
    let drawn = |stretch: &str| {
        [format!(
            "text \"Ab\" em 30 at 6,12 [10 12] average 8{stretch}"
        )]
    };
    // As much as the page stretches the distances, and no more than the pixels are.
    assert_eq!(on([200, 300], 15), drawn(" stretch 0.667"));
    assert_eq!(on([200, 300], 20), drawn(" stretch 0.667"));
    assert_eq!(on([200, 300], 12), drawn(" stretch 0.833"));
    // Not for pixels of the other shape, nor where the page leaves them as they are.
    assert_eq!(on([200, 300], 5), drawn(""));
    let even = ["text \"Ab\" em 30 at 9,12 [15 18] average 12"];
    assert_eq!(on([300, 300], 15), even);
    assert_eq!(on([300, 300], 5), even);
    // Pixels lower than wide.
    let wide = |stretch: &str| {
        [format!(
            "text \"Ab\" em 20 at 9,8 [15 18] average 12{stretch}"
        )]
    };
    assert_eq!(on([300, 200], 5), wide(" stretch 1.5"));
    assert_eq!(on([300, 200], 8), wide(" stretch 1.25"));
    assert_eq!(on([300, 200], 15), wide(""));
}

#[test]
fn a_font_without_a_height_stays_as_high_as_it_is() {
    let left = draw(&all(&[
        &page([100, 100], [200, 300]),
        &plain(0, 0, 0),
        &[text([0, 0], "A", &[])],
    ]));
    assert_eq!(left, ["text \"A\" line 16 at 0,0"]);
}

#[test]
fn the_world_turns_texts_of_the_advanced_mode_alone() {
    let world = |turn: [f32; 6]| (35, bytes().f32(&turn).0);
    let on = |mode, turn| {
        let picture = open(&all(&[
            &plain(-10, 0, 0),
            &[world(turn), text_in(mode, [3, 4], "Ab", 0, &[5, 6])],
        ]));
        (steps(&picture), left_out(&picture))
    };
    let drawn = |text: &str| (vec![text.to_owned()], Vec::new());
    // Twice as wide, three times as high.
    let larger = [2.0, 0.0, 0.0, 3.0, 0.0, 0.0];
    assert_eq!(
        on(2, larger),
        drawn("text \"Ab\" em 30 at 6,12 [10 12] stretch 0.667")
    );
    // A quarter turn with the clock.
    let quarter = [0.0, 1.0, -1.0, 0.0, 50.0, 0.0];
    assert_eq!(
        on(2, quarter),
        drawn("text \"Ab\" em 10 at 46,3 [5 6] angle -90")
    );
    // The other mode takes the place and the scale, but not the turn, and the letters keep
    // their shapes.
    assert_eq!(on(1, larger), drawn("text \"Ab\" em 30 at 6,12 [10 12]"));
    // Nothing of one without a width.
    let flat = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    assert_eq!(on(1, flat).0, [""; 0]);
    assert_eq!(on(1, quarter), drawn("text \"Ab\" em 10 at 46,3 [5 6]"));
    // A text in a mirror is not drawn, nor one of no height.
    let named = (Vec::new(), vec!["some text".to_owned()]);
    assert_eq!(on(2, [-1.0, 0.0, 0.0, 1.0, 50.0, 0.0]), named);
    assert_eq!(on(2, [1.0, 0.0, 0.0, 0.0, 50.0, 0.0]), named);
}

#[test]
fn the_alignment_says_where_the_point_is() {
    let aligned = |align| {
        let set = [(22, i32s(&[align]))];
        draw(&all(&[&plain(-9, 0, 0), &set, &[text([3, 4], "A", &[5])]])).concat()
    };
    for (align, place) in [
        (0, ""),
        (2, " Right Top"),
        (6, " Center Top"),
        (8, " Left Bottom"),
        (24, " Left Baseline"),
        (30, " Center Baseline"),
    ] {
        assert_eq!(aligned(align), format!("text \"A\" em 9 at 3,4{place} [5]"));
    }
    assert_eq!(aligned(0x100), "text \"A\" em 9 at 3,4 [5] from the right");
    let options = draw(&all(&[
        &plain(-9, 0, 0),
        &[text_in(1, [3, 4], "A", 0x80, &[5])],
    ]));
    assert_eq!(options, ["text \"A\" em 9 at 3,4 [5] from the right"]);
}

#[test]
fn texts_at_the_current_position_move_it() {
    let two = |align: i32, escapement, advances: &[i32]| {
        let start = [(22, i32s(&[align])), (27, i32s(&[50, 60]))];
        let texts = [text([1, 1], "Ab", advances), text([1, 1], "C", &[4])];
        draw(&all(&[&plain(-10, 0, escapement), &start, &texts]))
    };
    let placed = |first: &str, second: &str| {
        [
            format!("text \"Ab\" em 10 at 50,60{first}"),
            format!("text \"C\" em 10 at {second}"),
        ]
    };
    assert_eq!(two(1, 0, &[5, 6]), placed(" [5 6]", "61,60 [4]"));
    // Up the page, and to the left from a right end; from a middle not at all.
    assert_eq!(
        two(1, 900, &[5, 6]),
        placed(" [5 6] angle 90", "50,49 [4] angle 90")
    );
    assert_eq!(
        two(3, 0, &[5, 6]),
        placed(" Right Top [5 6]", "39,60 Right Top [4]")
    );
    assert_eq!(
        two(7, 0, &[5, 6]),
        placed(" Center Top [5 6]", "50,60 Center Top [4]")
    );
    // The font alone knows where the first one ends, here taken for half an em a character.
    assert_eq!(two(1, 0, &[]), placed("", "60,60 [4] goes on"));
    // A move in between gives a place again.
    let start = [(22, i32s(&[1])), (27, i32s(&[50, 60]))];
    let moved = [
        text([1, 1], "Ab", &[]),
        (27, i32s(&[7, 8])),
        text([1, 1], "C", &[4]),
        text([1, 1], "D", &[4]),
    ];
    assert_eq!(
        draw(&all(&[&plain(-10, 0, 0), &start, &moved]))[1..],
        [
            "text \"C\" em 10 at 7,8 [4]",
            "text \"D\" em 10 at 11,8 [4]"
        ]
    );
    // What goes on after a text of an unknown length ends at an unknown place too.
    let three = [
        text([1, 1], "Ab", &[]),
        text([1, 1], "C", &[4]),
        text([1, 1], "D", &[4]),
    ];
    assert_eq!(
        draw(&all(&[&plain(-10, 0, 0), &start, &three]))[2..],
        ["text \"D\" em 10 at 64,60 [4] goes on"]
    );
    // Up a page whose units grow up it.
    let page = page([100, 100], [200, -300]);
    let two = [text([1, 1], "Ab", &[5, 6]), text([1, 1], "C", &[4])];
    assert_eq!(
        draw(&all(&[&page, &plain(-10, 0, 900), &start, &two])),
        [
            "text \"Ab\" em 30 at 100,-180 [15 18] angle 90",
            "text \"C\" em 30 at 100,-213 [12] angle 90"
        ]
    );
}

#[test]
fn the_clip_of_a_text_ends_with_it() {
    let clipped = text_in(1, [3, 4], "A", 4, &[5]);
    let after = (43, i32s(&[0, 0, 100, 50]));
    let drawn = draw(&[(37, i32s(&[i32::MIN | 8])), clipped, after]);
    assert_eq!(
        drawn,
        [
            "clip nonzero: M10,20 L40,20 L40,60 L10,60 Z",
            "text \"A\" line 16 at 3,4 [5]",
            "unclip",
            "fill #FFFFFF: M0,0 L100,0 L100,50 L0,50 Z",
        ]
    );
}

#[test]
fn a_font_record_that_ends_early_has_zeros_for_the_rest() {
    let short = bytes().i32(&[7, -20, 0, 0, 0, 400]).raw(&[0; 8]);
    let short = short.raw(b"A\0r\0i\0a\0l\0\0\0");
    let picture = open(&all(&[
        &[(82, short.0), (37, i32s(&[7]))],
        &[text([3, 4], "A", &[5])],
    ]));
    assert_eq!(whole(&picture), ["text \"A\" em 20 at 3,4 [5]"]);
    assert_eq!(texts(&picture)[0].font.family, "Arial");
    // In the older format too, where the objects after it keep their numbers.
    let picture = open_wmf(&[
        (0x02FB, i16s(&[-20, 0, 0, 0])),
        (0x02FC, bytes().i16(&[0]).i32(&[GREEN]).i16(&[0]).0),
        (0x02FA, i16s(&[5, 0, 0, 0, 0])),
        (0x012D, i16s(&[0])),
        (0x012D, i16s(&[1])),
        (0x012D, i16s(&[2])),
        (0x041B, i16s(&[50, 100, 0, 0])),
        (0x0521, i16s(&[1, 0x41, 4, 3])),
    ]);
    let drawn = whole(&picture);
    assert_eq!(drawn.len(), 2, "{drawn:?}");
    assert!(drawn[0].starts_with("fill #00FF00"), "{drawn:?}");
    assert_eq!(drawn[1], "text \"A\" em 20 at 3,4");
}

#[test]
fn a_picture_without_a_size_goes_around_its_texts() {
    let font = bytes().i16(&[-10, 0, 0, 0, 400]).raw(&[0; 8]);
    let text = bytes().i16(&[20, 10, 2, 0]).raw(b"Ab").i16(&[5, 6]);
    let read = |alignment| {
        let file = bare_wmf(&[
            (0x0102, i16s(&[1])),
            (0x012E, i16s(&[alignment])),
            (0x02FB, font.0.clone()),
            (0x012D, i16s(&[0])),
            (0x0A32, text.0.clone()),
        ]);
        let picture = Metafile::from_bytes(&file, &Limits::default()).expect("a picture");
        let size = (picture.width(), picture.height());
        (size, whole(&picture).concat())
    };
    assert_eq!(
        read(0),
        ((11.0, 10.0), "text \"Ab\" em 10 at 0,0 [5 6]".to_owned())
    );
    // Four fifths of it above the baseline, about.
    assert_eq!(
        read(24),
        (
            (11.0, 10.0),
            "text \"Ab\" em 10 at 0,8 Left Baseline [5 6]".to_owned()
        )
    );
}

#[test]
fn texts_have_a_colour_and_a_box_of_the_background_while_it_is_opaque() {
    let colored = |mode| {
        let set = [
            (24, i32s(&[GREEN])),
            (25, i32s(&[0xFF])),
            (18, i32s(&[mode])),
        ];
        draw(&all(&[&plain(-9, 0, 0), &set, &[text([3, 4], "A", &[5])]]))
    };
    assert_eq!(colored(1), ["text \"A\" em 9 at 3,4 #00FF00 [5]"]);
    assert_eq!(
        colored(2),
        ["text \"A\" em 9 at 3,4 #00FF00 on #FF0000 [5]"]
    );
}

#[test]
fn a_font_has_the_looks_its_record_gives() {
    let read = |weight, look: [u8; 8], family: &str| {
        let picture = open(&all(&[
            &font([-9, 0, 0], weight, look, family),
            &[text([0, 0], "A", &[])],
        ]));
        texts(&picture)[0].font.clone()
    };
    let bold = read(700, [1, 0, 0, 0, 0, 0, 0, 0x22], "Имя");
    assert_eq!((bold.family.as_str(), bold.weight), ("Имя", 700));
    assert_eq!(
        (bold.italic, bold.underline, bold.strikethrough, bold.symbol),
        (true, false, false, false)
    );
    let lined = read(5000, [0, 1, 1, 2, 0, 0, 0, 0], "Wingdings");
    assert_eq!(lined.weight, 1000);
    assert_eq!(
        (
            lined.italic,
            lined.underline,
            lined.strikethrough,
            lined.symbol
        ),
        (false, true, true, true)
    );
    for (pitch, design) in [
        (0, FontDesign::Unknown),
        (0x12, FontDesign::Serif),
        (0x22, FontDesign::SansSerif),
        (0x31, FontDesign::Monospace),
        (0x30, FontDesign::Monospace),
        (0x01, FontDesign::Monospace),
        (0x42, FontDesign::Unknown),
    ] {
        let font = read(400, [0, 0, 0, 0, 0, 0, 0, pitch], "X");
        assert_eq!(font.design, design, "{pitch:X}");
    }
}

#[test]
fn the_fonts_of_windows_can_be_selected() {
    let selected = |stock: i32| {
        let picture = open(&[(37, i32s(&[i32::MIN + stock])), text([0, 0], "A", &[])]);
        let text = texts(&picture)[0].clone();
        (text.font.family.clone(), text.font.weight, text.size)
    };
    for (stock, family, weight, size) in [
        (10, "Courier New", 400, 13.0),
        (11, "Courier New", 400, 13.0),
        (12, "Microsoft Sans Serif", 400, 13.0),
        (13, "System", 700, 16.0),
        (17, "Microsoft Sans Serif", 400, 13.0),
    ] {
        let expected = (family.to_owned(), weight, FontSize::Line(size));
        assert_eq!(selected(stock), expected, "{stock}");
    }
    // The one that is selected at first.
    let first = open(&[text([0, 0], "A", &[])]);
    assert_eq!(texts(&first)[0].font.family, "System");
}

#[test]
fn characters_of_two_units_are_as_wide_as_both() {
    let drawn = draw(&all(&[
        &plain(-9, 0, 0),
        &[text([0, 0], "a😀b", &[5, 6, 1, 7])],
    ]));
    assert_eq!(drawn, ["text \"a😀b\" em 9 at 0,0 [5 7 7]"]);
    // Each distance across with one down after it.
    let down = text_in(1, [0, 0], "ab", 0x2000, &[5, 0, 6, 0]);
    let drawn = draw(&all(&[&plain(-9, 0, 0), &[down]]));
    assert_eq!(drawn, ["text \"ab\" em 9 at 0,0 [5 6]"]);
}

#[test]
fn texts_of_bytes_are_in_the_code_page_of_the_font() {
    let bytes_in = |charset: u8, letters: &[u8]| {
        let count = i32::try_from(letters.len()).expect("a short text");
        let data = bytes()
            .i32(&[0, 0, 0, 0, 1])
            .f32(&[1.0, 1.0])
            .i32(&[0, 0, count, 76, 0, 0, 0, 0, 0, 0])
            .raw(letters);
        let look = [0, 0, 0, charset, 0, 0, 0, 0];
        open(&all(&[&font([-9, 0, 0], 400, look, "X"), &[(83, data.0)]]))
    };
    for (charset, letters, read) in [
        (0, &[0x41, 0x80, 0xE9][..], "A€é"),
        (1, &[0x93, 0x94], "“”"),
        (238, &[0x9C, 0xB9], "śą"),
        (204, &[0xC6, 0xF3, 0xEA], "Жук"),
        (161, &[0xE1, 0xF9], "αω"),
        (162, &[0xFE, 0xF0], "şğ"),
        (177, &[0xE0, 0xFA], "את"),
        (178, &[0xC7, 0xED], "اي"),
        (186, &[0xF0, 0xFE], "šž"),
        (163, &[0xD0, 0xFE], "Đ₫"),
        (222, &[0xA1, 0xDF], "ก฿"),
        (2, &[0x41, 0xB7], "\u{F041}\u{F0B7}"),
        (255, &[0x81, 0xE1], "üß"),
        (134, &[0x41], "A"),
    ] {
        assert_eq!(
            whole(&bytes_in(charset, letters)),
            [format!("text {read:?} em 9 at 0,0")],
            "{charset}"
        );
    }
    // Characters of two bytes are not read.
    let chinese = bytes_in(134, &[0xD6, 0xD0]);
    assert_eq!(
        (steps(&chinese), left_out(&chinese)),
        (Vec::new(), vec!["some text".to_owned()])
    );
}

#[test]
fn a_font_of_symbols_has_them_where_windows_puts_them() {
    let symbols = |characters: &str| {
        let look = [0, 0, 0, 2, 0, 0, 0, 0];
        let records = all(&[
            &font([-9, 0, 0], 400, look, "Symbol"),
            &[text([0, 0], characters, &[])],
        ]);
        texts(&open(&records))[0].text.clone()
    };
    assert_eq!(symbols("a\u{B7}"), "\u{F061}\u{F0B7}");
    assert_eq!(symbols("\u{F061}α\t"), "\u{F061}α\t");
}

#[test]
fn records_of_several_texts_and_of_small_ones() {
    let several = |kind: u32, letters: &[u8], size: i32| {
        // Two texts of a character each, whose letters are after both.
        let one = |x: i32, at: i32| [x, 4, 1, at, 0, 0, 0, 0, 0, 0];
        let data = bytes()
            .i32(&[0, 0, 0, 0, 1])
            .f32(&[1.0, 1.0])
            .i32(&[2])
            .i32(&one(3, 120))
            .i32(&one(30, 120 + size))
            .raw(letters);
        draw(&all(&[&plain(-9, 0, 0), &[(kind, data.0)]]))
    };
    let both = ["text \"A\" em 9 at 3,4", "text \"B\" em 9 at 30,4"];
    assert_eq!(several(96, b"AB", 1), both);
    assert_eq!(several(97, b"A\0B\0", 2), both);

    let small = |options: i32, rest: &[u8]| {
        let data = bytes()
            .i32(&[3, 4, 2, options, 1])
            .f32(&[1.0, 1.0])
            .raw(rest);
        draw(&all(&[&plain(-9, 0, 0), &[(108, data.0)]]))
    };
    let letters = ["text \"Aé\" em 9 at 3,4"];
    assert_eq!(small(0x300, b"A\xE9"), letters);
    assert_eq!(small(0x100, b"A\0\xE9\0"), letters);
    let boxed = bytes().i32(&[10, 20, 40, 60]).raw(b"A\xE9").0;
    assert_eq!(
        small(0x202, &boxed),
        [
            "fill #FFFFFF nonzero: M10,20 L40,20 L40,60 L10,60 Z",
            letters[0]
        ]
    );
}

#[test]
fn texts_that_cannot_be_drawn_are_named() {
    let named = |records: &[Record]| {
        let picture = open(records);
        (steps(&picture), left_out(&picture))
    };
    let some = |drawn: &[&str]| {
        let drawn: Vec<String> = drawn.iter().map(|&step| step.into()).collect();
        (drawn, vec!["some text".to_owned()])
    };
    // The numbers of glyphs, whose box is drawn.
    assert_eq!(
        named(&[text_in(1, [0, 0], "A", 0x12, &[])]),
        some(&["fill #FFFFFF nonzero: M10,20 L40,20 L40,60 L10,60 Z"])
    );
    // The outlines of letters in a path.
    assert_eq!(
        named(&[(59, Vec::new()), text([0, 0], "A", &[]), (60, Vec::new())]),
        some(&[])
    );
    // Characters that are not in the record; distances that are not are the font's own.
    let cut = |count: i32, distances: i32| {
        let data = bytes()
            .i32(&[0, 0, 0, 0, 1])
            .f32(&[1.0, 1.0])
            .i32(&[0, 0, count, 76, 0, 0, 0, 0, 0, distances])
            .raw(b"A\0B\0");
        named(&[(84, data.0)])
    };
    let damaged = (Vec::new(), vec!["damaged records".to_owned()]);
    assert_eq!(cut(3, 0), damaged);
    assert_eq!(cut(i32::MAX, 0), damaged);
    let read = (vec!["text \"AB\" line 16 at 0,0".to_owned()], Vec::new());
    assert_eq!(cut(2, 0), read);
    assert_eq!(cut(2, 78), read);
}

#[test]
fn every_character_counts_however_often_a_record_names_it() {
    // 100 texts, each of the same 1,000 characters.
    let one = [0, 0, 1000, 36 + 100 * 40, 0, 0, 0, 0, 0, 0];
    for options in [0, 0x10] {
        let mut text = one;
        text[4] = options;
        let data = bytes()
            .i32(&[0, 0, 0, 0, 1])
            .f32(&[1.0, 1.0])
            .i32(&[100])
            .i32(&text.repeat(100))
            .raw(&[0x41; 1000]);
        let file = emf((0, 0), (200, 100), &[(96, data.0)]);
        let read = |most| Metafile::from_bytes(&file, &Limits::default().with_max_segments(most));
        assert!(read(100_000).is_ok());
        assert!(matches!(read(99_999), Err(Error::LimitExceeded { .. })));
    }
    let two = (0x0521, i16s(&[2, 0x4141, 0, 0]));
    let file = wmf([0, 0, 200, 100], 144, &[two.clone(), two]);
    let read = |most| Metafile::from_bytes(&file, &Limits::default().with_max_segments(most));
    assert!(read(4).is_ok());
    assert!(matches!(read(3), Err(Error::LimitExceeded { .. })));
}

#[test]
fn spaces_and_characters_are_set_apart() {
    let spaced = |extra: i32, count: i32| {
        let set = [(120, i32s(&[extra, count]))];
        draw(&all(&[&plain(-9, 0, 0), &set, &[text([0, 0], "a b", &[])]])).concat()
    };
    assert_eq!(spaced(12, 4), "text \"a b\" em 9 at 0,0 spaces 3");
    assert_eq!(spaced(12, 0), "text \"a b\" em 9 at 0,0");
    let wmf = open_wmf(&[
        (0x0108, i16s(&[2])),
        (0x020A, i16s(&[4, 12])),
        (0x0521, i16s(&[2, 0x2061, 0, 0])),
    ]);
    assert_eq!(
        whole(&wmf),
        ["text \"a \" line 16 at 0,0 spacing 2 spaces 3"]
    );
}

#[test]
fn texts_of_the_older_format() {
    let font = |height, charset: u8, family: &[u8]| {
        let mut family = family.to_vec();
        family.resize(family.len().next_multiple_of(2), 0);
        let data = bytes()
            .i16(&[height, 3, 900, 900, 700])
            .raw(&[1, 1, 0, charset, 0, 0, 0, 0x12])
            .raw(&family);
        [(0x02FB, data.0), (0x012D, i16s(&[0]))]
    };
    let draw = |records: &[&[Short]]| open_wmf(&records.concat());
    // Placed by its baseline, in green, with the distances between its characters.
    let set = [
        (0x012E, i16s(&[24])),
        (0x0209, bytes().i32(&[GREEN]).0),
        (
            0x0A32,
            bytes()
                .i16(&[60, 50, 3, 0])
                .raw(b"\xC6\xF3\xEA\0")
                .i16(&[5, 6, 7])
                .0,
        ),
    ];
    let picture = draw(&[&font(-10, 204, b"Times New Roman\0rest"), &set]);
    assert_eq!(
        whole(&picture),
        ["text \"Жук\" em 10 at 50,60 #00FF00 Left Baseline [5 6 7] average 3 angle 90"]
    );
    let read = texts(&picture)[0];
    assert_eq!(read.font.family, "Times New Roman");
    assert_eq!((read.font.weight, read.font.italic), (700, true));
    assert_eq!(
        (read.font.underline, read.font.strikethrough),
        (true, false)
    );
    assert_eq!(read.font.design, FontDesign::Serif);
    // Fewer distances than characters are none.
    let few = [(
        0x0A32,
        bytes().i16(&[60, 50, 3, 0]).raw(b"abc\0").i16(&[5, 6]).0,
    )];
    assert_eq!(
        whole(&draw(&[&font(10, 0, b"Arial"), &few])),
        ["text \"abc\" line 10 at 50,60 average 3 angle 90"]
    );
    // Each distance with one down after it.
    let down = [(
        0x0A32,
        bytes()
            .i16(&[60, 50, 3, 0x2000])
            .raw(b"abc\0")
            .i16(&[5, 1, 6, 2, 7, 3])
            .0,
    )];
    assert_eq!(
        whole(&draw(&[&font(10, 0, b"Arial"), &down])),
        ["text \"abc\" line 10 at 50,60 [5 6 7] average 3 angle 90"]
    );
    // Numbers of glyphs, and characters of two bytes.
    let glyphs = [(0x0A32, bytes().i16(&[60, 50, 2, 0x10]).raw(b"ab").0)];
    let chinese = [(0x0521, bytes().i16(&[2]).raw(b"\xD6\xD0").i16(&[0, 0]).0)];
    for (charset, text) in [(0, &glyphs), (134, &chinese)] {
        let picture = draw(&[&font(10, charset, b"X"), text]);
        assert_eq!(
            (steps(&picture), left_out(&picture)),
            (Vec::new(), vec!["some text".to_owned()])
        );
    }
}
