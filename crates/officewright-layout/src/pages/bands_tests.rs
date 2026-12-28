//! Sections that share a page, and columns balanced before one (`pages::bands`): on the
//! pages of `columns_tests`, eight lines of 20 pt from 20 to 180 down and from 20 to 280
//! across.

use officewright_core::{PageSize, Pt};

use super::balance::{LAID_AGAIN, MAX_TRIES};
use super::columns_tests::{
    Filled, LINEAR, broken_line, document, document_in, down, drawn_lines, exact, filled, lay,
    lay_unchecked, lines, messages, one_line_each, paragraph, picture, pictures, places,
    referencing, run_of, setup, spaced, table, texts, two, wide, with_notes, words,
};
use super::{MAX_COLUMN_LAID, Page, Paginated, paginate_wrapping};
use crate::display::DisplayItem;
use crate::fonts::Fonts;
use crate::ir::{
    AnchoredObject, Block, Border, BorderStyle, BreakClear, Cell, Columns, CompatFlag, CompatMode,
    Document, DocumentSettings, Field, FieldKind, HorizontalAnchor, HorizontalPlacement,
    HorizontalReference, ImageData, ImageFormat, Inline, InlineObject, LineSpacing, Note, NoteKind,
    NotePosition, NoteProps, NumberFormat, ObjectContent, PageNumbering, PageSetup,
    ParagraphBorders, ParagraphProps, Picture, Row, RunFonts, RunStyle, RunStyleId, Section,
    SectionStart, Size, Spacing, Table, VerticalAnchor, VerticalPlacement, VerticalReference, Wrap,
};
use crate::shape::Shaper;
use crate::testing::{book, minimal};

/// The modes a document is laid out in.
const MODES: [CompatMode; 4] = [
    CompatMode::Word2003,
    CompatMode::Word2007,
    CompatMode::Word2010,
    CompatMode::Word2013,
];

const NOT_BALANCED: &str = "columns that a continuous section follows are not balanced: each is \
                            filled before the next";

const NOTES_OF_SECTIONS: &str = "footnotes of sections that share a page stand in a block for \
                                 each, where Word sets those of a page in one";

fn one() -> Columns {
    Columns::default()
}

/// A continuous section in `columns` that holds `blocks`.
fn below(columns: Columns, blocks: Vec<Block>) -> Section {
    Section::new(setup())
        .with_start(SectionStart::Continuous)
        .with_columns(columns)
        .with_blocks(blocks)
}

/// The page of [`setup`] with the side margins `left` and `right`.
fn sides(left: f64, right: f64) -> PageSetup {
    let margins = setup().margins();
    setup().with_margins(margins.with_left(Pt(left)).with_right(Pt(right)))
}

/// A table of `count` rows of a line, none a header row.
fn rows_of(style: RunStyleId, count: usize) -> Block {
    let row = || {
        let cell = Cell::default().with_blocks(one_line_each(style, 1));
        Row::default().with_cells([cell])
    };
    Table::default()
        .with_grid([Pt(100.0)])
        .with_rows((0..count).map(|_| row()).collect::<Vec<_>>())
        .into()
}

/// The areas of `page`: the section and the column of each, its left edge, top and width.
fn places_of(page: &Page) -> Vec<(usize, usize, f64, f64, f64)> {
    page.areas
        .iter()
        .map(|area| {
            let body = area.body;
            (
                area.section,
                area.column,
                body.left.0,
                body.top.0,
                body.width.0,
            )
        })
        .collect()
}

/// Whether `message` is not about the header row of [`table`], for whose text the test font
/// has no letter.
fn other(message: &&String) -> bool {
    !message.starts_with("no font has")
}

/// What each area of the only page of `document` holds, and what the report says.
fn only_page(document: &Document) -> (Vec<Filled>, Vec<String>) {
    let (laid, messages) = lay(document);
    assert_eq!(laid.pages.len(), 1, "{:?}", all(&laid));
    (filled(&laid.pages[0]), messages)
}

fn all(laid: &Paginated) -> Vec<Vec<Filled>> {
    laid.pages.iter().map(filled).collect()
}

/// A picture of `size` in `document`, across from the first of `at` and down from the second,
/// wrapped as `wrap` says.
fn object(
    document: &mut Document,
    size: (f64, f64),
    (across, down): ((HorizontalReference, f64), (VerticalReference, f64)),
    wrap: Wrap,
) -> Inline {
    let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
    Inline::anchored(
        AnchoredObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(size.0), Pt(size.1)),
            HorizontalAnchor::default()
                .with_relative_to(across.0)
                .with_placement(HorizontalPlacement::Offset(Pt(across.1))),
            VerticalAnchor::default()
                .with_relative_to(down.0)
                .with_placement(VerticalPlacement::Offset(Pt(down.1))),
        )
        .with_wrap(wrap),
    )
}

/// `blocks` in two columns, or in `columns`, then a continuous section of a line in one.
fn balanced(columns: Columns, make: impl FnOnce(RunStyleId) -> Vec<Block>) -> Document {
    document(|style, _| {
        vec![
            Section::new(setup())
                .with_columns(columns)
                .with_blocks(make(style)),
            below(one(), one_line_each(style, 1)),
        ]
    })
}

#[test]
fn a_continuous_section_of_other_side_margins_goes_on_on_the_page() {
    // `E-columns-start.docx` case 03: two lines, then two sections of other side margins, and
    // what does not fit of the last on the next page, within its own margins.
    let document = document(|style, _| {
        vec![
            Section::new(setup()).with_blocks(one_line_each(style, 2)),
            below(one(), one_line_each(style, 2)).with_page(sides(60.0, 40.0)),
            below(one(), one_line_each(style, 6)).with_page(sides(20.0, 100.0)),
        ]
    });
    let (laid, messages) = lay(&document);
    assert_eq!(
        all(&laid),
        [
            vec![run_of(0, 2, 20.0), run_of(2, 2, 60.0), run_of(4, 4, 100.0)],
            vec![run_of(8, 2, 20.0)],
        ]
    );
    assert_eq!(
        places_of(&laid.pages[0]),
        [
            (0, 0, 20.0, 20.0, 260.0),
            (1, 0, 60.0, 60.0, 200.0),
            (2, 0, 20.0, 100.0, 180.0),
        ]
    );
    assert_eq!(places_of(&laid.pages[1]), [(2, 0, 20.0, 20.0, 180.0)]);
    assert_eq!(laid.pages[0].section, 0);
    assert_eq!(laid.pages[1].section, 2);
    assert_eq!(texts(&laid.pages[0])[2], ("A".to_owned(), 60.0, 76.0));
    assert!(messages.is_empty(), "{messages:?}");
}

#[test]
fn only_the_page_of_a_continuous_section_of_another_size_is_new() {
    // `E-columns-start.docx` cases 04, 05a and 05b: another top and bottom margin holds from
    // the section's next page on, and another size of the page starts one.
    let case = |page: PageSetup| {
        let document = document(|style, _| {
            vec![
                Section::new(setup()).with_blocks(one_line_each(style, 2)),
                below(one(), one_line_each(style, 8)).with_page(page),
            ]
        });
        let (laid, messages) = lay(&document);
        assert!(messages.is_empty(), "{messages:?}");
        all(&laid)
    };
    let margins = setup().margins().with_top(Pt(60.0)).with_bottom(Pt(40.0));
    assert_eq!(
        case(setup().with_margins(margins)),
        [
            vec![[run_of(0, 2, 20.0), run_of(2, 6, 60.0)].concat()],
            vec![run_of(8, 2, 60.0)],
        ]
    );
    let turned = setup().with_size(PageSize::new(Pt(200.0), Pt(300.0)));
    assert_eq!(
        case(turned),
        [vec![run_of(0, 2, 20.0)], vec![run_of(2, 8, 20.0)]]
    );
}

/// A line, a section of two columns, whose blocks `columns` gives, and a line: the space
/// after what is above each section break is `after`, and that before what is below it
/// `before`. The first and the last block of `columns` take the properties given it.
fn spaced_breaks(
    mode: CompatMode,
    (after, before): (f64, f64),
    columns: impl FnOnce(RunStyleId, ParagraphProps, ParagraphProps) -> Vec<Block>,
) -> Document {
    document_in(mode, |style, _| {
        let (start, end) = (spaced(before, 0.0), spaced(0.0, after));
        vec![
            Section::new(setup()).with_blocks(vec![lines(style, 1, end.clone())]),
            below(two(), columns(style, start.clone(), end)),
            below(one(), vec![lines(style, 1, start)]),
        ]
    })
}

