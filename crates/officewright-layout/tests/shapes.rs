//! What shapes draw, in the line of text: a line across its frame, and a rectangle's fill,
//! bevel and outline; and the height of a line that holds only a low object. With the test
//! fonts of tests/fonts/ at the repository root, which keep their own licenses
//! (THIRD-PARTY-NOTICES.md) and are not part of this crate, so this test is not in the
//! published crate.
#![cfg(feature = "fuzzing")]

use std::path::Path;

use officewright_core::{Color, Pt};
use officewright_font::FontBook;
use officewright_layout::fuzzing::{self, Painted};
use officewright_layout::ir::{
    Bevel, BreakClear, Document, Inline, InlineObject, LineDash, ObjectContent, Paragraph,
    RunFonts, RunStyle, RunStyleId, Shape, ShapeGeometry, ShapeLine, Size,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn book() -> TestResult<FontBook> {
    let mut book = FontBook::new();
    book.add_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fonts"))?;
    Ok(book)
}

/// A document with one run style, Liberation Sans at 11 pt.
fn document() -> (Document, RunStyleId) {
    let mut document = Document::default();
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Liberation Sans"))
            .with_size(Pt(11.0)),
    );
    (document, style)
}

/// A paragraph that holds only an object in the line showing `shape` in a frame of
/// `width` by `height`.
fn holding(style: RunStyleId, shape: Shape, width: f64, height: f64) -> Paragraph {
    let object = InlineObject::new(
        ObjectContent::Shape(shape),
        Size::new(Pt(width), Pt(height)),
    );
    Paragraph::new(style).with_inlines([Inline::Object(object)])
}

/// The lines of the dump that start with `kind`.
fn items<'a>(painted: &'a Painted, kind: &str) -> Vec<&'a str> {
    painted
        .text()
        .lines()
        .filter(|line| line.starts_with(kind))
        .collect()
}

/// Where the text of the last paragraph is drawn down the column, in twips: the baseline
/// of its first glyph run.
fn last_baseline(painted: &Painted) -> i64 {
    let run = items(painted, "glyphs").pop().unwrap_or_default();
    let place = run
        .split(' ')
        .find_map(|word| word.strip_prefix('@'))
        .unwrap_or_default();
    place
        .split_once(',')
        .and_then(|(_, y)| y.parse().ok())
        .unwrap_or_default()
}

/// A dashed line in the line of text, 200 pt long and of no height, is drawn along its
/// frame on the baseline, from the frame's left end, with the preset's dashes.
#[test]
fn a_line_is_drawn_across_its_frame_with_its_dashes() -> TestResult {
    let book = book()?;
    let (document, style) = document();
    let line = ShapeLine::default()
        .with_width(Pt(1.0))
        .with_color(Color::rgb(0x12, 0x34, 0x56))
        .with_dash(LineDash::Dash);
    let shape = Shape::new(ShapeGeometry::LineDown).with_line(Some(line));
    let painted = fuzzing::paint(
        &book,
        &document,
        &[holding(style, shape, 200.0, 0.0)],
        300.0,
    );
    let lines = items(&painted, "line ");
    assert_eq!(lines.len(), 1, "{}", painted.text());
    let words: Vec<&str> = lines[0].split(' ').collect();
    let (from, to) = (words[1], words[2]);
    let (from_x, from_y) = from.split_once(',').unwrap_or_default();
    let (to_x, to_y) = to.split_once(',').unwrap_or_default();
    assert_eq!((from_x, to_x), ("0", "4000"));
    assert_eq!(from_y, to_y);
    assert_eq!(&words[3..], ["20", "shape-dash", "#123456"]);
    Ok(())
}

