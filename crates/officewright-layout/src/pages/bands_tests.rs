//! Sections that share a page, and columns balanced before one (`pages::bands`): on the
//! pages of `columns_tests`, eight lines of 20 pt from 20 to 180 down and from 20 to 280
//! across.

use officewright_core::{PageSize, Pt};

use super::columns_tests::{
    Filled, broken_line, document, down, drawn_lines, exact, filled, lay, lines, one_line_each,
    paragraph, picture, pictures, places, referencing, run_of, setup, spaced, table, texts, two,
    with_notes,
};
use super::{Page, Paginated};
use crate::ir::{
    AnchoredObject, Block, Columns, Document, HorizontalAnchor, HorizontalPlacement,
    HorizontalReference, ImageData, ImageFormat, Inline, NotePosition, NoteProps, ObjectContent,
    PageSetup, Picture, RunStyleId, Section, SectionStart, Size, VerticalAnchor, VerticalPlacement,
    VerticalReference, Wrap,
};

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
    // The test font has no letter for the text of the header row.
    let other = |message: &&String| !message.starts_with("no font has");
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