#[test]
fn the_space_between_two_sections_is_shared_by_the_columns_of_both() {
    // `E-columns-start.docx` cases 02a to 02d, and `-14`: the space after what is above the
    // columns is above all of them; what the space before their first paragraph takes more is
    // in the first alone. The next section starts below the deepest column, the space after
    // the last paragraph counted in its own.
    let five = |style, start, end| {
        let mut blocks = vec![lines(style, 1, start)];
        blocks.extend(one_line_each(style, 3));
        blocks.push(lines(style, 1, end));
        blocks
    };
    // A column break after the first line, and three lines after it.
    let broken = |style, start, end| {
        let line = vec![Inline::text("A", style), Inline::column_break(style)];
        let mut blocks = vec![paragraph(style, line, start)];
        blocks.extend(one_line_each(style, 2));
        blocks.push(lines(style, 1, end));
        blocks
    };
    for mode in MODES {
        let older = mode != CompatMode::Word2013;
        assert_eq!(
            only_page(&spaced_breaks(mode, (18.0, 6.0), five)).0,
            [
                run_of(0, 1, 20.0),
                run_of(1, 3, 58.0),
                run_of(4, 2, 58.0),
                run_of(6, 1, 118.0)
            ],
            "{mode:?}"
        );
        assert_eq!(
            only_page(&spaced_breaks(mode, (18.0, 6.0), broken)).0,
            [
                run_of(0, 1, 20.0),
                run_of(1, 1, 58.0),
                run_of(2, 3, 58.0),
                run_of(5, 1, 136.0)
            ],
            "{mode:?}"
        );
        // The larger space before is in the first column, in whose height Word 2013 counts it.
        let (first, below) = if older { (3, 130.0) } else { (2, 124.0) };
        assert_eq!(
            only_page(&spaced_breaks(mode, (6.0, 18.0), five)).0,
            [
                run_of(0, 1, 20.0),
                run_of(1, first, 58.0),
                run_of(1 + first, 5 - first, 46.0),
                run_of(6, 1, below)
            ],
            "{mode:?}"
        );
        assert_eq!(
            only_page(&spaced_breaks(mode, (6.0, 18.0), broken)).0,
            [
                run_of(0, 1, 20.0),
                run_of(1, 1, 58.0),
                run_of(2, 3, 46.0),
                run_of(5, 1, 124.0)
            ],
            "{mode:?}"
        );
    }
}

#[test]
fn sections_in_other_columns_share_no_border_box_but_leave_contextual_spacing_out() {
    // Two sections of a line, continuous, between the same margins and between others. Both
    // rules are hypotheses: no reference has such paragraphs at a section break.
    let page = |setup: PageSetup, (above, below): (ParagraphProps, ParagraphProps)| {
        only_page(&document_in(CompatMode::Word2013, |style, _| {
            vec![
                Section::new(self::setup()).with_blocks(vec![lines(style, 1, above)]),
                Section::new(setup)
                    .with_start(SectionStart::Continuous)
                    .with_blocks(vec![lines(style, 1, below)]),
            ]
        }))
        .0
    };
    // 12 pt after the first and before the second, of one style.
    let contextual = |before, after| spaced(before, after).with_contextual_spacing(true);
    let spaces = || (contextual(0.0, 12.0), contextual(12.0, 0.0));
    assert_eq!(page(setup(), spaces()), [run_of(0, 2, 20.0)]);
    assert_eq!(
        page(sides(40.0, 40.0), spaces()),
        [run_of(0, 1, 20.0), run_of(1, 1, 40.0)]
    );
    // A border of 1 pt, drawn 0.96 wide as Word's is, 3 pt away, above and below: of one
    // box, or of two.
    let border = Border::default()
        .with_style(BorderStyle::Single)
        .with_width(Pt(1.0))
        .with_space(Pt(3.0));
    let borders = ParagraphBorders::default()
        .with_top(Some(border))
        .with_bottom(Some(border));
    let boxed = || (exact().with_borders(borders), exact().with_borders(borders));
    assert_eq!(page(setup(), boxed()), [run_of(0, 2, 23.96)]);
    assert_eq!(
        page(sides(40.0, 40.0), boxed()),
        [run_of(0, 1, 23.96), run_of(1, 1, 51.88)]
    );
}

#[test]
fn columns_on_the_page_of_another_section_go_on_in_the_next_then_on_the_next_page() {
    // Two lines, then 20 in two columns: six in each below them, and the others on the next
    // page, from its top.
    let document = document(|style, _| {
        vec![
            Section::new(setup()).with_blocks(one_line_each(style, 2)),
            below(two(), one_line_each(style, 20)),
        ]
    });
    let (laid, messages) = lay(&document);
    assert_eq!(
        all(&laid),
        [
            vec![run_of(0, 2, 20.0), run_of(2, 6, 60.0), run_of(8, 6, 60.0)],
            vec![run_of(14, 8, 20.0)],
        ]
    );
    assert_eq!(
        places_of(&laid.pages[0])[1..],
        [(1, 0, 20.0, 60.0, 120.0), (1, 1, 160.0, 60.0, 120.0)]
    );
    assert!(messages.is_empty(), "{messages:?}");
}

#[test]
fn what_the_page_of_another_section_leaves_no_room_goes_to_the_next_page() {
    // Under six lines, columns of two: a paragraph of three kept together, and a chain of
    // three. A line with 30 pt before it goes to the second column, at whose top they are
    // dropped, and lines and rows go on where they fit.
    let case = |make: &dyn Fn(RunStyleId) -> Vec<Block>| {
        let document = document(|style, _| {
            vec![
                Section::new(setup()).with_blocks(one_line_each(style, 6)),
                below(two(), make(style)),
            ]
        });
        let (laid, _) = lay(&document);
        let mut pages = all(&laid);
        assert_eq!(pages[0].remove(0), run_of(0, 6, 20.0));
        pages[0].retain(|area| !area.is_empty());
        pages
    };
    let nothing = Vec::<Filled>::new;
    let kept = |style| vec![lines(style, 3, exact().with_keep_lines(true))];
    assert_eq!(case(&kept), [nothing(), vec![vec![(6, 0..3, 20.0)]]]);
    let far = |style| vec![lines(style, 1, spaced(30.0, 0.0))];
    assert_eq!(case(&far), [vec![vec![(6, 0..1, 140.0)]]]);
    let chain = |style| {
        let next = || lines(style, 1, exact().with_keep_next(true));
        vec![next(), next(), lines(style, 1, exact())]
    };
    assert_eq!(case(&chain), [nothing(), vec![run_of(6, 3, 20.0)]]);
    let line = |style| one_line_each(style, 5);
    assert_eq!(
        case(&line),
        [
            vec![run_of(6, 2, 140.0), run_of(8, 2, 140.0)],
            vec![run_of(10, 1, 20.0)]
        ]
    );
    // Two rows in each column, the header row again in the second, and the last row alone
    // below it on the next page.
    let rows = |style| vec![table(style, 4)];
    assert_eq!(
        case(&rows),
        [
            vec![
                vec![(6, 0..1, 140.0), (6, 1..2, 160.0)],
                vec![(6, 2..3, 140.0), (6, 3..4, 160.0)]
            ],
            vec![vec![(6, 4..5, 20.0), (6, 5..6, 40.0)]]
        ]
    );
}

#[test]
fn a_header_row_that_a_short_column_has_no_room_for_stands_on_the_next_page() {
    // Under seven lines, columns of one line: the header row of a table, and nothing in the
    // second, which has no room for it again with more of the table. The next page has.
    let document = document(|style, _| {
        vec![
            Section::new(setup()).with_blocks(one_line_each(style, 7)),
            below(two(), vec![table(style, 10)]),
        ]
    });
    let (laid, messages) = lay(&document);
    let rows = |page: usize, area: usize| filled(&laid.pages[page])[area].len();
    assert_eq!((rows(0, 1), rows(0, 2)), (1, 0));
    assert_eq!((rows(1, 0), rows(1, 1)), (8, 3));
    assert_eq!(messages.iter().find(other), None);
}

#[test]
fn a_column_break_before_a_continuous_section_puts_it_below_the_columns() {
    // A line and a column break end the first column, or the second: below the columns, or on
    // the next page after the last.
    let case = |lines_before: usize, columns: Columns| {
        let document = document(|style, _| {
            let mut blocks = one_line_each(style, lines_before);
            blocks.push(broken_line(style, Inline::column_break));
            vec![
                Section::new(setup())
                    .with_columns(columns)
                    .with_blocks(blocks),
                below(two(), one_line_each(style, 1)),
            ]
        });
        all(&lay(&document).0)
    };
    assert_eq!(
        case(0, two()),
        [vec![run_of(0, 1, 20.0), run_of(1, 1, 40.0)]]
    );
    assert_eq!(
        case(8, two()),
        [
            vec![run_of(0, 8, 20.0), run_of(8, 1, 20.0)],
            vec![run_of(9, 1, 20.0)]
        ]
    );
    // `E-columns-break.docx` case 02b: what follows the break in the first of three columns
    // stays in the second, and nothing is balanced.
    let three = Columns::default().with_count(3).with_spacing(Pt(10.0));
    let document = document(|style, _| {
        let mut blocks = one_line_each(style, 2);
        blocks.push(broken_line(style, Inline::column_break));
        blocks.extend(one_line_each(style, 6));
        vec![
            Section::new(setup())
                .with_columns(three)
                .with_blocks(blocks),
            below(one(), one_line_each(style, 1)),
        ]
    });
    assert_eq!(
        only_page(&document).0,
        [run_of(0, 3, 20.0), run_of(3, 6, 20.0), run_of(9, 1, 140.0)]
    );
}

