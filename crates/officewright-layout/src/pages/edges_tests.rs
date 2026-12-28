//! Text and pictures drawn past the edges of their page, which no page shows
//! (`crate::edges`): pages of 300 by 200 pt with margins of 20, and exact lines of 20 pt of
//! the test font at 10 pt, whose `A` is 6 pt and space 2.5 pt. A line's baseline is 16 pt
//! below its top; its glyphs reach from 6.75 pt above it, three quarters of the font's ascent,
//! to 2.5 pt below it.

use officewright_core::{PageSize, Pt};

use super::paginate;
use crate::ReportKind;
use crate::fonts::Fonts;
use crate::ir::{
    AnchoredObject, Block, Border, Cell, CellVerticalAlign, CompatMode, Document, DocumentSettings,
    Field, FieldKind, HeaderFooterSet, HorizontalAnchor, HorizontalPlacement, HorizontalReference,
    ImageData, ImageFormat, Indent, Inline, InlineObject, Insets, LineSpacing, Margins, Note,
    NoteKind, ObjectContent, PageSetup, Paragraph, ParagraphProps, Picture, Row, RowHeight,
    RunFonts, RunStyle, RunStyleId, Section, Shape, ShapeGeometry, ShapeLine, Size, Spacing, Table,
    TableLayout, TableProps, TextBox, Underline, VerticalAnchor, VerticalPlacement,
    VerticalReference,
};
use crate::shape::Shaper;
use crate::testing::{book, minimal};

/// A document whose one section holds the blocks `make` gives, on pages with a bottom margin
/// of `bottom`.
fn document(bottom: f64, make: impl FnOnce(RunStyleId, &mut Document) -> Vec<Block>) -> Document {
    document_in(CompatMode::Word2007, bottom, make)
}

/// [`document`] in the compatibility mode `mode`.
fn document_in(
    mode: CompatMode,
    bottom: f64,
    make: impl FnOnce(RunStyleId, &mut Document) -> Vec<Block>,
) -> Document {
    let mut document = Document::new(DocumentSettings::default().with_compat_mode(mode));
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0)),
    );
    let blocks = make(style, &mut document);
    document.add_section(Section::new(setup(bottom)).with_blocks(blocks));
    document
}

fn setup(bottom: f64) -> PageSetup {
    PageSetup::new(PageSize::new(Pt(300.0), Pt(200.0))).with_margins(
        Margins::default()
            .with_top(Pt(20.0))
            .with_bottom(Pt(bottom))
            .with_left(Pt(20.0))
            .with_right(Pt(20.0))
            .with_header(Pt(20.0))
            .with_footer(Pt(20.0)),
    )
}

fn exact() -> ParagraphProps {
    ParagraphProps::default().with_spacing(
        Spacing::default()
            .with_line(LineSpacing::Exact(Pt(20.0)))
            .with_before(Pt(0.0))
            .with_after(Pt(0.0)),
    )
}

fn text(style: RunStyleId, text: &str) -> Block {
    holding(style, exact(), Inline::text(text, style))
}

fn holding(style: RunStyleId, props: ParagraphProps, inline: Inline) -> Block {
    Paragraph::new(style)
        .with_props(props)
        .with_inlines([inline])
        .into()
}

/// A table of one row, `height` high exactly, of one cell `width` wide without margins, whose
/// content `blocks` is aligned as `align` says, `start` right of the left margin.
fn row(
    (start, width, height): (f64, f64, f64),
    align: CellVerticalAlign,
    blocks: Vec<Block>,
) -> Table {
    let cell = Cell::default()
        .with_vertical_align(align)
        .with_blocks(blocks);
    Table::default()
        .with_props(
            TableProps::default()
                .with_layout(TableLayout::Fixed)
                .with_indent(Pt(start)),
        )
        .with_grid([Pt(width)])
        .with_rows([Row::default()
            .with_height(RowHeight::Exact(Pt(height)))
            .with_cells([cell])])
}

fn picture(document: &mut Document, rotation: f64) -> ObjectContent {
    picture_in(ImageFormat::Png, document, rotation)
}