/// A line that rises runs from its frame's bottom left corner to its top right one; one
/// that falls from the top left to the bottom right.
#[test]
fn a_line_runs_from_corner_to_corner_as_its_geometry_says() -> TestResult {
    let book = book()?;
    let (document, style) = document();
    let line = Some(ShapeLine::default());
    let ends = |geometry| -> Vec<String> {
        let shape = Shape::new(geometry).with_line(line);
        let painted = fuzzing::paint(
            &book,
            &document,
            &[holding(style, shape, 100.0, 50.0)],
            300.0,
        );
        let found = items(&painted, "line ");
        assert_eq!(found.len(), 1, "{}", painted.text());
        found[0]
            .split(' ')
            .skip(1)
            .take(2)
            .map(str::to_owned)
            .collect()
    };
    let down = ends(ShapeGeometry::LineDown);
    let up = ends(ShapeGeometry::LineUp);
    // The frame of 1000 by 2000 twips on the baseline: its top 1000 twips above it.
    let y = |place: &str| -> i64 {
        place
            .split_once(',')
            .and_then(|(_, y)| y.parse().ok())
            .unwrap_or_default()
    };
    let x = |place: &str| -> i64 {
        place
            .split_once(',')
            .and_then(|(x, _)| x.parse().ok())
            .unwrap_or_default()
    };
    assert_eq!((x(&down[0]), x(&down[1])), (0, 2000));
    assert_eq!(y(&down[1]) - y(&down[0]), 1000);
    assert_eq!((x(&up[0]), x(&up[1])), (0, 2000));
    assert_eq!(y(&up[0]) - y(&up[1]), 1000);
    assert_eq!((y(&up[0]), y(&up[1])), (y(&down[1]), y(&down[0])));
    // A shape without a line draws nothing.
    let bare = Shape::new(ShapeGeometry::LineDown);
    let painted = fuzzing::paint(
        &book,
        &document,
        &[holding(style, bare, 100.0, 50.0)],
        300.0,
    );
    assert!(items(&painted, "line ").is_empty(), "{}", painted.text());
    Ok(())
}

/// A rectangle draws its fill, then the bands of its bevel, the top one across the whole
/// width in the first colour, the side ones between the top and bottom bands, the bottom
/// one across in the second colour, then its outline, whose sides across reach over those
/// down.
#[test]
fn a_rectangle_draws_its_fill_bevel_and_outline_in_turn() -> TestResult {
    let book = book()?;
    let (document, style) = document();
    let (fill, dark, light) = (
        Color::rgb(0xA0, 0xA0, 0xA0),
        Color::rgb(0x10, 0x20, 0x30),
        Color::rgb(0xE3, 0xE3, 0xE3),
    );
    let shape = Shape::new(ShapeGeometry::Rectangle)
        .with_fill(Some(fill))
        .with_bevel(Some(
            Bevel::default()
                .with_width(Pt(1.0))
                .with_top_left(dark)
                .with_bottom_right(light),
        ))
        .with_line(Some(ShapeLine::default().with_width(Pt(2.0))));
    let painted = fuzzing::paint(
        &book,
        &document,
        &[holding(style, shape, 100.0, 10.0)],
        300.0,
    );
    let drawn: Vec<&str> = painted
        .text()
        .lines()
        .filter(|line| line.starts_with("rect ") || line.starts_with("line "))
        .collect();
    assert_eq!(drawn.len(), 9, "{}", painted.text());
    // The frame's top left corner, from the fill.
    let corner = drawn[0]
        .split(' ')
        .nth(1)
        .and_then(|place| place.strip_prefix('@'))
        .and_then(|place| place.split_once(','))
        .map(|(x, y)| (x.parse::<i64>().unwrap(), y.parse::<i64>().unwrap()))
        .unwrap();
    let (x, y) = corner;
    let rect = |at: (i64, i64), size: (i64, i64), color: &str| {
        format!("rect @{},{} {}x{} {color}", at.0, at.1, size.0, size.1)
    };
    assert_eq!(drawn[0], rect((x, y), (2000, 200), "#A0A0A0"));
    assert_eq!(drawn[1], rect((x, y), (2000, 20), "#102030"));
    assert_eq!(drawn[2], rect((x, y + 20), (20, 160), "#102030"));
    assert_eq!(drawn[3], rect((x + 1980, y + 20), (20, 160), "#E3E3E3"));
    assert_eq!(drawn[4], rect((x, y + 180), (2000, 20), "#E3E3E3"));
    let line = |from: (i64, i64), to: (i64, i64)| {
        format!(
            "line {},{} {},{} 40 shape-solid #000000",
            from.0, from.1, to.0, to.1
        )
    };
    assert_eq!(drawn[5], line((x - 20, y), (x + 2020, y)));
    assert_eq!(drawn[6], line((x - 20, y + 200), (x + 2020, y + 200)));
    assert_eq!(drawn[7], line((x, y), (x, y + 200)));
    assert_eq!(drawn[8], line((x + 2000, y), (x + 2000, y + 200)));
    Ok(())
}