#[test]
fn a_continuous_section_without_text_above_it_takes_its_page_from_the_top() {
    // The first section has no paragraph: the second is in its place, in its own columns, with
    // the space above its first line.
    let document = document(|style, _| {
        vec![
            Section::new(setup()),
            below(two(), vec![lines(style, 1, spaced(10.0, 0.0))]).with_page(sides(60.0, 40.0)),
        ]
    });
    let (laid, _) = lay(&document);
    assert_eq!(places_of(&laid.pages[0]), [(1, 0, 60.0, 20.0, 90.0)]);
    assert_eq!(all(&laid), [vec![vec![(0, 0..1, 30.0)]]]);
}

#[test]
fn a_floating_object_is_placed_from_the_margins_of_its_own_section() {
    // A picture 10 from the left margin of the second section, whose left margin is 60, and
    // 15 below the top margin, that of the page: between the lines above it and beside them.
    let document = document(|style, document| {
        let across = (HorizontalReference::Margin, 10.0);
        let down = (VerticalReference::Margin, 15.0);
        let object = object(document, (10.0, 10.0), (across, down), Wrap::None);
        let margins = sides(60.0, 40.0).margins().with_top(Pt(50.0));
        let inlines = vec![object, Inline::text("A", style)];
        vec![
            Section::new(setup()).with_blocks(one_line_each(style, 2)),
            below(one(), vec![paragraph(style, inlines, exact())])
                .with_page(setup().with_margins(margins)),
        ]
    });
    let (laid, _) = lay(&document);
    assert_eq!(pictures(&laid.pages[0]), [(70.0, 35.0)]);
}

#[test]
fn text_goes_around_the_objects_of_the_sections_above_and_not_the_other_way() {
    // A picture 50 high beside the line of the first section, from 20 to 60 across: the first
    // column of the next section, 40 wide, starts below it, the second beside it.
    let case = |down: f64| {
        let document = document(|style, document| {
            let picture = picture(document, (40.0, down), 0.0, Wrap::TopAndBottom);
            let mut columns = one_line_each(style, 1);
            columns.push(broken_line(style, Inline::column_break));
            columns.extend(one_line_each(style, 1));
            vec![
                Section::new(setup()).with_blocks(one_line_each(style, 1)),
                Section::new(setup())
                    .with_start(SectionStart::Continuous)
                    .with_blocks(vec![paragraph(
                        style,
                        vec![picture, Inline::text("A", style)],
                        exact(),
                    )])
                    .with_page(sides(20.0, 100.0)),
                below(two(), columns),
            ]
        });
        lay(&document)
    };
    let (laid, messages) = case(50.0);
    // The picture is at 40, its line below it at 90, and the columns at 110, clear of it.
    assert_eq!(pictures(&laid.pages[0]), [(20.0, 40.0)]);
    assert_eq!(filled(&laid.pages[0])[2], run_of(2, 2, 110.0));
    assert!(messages.is_empty(), "{messages:?}");
    // One of the second section that reaches up over the line of the first is reported.
    let document = document(|style, document| {
        let across = (HorizontalReference::Column, 0.0);
        let above = (VerticalReference::Paragraph, -15.0);
        let picture = object(document, (40.0, 10.0), (across, above), Wrap::TopAndBottom);
        vec![
            Section::new(setup()).with_blocks(one_line_each(style, 1)),
            below(
                two(),
                vec![paragraph(
                    style,
                    vec![picture, Inline::text("A", style)],
                    exact(),
                )],
            ),
        ]
    });
    let (_, messages) = lay(&document);
    assert_eq!(
        messages,
        [
            "text above the paragraph that anchors a floating object does not wrap around it \
             yet: it runs over or under it"
        ]
    );
}

#[test]
fn columns_before_a_continuous_section_are_as_high_as_the_least_that_holds_their_text() {
    // `E-columns-fill.docx`, and `-14`, cases 01, 04, 06a, 06b and 07: lines of 20 pt, 13 in
    // two columns and 10 in three; paragraphs of three lines and one, with widow control or
    // kept together; and lines of 20, 60, 40 and 20 pt.
    let fills = |columns: Columns, make: &dyn Fn(RunStyleId) -> Vec<Block>| {
        let (page, messages) = only_page(&balanced(columns, make));
        assert!(messages.is_empty(), "{messages:?}");
        page
    };
    assert_eq!(
        fills(two(), &|style| one_line_each(style, 13)),
        [run_of(0, 7, 20.0), run_of(7, 6, 20.0), run_of(13, 1, 160.0)]
    );
    let three = two().with_count(3);
    assert_eq!(
        fills(three, &|style| one_line_each(style, 10)),
        [
            run_of(0, 4, 20.0),
            run_of(4, 4, 20.0),
            run_of(8, 2, 20.0),
            run_of(10, 1, 100.0)
        ]
    );
    for props in [
        exact().with_widow_control(true),
        exact().with_keep_lines(true),
    ] {
        let paragraphs = |style| {
            let of = |count| lines(style, count, props.clone());
            vec![of(3), of(3), of(3), of(3), of(1)]
        };
        assert_eq!(
            fills(two(), &paragraphs),
            [
                vec![(0, 0..3, 20.0), (1, 0..3, 80.0)],
                vec![(2, 0..3, 20.0), (3, 0..3, 80.0), (4, 0..1, 140.0)],
                run_of(5, 1, 160.0)
            ]
        );
    }
    let heights = |style| {
        let line = |height: f64| {
            let spacing = spaced(0.0, 0.0)
                .spacing()
                .with_line(LineSpacing::Exact(Pt(height)));
            lines(style, 1, exact().with_spacing(spacing))
        };
        [20.0, 20.0, 20.0, 20.0, 60.0, 40.0, 20.0]
            .map(line)
            .to_vec()
    };
    assert_eq!(
        fills(two(), &heights),
        [
            run_of(0, 4, 20.0),
            vec![(4, 0..1, 20.0), (5, 0..1, 80.0), (6, 0..1, 120.0)],
            run_of(7, 1, 140.0)
        ]
    );
    // A line leaves nothing to balance.
    assert_eq!(
        fills(two(), &|style| one_line_each(style, 1)),
        [run_of(0, 1, 20.0), run_of(1, 1, 40.0)]
    );
}

#[test]
fn only_the_columns_of_the_last_page_are_balanced() {
    // `E-columns-fill.docx` case 05: a page of 16 lines, and five on the next. The same as
    // one paragraph, which goes on there.
    let document = balanced(two(), |style| one_line_each(style, 21));
    assert_eq!(
        all(&lay(&document).0),
        [
            vec![run_of(0, 8, 20.0), run_of(8, 8, 20.0)],
            vec![
                run_of(16, 3, 20.0),
                run_of(19, 2, 20.0),
                run_of(21, 1, 80.0)
            ],
        ]
    );
    let document = balanced(two(), |style| vec![lines(style, 21, exact())]);
    let (laid, messages) = lay(&document);
    assert_eq!(
        all(&laid),
        [
            vec![vec![(0, 0..8, 20.0)], vec![(0, 8..16, 20.0)]],
            vec![
                vec![(0, 16..19, 20.0)],
                vec![(0, 19..21, 20.0)],
                run_of(1, 1, 80.0)
            ],
        ]
    );
    assert_eq!(laid.lines, [21, 1]);
    assert!(messages.is_empty(), "{messages:?}");
}