/// [`picture`] in `format`.
fn picture_in(format: ImageFormat, document: &mut Document, rotation: f64) -> ObjectContent {
    let image = document.add_image(ImageData::new(format, &b"not read here"[..]));
    ObjectContent::Picture(Picture::new(image).with_rotation(rotation))
}

/// `content` in a frame of `size`, floating `at` from the page's top left corner.
fn floating(content: ObjectContent, size: (f64, f64), at: (f64, f64)) -> Inline {
    Inline::anchored(AnchoredObject::new(
        content,
        Size::new(Pt(size.0), Pt(size.1)),
        HorizontalAnchor::default()
            .with_relative_to(HorizontalReference::Page)
            .with_placement(HorizontalPlacement::Offset(Pt(at.0))),
        VerticalAnchor::default()
            .with_relative_to(VerticalReference::Page)
            .with_placement(VerticalPlacement::Offset(Pt(at.1))),
    ))
}

const OFF_PAGE: &str = "a floating picture or shape is placed wholly outside its page, where no \
                        page shows it";

/// The edges of their page that the report names text or a picture drawn past, each with
/// where, and `off` for a floating object wholly outside its page.
fn past(document: &Document) -> Vec<(&'static str, String)> {
    let book = book(vec![minimal()]);
    let mut fonts = Fonts::new(&book);
    let mut shaper = Shaper::new();
    paginate(document, &mut fonts, &mut shaper, 100).expect("pages");
    let report = fonts.into_report();
    let edge = |message: &str| {
        if message == OFF_PAGE {
            return Some("off");
        }
        ["left", "top", "right", "bottom"].into_iter().find(|edge| {
            message
                == format!(
                    "a line's text or picture is drawn past the {edge} edge of its page, where no \
                     page shows it"
                )
        })
    };
    report
        .entries()
        .iter()
        .filter_map(|entry| Some((edge(entry.message())?, entry)))
        .inspect(|(_, entry)| assert_eq!(entry.kind(), ReportKind::Overflow))
        .map(|(edge, entry)| (edge, entry.location().to_string()))
        .collect()
}

/// `edge`, at the first block of the body.
fn at_first(edge: &'static str) -> Vec<(&'static str, String)> {
    vec![(edge, "sections[0].blocks[0]".to_owned())]
}

#[test]
fn text_and_pictures_of_a_row_that_reaches_past_the_page_are_reported() {
    // #938: a row of exact height starts at 20 and is taller than the page, with two lines at
    // its bottom, or in its middle: the first row's end at 420, the next one's at 220 and
    // 199.5, those of the last two at 205.5 and 198.5. A line's glyphs end 1.5 pt above it.
    let lines = |style| vec![text(style, "AAAA"), text(style, "AAAA")];
    for (height, align, named) in [
        (400.0, CellVerticalAlign::Bottom, true),
        (181.7, CellVerticalAlign::Bottom, true),
        (181.4, CellVerticalAlign::Bottom, false),
        (324.0, CellVerticalAlign::Center, true),
        (322.0, CellVerticalAlign::Center, false),
        (400.0, CellVerticalAlign::Top, false),
    ] {
        let document = document(20.0, |style, _| {
            vec![row((0.0, 100.0, height), align, lines(style)).into()]
        });
        let expected = if named { at_first("bottom") } else { vec![] };
        assert_eq!(past(&document), expected, "{height} {align:?}");
    }
    // A picture 50 high alone at the bottom of the row, which ends where the row does.
    for (height, named) in [(181.0, true), (180.0, false)] {
        let document = document(20.0, |style, document| {
            let object = InlineObject::new(picture(document, 0.0), Size::new(Pt(30.0), Pt(50.0)));
            let single = ParagraphProps::default();
            let content = vec![holding(style, single, Inline::Object(object))];
            vec![row((0.0, 100.0, height), CellVerticalAlign::Bottom, content).into()]
        });
        let expected = if named { at_first("bottom") } else { vec![] };
        assert_eq!(past(&document), expected, "{height}");
    }
}