/// Bands wider than half the frame stop at its middle: the top and bottom ones meet and
/// leave no room for those down the sides. A line geometry has no fill or bevel.
#[test]
fn a_bevel_wider_than_half_the_frame_stops_at_its_middle() -> TestResult {
    let book = book()?;
    let (document, style) = document();
    let bevel = Some(Bevel::default().with_width(Pt(5.0)));
    let wide = Shape::new(ShapeGeometry::Rectangle).with_bevel(bevel);
    let painted = fuzzing::paint(&book, &document, &[holding(style, wide, 100.0, 4.0)], 300.0);
    let rects = items(&painted, "rect ");
    let sizes: Vec<&str> = rects
        .iter()
        .filter_map(|rect| rect.split(' ').nth(2))
        .collect();
    assert_eq!(sizes, ["2000x40", "2000x40"], "{}", painted.text());
    // In a frame narrower than two bands, those down the sides meet in its middle too.
    let narrow = Shape::new(ShapeGeometry::Rectangle).with_bevel(bevel);
    let painted = fuzzing::paint(
        &book,
        &document,
        &[holding(style, narrow, 4.0, 100.0)],
        300.0,
    );
    let rects = items(&painted, "rect ");
    let sizes: Vec<&str> = rects
        .iter()
        .filter_map(|rect| rect.split(' ').nth(2))
        .collect();
    assert_eq!(
        sizes,
        ["80x100", "40x1800", "40x1800", "80x100"],
        "{}",
        painted.text()
    );
    // A bevel of no width draws nothing.
    let none = Shape::new(ShapeGeometry::Rectangle).with_bevel(Some(Bevel::default()));
    let painted = fuzzing::paint(&book, &document, &[holding(style, none, 100.0, 4.0)], 300.0);
    assert!(items(&painted, "rect ").is_empty(), "{}", painted.text());
    let line = Shape::new(ShapeGeometry::LineDown)
        .with_fill(Some(Color::BLACK))
        .with_bevel(bevel);
    let painted = fuzzing::paint(&book, &document, &[holding(style, line, 100.0, 4.0)], 300.0);
    assert!(items(&painted, "rect ").is_empty(), "{}", painted.text());
    Ok(())
}

/// The last line of a paragraph of inline objects alone is as tall as the taller of them
/// and of an empty paragraph's line, as Word lays out a line of 0 pt and a rule of 1.5 pt
/// in `word-rules/E-cut-lines-shapes.docx`, and pictures taller than the line.
#[test]
fn a_line_of_low_objects_alone_is_as_tall_as_an_empty_one() -> TestResult {
    let book = book()?;
    let (document, style) = document();
    let after = || Paragraph::new(style).with_inlines([Inline::text("After", style)]);
    let below = |first: Paragraph| -> i64 {
        last_baseline(&fuzzing::paint(&book, &document, &[first, after()], 300.0))
    };
    let empty = below(Paragraph::new(style));
    let line = Shape::new(ShapeGeometry::LineDown).with_line(Some(ShapeLine::default()));
    assert_eq!(below(holding(style, line, 100.0, 0.0)), empty);
    let low = Shape::new(ShapeGeometry::Rectangle).with_fill(Some(Color::BLACK));
    assert_eq!(below(holding(style, low, 100.0, 1.5)), empty);
    // Taller than the mark's ascent, the object makes the line: 30 pt above the text after.
    let tall = Shape::new(ShapeGeometry::Rectangle).with_fill(Some(Color::BLACK));
    let alone = last_baseline(&fuzzing::paint(&book, &document, &[after()], 300.0));
    assert_eq!(below(holding(style, tall, 100.0, 30.0)), alone + 600);
    // From the review of #668: a taller object never makes a lower line. Up to the
    // empty line's height the line keeps that height, the object standing on a baseline
    // as low as its height; beyond it, the line is as tall as the object.
    let mut previous = empty;
    for quarters in 0..=120 {
        let height = f64::from(quarters) / 4.0;
        let filled = Shape::new(ShapeGeometry::Rectangle).with_fill(Some(Color::BLACK));
        let at = below(holding(style, filled, 100.0, height));
        assert!(at >= previous, "{height} pt: {at} after {previous}");
        previous = at;
    }
    // Objects of 10.4 and 10.6 pt, the review's example around the ascent, both make a
    // line as tall as an empty one.
    let around = |height| {
        let filled = Shape::new(ShapeGeometry::Rectangle).with_fill(Some(Color::BLACK));
        below(holding(style, filled, 100.0, height))
    };
    assert_eq!((around(10.4), around(10.6)), (empty, empty));
    // A line of low objects that does not end its paragraph keeps its own height, as
    // before: Word's reference shows only last lines (a hypothesis until a render shows
    // one that does not). Here a line of 0 pt ended by a break, then the text.
    let object = InlineObject::new(
        ObjectContent::Shape(Shape::new(ShapeGeometry::LineDown)),
        Size::new(Pt(100.0), Pt(0.0)),
    );
    let broken = Paragraph::new(style).with_inlines([
        Inline::Object(object),
        Inline::line_break(BreakClear::None, style),
        Inline::text("After", style),
    ]);
    let painted = fuzzing::paint(&book, &document, &[broken], 300.0);
    assert_eq!(last_baseline(&painted), alone);
    Ok(())
}