#[test]
fn columns_are_balanced_before_a_continuous_section_alone() {
    // `E-columns-fill.docx` cases 02 and 03, `E-columns-break.docx` cases 02a and 05: five
    // lines in the first column at the end of the document, before a section on the next page,
    // and before one on a page of another size; and a column break keeps the columns as they
    // are.
    let first = |second: Option<Section>| {
        let document = document(|style, _| {
            let mut sections = vec![
                Section::new(setup())
                    .with_columns(two())
                    .with_blocks(one_line_each(style, 5)),
            ];
            sections.extend(second.map(|section| section.with_blocks(one_line_each(style, 1))));
            sections
        });
        let (laid, messages) = lay(&document);
        assert!(messages.is_empty(), "{messages:?}");
        filled(&laid.pages[0])
    };
    let whole = [run_of(0, 5, 20.0)];
    assert_eq!(first(None), whole);
    for start in [SectionStart::NextPage, SectionStart::NextColumn] {
        assert_eq!(
            first(Some(below(one(), Vec::new()).with_start(start))),
            whole
        );
    }
    let larger = setup().with_size(PageSize::new(Pt(300.0), Pt(300.0)));
    assert_eq!(
        first(Some(below(one(), Vec::new()).with_page(larger))),
        whole
    );
    let halves = [run_of(0, 3, 20.0), run_of(3, 2, 20.0), run_of(5, 1, 80.0)];
    assert_eq!(first(Some(below(one(), Vec::new()))), halves);
    // Also one before columns, as many or more.
    for columns in [two(), two().with_count(3)] {
        assert_eq!(first(Some(below(columns, Vec::new()))), halves);
    }
    let broken = balanced(two(), |style| {
        let mut blocks = vec![broken_line(style, Inline::column_break)];
        blocks.extend(one_line_each(style, 4));
        blocks
    });
    assert_eq!(
        only_page(&broken).0,
        [run_of(0, 1, 20.0), run_of(1, 4, 20.0), run_of(5, 1, 100.0)]
    );
    // The break is on the page before: the columns of the last are balanced.
    let broken = balanced(two(), |style| {
        let mut blocks = vec![broken_line(style, Inline::column_break)];
        blocks.extend(one_line_each(style, 11));
        blocks
    });
    assert_eq!(
        all(&lay(&broken).0)[1],
        [run_of(9, 2, 20.0), run_of(11, 1, 20.0), run_of(12, 1, 60.0)]
    );
}

#[test]
fn an_option_keeps_columns_from_being_balanced_before_word_2013() {
    // `E-columns-fill-nobalance.docx` and `-14`.
    for mode in MODES {
        let settings = DocumentSettings::default()
            .with_compat_mode(mode)
            .with_compat_flags([CompatFlag::Other("noColumnBalance".to_owned())]);
        let mut document = Document::new(settings);
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        document.add_section(
            Section::new(setup())
                .with_columns(two())
                .with_blocks(one_line_each(style, 5)),
        );
        document.add_section(below(one(), one_line_each(style, 1)));
        let expected = if mode == CompatMode::Word2013 {
            vec![run_of(0, 3, 20.0), run_of(3, 2, 20.0), run_of(5, 1, 80.0)]
        } else {
            vec![run_of(0, 5, 20.0), run_of(5, 1, 120.0)]
        };
        assert_eq!(only_page(&document).0, expected, "{mode:?}");
    }
}

#[test]
fn columns_of_their_own_widths_are_balanced_for_the_lines_each_holds() {
    // `E-columns-shape.docx` case 03: a paragraph of 18 words in columns of 80 and 160, three
    // and six words a line. Two lines and two: 12 words of 18. Three of 9 words, and two of
    // the 9 others, is the least height that holds them, its lines laid out for each column.
    let document = balanced(wide(&[80.0, 160.0]), |style| {
        vec![paragraph(style, vec![words(18, style)], exact())]
    });
    let (laid, messages) = lay(&document);
    assert_eq!(
        all(&laid),
        [vec![
            vec![(0, 0..2, 20.0)],
            vec![(0, 2..4, 20.0)],
            run_of(1, 1, 60.0)
        ]]
    );
    assert!(messages.is_empty(), "{messages:?}");
}

#[test]
fn the_line_between_balanced_columns_ends_with_the_taller() {
    // `E-columns-shape.docx` case 03: from the top of the columns, below a line, to the end of
    // the first; the next columns have their own.
    let document = document(|style, _| {
        let lined = || two().with_separator(true);
        vec![
            Section::new(setup()).with_blocks(one_line_each(style, 1)),
            below(lined(), one_line_each(style, 5)),
            below(lined(), one_line_each(style, 2)),
            below(one(), one_line_each(style, 1)),
        ]
    });
    let (laid, _) = lay(&document);
    let between: Vec<(f64, f64, f64)> = laid.pages[0]
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Line(line) => Some((line.from.x.0, line.from.y.0, line.to.y.0)),
            _ => None,
        })
        .collect();
    assert_eq!(between, [(150.0, 40.0, 100.0), (150.0, 100.0, 120.0)]);
}

#[test]
fn the_rows_of_a_table_are_balanced_with_its_header_row_in_each_column() {
    // A header row and four rows: three rows in each column, with the header row again.
    let document = balanced(two(), |style| vec![table(style, 5)]);
    let (page, messages) = only_page(&document);
    let rows = |first: usize| -> Filled {
        (0..3)
            .map(|n| (0, first + n..first + n + 1, 20.0 + 20.0 * n as f64))
            .collect()
    };
    assert_eq!(page, [rows(0), rows(3), run_of(1, 1, 80.0)]);
    assert_eq!(messages.iter().find(other), None);
    // A line, a table of a header row and two rows, and two lines: the table in the first
    // column, as the header row again in the second would make that one higher.
    let document = balanced(two(), |style| {
        let mut blocks = one_line_each(style, 1);
        blocks.push(table(style, 3));
        blocks.extend(one_line_each(style, 2));
        blocks
    });
    let (page, _) = only_page(&document);
    assert_eq!((page[0].len(), page[1].len()), (4, 2));
    assert_eq!(page[2], run_of(4, 1, 100.0));
}

#[test]
fn a_table_that_goes_on_from_the_page_before_keeps_its_columns_and_is_reported() {
    // 20 rows without a header row: 16 on a page, four in the first column of the next, where
    // it is not balanced.
    let document = balanced(two(), |style| vec![rows_of(style, 20)]);
    let (laid, messages) = lay(&document);
    let last = filled(&laid.pages[1]);
    assert_eq!(last.iter().map(Vec::len).collect::<Vec<_>>(), [4, 1]);
    assert_eq!(messages, [NOT_BALANCED]);
}

#[test]
fn a_floating_picture_counts_for_the_columns_as_the_lines_it_moves() {
    // A picture 40 high with text above and below it, in the first of four lines: the lines
    // of the first column are three with it, so that it and a line stand beside three.
    let document = document(|style, document| {
        let picture = picture(document, (30.0, 40.0), 0.0, Wrap::TopAndBottom);
        let line = vec![picture, Inline::text("A", style)];
        let mut blocks = vec![paragraph(style, line, exact())];
        blocks.extend(one_line_each(style, 3));
        vec![
            Section::new(setup())
                .with_columns(two())
                .with_blocks(blocks),
            below(one(), one_line_each(style, 1)),
        ]
    });
    let (laid, messages) = lay(&document);
    assert_eq!(pictures(&laid.pages[0]), [(20.0, 20.0)]);
    assert_eq!(
        all(&laid),
        [vec![
            run_of(0, 1, 20.0),
            run_of(1, 3, 20.0),
            run_of(4, 1, 80.0)
        ]]
    );
    assert!(messages.is_empty(), "{messages:?}");
}

#[test]
fn the_room_a_picture_takes_in_a_full_column_does_not_make_balanced_ones_higher() {
    // Five lines, and a picture 60 high below the fourth of the full first column: the fifth
    // is under it there, and in columns of three lines none is.
    let document = document(|style, document| {
        let place = (
            (HorizontalReference::Margin, 0.0),
            (VerticalReference::Margin, 80.0),
        );
        let picture = object(document, (30.0, 60.0), place, Wrap::TopAndBottom);
        let line = vec![picture, Inline::text("A", style)];
        let mut blocks = vec![paragraph(style, line, exact())];
        blocks.extend(one_line_each(style, 4));
        vec![
            Section::new(setup())
                .with_columns(two())
                .with_blocks(blocks),
            below(two(), one_line_each(style, 1)),
        ]
    });
    let laid = lay(&document).0;
    assert_eq!(pictures(&laid.pages[0]), [(20.0, 100.0)]);
    assert_eq!(all(&laid)[0][..2], [run_of(0, 3, 20.0), run_of(3, 2, 20.0)]);
}

#[test]
fn a_chain_kept_with_the_next_moves_as_high_columns_leave_it_room() {
    // Two lines, a chain of three, and a line: the chain goes whole to the second column.
    let document = balanced(two(), |style| {
        let mut blocks = one_line_each(style, 2);
        blocks.extend((0..2).map(|_| lines(style, 1, exact().with_keep_next(true))));
        blocks.extend(one_line_each(style, 2));
        blocks
    });
    assert_eq!(
        only_page(&document).0,
        [run_of(0, 2, 20.0), run_of(2, 4, 20.0), run_of(6, 1, 100.0)]
    );
}

#[test]
fn a_chain_no_column_has_room_for_leaves_the_columns_as_they_are_filled() {
    // Seven lines that stay together and are kept with the next two, which do too: a full
    // column does not hold all nine either, so that no height does.
    let together = || exact().with_keep_lines(true);
    let document = balanced(two(), |style| {
        vec![
            lines(style, 7, together().with_keep_next(true)),
            lines(style, 2, together()),
        ]
    });
    let (page, messages) = only_page(&document);
    assert_eq!(
        page,
        [
            vec![(0, 0..7, 20.0)],
            vec![(1, 0..2, 20.0)],
            run_of(2, 1, 160.0)
        ]
    );
    assert_eq!(messages[1..], [NOT_BALANCED]);
}