#[test]
fn what_a_row_cuts_off_is_not_drawn_past_the_page() {
    // Text from the top of the row, cut off at the row's bottom. The tenth line, from 200,
    // is drawn where the row goes on to 240, not where it ends at 200 or before. A line that
    // starts below the row's end at 205 is not drawn, and the one above it ends on the page.
    let lines = |style, count| -> Vec<Block> { (0..count).map(|_| text(style, "AAAA")).collect() };
    for (height, named) in [(220.0, true), (180.0, false), (150.0, false)] {
        let document = document(20.0, |style, _| {
            let content = lines(style, 12);
            vec![row((0.0, 100.0, height), CellVerticalAlign::Top, content).into()]
        });
        let expected = if named { at_first("bottom") } else { vec![] };
        assert_eq!(past(&document), expected, "{height}");
    }
    let spaced = document(20.0, |style, _| {
        let far = exact().with_spacing(
            Spacing::default()
                .with_line(LineSpacing::Exact(Pt(20.0)))
                .with_before(Pt(170.0)),
        );
        let content = vec![
            text(style, "AAAA"),
            holding(style, far, Inline::text("AAAA", style)),
        ];
        vec![row((0.0, 100.0, 185.0), CellVerticalAlign::Top, content).into()]
    });
    assert_eq!(past(&spaced), []);
    // The clip of a cell cut off ends with it: the next cell's text, from 285, is drawn.
    let beside = document(20.0, |style, _| {
        let cells = [lines(style, 12), lines(style, 1)];
        let cells = cells.map(|content| Cell::default().with_blocks(content));
        let row = Row::default()
            .with_height(RowHeight::Exact(Pt(40.0)))
            .with_cells(cells);
        let table = Table::default()
            .with_props(TableProps::default().with_layout(TableLayout::Fixed))
            .with_grid([Pt(265.0), Pt(100.0)])
            .with_rows([row]);
        vec![table.into()]
    });
    assert_eq!(past(&beside), at_first("right"));
    // A row of 250 with 14 lines, which it cuts off at 270, inside one that ends there too, or
    // that cuts it off at 170.
    for (height, named) in [(250.0, true), (150.0, false)] {
        let document = document(20.0, |style, _| {
            let content = lines(style, 14);
            let inner = row((0.0, 100.0, 250.0), CellVerticalAlign::Top, content);
            let content = vec![inner.into(), text(style, "A")];
            vec![row((0.0, 120.0, height), CellVerticalAlign::Top, content).into()]
        });
        let expected = if named { at_first("bottom") } else { vec![] };
        assert_eq!(past(&document), expected, "{height}");
    }
}

#[test]
fn tables_of_every_story_are_measured_nested_ones_too() {
    // The table of #938 as it is, inside another one, in a header and in a footnote, each
    // reported at the table that is put on the page.
    let tall = |style| -> Block {
        let content = vec![text(style, "AAAA")];
        row((0.0, 100.0, 400.0), CellVerticalAlign::Bottom, content).into()
    };
    let nested = document(20.0, |style, _| {
        let content = vec![tall(style), text(style, "A")];
        vec![row((0.0, 120.0, 430.0), CellVerticalAlign::Top, content).into()]
    });
    assert_eq!(past(&nested), at_first("bottom"));
    let mut style = None;
    let mut header = document(20.0, |of, _| {
        style = Some(of);
        Vec::new()
    });
    let style = style.unwrap();
    let headers = HeaderFooterSet::default().with_primary([tall(style), text(style, "A")]);
    header.add_section(
        Section::new(setup(20.0))
            .with_headers(headers)
            .with_blocks([text(style, "A")]),
    );
    assert_eq!(
        past(&header),
        [("bottom", "sections[1].headers.primary[0]".to_owned())]
    );
    let note = document(20.0, |style, document| {
        let content = vec![text(style, "AAAA")];
        let wide = row((260.0, 100.0, 20.0), CellVerticalAlign::Top, content);
        let note = document.add_note(Note::new(
            NoteKind::Footnote,
            [wide.into(), text(style, "A")],
        ));
        let mark = Inline::note_reference(note, false, style);
        vec![holding(style, exact(), mark)]
    });
    assert_eq!(past(&note), [("right", "notes[0].blocks[0]".to_owned())]);
}