#[test]
fn a_paragraph_that_goes_on_to_balanced_columns_keeps_what_is_on_the_page_before() {
    // A paragraph of 20 lines, its last kept with the next six, which stay together: four of
    // its lines are on the second page, where the last goes over to the next column.
    let document = balanced(two(), |style| {
        vec![
            lines(style, 20, exact().with_keep_next(true)),
            lines(style, 6, exact().with_keep_lines(true)),
        ]
    });
    let (laid, messages) = lay(&document);
    assert_eq!(
        all(&laid),
        [
            vec![vec![(0, 0..8, 20.0)], vec![(0, 8..16, 20.0)]],
            vec![
                vec![(0, 16..19, 20.0)],
                vec![(0, 19..20, 20.0), (1, 0..6, 40.0)],
                run_of(2, 1, 160.0)
            ]
        ]
    );
    assert!(messages.is_empty(), "{messages:?}");
}

#[test]
fn a_paragraph_that_goes_on_to_balanced_columns_keeps_the_lines_and_page_number_before() {
    // Of 20 lines on page 9 with its number in the first, which has no room for a digit more,
    // four are on page 10.
    let document = document(|style, _| {
        let number = Inline::Field(Field::new(FieldKind::Page, style));
        let mut inlines = vec![Inline::text("A".repeat(19), style), number];
        for _ in 1..20 {
            inlines.push(Inline::line_break(BreakClear::None, style));
            inlines.push(Inline::text("A", style));
        }
        vec![
            Section::new(setup())
                .with_page_numbering(PageNumbering::default().with_start(Some(9)))
                .with_columns(two())
                .with_blocks(vec![paragraph(style, inlines, exact())]),
            below(one(), one_line_each(style, 1)),
        ]
    });
    let (laid, messages) = lay(&document);
    assert_eq!(
        all(&laid),
        [
            vec![vec![(0, 0..8, 20.0)], vec![(0, 8..16, 20.0)]],
            vec![
                vec![(0, 16..18, 20.0)],
                vec![(0, 18..20, 20.0)],
                run_of(1, 1, 60.0)
            ]
        ]
    );
    let about = |said: &&String| said.contains("PAGE");
    assert_eq!(messages.iter().find(about), None);
    // Words on lines of two widths: all of them are there, each once.
    for count in [80, 90, 100] {
        let document = balanced(wide(&[100.0, 140.0]), |style| {
            vec![paragraph(style, vec![words(count, style)], exact())]
        });
        let laid = lay(&document).0;
        assert_eq!(laid.pages.len(), 2);
        let texts = laid.pages.iter().flat_map(texts);
        let shown: usize = texts.map(|(text, ..)| text.matches('A').count()).sum();
        assert_eq!(shown, 4 * count + 1, "{count}");
    }
}

#[test]
fn a_paragraph_before_a_table_in_balanced_columns_keeps_its_page_number() {
    // Of 20 lines on page 9 with its number in the first, which has no room for a digit more,
    // four are on page 10, with a table of a row below them.
    let document = document(|style, _| {
        let number = Inline::Field(Field::new(FieldKind::Page, style));
        let mut inlines = vec![Inline::text("A".repeat(19), style), number];
        for _ in 1..20 {
            inlines.push(Inline::line_break(BreakClear::None, style));
            inlines.push(Inline::text("A", style));
        }
        vec![
            Section::new(setup())
                .with_page_numbering(PageNumbering::default().with_start(Some(9)))
                .with_columns(two())
                .with_blocks(vec![paragraph(style, inlines, exact()), rows_of(style, 1)]),
            below(one(), one_line_each(style, 1)),
        ]
    });
    let pages = all(&lay(&document).0);
    assert_eq!(pages[1][0], [(0, 16..19, 20.0)]);
    assert_eq!(pages[1][1], [(0, 19..20, 20.0), (1, 0..1, 40.0)]);
}

#[test]
fn columns_a_paragraph_comes_back_to_from_the_next_page_show_it_once() {
    // Nine lines, and four that stay together, each two lines with the number of page 8,
    // `viii`, and one with that of page 9: laid out for page 9, where they go first, they fit
    // on page 8. Tried for lower columns there, they have its number again, and no room.
    let document = document(|style, _| {
        let mut inlines = Vec::new();
        for line in 0..4 {
            if line > 0 {
                inlines.push(Inline::line_break(BreakClear::None, style));
            }
            inlines.push(Inline::text("A".repeat(18), style));
            inlines.push(Inline::Field(Field::new(FieldKind::Page, style)));
        }
        let mut blocks = one_line_each(style, 9);
        blocks.push(paragraph(style, inlines, exact().with_keep_lines(true)));
        let numbering = PageNumbering::default()
            .with_start(Some(8))
            .with_format(NumberFormat::LowerRoman);
        vec![
            Section::new(setup())
                .with_page_numbering(numbering)
                .with_columns(two())
                .with_blocks(blocks),
            below(one(), one_line_each(style, 1)),
        ]
    });
    let (laid, messages) = lay(&document);
    let second = vec![(8, 0..1, 20.0), (9, 0..4, 40.0)];
    assert_eq!(
        all(&laid),
        [
            vec![run_of(0, 8, 20.0), second, Vec::new()],
            vec![run_of(10, 1, 20.0)]
        ]
    );
    assert!(messages.iter().any(|said| said == NOT_BALANCED));
}

#[test]
fn columns_that_a_page_break_ends_stay_as_filled() {
    let document = balanced(two(), |style| {
        let mut blocks = one_line_each(style, 3);
        blocks.push(broken_line(style, Inline::page_break));
        blocks
    });
    let pages = all(&lay(&document).0);
    assert_eq!(pages, [vec![run_of(0, 4, 20.0)], vec![run_of(4, 1, 20.0)]]);
}

#[test]
fn a_chain_from_a_paragraph_of_the_page_before_does_not_show_its_lines_again() {
    // The last line of the page is the first of a paragraph of two, kept with the words after
    // it, which stay together: more lines in the first column than in the second, which has
    // room for the whole paragraph and them.
    let document = balanced(wide(&[60.0, 180.0]), |style| {
        let mut blocks = one_line_each(style, 15);
        blocks.push(lines(style, 2, exact().with_keep_next(true)));
        let props = exact().with_keep_lines(true);
        blocks.push(paragraph(style, vec![words(9, style)], props));
        blocks
    });
    let pages = all(&lay(&document).0);
    let of: Vec<(usize, std::ops::Range<usize>)> = pages
        .iter()
        .flatten()
        .flatten()
        .filter(|part| part.0 == 15)
        .map(|part| (part.0, part.1.clone()))
        .collect();
    assert_eq!(of, [(15, 0..1), (15, 1..2)], "{pages:?}");
}

#[test]
fn the_space_above_a_section_that_starts_its_page_stays_above_balanced_columns() {
    // A paragraph with 20 pt before starts the section on its page: Word 2013 counts it in
    // the height of the columns, so that five lines are two and three.
    let section = |style| {
        let mut blocks = vec![lines(style, 1, spaced(20.0, 0.0))];
        blocks.extend(one_line_each(style, 4));
        blocks
    };
    assert_eq!(
        only_page(&balanced(two(), section)).0,
        [run_of(0, 2, 40.0), run_of(2, 3, 20.0), run_of(5, 1, 80.0)]
    );
}

#[test]
fn footnotes_of_sections_that_share_a_page_are_apart_in_the_order_of_their_text() {
    // A line with a note of two lines, then columns or a section of other margins of a line
    // with a note of one: each note under a separator line of its own, the first above the
    // second, at the foot of the page.
    let document = with_notes(&[2, 1], |style, notes| {
        vec![
            Section::new(setup()).with_blocks(vec![referencing(style, notes[0])]),
            below(one(), vec![referencing(style, notes[1])]).with_page(sides(60.0, 40.0)),
        ]
    });
    let (laid, messages) = lay(&document);
    let page = &laid.pages[0];
    assert_eq!(
        places(page),
        [
            down(20.0, 20.0, 1),
            down(20.0, 100.0, 2),
            down(60.0, 40.0, 1),
            down(60.0, 160.0, 1)
        ]
        .concat()
    );
    assert_eq!(drawn_lines(page).len(), 2);
    assert_eq!(messages, [NOTES_OF_SECTIONS]);
    // Beneath the text: under the last line of the page.
    let beneath = NoteProps::footnotes().with_position(NotePosition::BeneathText);
    let document = with_notes(&[2, 1], |style, notes| {
        vec![
            Section::new(setup())
                .with_footnotes(beneath.clone())
                .with_blocks(vec![referencing(style, notes[0])]),
            below(one(), vec![referencing(style, notes[1])])
                .with_footnotes(beneath.clone())
                .with_page(sides(60.0, 40.0)),
        ]
    });
    assert_eq!(
        places(&lay(&document).0.pages[0]),
        [
            down(20.0, 20.0, 1),
            down(20.0, 80.0, 2),
            down(60.0, 40.0, 1),
            down(60.0, 140.0, 1)
        ]
        .concat()
    );
}

#[test]
fn a_footnote_of_a_later_column_moves_no_other_onto_the_column_before() {
    // A line with a note of a line, then columns of five lines and of a line with a note of
    // two: the first column goes down to the note above it on the page, which is at the foot,
    // the other note above it in its column, or beneath its text. The note at the foot stays
    // there where a column break leaves the first column short.
    let page = |position: NotePosition, first: usize| {
        let document = with_notes(&[1, 2], |style, notes| {
            let props = || NoteProps::footnotes().with_position(position);
            let mut blocks = one_line_each(style, first);
            if first < 5 {
                blocks.pop();
                blocks.push(broken_line(style, Inline::column_break));
            }
            blocks.push(referencing(style, notes[1]));
            vec![
                Section::new(setup())
                    .with_footnotes(props())
                    .with_blocks(vec![referencing(style, notes[0])]),
                below(two(), blocks).with_footnotes(props()),
            ]
        });
        places(&lay(&document).0.pages[0])
    };
    let at = |top: f64, first: usize| {
        [
            down(20.0, 20.0, 1),
            down(20.0, 40.0, first),
            down(20.0, 160.0, 1),
            down(160.0, 40.0, 1),
            down(160.0, top, 2),
        ]
        .concat()
    };
    for first in [5, 2] {
        assert_eq!(page(NotePosition::PageBottom, first), at(100.0, first));
        assert_eq!(page(NotePosition::BeneathText, first), at(80.0, first));
    }
}

#[test]
fn text_below_a_section_with_footnotes_stops_above_them() {
    // A line with a note of two lines, whose separator is a line: four lines more fit above
    // it, in each column of the next section; and nothing below a note that goes on.
    let case = |note: usize| {
        let document = with_notes(&[note], |style, notes| {
            vec![
                Section::new(setup()).with_blocks(vec![referencing(style, notes[0])]),
                below(two(), one_line_each(style, 10)),
            ]
        });
        all(&lay(&document).0)
    };
    assert_eq!(
        case(2),
        [
            vec![run_of(0, 1, 20.0), run_of(1, 4, 40.0), run_of(5, 4, 40.0)],
            vec![run_of(9, 2, 20.0)]
        ]
    );
    let pages = case(8);
    assert_eq!(pages[0], [run_of(0, 1, 20.0)]);
    assert_eq!(pages[1][0].len(), 5);
}

#[test]
fn a_footnote_of_balanced_columns_stays_with_its_line_at_the_foot_of_the_page() {
    // `E-columns-notes.docx` case 03: the lines above the notes are balanced as without them.
    let document = with_notes(&[1], |style, notes| {
        let mut blocks = one_line_each(style, 3);
        blocks.push(referencing(style, notes[0]));
        blocks.extend(one_line_each(style, 1));
        vec![
            Section::new(setup())
                .with_columns(two())
                .with_blocks(blocks),
            below(one(), one_line_each(style, 1)),
        ]
    });
    let (page, _) = only_page(&document);
    assert_eq!(
        page,
        [run_of(0, 3, 20.0), run_of(3, 2, 20.0), run_of(5, 1, 80.0)]
    );
    let (laid, _) = lay(&document);
    assert_eq!(
        places(&laid.pages[0]),
        [
            down(20.0, 20.0, 4),
            down(160.0, 20.0, 2),
            down(160.0, 160.0, 1)
        ]
        .concat()
    );
}

#[test]
fn columns_stay_as_high_as_their_footnotes_need_to_stand_whole() {
    // Seven lines, the fifth with a note of two lines and the last with one of three. Four
    // lines and three would be lower, but the last note would not fit below the other in the
    // second column. The notes leave the last line no room. That such a height does not do is
    // a hypothesis.
    let document = with_notes(&[2, 3], |style, notes| {
        let mut blocks = one_line_each(style, 4);
        blocks.push(referencing(style, notes[0]));
        blocks.extend(one_line_each(style, 1));
        blocks.push(referencing(style, notes[1]));
        vec![
            Section::new(setup())
                .with_columns(two())
                .with_blocks(blocks),
            below(one(), one_line_each(style, 1)),
        ]
    });
    let first = vec![run_of(0, 5, 20.0), run_of(5, 2, 20.0), Vec::new()];
    assert_eq!(all(&lay(&document).0), [first, vec![run_of(7, 1, 20.0)]]);
}

#[test]
fn what_trying_heights_of_columns_reports_is_not_in_the_report() {
    // Four lines kept with the next, and two: in columns of two or three lines the chain
    // would be split, as a height that is tried has it, but not where it is laid out.
    let document = balanced(two(), |style| {
        let next = || lines(style, 1, exact().with_keep_next(true));
        let mut blocks: Vec<Block> = (0..3).map(|_| next()).collect();
        blocks.extend(one_line_each(style, 2));
        blocks
    });
    let (page, messages) = only_page(&document);
    assert_eq!(page[0], run_of(0, 4, 20.0));
    assert!(messages.is_empty(), "{messages:?}");
}

/// How many times the columns of `document` were laid out again, whose layout may not take
/// longer than [`LINEAR`].
fn laid_again(document: &Document) -> (usize, Paginated, Vec<String>) {
    LAID_AGAIN.with(|laid| laid.set(0));
    let started = std::time::Instant::now();
    let (laid, messages) = lay_unchecked(document);
    assert!(started.elapsed() < LINEAR, "{:?}", started.elapsed());
    (LAID_AGAIN.with(std::cell::Cell::get), laid, messages)
}

#[test]
fn columns_are_laid_out_again_a_few_times_whatever_their_lines_and_pages() {
    // Lines of a point, up to 160 a column, of a section of one page and of a long one, whose
    // last page alone is balanced; the last time for good.
    let thin = |style| {
        let spacing = exact().spacing().with_line(LineSpacing::Exact(Pt(1.0)));
        lines(style, 1, exact().with_spacing(spacing))
    };
    for count in [101_usize, 6_501] {
        let document = balanced(two(), |style| (0..count).map(|_| thin(style)).collect());
        let (again, laid, messages) = laid_again(&document);
        // From 101 pt halfway to the least, 50.5, in steps down to half a point: seven tries,
        // the least itself and the columns that stand.
        assert!((2..=9).contains(&again), "{again}");
        let page = filled(laid.pages.last().expect("a page"));
        let counts: Vec<usize> = page.iter().map(Vec::len).collect();
        let last = (count - 1) % 320 + 1;
        assert_eq!(counts, [last.div_ceil(2), last / 2, 1]);
        assert!(messages.is_empty(), "{messages:?}");
    }
    // On a page higher than any of Word's, 1,000 lines of 20 pt fill a column 20,000 pt high.
    let document = document_in(CompatMode::Word2013, |style, _| {
        let page = || setup().with_size(PageSize::new(Pt(300.0), Pt(30_000.0)));
        vec![
            Section::new(page())
                .with_columns(wide(&[120.0, 120.0]))
                .with_blocks(one_line_each(style, 1_000)),
            below(one(), one_line_each(style, 1)).with_page(page()),
        ]
    });
    let (again, laid, _) = laid_again(&document);
    assert_eq!((again, laid.pages.len()), (MAX_TRIES + 1, 1));
}

#[test]
fn many_short_sections_in_columns_take_time_in_proportion() {
    // Five lines in two columns, then in three, and so on.
    const SECTIONS: usize = 500;
    let document = document(|style, _| {
        let of = |n: usize| {
            let columns = two().with_count(if n % 2 == 0 { 2 } else { 3 });
            below(columns, one_line_each(style, 5))
        };
        (0..SECTIONS).map(of).collect()
    });
    let (again, laid, messages) = laid_again(&document);
    assert!(again <= SECTIONS * (MAX_TRIES + 1), "{again}");
    let lines = laid.pages.iter().flat_map(|page| &page.fragments);
    assert_eq!(lines.count(), SECTIONS * 5);
    assert!(messages.is_empty(), "{messages:?}");
}

#[test]
fn past_what_balancing_columns_may_lay_out_again_they_are_reported() {
    // A table of 13 rows, laid out for each height, in columns whose document gives their
    // widths, so that every height from none on may hold it: nine tries, where eight are
    // given, so that whether a lower one holds it is not known.
    let document = balanced(wide(&[120.0, 120.0]), |style| vec![rows_of(style, 13)]);
    let said = |most: usize| {
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let laid = paginate_wrapping(
            &document,
            (&mut fonts, &mut Shaper::new()),
            10,
            ((usize::MAX, usize::MAX, usize::MAX), (0, most)),
            Vec::new,
        );
        let page = &laid.expect("pages").sink[0];
        assert_eq!(
            filled(page).iter().map(Vec::len).collect::<Vec<_>>(),
            [7, 6, 1]
        );
        messages(&fonts.into_report())
    };
    assert_eq!(said(0), [NOT_BALANCED]);
    assert!(said(MAX_COLUMN_LAID).is_empty());
}