#[test]
fn a_blank_of_a_form_and_a_turned_picture_in_a_table_are_measured() {
    // `A` and 20 spaces in a cell from 270: the line under the spaces shows, up to 326 or 40
    // points before; spaces alone show nothing.
    for (start, underlined, edge) in [
        (250.0, true, Some("right")),
        (210.0, true, None),
        (250.0, false, None),
    ] {
        let document = document(20.0, |_, document| {
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0))
                    .with_underline(underlined.then(Underline::default)),
            );
            let content = vec![text(style, &format!("A{}", "\u{A0}".repeat(20)))];
            vec![row((start, 100.0, 20.0), CellVerticalAlign::Top, content).into()]
        });
        let expected = edge.map(at_first).unwrap_or_default();
        assert_eq!(past(&document), expected, "{start} {underlined}");
    }
    // A picture 10 high at the bottom of a row, from 170 to 180: turned upright it reaches
    // half its width below its middle, at 175.
    for (width, rotation, named) in [
        (52.0, 90.0, true),
        (48.0, 90.0, false),
        (52.0, 180.0, false),
        (52.0, 0.0, false),
    ] {
        let document = document(20.0, |style, document| {
            let size = Size::new(Pt(width), Pt(10.0));
            let object = InlineObject::new(picture(document, rotation), size);
            let content = vec![holding(
                style,
                ParagraphProps::default(),
                Inline::Object(object),
            )];
            vec![row((0.0, 100.0, 160.0), CellVerticalAlign::Bottom, content).into()]
        });
        let expected = if named { at_first("bottom") } else { vec![] };
        assert_eq!(past(&document), expected, "{width} {rotation}");
    }
}

#[test]
fn a_picture_in_a_line_is_measured_as_it_is_turned() {
    // Issue #998. A picture in the first line of its page, its frame from the top margin at 20
    // and `start` right of the left margin at 20, turned about the middle of the frame.
    for (size, start, rotation, edge) in [
        // The middle at 90, 30: the turned picture reaches 43.7 pt up from it, to -13.7.
        ((140.0, 20.0), 0.0, 30.0, Some("top")),
        // The middle at 268, 90, 52.7 pt to its right end, at 320.7; upright it ends at 278.
        ((20.0, 140.0), 238.0, 40.0, Some("right")),
        ((20.0, 140.0), 238.0, 0.0, None),
        // Upright it would end at 310. The middle at 185, 30: from 175 to 195, and 125 pt up.
        ((250.0, 20.0), 40.0, 90.0, Some("top")),
        // Upright it ends at 305. The middle at 240, 70: from 190 to 290, and from 5 to 135.
        ((130.0, 100.0), 155.0, 90.0, None),
        ((130.0, 100.0), 155.0, 180.0, Some("right")),
        ((130.0, 100.0), 155.0, 0.0, Some("right")),
    ] {
        let document = document(20.0, |style, document| {
            let size = Size::new(Pt(size.0), Pt(size.1));
            let object = InlineObject::new(picture(document, rotation), size);
            let props =
                ParagraphProps::default().with_indent(Indent::default().with_start(Pt(start)));
            vec![holding(style, props, Inline::Object(object))]
        });
        let expected = edge.map(at_first).unwrap_or_default();
        assert_eq!(past(&document), expected, "{size:?} {rotation}");
    }
}

#[test]
fn a_picture_turned_by_a_quarter_is_measured_in_the_room_of_its_turned_frame() {
    // In Word 2013's mode, and in Word 2007's, where the upright frame has the place in the
    // line. The place is from the top margin at 20 and `start` right of the left margin at 20.
    for (size, start, rotation, modern, older) in [
        // From 60 to 80 across and 20 to 270 down; or the middle at 185, 30, and 125 pt up.
        ((250.0, 20.0), 40.0, 90.0, Some("bottom"), Some("top")),
        // From 198 to 298, or from 213 to 313.
        ((130.0, 100.0), 178.0, 90.0, None, Some("right")),
        // From 202 to 302, or from 217 to 317.
        ((130.0, 100.0), 182.0, -90.0, Some("right"), Some("right")),
        // From 172 to 302, or from 157 to 287.
        ((100.0, 130.0), 152.0, 90.0, Some("right"), None),
    ] {
        for (mode, edge) in [
            (CompatMode::Word2013, modern),
            (CompatMode::Word2010, modern),
            (CompatMode::Word2007, older),
        ] {
            let document = document_in(mode, 20.0, |style, document| {
                let content = picture(document, rotation);
                vec![in_line((style, content), size, start, [0.0; 4])]
            });
            let expected = edge.map(at_first).unwrap_or_default();
            assert_eq!(past(&document), expected, "{size:?} {start} {mode:?}");
        }
    }
}

/// An inline object of `content` and `size` in the first line of the page, `start` right of
/// the left margin at 20, with room for its effects at its left, top, right and bottom.
fn in_line(
    (style, content): (RunStyleId, ObjectContent),
    size: (f64, f64),
    start: f64,
    [left, top, right, bottom]: [f64; 4],
) -> Block {
    let extent = Insets::default()
        .with_left(Pt(left))
        .with_top(Pt(top))
        .with_right(Pt(right))
        .with_bottom(Pt(bottom));
    let object =
        InlineObject::new(content, Size::new(Pt(size.0), Pt(size.1))).with_effect_extent(extent);
    let props = ParagraphProps::default().with_indent(Indent::default().with_start(Pt(start)));
    holding(style, props, Inline::Object(object))
}

#[test]
fn the_room_of_a_picture_s_effects_is_not_the_picture() {
    // A picture inside the room of a shadow that nothing draws. 240 pt wide, in a line from
    // 40: from 50 to 290 in a place that ends at 330, or from 70 to 310 in one to 340. On a
    // line that ends 10 below the page's foot, 170 high in a place 190 high: the last
    // point is what is drawn at 190, and 20 further down with the room above it. One whose
    // room takes all its width away hangs at the end of its line, from 270 to 310.
    for (size, start, room, edge) in [
        ((240.0, 20.0), 20.0, [10.0, 0.0, 40.0, 0.0], None),
        ((240.0, 20.0), 20.0, [30.0, 0.0, 30.0, 0.0], Some("right")),
        ((20.0, 170.0), 0.0, [0.0, 0.0, 0.0, 20.0], None),
        ((20.0, 170.0), 0.0, [0.0, 20.0, 0.0, 0.0], Some("bottom")),
        ((40.0, 20.0), 250.0, [0.0, 0.0, -40.0, 0.0], Some("right")),
        ((40.0, 20.0), 230.0, [0.0, 0.0, -40.0, 0.0], None),
    ] {
        let document = document(-20.0, |style, document| {
            vec![in_line((style, picture(document, 0.0)), size, start, room)]
        });
        let expected = edge.map(at_first).unwrap_or_default();
        assert_eq!(past(&document), expected, "{size:?} {room:?}");
    }
}

#[test]
fn a_picture_is_found_in_a_field_and_in_a_text_box() {
    // From the review of #1002. A picture of 20 by 140 turned by 40 degrees, its middle 52.7 pt
    // from its right end: it reaches 42.7 pt past its frame, which ends at `start` and 40.
    for (start, edge) in [(217.0, None), (218.0, Some("right"))] {
        let expected = edge.map(at_first).unwrap_or_default();
        let field = document(20.0, |style, document| {
            let object = InlineObject::new(picture(document, 40.0), Size::new(Pt(20.0), Pt(140.0)));
            let field = Field::new(FieldKind::Other("INCLUDEPICTURE".to_owned()), style)
                .with_result([Inline::text("", style), Inline::Object(object)]);
            let props =
                ParagraphProps::default().with_indent(Indent::default().with_start(Pt(start)));
            vec![holding(style, props, field.into())]
        });
        assert_eq!(past(&field), expected, "field, {start}");
        // In a box from the left margin: the box itself, a line of text long, stays inside.
        let boxed = document(20.0, |style, document| {
            let inner = in_line(
                (style, picture(document, 40.0)),
                (20.0, 140.0),
                start,
                [0.0; 4],
            );
            let content = ObjectContent::text_box(
                TextBox::new()
                    .with_blocks([inner])
                    .with_insets(Insets::default().with_left(Pt(0.0)).with_right(Pt(0.0))),
            );
            vec![in_line((style, content), (270.0, 150.0), 0.0, [0.0; 4])]
        });
        assert_eq!(past(&boxed), expected, "box, {start}");
    }
}