#[test]
fn columns_that_cannot_be_balanced_are_not_laid_out_again() {
    // The note of the second line goes on on the next page, at whatever height.
    let document = with_notes(&[12], |style, notes| {
        let mut blocks = one_line_each(style, 1);
        blocks.push(referencing(style, notes[0]));
        vec![
            Section::new(setup())
                .with_columns(two())
                .with_blocks(blocks),
            below(one(), one_line_each(style, 1)),
        ]
    });
    let (again, laid, said) = laid_again(&document);
    assert_eq!((again, laid.pages.len()), (0, 2));
    assert!(said.iter().any(|said| said == NOT_BALANCED), "{said:?}");
    // A line is in the first column at any height.
    let (again, _, said) = laid_again(&balanced(two(), |style| one_line_each(style, 1)));
    assert_eq!((again, said.len()), (0, 0));
    // The table of the first columns takes all that balancing may lay out again: alone it has
    // not enough for the ninth try, and with the lines of the next columns just enough, which
    // leaves none for those: they are reported, and never laid out again.
    let sections = |count: usize| {
        document_in(CompatMode::Word2013, |style, _| {
            let columns = [vec![rows_of(style, 13)], one_line_each(style, 2)];
            let columns = columns.into_iter().take(count).enumerate();
            let sections = columns.flat_map(|(index, blocks)| {
                let columns = below(wide(&[120.0, 120.0]), blocks);
                let columns = if index == 0 {
                    columns.with_start(SectionStart::NextPage)
                } else {
                    columns
                };
                [columns, below(one(), one_line_each(style, 1))]
            });
            sections.collect()
        })
    };
    let tried = |count: usize| {
        LAID_AGAIN.with(|laid| laid.set(0));
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let laid = paginate_wrapping(
            &sections(count),
            (&mut fonts, &mut Shaper::new()),
            10,
            ((usize::MAX, usize::MAX, usize::MAX), (0, 0)),
            Vec::new,
        );
        assert!(!laid.expect("pages").sink.is_empty());
        let said = messages(&fonts.into_report());
        (LAID_AGAIN.with(std::cell::Cell::get), said.len())
    };
    assert_eq!(tried(1), (9, 1));
    assert_eq!(tried(2), (10, 1));
}

#[test]
fn trying_heights_takes_nothing_from_what_other_layouts_of_the_text_may_take() {
    // A paragraph that goes on to a wider column is laid out again for it at every height
    // tried, more often than four times, which is what its document allows without that.
    let document = balanced(wide(&[100.0, 140.0]), |style| {
        vec![paragraph(style, vec![words(30, style)], exact())]
    });
    LAID_AGAIN.with(|laid| laid.set(0));
    let book = book(vec![minimal()]);
    let mut fonts = Fonts::new(&book);
    let laid = paginate_wrapping(
        &document,
        (&mut fonts, &mut Shaper::new()),
        10,
        ((usize::MAX, usize::MAX, usize::MAX), (0, 0)),
        Vec::new,
    );
    assert_eq!(laid.expect("pages").sink.len(), 1);
    let said = messages(&fonts.into_report());
    assert!(said.iter().all(|said| said == NOT_BALANCED), "{said:?}");
    let tries = LAID_AGAIN.with(std::cell::Cell::get);
    assert!(tries > 4, "{tries}");
}

/// An inline picture of `size` in `document`.
pub(super) fn inline_picture(document: &mut Document, size: (f64, f64)) -> Inline {
    let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
    let content = ObjectContent::Picture(Picture::new(image));
    Inline::Object(InlineObject::new(
        content,
        Size::new(Pt(size.0), Pt(size.1)),
    ))
}

const BENEATH: NotePosition = NotePosition::BeneathText;
const FOOT: NotePosition = NotePosition::PageBottom;

fn notes_at(position: NotePosition) -> NoteProps {
    NoteProps::footnotes().with_position(position)
}

/// `first` lines and a column break, then a line with a note of `note` lines in the second of
/// two columns, and a section of `below` lines in one column, with the notes beneath the text.
fn note_in_the_second_column(first: usize, note: usize, rest: usize) -> Document {
    with_notes(&[note], |style, notes| {
        let mut blocks = one_line_each(style, first - 1);
        blocks.push(broken_line(style, Inline::column_break));
        blocks.push(referencing(style, notes[0]));
        vec![
            Section::new(setup())
                .with_columns(two())
                .with_footnotes(notes_at(BENEATH))
                .with_blocks(blocks),
            below(one(), one_line_each(style, rest)).with_footnotes(notes_at(BENEATH)),
        ]
    })
}

#[test]
fn a_footnote_beneath_the_text_of_the_shorter_column_is_on_the_page() {
    // Six lines, and a line with a note of five in the second column, which has room for it
    // beneath its own text alone: the text of the next section goes to the next page, and the
    // note stands as where no section shares the page.
    let (laid, _) = lay(&note_in_the_second_column(6, 5, 1));
    let expected = [
        down(20.0, 20.0, 6),
        down(160.0, 20.0, 1),
        down(160.0, 60.0, 5),
    ];
    assert_eq!(places(&laid.pages[0]), expected.concat());
    assert_eq!(places(&laid.pages[1]), down(20.0, 20.0, 1));
    // Three lines, and a note of two: a line below them, and the note beneath that.
    let (laid, _) = lay(&note_in_the_second_column(3, 2, 1));
    let expected = [
        down(20.0, 20.0, 4),
        down(160.0, 20.0, 1),
        down(160.0, 120.0, 2),
    ];
    assert_eq!(places(&laid.pages[0]), expected.concat());
    // Two lines below them leave the note just its room, and a third goes to the next page.
    let (laid, _) = lay(&note_in_the_second_column(3, 2, 3));
    let expected = [
        down(20.0, 20.0, 5),
        down(160.0, 20.0, 1),
        down(160.0, 140.0, 2),
    ];
    assert_eq!(places(&laid.pages[0]), expected.concat());
    assert_eq!(places(&laid.pages[1]), down(20.0, 20.0, 1));
}

#[test]
fn the_rest_of_a_footnote_in_columns_is_beneath_their_text_where_the_next_section_starts() {
    // Four lines, the last with a note of ten, in two columns: the first holds three lines of
    // it beneath its text, and the second the other seven, beneath which nothing fits.
    let document = with_notes(&[10], |style, notes| {
        let mut blocks = one_line_each(style, 3);
        blocks.push(referencing(style, notes[0]));
        vec![
            Section::new(setup())
                .with_columns(two())
                .with_footnotes(notes_at(BENEATH))
                .with_blocks(blocks),
            below(one(), one_line_each(style, 1)).with_footnotes(notes_at(BENEATH)),
        ]
    });
    let (laid, _) = lay_unchecked(&document);
    let expected = [
        down(20.0, 20.0, 4),
        down(20.0, 120.0, 3),
        down(160.0, 40.0, 7),
    ];
    assert_eq!(places(&laid.pages[0]), expected.concat());
}

#[test]
fn footnotes_that_the_space_under_the_last_line_leaves_no_room_stay_at_the_foot_of_the_page() {
    // A line with a note of two, and a line of another section that multiple spacing makes so
    // high that the notes would run off the page beneath it: Word lets that space reach over
    // them. They stand where they do at the foot of the page.
    let page = |position: NotePosition| {
        let document = with_notes(&[2], |style, notes| {
            let spacing = Spacing::default().with_line(LineSpacing::Multiple(12.0));
            let props = exact().with_spacing(spacing);
            vec![
                Section::new(setup())
                    .with_footnotes(notes_at(position))
                    .with_blocks(vec![referencing(style, notes[0])]),
                below(one(), vec![lines(style, 1, props)]).with_page(sides(60.0, 40.0)),
            ]
        });
        let (laid, _) = lay(&document);
        assert_eq!(laid.pages.len(), 1);
        places(&laid.pages[0])
    };
    let expected = [
        down(20.0, 20.0, 1),
        down(20.0, 140.0, 2),
        vec![(60.0, 49.0)],
    ];
    assert_eq!(page(FOOT), expected.concat());
    assert_eq!(page(BENEATH), expected.concat());
}

#[test]
fn footnotes_on_a_page_are_where_its_first_section_has_them() {
    // A line with a note of two lines, then a line of another section with a note of one: all
    // beneath the text or all at the foot of the page, whatever the second section asks for.
    let page = |first: NotePosition, second: NotePosition| {
        let document = with_notes(&[2, 1], |style, notes| {
            vec![
                Section::new(setup())
                    .with_footnotes(notes_at(first))
                    .with_blocks(vec![referencing(style, notes[0])]),
                below(one(), vec![referencing(style, notes[1])])
                    .with_footnotes(notes_at(second))
                    .with_page(sides(60.0, 40.0)),
            ]
        });
        places(&lay(&document).0.pages[0])
    };
    let at = |tops: [f64; 2]| {
        [
            down(20.0, 20.0, 1),
            down(20.0, tops[0], 2),
            down(60.0, 40.0, 1),
            down(60.0, tops[1], 1),
        ]
        .concat()
    };
    assert_eq!(page(BENEATH, FOOT), at([80.0, 140.0]));
    assert_eq!(page(FOOT, BENEATH), at([100.0, 160.0]));
}