#[test]
fn a_space_after_a_picture_is_not_drawn_below_it() {
    // From the review of #1002. The ninth exact line of 20 pt of a page without a bottom
    // margin has its baseline at 196, and, lowered by 3 pt, its text reaches to 201.5. A
    // picture on that baseline ends there, and a space after it shows nothing.
    for (with_picture, words, edge) in [
        (false, "A", Some("bottom")),
        (true, "A", Some("bottom")),
        (true, " ", None),
    ] {
        let document = document(0.0, |_, document| {
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0))
                    .with_position(Pt(-3.0)),
            );
            let mut blocks: Vec<Block> = (0..8).map(|_| text(style, "A")).collect();
            let object = InlineObject::new(picture(document, 0.0), Size::new(Pt(10.0), Pt(10.0)));
            let object = with_picture.then_some(Inline::Object(object));
            let last = Paragraph::new(style)
                .with_props(exact())
                .with_inlines(object.into_iter().chain([Inline::text(words, style)]));
            blocks.push(last.into());
            blocks
        });
        let expected: Vec<_> = edge
            .map(|edge| (edge, "sections[0].blocks[8]".to_owned()))
            .into_iter()
            .collect();
        assert_eq!(past(&document), expected, "{with_picture} {words:?}");
    }
}

#[test]
fn the_outline_of_a_box_or_shape_in_a_line_is_measured_with_it() {
    // From the review of #1002: a line 20 pt wide along a frame reaches 10 pt past it, and
    // its place holds it. In a place from the left margin at 20 and `start`.
    let line = ShapeLine::default().with_width(Pt(20.0));
    let shape = |geometry| ObjectContent::Shape(Shape::new(geometry).with_line(Some(line)));
    let outline = Border::default().with_width(Pt(20.0));
    let outlined = || ObjectContent::text_box(TextBox::new().with_outline(Some(outline)));
    let around = [10.0; 4];
    for (name, content, size, start, room, edge) in [
        ("box", outlined(), (200.0, 30.0), 60.0, around, None),
        (
            "box",
            outlined(),
            (200.0, 30.0),
            61.0,
            around,
            Some("right"),
        ),
        (
            "box",
            outlined(),
            (200.0, 30.0),
            -21.0,
            around,
            Some("left"),
        ),
        // Without room above and below it, the outline is 10 pt above the line's top.
        ("box", outlined(), (200.0, 30.0), 0.0, [0.0; 4], None),
        (
            "bare box",
            ObjectContent::text_box(TextBox::new()),
            (200.0, 30.0),
            61.0,
            around,
            None,
        ),
        (
            "shape",
            shape(ShapeGeometry::Rectangle),
            (200.0, 30.0),
            60.0,
            around,
            None,
        ),
        (
            "shape",
            shape(ShapeGeometry::Rectangle),
            (200.0, 30.0),
            61.0,
            around,
            Some("right"),
        ),
        // A line straight down is 20 pt wide, one across no longer than its frame.
        (
            "down",
            shape(ShapeGeometry::LineDown),
            (0.0, 50.0),
            260.0,
            around,
            None,
        ),
        (
            "down",
            shape(ShapeGeometry::LineDown),
            (0.0, 50.0),
            261.0,
            around,
            Some("right"),
        ),
        (
            "across",
            shape(ShapeGeometry::LineUp),
            (240.0, 0.0),
            30.0,
            around,
            None,
        ),
        (
            "across",
            shape(ShapeGeometry::LineUp),
            (240.0, 0.0),
            31.0,
            around,
            Some("right"),
        ),
        // From corner to corner of 30 by 40, 50 long: 8 pt past the frame across.
        (
            "slanted",
            shape(ShapeGeometry::LineUp),
            (30.0, 40.0),
            232.0,
            around,
            None,
        ),
        (
            "slanted",
            shape(ShapeGeometry::LineUp),
            (30.0, 40.0),
            233.0,
            around,
            Some("right"),
        ),
        (
            "a point",
            shape(ShapeGeometry::LineUp),
            (0.0, 0.0),
            265.0,
            around,
            None,
        ),
    ] {
        let document = document(20.0, |style, _| {
            vec![in_line((style, content), size, start, room)]
        });
        let expected = edge.map(at_first).unwrap_or_default();
        assert_eq!(past(&document), expected, "{name} {start}");
    }
}

#[test]
fn text_of_a_table_is_measured_at_its_character_scale() {
    // `A` in a cell from 290: up to 296, and twice as wide up to 302.
    for (scale, edge) in [(100, None), (200, Some("right"))] {
        let document = document(20.0, |_, document| {
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0))
                    .with_scale(scale),
            );
            let content = vec![text(style, "A")];
            vec![row((270.0, 100.0, 20.0), CellVerticalAlign::Top, content).into()]
        });
        assert_eq!(
            past(&document),
            edge.map(at_first).unwrap_or_default(),
            "{scale}"
        );
    }
}

#[test]
fn each_edge_that_a_line_s_text_is_drawn_past_is_reported() {
    // `AAAA` is 24 pt wide, 20 from the page's left edge without an indent. At the page's
    // right edge it ends at 300 from an indent of 256.
    let paragraph = |left: f64, position: f64, words: &str| {
        document(20.0, |_, document| {
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0))
                    .with_position(Pt(position)),
            );
            let props =
                exact().with_indent(Indent::default().with_start(Pt(left)).with_end(Pt(-60.0)));
            vec![holding(style, props, Inline::text(words, style))]
        })
    };
    for (left, position, edge) in [
        (0.0, 0.0, None),
        (-21.0, 0.0, Some("left")),
        (-20.0, 0.0, None),
        (257.0, 0.0, Some("right")),
        (256.0, 0.0, None),
        (0.0, 30.0, Some("top")),
        (0.0, 29.0, None),
        (0.0, -162.0, Some("bottom")),
        (0.0, -161.0, None),
    ] {
        let expected = edge.map(at_first).unwrap_or_default();
        assert_eq!(
            past(&paragraph(left, position, "AAAA")),
            expected,
            "{left} {position}"
        );
    }
    // Spaces after the text show nothing: they are not past the edge, nor in a cell.
    assert_eq!(past(&paragraph(256.0, 0.0, "AAAA  ")), []);
    for (start, words, edge) in [
        (250.0, "AAAA", None),
        (256.0, "AAAA    ", None),
        (257.0, "AAAA", Some("right")),
        (-21.0, "AAAA", Some("left")),
        (-20.0, "AAAA", None),
        (-22.0, " AAAA", None),
    ] {
        let document = document(20.0, |style, _| {
            let content = vec![text(style, words)];
            vec![row((start, 60.0, 20.0), CellVerticalAlign::Top, content).into()]
        });
        let expected = edge.map(at_first).unwrap_or_default();
        assert_eq!(past(&document), expected, "{start} {words:?}");
    }
    // A picture on the baseline of the first line, 36 below the page's top edge.
    for (height, edge) in [(35.0, None), (37.0, Some("top"))] {
        let document = document(20.0, |style, document| {
            let size = Size::new(Pt(30.0), Pt(height));
            let object = InlineObject::new(picture(document, 0.0), size);
            vec![holding(style, exact(), Inline::Object(object))]
        });
        let expected = edge.map(at_first).unwrap_or_default();
        assert_eq!(past(&document), expected, "{height}");
    }
}