#[test]
fn a_floating_object_over_text_above_another_column_is_reported() {
    // A line across the page, and a picture that the first of two columns below it anchors:
    // over the end of that line, above the second column, or beside it.
    let case = |across: f64, up: f64| {
        let document = document(|style, document| {
            let place = (
                (HorizontalReference::Column, across),
                (VerticalReference::Paragraph, -up),
            );
            let picture = object(document, (40.0, 10.0), place, Wrap::TopAndBottom);
            let blocks = vec![paragraph(
                style,
                vec![picture, Inline::text("A", style)],
                exact(),
            )];
            vec![
                Section::new(setup()).with_blocks(one_line_each(style, 1)),
                below(two(), blocks),
            ]
        });
        lay(&document).1
    };
    let over = "text above the paragraph that anchors a floating object does not wrap around it \
                yet: it runs over or under it";
    assert_eq!(case(150.0, 15.0), [over]);
    assert_eq!(case(150.0, 0.0), [""; 0]);
}

#[test]
fn a_chain_a_table_ends_moves_again_from_columns_too_short_for_it() {
    // Under five lines, columns of three: two lines kept with a table whose first row takes
    // two go past both, to the next page.
    let document = document(|style, _| {
        let next = || lines(style, 1, exact().with_keep_next(true));
        let cell = Cell::default().with_blocks([lines(style, 2, exact())]);
        let row = Row::default().with_cant_split(true).with_cells([cell]);
        let table = Table::default().with_grid([Pt(100.0)]).with_rows([row]);
        vec![
            Section::new(setup()).with_blocks(one_line_each(style, 5)),
            below(
                two(),
                vec![lines(style, 1, exact()), next(), next(), table.into()],
            ),
        ]
    });
    let pages = all(&lay(&document).0);
    assert_eq!(pages[0][1], run_of(5, 1, 120.0));
    let rows = vec![(8, 0..1, 60.0)];
    assert_eq!(pages[1], [[run_of(6, 2, 20.0), rows].concat()]);
}

/// A page break after a picture `high` in the first of two columns, then `rest` lines, and a
/// section in one column.
fn break_after_a_picture(high: f64, line_end: fn(RunStyleId) -> Inline, rest: usize) -> Document {
    document(|style, document| {
        let picture = inline_picture(document, (50.0, high));
        let mut inlines = vec![Inline::text("A", style), picture, line_end(style)];
        if rest > 0 {
            inlines.push(Inline::text("A", style));
        }
        let props = exact().with_spacing(Spacing::default());
        let mut blocks = vec![paragraph(style, inlines, props)];
        blocks.extend(one_line_each(style, rest.saturating_sub(1)));
        vec![
            Section::new(setup())
                .with_columns(two())
                .with_blocks(blocks),
            below(one(), one_line_each(style, 1)),
        ]
    })
}

#[test]
fn a_page_break_after_a_picture_higher_than_the_page_starts_one_page() {
    // The picture and its line stand once, on the first page alone, whether the picture is as
    // high as the body, which its line is higher than, or lower: the text after the break,
    // in its paragraph or in the next ones, is balanced on the second page.
    for high in [100.0, 160.0, 400.0] {
        for rest in [0, 1, 4] {
            let (laid, _) = lay(&break_after_a_picture(high, Inline::page_break, rest));
            let count = |page: &Page| pictures(page).len();
            let counts: Vec<usize> = laid.pages.iter().map(count).collect();
            assert_eq!(counts, [1, 0], "{high} {rest}");
            let columns: Vec<usize> = filled(&laid.pages[1]).iter().map(Vec::len).collect();
            let expected: &[usize] = match rest {
                0 => &[1],
                1 => &[1, 1],
                _ => &[2, 2, 1],
            };
            assert_eq!(columns, expected, "{high} {rest}");
        }
    }
}

#[test]
fn a_column_break_after_a_picture_higher_than_the_page_keeps_its_columns() {
    // Columns that a column break ends on the page are not balanced: the four lines after it
    // are in the second.
    for high in [100.0, 160.0] {
        let (laid, _) = lay(&break_after_a_picture(high, Inline::column_break, 4));
        let columns: Vec<usize> = filled(&laid.pages[0]).iter().map(Vec::len).collect();
        assert_eq!(columns[..2], [1, 4], "{high}");
    }
}

const PAST_ITS_LINE: &str = "an inline object is wider than its line and reaches past its end";

#[test]
fn what_text_laid_out_in_a_try_reports_is_in_the_report_where_it_stays() {
    // Three lines and a picture 80 wide: it fits the first column, 120 wide, where full
    // columns have it, and not the second, 60 wide, where balanced ones do. Its paragraph is
    // laid out for that while a height is tried, and stays so.
    let case = |last: f64| {
        let document = document(|style, document| {
            let mut blocks = one_line_each(style, 3);
            let picture = inline_picture(document, (80.0, 10.0));
            blocks.push(paragraph(style, vec![picture], exact()));
            vec![
                Section::new(setup())
                    .with_columns(wide(&[120.0, last]))
                    .with_blocks(blocks),
                below(one(), one_line_each(style, 1)),
            ]
        });
        let (page, messages) = only_page(&document);
        assert_eq!(page[..2], [run_of(0, 2, 20.0), run_of(2, 2, 20.0)]);
        messages
    };
    assert_eq!(case(60.0), [PAST_ITS_LINE]);
    assert_eq!(case(90.0), [""; 0]);
}

#[test]
fn what_text_laid_out_in_a_try_reports_is_not_in_the_report_where_it_does_not_stay() {
    // A picture 80 wide before a line: columns as high as they are tried first, which hold
    // less than it, have it in the second, but it stays in the first.
    let document = document(|style, document| {
        let picture = inline_picture(document, (80.0, 55.0));
        let props = exact().with_spacing(Spacing::default());
        let mut blocks = vec![paragraph(style, vec![picture], props)];
        blocks.extend(one_line_each(style, 1));
        vec![
            Section::new(setup())
                .with_columns(wide(&[120.0, 60.0]))
                .with_blocks(blocks),
            below(one(), one_line_each(style, 1)),
        ]
    });
    let (page, messages) = only_page(&document);
    assert_eq!((page[0].len(), page[1].len()), (1, 1));
    assert_eq!(messages, [""; 0]);
}

#[test]
fn what_a_footnote_laid_out_in_a_try_reports_is_in_the_report() {
    // The note of the last of four lines holds the picture: it is laid out for the second
    // column while a height is tried.
    let document = document(|style, document| {
        let picture = inline_picture(document, (80.0, 10.0));
        let text = [paragraph(style, vec![picture], exact())];
        let note = document.add_note(Note::new(NoteKind::Footnote, text));
        let mut blocks = one_line_each(style, 3);
        blocks.push(referencing(style, note));
        vec![
            Section::new(setup())
                .with_columns(wide(&[120.0, 60.0]))
                .with_blocks(blocks),
            below(one(), one_line_each(style, 1)),
        ]
    });
    let (page, messages) = only_page(&document);
    assert_eq!(page[..2], [run_of(0, 2, 20.0), run_of(2, 2, 20.0)]);
    assert!(messages.iter().any(|m| m == PAST_ITS_LINE), "{messages:?}");
}

#[test]
fn a_page_drawn_while_the_next_is_balanced_keeps_its_reports() {
    // A line with a footnote in columns, whose place is reported where its page is drawn; the
    // last paragraph, which has a `PAGE` field and is kept with the next one, goes on from
    // that page to the columns that are balanced. The page waits for it, as it may still move
    // whole.
    let document = with_notes(&[1], |style, notes| {
        let mut blocks = vec![referencing(style, notes[0])];
        blocks.extend(one_line_each(style, 4));
        let mut inlines = vec![Inline::Field(Field::new(FieldKind::Page, style))];
        for _ in 0..11 {
            inlines.push(Inline::line_break(BreakClear::None, style));
            inlines.push(Inline::text("A", style));
        }
        blocks.push(paragraph(style, inlines, exact().with_keep_next(true)));
        vec![
            Section::new(setup())
                .with_columns(two())
                .with_blocks(blocks),
            below(one(), one_line_each(style, 1)),
        ]
    });
    let (laid, messages) = lay(&document);
    let columns: Vec<usize> = all(&laid)[1].iter().map(Vec::len).collect();
    assert_eq!(columns, [1, 1, 1]);
    let place = "footnotes in columns stand in the column of their reference, where Word sets \
                 those of a page in one block across its foot";
    assert!(messages.iter().any(|m| m == place), "{messages:?}");
}