#[test]
fn text_of_a_text_box_past_the_page_is_reported_at_its_paragraph() {
    // Two lines from the top of a box 30 high: the second ends 38.5 below it, past the frame.
    // Floating, 161 and 162 down the page; or in its line, a box as high as the page is.
    let holding_box = |down: Option<f64>| {
        document(0.0, |style, _| {
            let lines = [text(style, "AAAA"), text(style, "AAAA")];
            let content = ObjectContent::text_box(
                TextBox::new().with_blocks(lines).with_insets(
                    Insets::default()
                        .with_left(Pt(0.0))
                        .with_top(Pt(0.0))
                        .with_right(Pt(0.0))
                        .with_bottom(Pt(0.0)),
                ),
            );
            let inline = match down {
                Some(down) => floating(content, (50.0, 30.0), (100.0, down)),
                None => Inline::Object(InlineObject::new(content, Size::new(Pt(50.0), Pt(5.0)))),
            };
            let mut blocks: Vec<Block> = (0..8).map(|_| text(style, "A")).collect();
            blocks.push(holding(style, exact(), inline));
            blocks
        })
    };
    let named = vec![("bottom", "sections[0].blocks[8]".to_owned())];
    assert_eq!(past(&holding_box(Some(162.0))), named);
    assert_eq!(past(&holding_box(Some(161.0))), []);
    assert_eq!(past(&holding_box(None)), named);
    // A box wholly below the page is named by its text alone, once.
    assert_eq!(past(&holding_box(Some(250.0))), named);
}

#[test]
fn a_floating_picture_wholly_outside_its_page_is_reported() {
    // A picture 40 by 20: one that shows a point of itself is where the document wants it. A
    // turned one may show a corner until its middle is half its diagonal, 22.4 pt, away.
    for (at, rotation, named) in [
        ((100.0, 100.0), 0.0, false),
        ((-39.0, 100.0), 0.0, false),
        ((-40.0, 100.0), 0.0, true),
        ((299.0, 100.0), 0.0, false),
        ((300.0, 100.0), 0.0, true),
        ((100.0, -19.0), 0.0, false),
        ((100.0, -20.0), 0.0, true),
        ((100.0, 199.0), 0.0, false),
        ((100.0, 200.0), 0.0, true),
        ((100.0, 212.0), 60.0, false),
        ((100.0, 213.0), 60.0, true),
    ] {
        let document = document(20.0, |style, document| {
            let object = floating(picture(document, rotation), (40.0, 20.0), at);
            vec![holding(style, exact(), object)]
        });
        let expected = if named { at_first("off") } else { vec![] };
        assert_eq!(past(&document), expected, "{at:?} {rotation}");
    }
}

#[test]
fn emf_and_wmf_pictures_are_measured_as_they_are_drawn_upright() {
    for (format, in_line_at, in_cell, floats) in [
        (ImageFormat::Png, "bottom", Some("bottom"), None),
        (ImageFormat::Emf, "right", None, Some("off")),
        (ImageFormat::Wmf, "right", None, Some("off")),
    ] {
        // 250 by 20 in a line: upright from 60 to 310 across, turned from 20 to 270 down.
        let document = document_in(CompatMode::Word2013, 20.0, |style, document| {
            let content = picture_in(format.clone(), document, 90.0);
            vec![in_line((style, content), (250.0, 20.0), 40.0, [0.0; 4])]
        });
        assert_eq!(past(&document), at_first(in_line_at), "{format:?}");
        // At the bottom of a row that ends 20 above the foot of the page, 52 wide and 10 high
        // or, turned in the room of its upright frame, 52 high about the same middle.
        let document = document_in(CompatMode::Word2007, 20.0, |style, document| {
            let size = Size::new(Pt(52.0), Pt(10.0));
            let object = InlineObject::new(picture_in(format.clone(), document, 90.0), size);
            let content = vec![holding(
                style,
                ParagraphProps::default(),
                Inline::Object(object),
            )];
            vec![row((0.0, 100.0, 160.0), CellVerticalAlign::Bottom, content).into()]
        });
        let expected = in_cell.map(at_first).unwrap_or_default();
        assert_eq!(past(&document), expected, "{format:?}");
        // 40 by 20, floating 12 below the page: a corner of it turned by 60 degrees shows.
        let document = document_in(CompatMode::Word2013, 20.0, |style, document| {
            let content = picture_in(format.clone(), document, 60.0);
            let object = floating(content, (40.0, 20.0), (100.0, 212.0));
            vec![holding(style, exact(), object)]
        });
        let expected = floats.map(at_first).unwrap_or_default();
        assert_eq!(past(&document), expected, "{format:?}");
    }
}
