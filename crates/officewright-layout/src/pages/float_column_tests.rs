//! Floating tables in the columns of a section (`pages::float_tables`, `pages::columns`):
//! the pages, lines and tables of `float_table_tests`, in two columns of 120 pt, from 20 to
//! 140 and from 160 to 280, which hold eight lines from 20 to 180 down. A column takes 4
//! words of 26.5 pt.

use officewright_core::Pt;

use super::bands_tests::inline_picture;
use super::float_table_tests::{
    ABOVE, IN_THE_TEXT, NOT_APART, NOTE_OVER, body_parts, document, floating, from, from_text,
    in_the_text, line, messages, on_page, row, setup, spaced, starts, table_of, tables, tall,
    words,
};
use super::{Page, paginate};
use crate::display::DisplayItem;
use crate::fonts::Fonts;
use crate::ir::{
    AnchorHorizontalAlign, Block, Cell, Column, Columns, CompatMode, Document, HorizontalPlacement,
    HorizontalReference, Inline, Note, NoteKind, NotePosition, NoteProps, Paragraph,
    PreferredWidth, Row, RowHeight, RunFonts, RunStyle, RunStyleId, Section, SectionStart,
    VerticalPlacement, VerticalReference,
};
use crate::shape::Shaper;
use crate::testing::{book, minimal};

/// How many random documents the last test lays out.
const RANDOM_DOCUMENTS: usize = 250;

const COLUMNS_BEFORE: &str = "text in the columns before the one that anchors a floating object \
                              does not wrap around it yet: it runs over or under it";

fn two() -> Columns {
    Columns::default().with_count(2).with_spacing(Pt(20.0))
}

/// The pages of a document of one section in `columns` that holds what `make` gives, and its
/// report ([`checked`]).
fn columned(
    columns: Columns,
    make: impl FnOnce(RunStyleId) -> Vec<Block>,
) -> (Vec<Page>, Vec<(String, String)>) {
    let document = document(CompatMode::Word2013, |style| {
        vec![
            Section::new(setup())
                .with_columns(columns)
                .with_blocks(make(style)),
        ]
    });
    checked(&document)
}

/// The pages of `document`, which are as the layout relies on (`fuzzing::check_pages`), and
/// its report.
fn checked(document: &Document) -> (Vec<Page>, Vec<(String, String)>) {
    let book = book(vec![minimal()]);
    #[cfg(feature = "fuzzing")]
    if let Err(problem) = crate::fuzzing::check_pages(&book, document, 200) {
        panic!("{problem}");
    }
    let mut fonts = Fonts::new(&book);
    let laid = paginate(document, &mut fonts, &mut Shaper::new(), 200).expect("pages");
    (laid.pages, messages(&fonts.into_report()))
}

/// The run style of the test font at 10 pt, added to `document`.
fn test_font(document: &mut Document) -> RunStyleId {
    document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0)),
    )
}

/// A line `A` that ends its column.
fn last_of_column(style: RunStyleId) -> Block {
    Paragraph::new(style)
        .with_props(spaced(0.0, 0.0))
        .with_inlines([Inline::text("A", style), Inline::column_break(style)])
        .into()
}

/// Eight lines `A`, which fill a column.
fn full_column(style: RunStyleId) -> Vec<Block> {
    (0..8).map(|_| line(style, "A")).collect()
}

/// A table 40 by 20 whose left edge, or the place `align` names, is measured `across`, at the
/// top of its paragraph.
fn across(style: RunStyleId, across: HorizontalReference, place: HorizontalPlacement) -> Block {
    let top = VerticalPlacement::Offset(Pt(0.0));
    let position = from((across, place), (VerticalReference::Paragraph, top));
    floating(style, (40.0, 20.0), position)
}

#[test]
fn a_floating_table_is_measured_from_its_column_or_from_the_page() {
    // `letter-cfpb-validation-notice` has one measured from the margin in the first of two
    // columns, where Word puts it as in a section of one. Here its paragraph is in the second.
    let place = |reference, place| {
        let (pages, report) = columned(two(), |style| {
            vec![
                last_of_column(style),
                across(style, reference, place),
                line(style, "B"),
            ]
        });
        let [[left, top, ..]] = tables(&pages[0])[..] else {
            panic!("{pages:?}");
        };
        assert_eq!(top, 20.0);
        let before = |entry: &(String, String)| entry.1 == COLUMNS_BEFORE;
        assert!(report.iter().all(before), "{report:?}");
        (left, report.len())
    };
    use HorizontalReference::{Column, Margin, Page as WholePage};
    let offset = |by| HorizontalPlacement::Offset(Pt(by));
    let align = HorizontalPlacement::Align;
    assert_eq!(place(Column, offset(10.0)), (170.0, 0));
    assert_eq!(
        place(Column, align(AnchorHorizontalAlign::Center)),
        (200.0, 0)
    );
    assert_eq!(
        place(Column, align(AnchorHorizontalAlign::Right)),
        (240.0, 0)
    );
    assert_eq!(place(WholePage, offset(200.0)), (200.0, 0));
    // Over the first column, whose text was placed before it.
    assert_eq!(place(Margin, offset(10.0)), (30.0, 1));
    assert_eq!(place(Column, offset(-60.0)), (100.0, 1));
}

#[test]
fn a_table_with_a_position_is_reported_past_the_edge_of_its_page_not_of_its_column() {
    // A row of cells of 150 and 50, whose texts are 5 pt in: from the first column, 20 to 140,
    // it ends at 220, past the column and on the page, floating or, with no paragraph after
    // it, in the text. From the second, at 160, the second text is at 315, off the page of 300,
    // where the table is in the text; a floating one is kept on the page.
    let past = |second: bool, floats: bool| {
        let document = document(CompatMode::Word2013, |style| {
            let cell = || Cell::default().with_blocks([line(style, "T")]);
            let row = Row::default().with_cells([cell(), cell()]);
            let table = table_of(vec![row], 150.0, Some(from_text(0.0, 0.0)))
                .with_grid([Pt(150.0), Pt(50.0)]);
            let mut blocks = Vec::new();
            if second {
                blocks.push(last_of_column(style));
            }
            blocks.push(table.into());
            if floats {
                blocks.push(line(style, "B"));
            }
            vec![
                Section::new(setup())
                    .with_columns(two())
                    .with_blocks(blocks),
            ]
        });
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let laid = paginate(&document, &mut fonts, &mut Shaper::new(), 200).expect("pages");
        let drawn = laid.pages.iter().flat_map(runs);
        let at: Vec<f64> = drawn.filter(|run| run.3 == "T").map(|run| run.0).collect();
        let report = fonts.into_report();
        let told = report
            .iter()
            .any(|entry| entry.message().contains("past an edge of its page"));
        (at, told)
    };
    assert_eq!(past(false, true), (vec![25.0, 175.0], false));
    assert_eq!(past(false, false), (vec![25.0, 175.0], false));
    assert_eq!(past(true, false), (vec![165.0, 315.0], true));
    assert_eq!(past(true, true), (vec![105.0, 255.0], false));
}

#[test]
fn text_of_the_next_column_goes_around_a_floating_table_that_reaches_into_it() {
    // As around a picture (`E-columns-objects` case 04): a table 40 high from the first
    // column's edge, 200 wide, leaves the first two lines of the second 60 pt, two words; one
    // that ends in the gap leaves them the column.
    let beside = |width: f64| {
        let (pages, report) = columned(two(), |style| {
            vec![
                floating(style, (width, 40.0), from_text(0.0, 0.0)),
                last_of_column(style),
                words(style, 6),
            ]
        });
        assert_eq!((pages.len(), report), (1, vec![]));
        assert_eq!(tables(&pages[0]), [[20.0, 20.0, 20.0 + width, 60.0]]);
        body_parts(&pages[0])
    };
    assert_eq!(
        beside(200.0),
        [
            (220.0, 36.0, 2),
            (220.0, 56.0, 2),
            (20.0, 76.0, 1),
            (160.0, 76.0, 2)
        ]
    );
    assert_eq!(
        beside(130.0),
        [(160.0, 36.0, 4), (160.0, 56.0, 2), (20.0, 76.0, 1)]
    );
}

#[test]
fn a_floating_table_goes_to_the_column_its_paragraph_starts_in() {
    // Half as wide as its column: of 60 in the first, which its paragraph does not fit in, and
    // of 40 in the second.
    let columns = Columns::default().with_widths([120.0, 80.0].map(|width| {
        Column::default()
            .with_width(Pt(width))
            .with_spacing(Pt(20.0))
    }));
    for before in [7, 8] {
        let (pages, report) = columned(columns.clone(), |style| {
            let table = table_of(vec![row(style, 20.0)], 10.0, Some(from_text(10.0, 0.0)));
            let half = PreferredWidth::Percent(50.0);
            let props = table.props().clone().with_width(half);
            let mut blocks: Vec<Block> = full_column(style).into_iter().take(before).collect();
            blocks.extend([table.with_props(props).into(), line(style, "B")]);
            blocks
        });
        assert_eq!((pages.len(), report), (1, vec![]));
        let expected = if before == 7 {
            [30.0, 160.0, 90.0, 180.0]
        } else {
            [170.0, 20.0, 210.0, 40.0]
        };
        assert_eq!(tables(&pages[0]), [expected]);
        assert_eq!(starts(&pages[0], "B"), [(expected[2], expected[1] + 16.0)]);
    }
}

#[test]
fn a_floating_table_its_column_has_no_room_for_is_laid_out_in_the_columns_of_the_text() {
    // Three rows of 30 under six lines, from 140: one fits above 180, the others go on at the
    // top of the second column, and the paragraph after the table with them, beside them, a
    // hypothesis. They stand at their column's edge, wherever the table would be across the
    // page.
    let page = from(
        (
            HorizontalReference::Page,
            HorizontalPlacement::Offset(Pt(100.0)),
        ),
        (
            VerticalReference::Paragraph,
            VerticalPlacement::Offset(Pt(0.0)),
        ),
    );
    for position in [from_text(0.0, 0.0), from_text(150.0, 0.0), page] {
        let (pages, report) = columned(two(), |style| {
            let mut blocks: Vec<Block> = full_column(style).into_iter().take(6).collect();
            blocks.extend([tall(style, 3, 60.0, position), line(style, "B")]);
            blocks
        });
        assert_eq!(
            tables(&pages[0]),
            [
                [20.0, 140.0, 80.0, 170.0],
                [160.0, 20.0, 220.0, 50.0],
                [160.0, 50.0, 220.0, 80.0],
            ]
        );
        assert_eq!(starts(&pages[0], "B"), [(220.0, 36.0)]);
        assert_eq!((pages.len(), report), (1, vec![in_the_text(6)]));
    }
}

#[test]
fn a_table_of_the_text_starts_below_the_floating_tables_of_its_own_column() {
    // The floating table is 50 by 30 at the start of the second column, or 200 by 40 at that of
    // the first, or 130 by 40 there, which ends before the second column.
    let start = |own: bool, width: f64, height: f64| {
        let (pages, report) = columned(two(), |style| {
            let floating = floating(style, (width, height), from_text(0.0, 0.0));
            let mut blocks = vec![floating, last_of_column(style)];
            if own {
                blocks.swap(0, 1);
                blocks.push(line(style, "B"));
            }
            blocks.push(table_of(vec![row(style, 30.0)], 100.0, None).into());
            blocks
        });
        assert_eq!((pages.len(), report), (1, vec![]));
        let [_, [left, top, ..]] = tables(&pages[0])[..] else {
            panic!("{pages:?}");
        };
        (left, top)
    };
    assert_eq!(start(true, 50.0, 30.0), (160.0, 50.0));
    assert_eq!(start(false, 200.0, 40.0), (160.0, 60.0));
    assert_eq!(start(false, 130.0, 40.0), (160.0, 20.0));
}

#[test]
fn a_table_goes_on_below_a_floating_table_that_reaches_into_the_next_column() {
    // Six rows of 30 from 40 in the first column: four fit it, the others go on in the
    // second, under the first again where that is a header row. A floating table 100 wide
    // stands there from `top` down to `end`, over the header row or the row after it.
    let rows = |header: bool, top: f64, end: f64| {
        let (pages, report) = columned(two(), |style| {
            let mut rows: Vec<_> = (0..6).map(|_| row(style, 30.0)).collect();
            rows[0] = rows[0].clone().with_header(header);
            vec![
                floating(style, (100.0, end - top), on_page(150.0, top)),
                line(style, "B"),
                table_of(rows, 60.0, None).into(),
            ]
        });
        let tops = |page: &Page| -> Vec<(f64, f64)> {
            tables(page)
                .iter()
                .filter(|table| table[0] != 150.0)
                .map(|table| (table[0], table[1]))
                .collect()
        };
        assert_eq!(
            tops(&pages[0])[..4],
            [40.0, 70.0, 100.0, 130.0].map(|y| (20.0, y))
        );
        let rest: Vec<_> = tops(&pages[0])[4..].to_vec();
        let next = pages.get(1).map(tops).unwrap_or_default();
        (rest, next, report.len())
    };
    let second = |tops: &[f64]| -> Vec<(f64, f64)> { tops.iter().map(|&y| (160.0, y)).collect() };
    let first = |tops: &[f64]| -> Vec<(f64, f64)> { tops.iter().map(|&y| (20.0, y)).collect() };
    assert_eq!(rows(false, 20.0, 60.0), (second(&[60.0, 90.0]), vec![], 0));
    assert_eq!(
        rows(true, 20.0, 60.0),
        (second(&[60.0, 90.0, 120.0]), vec![], 0)
    );
    assert_eq!(
        rows(true, 55.0, 75.0),
        (second(&[75.0, 105.0, 135.0]), vec![], 0)
    );
    // Without room for a row under it, the column is passed over; for one row without the
    // header row, it goes on there alone.
    assert_eq!(rows(false, 20.0, 160.0), (vec![], first(&[20.0, 50.0]), 0));
    assert_eq!(
        rows(true, 20.0, 160.0),
        (vec![], first(&[20.0, 50.0, 80.0]), 1)
    );
    assert_eq!(
        rows(true, 20.0, 140.0),
        (second(&[140.0]), first(&[20.0, 50.0]), 1)
    );
}

#[test]
fn a_column_that_a_floating_table_covers_is_passed_over() {
    // The table reaches from the first column over the second, down to 170: no line and no row
    // fits under it, so they start the next page, where nothing leaves them less room, rather
    // than past the bottom of the body. Under one down to 160 a line fits.
    let case = |end: f64, row_height: Option<f64>| {
        let (pages, report) = columned(two(), |style| {
            let mut blocks = vec![
                floating(style, (260.0, end - 20.0), on_page(20.0, 20.0)),
                last_of_column(style),
            ];
            blocks.push(match row_height {
                Some(height) => table_of(vec![row(style, height)], 100.0, None).into(),
                None => line(style, "B"),
            });
            blocks
        });
        assert_eq!(report, []);
        let wanted = if row_height.is_some() { "T" } else { "B" };
        pages
            .iter()
            .enumerate()
            .flat_map(|(number, page)| {
                let floating = usize::from(number == 0 && row_height.is_some());
                let starts = starts(page, wanted).into_iter().skip(floating);
                starts.map(move |(_, y)| (number, y)).collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(case(160.0, None), [(0, 176.0)]);
    assert_eq!(case(170.0, None), [(1, 36.0)]);
    assert_eq!(case(150.0, Some(30.0)), [(0, 166.0)]);
    assert_eq!(case(160.0, Some(30.0)), [(1, 36.0)]);
    // A row taller than any column is cut off there, on the page that holds nothing else.
    assert_eq!(case(160.0, Some(170.0)), [(1, 36.0)]);
}

#[test]
fn a_row_taller_than_its_column_goes_past_it_only_where_a_floating_table_reaches_in() {
    // The row of 170 is cut off in the second column where nothing is beside it: a table of
    // the first column that ends in the gap, or one over both that ends at the top of the
    // body, leaves the column its room.
    let place = |width: f64, y: f64, height: f64| {
        let (pages, report) = columned(two(), |style| {
            vec![
                floating(style, (width, height), on_page(20.0, y)),
                last_of_column(style),
                table_of(vec![row(style, 170.0)], 100.0, None).into(),
            ]
        });
        assert_eq!(report, []);
        let row = |page: &Page| {
            tables(page)
                .into_iter()
                .find(|table| table[3] - table[1] > 150.0)
        };
        pages
            .iter()
            .enumerate()
            .find_map(|(number, page)| row(page).map(|row| (number, row[0], row[1])))
    };
    assert_eq!(place(130.0, 20.0, 40.0), Some((0, 160.0, 20.0)));
    assert_eq!(place(260.0, 0.0, 20.0), Some((0, 160.0, 20.0)));
    assert_eq!(place(260.0, 0.0, 30.0), Some((1, 20.0, 20.0)));
}

#[test]
fn header_rows_are_not_left_alone_in_a_column_a_floating_table_reaches_into() {
    // The row of ten lines, which stays on one page, is taller than any: it goes past the
    // second column, which the floating table leaves less room, and the header row is
    // repeated above its lines on the next page only.
    let (pages, report) = columned(two(), |style| {
        let header = Row::default()
            .with_height(RowHeight::Exact(Pt(30.0)))
            .with_header(true)
            .with_cells([Cell::default().with_blocks([line(style, "H")])]);
        let lines = (0..10).map(|_| line(style, "L"));
        let tall = Row::default()
            .with_cant_split(true)
            .with_cells([Cell::default().with_blocks(lines)]);
        vec![
            floating(style, (100.0, 40.0), on_page(150.0, 20.0)),
            line(style, "B"),
            table_of(vec![header, row(style, 30.0), tall], 60.0, None).into(),
        ]
    });
    assert_eq!(report, []);
    let columns = |text: &str| -> Vec<Vec<f64>> {
        let of = |page: &Page| starts(page, text).into_iter().map(|(x, _)| x).collect();
        pages.iter().map(of).collect()
    };
    assert_eq!(columns("H"), [vec![25.0], vec![25.0, 165.0]]);
    let lines: Vec<usize> = columns("L").iter().map(Vec::len).collect();
    assert_eq!(lines, [0, 10]);
}

#[test]
fn a_table_fitted_to_the_next_column_starts_below_what_its_new_width_meets() {
    // As wide as its column: 80 in the first, which is full, and from 120 to 240 in the
    // second, where a floating table stands from 220.
    let columns = Columns::default().with_widths([80.0, 120.0].map(|width| {
        Column::default()
            .with_width(Pt(width))
            .with_spacing(Pt(20.0))
    }));
    let (pages, report) = columned(columns, |style| {
        let table = table_of(vec![row(style, 30.0)], 10.0, None);
        let props = table.props().clone();
        let props = props.with_width(PreferredWidth::Percent(100.0));
        let mut blocks = vec![floating(style, (20.0, 40.0), on_page(220.0, 20.0))];
        blocks.extend(full_column(style));
        blocks.push(table.with_props(props).into());
        blocks
    });
    assert_eq!((pages.len(), report), (1, vec![]));
    assert_eq!(
        tables(&pages[0]),
        [[220.0, 20.0, 240.0, 60.0], [120.0, 60.0, 240.0, 90.0]]
    );
}

#[test]
fn a_floating_table_moves_clear_of_one_that_reaches_into_its_column() {
    // The second table, of the right column, at its top: right of a table of the left
    // column that reaches into it and may not be overlapped. That Word moves a table clear
    // of one of another column is a hypothesis until a Word render.
    let second = |width: f64| {
        let (pages, report) = columned(two(), |style| {
            let position = from_text(0.0, 0.0).with_allow_overlap(false);
            vec![
                floating(style, (width, 40.0), position),
                last_of_column(style),
                floating(style, (40.0, 40.0), from_text(0.0, 0.0)),
                line(style, "B"),
            ]
        });
        assert_eq!(report, vec![]);
        tables(&pages[0])[1]
    };
    assert_eq!(second(200.0), [220.0, 20.0, 260.0, 60.0]);
    assert_eq!(second(130.0), [160.0, 20.0, 200.0, 60.0]);
}

#[test]
fn text_of_a_section_goes_around_a_floating_table_of_the_one_before_on_its_page() {
    // The table of the first section's one line reaches 60 pt down, 100 to the right; the text
    // of the section that goes on there starts beside it, and a table of it below it.
    let document = document(CompatMode::Word2013, |style| {
        let first = vec![
            floating(style, (100.0, 60.0), from_text(0.0, 0.0)),
            line(style, "B"),
        ];
        let second = vec![
            words(style, 8),
            table_of(vec![row(style, 30.0)], 60.0, None).into(),
        ];
        vec![
            Section::new(setup()).with_blocks(first),
            Section::new(setup())
                .with_start(SectionStart::Continuous)
                .with_blocks(second),
        ]
    });
    let (pages, report) = checked(&document);
    assert_eq!((pages.len(), report), (1, vec![]));
    assert_eq!(
        body_parts(&pages[0]),
        [(120.0, 36.0, 1), (120.0, 56.0, 6), (120.0, 76.0, 2)]
    );
    assert_eq!(
        tables(&pages[0]),
        [[20.0, 20.0, 120.0, 80.0], [20.0, 80.0, 80.0, 110.0]]
    );
}

#[test]
fn a_cut_table_over_the_section_above_its_columns_is_reported() {
    // A section of four lines, down to 100, then columns: in the second, which holds nothing
    // yet, a table of eight rows of 30 from the top of the body or from that of the columns,
    // cut at the foot of the page.
    let report = |y: f64| {
        let document = document(CompatMode::Word2013, |style| {
            let table = tall(style, 8, 40.0, on_page(200.0, y));
            let columns = vec![last_of_column(style), table, line(style, "B")];
            vec![
                Section::new(setup()).with_blocks([words(style, 36)]),
                Section::new(setup())
                    .with_start(SectionStart::Continuous)
                    .with_columns(two())
                    .with_blocks(columns),
            ]
        });
        let (pages, report) = checked(&document);
        assert_eq!(body_parts(&pages[0])[0], (20.0, 36.0, 9));
        assert_eq!(tables(&pages[0])[0][1], y);
        report
    };
    let told = |message: &str| ("sections[1].blocks[1]".to_owned(), message.to_owned());
    // It stays at the edge of its column, as in the text.
    assert_eq!(report(20.0), [told(IN_THE_TEXT), told(ABOVE)]);
    assert_eq!(report(100.0), [told(IN_THE_TEXT)]);
}

/// The pages of a document of a section in [`two`] columns that holds what `make` gives and
/// one of a line below it, and its report ([`checked`]).
fn balanced(make: impl FnOnce(RunStyleId) -> Vec<Block>) -> (Vec<Page>, Vec<(String, String)>) {
    checked(&document(CompatMode::Word2013, |style| {
        vec![
            Section::new(setup())
                .with_columns(two())
                .with_blocks(make(style)),
            Section::new(setup())
                .with_start(SectionStart::Continuous)
                .with_blocks([line(style, "B")]),
        ]
    }))
}

#[test]
fn tables_a_full_column_has_no_room_for_float_once_the_columns_are_balanced() {
    // Six lines, two tables 60 and 20 tall with their paragraph, and three lines. In full
    // columns the tables do not fit beside their paragraph in the first and are laid out in
    // the text; in columns of five lines their paragraph is in the second with them.
    let (pages, _) = balanced(|style| {
        let mut blocks: Vec<Block> = (0..6).map(|_| line(style, "A")).collect();
        blocks.push(floating(style, (40.0, 60.0), from_text(0.0, 0.0)));
        blocks.push(floating(style, (30.0, 20.0), from_text(60.0, 0.0)));
        blocks.extend((0..4).map(|_| line(style, "A")));
        blocks
    });
    assert_eq!(
        tables(&pages[0]),
        [[160.0, 40.0, 200.0, 100.0], [220.0, 40.0, 250.0, 60.0]]
    );
    let mut tops: Vec<(f64, f64)> = body_parts(&pages[0]).iter().map(|p| (p.0, p.1)).collect();
    tops.sort_by(|a, b| a.partial_cmp(b).expect("numbers"));
    assert_eq!(
        tops,
        [
            (20.0, 36.0),
            (20.0, 56.0),
            (20.0, 76.0),
            (20.0, 96.0),
            (20.0, 116.0),
            (20.0, 136.0),
            (160.0, 36.0),
            (160.0, 116.0),
            (200.0, 56.0),
            (200.0, 76.0),
            (200.0, 96.0)
        ]
    );
}

#[test]
fn a_table_left_in_the_text_before_the_columns_is_there_once_when_they_are_balanced() {
    // On the last line of the first page a table fits in the text, but not 15 pt below its
    // paragraph, which goes on to the columns of the next page with its other table.
    let (pages, _) = balanced(|style| {
        let mut blocks: Vec<Block> = (0..15).map(|_| line(style, "A")).collect();
        blocks.push(floating(style, (40.0, 20.0), from_text(0.0, 15.0)));
        blocks.push(floating(style, (30.0, 20.0), on_page(200.0, 150.0)));
        blocks.extend((0..4).map(|_| line(style, "A")));
        blocks
    });
    let tables: Vec<Vec<[f64; 4]>> = pages.iter().map(tables).collect();
    assert_eq!(
        tables,
        [
            [[160.0, 160.0, 200.0, 180.0]],
            [[200.0, 150.0, 230.0, 170.0]]
        ]
    );
}

#[test]
fn a_table_that_full_columns_cut_stands_whole_in_balanced_ones() {
    // Six lines, a table 60 tall with its paragraph, and three lines: beside the seventh line
    // of the full first column is room for the first 40 of the table alone; in columns of
    // five lines that line is the second of the second column.
    let (pages, report) = balanced(|style| {
        let mut blocks: Vec<Block> = (0..6).map(|_| line(style, "A")).collect();
        blocks.push(floating(style, (40.0, 60.0), from_text(0.0, 0.0)));
        blocks.extend((0..4).map(|_| line(style, "A")));
        blocks
    });
    assert_eq!(tables(&pages[0]), [[160.0, 40.0, 200.0, 100.0]]);
    assert!(
        report.iter().all(|(_, said)| !said.contains("balanced")),
        "{report:?}"
    );
}

#[test]
fn columns_are_as_high_as_a_table_needs_to_stand_whole() {
    // Three columns of eight lines, a table 100 tall 20 below the line of its paragraph, and
    // four more lines. In columns of five lines that paragraph is the fourth of the second,
    // and the table would pass the foot of the body and go on in the third; in columns of six
    // it stands whole.
    let (pages, _) = checked(&document(CompatMode::Word2013, |style| {
        let mut blocks: Vec<Block> = (0..8).map(|_| line(style, "A")).collect();
        blocks.push(floating(style, (40.0, 100.0), from_text(0.0, 20.0)));
        blocks.extend((0..5).map(|_| line(style, "A")));
        let three = Columns::default().with_count(3).with_spacing(Pt(10.0));
        vec![
            Section::new(setup())
                .with_columns(three)
                .with_blocks(blocks),
            Section::new(setup())
                .with_start(SectionStart::Continuous)
                .with_blocks([line(style, "B")]),
        ]
    }));
    assert_eq!(tables(&pages[0]), [[110.0, 80.0, 150.0, 180.0]]);
    let parts = body_parts(&pages[0]);
    let first = parts.iter().filter(|part| part.0 < 110.0 && part.1 < 140.0);
    assert_eq!(first.count(), 6, "{parts:?}");
}

#[test]
fn a_footnote_is_over_the_floating_tables_of_its_own_column_only() {
    // The note's line is at the foot of the first column, from 160 to 180, the table there or
    // in the second.
    let report = |x: f64| {
        let mut document = document(CompatMode::Word2013, |_| Vec::new());
        let style = test_font(&mut document);
        let note = document.add_note(Note::new(NoteKind::Footnote, [line(style, "N")]));
        let inlines = [
            Inline::text("B", style),
            Inline::note_reference(note, false, style),
        ];
        let blocks = [
            floating(style, (50.0, 20.0), on_page(x, 155.0)),
            Paragraph::new(style)
                .with_props(spaced(0.0, 0.0))
                .with_inlines(inlines)
                .into(),
        ];
        document.add_section(
            Section::new(setup())
                .with_columns(two())
                .with_blocks(blocks),
        );
        let (_, report) = checked(&document);
        report.iter().any(|(_, message)| message == NOTE_OVER)
    };
    assert!(report(50.0));
    assert!(!report(200.0));
}

/// Numbers of a fixed sequence.
struct Numbers(u64);

impl Numbers {
    /// One below `end`.
    fn below(&mut self, end: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % end
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }
}

/// How many letters of each kind a document shows: of paragraphs, tables of the text, floating
/// tables, footnotes and endnotes; and how many pictures.
type Shown = [usize; 6];

/// The letters of those kinds. A header row, which is shown again, holds an `H`.
const KINDS: [char; 5] = ['A', 'T', 'F', 'N', 'E'];

/// A document of random text, pictures, tables, floating tables and notes in columns, and the
/// letters and pictures it holds.
fn random(numbers: &mut Numbers) -> (Document, Shown) {
    let mode = numbers.pick(&[CompatMode::Word2010, CompatMode::Word2013]);
    let mut document = document(mode, |_| Vec::new());
    let style = test_font(&mut document);
    let mut shown = [0; 6];
    let endnotes = numbers.below(5) == 0;
    for section in 0..=numbers.below(3) {
        let notes = numbers.pick(&[NotePosition::PageBottom, NotePosition::BeneathText]);
        let columns = match numbers.below(6) {
            0 => Columns::default(),
            1 => Columns::default().with_widths([70.0, 170.0].map(|width| {
                Column::default()
                    .with_width(Pt(width))
                    .with_spacing(Pt(20.0))
            })),
            2 => two().with_count(3),
            _ => two(),
        };
        let mut blocks: Vec<Block> = Vec::new();
        for _ in 0..3 + numbers.below(12) {
            let kind = numbers.below(10);
            if kind < 5 {
                let count = 1 + numbers.below(24);
                shown[0] += 4 * count;
                let mut inlines = vec![Inline::text(vec!["AAAA"; count].join(" "), style)];
                if numbers.below(6) == 0 {
                    let (kind, text, at) = if endnotes && numbers.below(2) == 0 {
                        (NoteKind::Endnote, "E", 4)
                    } else {
                        (NoteKind::Footnote, "N", 3)
                    };
                    let lines = 1 + numbers.below(3);
                    shown[at] += lines;
                    let mut content: Vec<Block> = (0..lines).map(|_| line(style, text)).collect();
                    if numbers.below(4) == 0 {
                        // A table of a note is in its text, whatever its position.
                        shown[at] += 1;
                        let row = Row::default()
                            .with_cells([Cell::default().with_blocks([line(style, text)])]);
                        let table = table_of(vec![row], 40.0, Some(from_text(100.0, 0.0)));
                        content.insert(0, table.into());
                    }
                    let note = document.add_note(Note::new(kind, content));
                    inlines.push(Inline::note_reference(note, true, style));
                }
                if numbers.below(12) == 0 {
                    // Most higher than the body, which is 160 high.
                    let height = numbers.pick(&[40.0, 165.0, 170.0]);
                    shown[5] += 1;
                    let mut picture = vec![inline_picture(&mut document, (50.0, height))];
                    if numbers.below(2) == 0 {
                        picture.push(Inline::page_break(style));
                    }
                    let at = numbers.pick(&[0, inlines.len()]);
                    inlines.splice(at..at, picture);
                }
                if numbers.below(8) == 0 {
                    inlines.push(Inline::column_break(style));
                }
                let props = spaced(0.0, numbers.pick(&[0.0, 0.0, 6.0]))
                    .with_keep_next(numbers.below(8) == 0)
                    .with_keep_lines(numbers.below(8) == 0);
                let paragraph = Paragraph::new(style).with_props(props);
                blocks.push(paragraph.with_inlines(inlines).into());
            } else {
                let floats = kind < 9;
                let count = 1 + numbers.below(if floats { 3 } else { 7 });
                let height = numbers.pick(&[20.0, 25.0, 40.0]);
                let header = !floats && count > 1 && numbers.below(2) == 0;
                let text = |row: usize| match (floats, header && row == 0) {
                    (true, _) => "F",
                    (_, true) => "H",
                    _ => "T",
                };
                // Rows of the text, and now and then a floating table, reference footnotes;
                // some of the text are as tall as their lines, which a column may cut.
                let mut rows: Vec<Row> = Vec::new();
                for at in 0..count {
                    let lines = if floats || (header && at == 0) || numbers.below(3) > 0 {
                        1
                    } else {
                        2 + numbers.below(5)
                    };
                    let mut content: Vec<Block> =
                        (0..lines).map(|_| line(style, text(at))).collect();
                    shown[if floats { 2 } else { 1 }] += lines - usize::from(header && at == 0);
                    if numbers.below(if floats { 12 } else { 4 }) == 0 {
                        let noted = 1 + numbers.below(6);
                        shown[3] += noted;
                        let blocks = (0..noted).map(|_| line(style, "N"));
                        let note = Note::new(NoteKind::Footnote, blocks.collect::<Vec<_>>());
                        let note = document.add_note(note);
                        let inlines = [
                            Inline::text(text(at), style),
                            Inline::note_reference(note, true, style),
                        ];
                        let referencing = Paragraph::new(style)
                            .with_props(spaced(0.0, 0.0))
                            .with_inlines(inlines);
                        if let Some(last) = content.last_mut() {
                            *last = referencing.into();
                        }
                    }
                    let row = Row::default()
                        .with_header(header && at == 0)
                        .with_cant_split(numbers.below(3) == 0)
                        .with_cells([Cell::default().with_blocks(content)]);
                    rows.push(if lines == 1 {
                        row.with_height(RowHeight::Exact(Pt(height)))
                    } else {
                        row
                    });
                }
                let width = if floats {
                    numbers.pick(&[30.0, 60.0, 130.0, 200.0, 260.0])
                } else {
                    numbers.pick(&[30.0, 60.0])
                };
                let position = floats.then(|| {
                    use HorizontalReference::{Column, Margin, Page as WholePage};
                    let x = numbers.pick(&[-30.0, 0.0, 20.0, 100.0, 150.0]);
                    let (down, y) = numbers.pick(&[
                        (VerticalReference::Paragraph, 0.0),
                        (VerticalReference::Paragraph, 0.0),
                        (VerticalReference::Paragraph, 15.0),
                        (VerticalReference::Margin, 0.0),
                        (VerticalReference::Page, 90.0),
                    ]);
                    from(
                        (
                            numbers.pick(&[Column, Column, Margin, WholePage]),
                            HorizontalPlacement::Offset(Pt(x)),
                        ),
                        (down, VerticalPlacement::Offset(Pt(y))),
                    )
                    .with_allow_overlap(false)
                });
                blocks.push(table_of(rows, width, position).into());
            }
        }
        let start = numbers.pick(&[
            SectionStart::NextPage,
            SectionStart::Continuous,
            SectionStart::NextColumn,
        ]);
        let made = Section::new(setup())
            .with_columns(columns)
            .with_footnotes(NoteProps::footnotes().with_position(notes))
            .with_blocks(blocks);
        document.add_section(if section > 0 {
            made.with_start(start)
        } else {
            made
        });
    }
    (document, shown)
}

/// The runs of text of `page`: where each starts and ends across, its baseline and its text.
fn runs(page: &Page) -> Vec<(f64, f64, f64, String)> {
    let run = |item: &DisplayItem| match item {
        DisplayItem::Glyphs(run) => {
            let text: String = run.clusters.iter().map(|c| c.text.as_str()).collect();
            let shown = run.clusters.iter().filter(|cluster| cluster.text != " ");
            let ends = shown.flat_map(|c| &c.glyphs).map(|glyph| glyph.x.0);
            let end = run.origin.x.0 + ends.fold(0.0, f64::max) + 6.0;
            Some((run.origin.x.0, end, run.origin.y.0, text))
        }
        _ => None,
    };
    page.items.iter().filter_map(run).collect()
}

/// Whether `report` says that the text of the kind `one` may run over that of the kind
/// `other`.
fn told(report: &[(String, String)], one: char, other: char) -> bool {
    let says = |wanted: &str| report.iter().any(|(_, message)| message.contains(wanted));
    let pair = |kind: char| one == kind || other == kind;
    (pair('F') && says(IN_THE_TEXT))
        || (one == 'F' && other == 'F' && says(NOT_APART))
        || (pair('F') && pair('N') && says(NOTE_OVER))
        || (pair('F') && (pair('T') || pair('H')) && says("tables do not wrap around"))
        || (pair('F')
            && [
                COLUMNS_BEFORE,
                "text above the paragraph that anchors a floating object",
                "a line does not go around a floating object",
            ]
            .iter()
            .any(|wanted| says(wanted)))
}

#[test]
fn random_text_pictures_tables_and_notes_in_columns_are_all_shown_and_none_over_another_unreported()
{
    let mut numbers = Numbers(510);
    let mut meeting = 0;
    for case in 0..RANDOM_DOCUMENTS {
        let (document, expected) = random(&mut numbers);
        let (pages, report) = checked(&document);
        let mut shown = [0; 6];
        let mut meet = false;
        for (number, page) in pages.iter().enumerate() {
            let pictures = page.items.iter();
            shown[5] += pictures
                .filter(|item| matches!(item, DisplayItem::Image(_)))
                .count();
            let runs = runs(page);
            for (at, run) in runs.iter().enumerate() {
                for (kind, count) in KINDS.iter().zip(&mut shown) {
                    *count += run.3.chars().filter(|letter| letter == kind).count();
                }
                assert!(
                    run.0 >= 0.0 && run.1 <= 300.0 && run.2 > 0.0 && run.2 <= 200.0,
                    "document {case}, page {number}: {run:?} is past the page"
                );
                for other in runs.iter().skip(at + 1).filter(|other| {
                    (run.2 - other.2).abs() < 9.0 && run.0 < other.1 - 1.0 && run.1 > other.0 + 1.0
                }) {
                    meet = true;
                    let kind = |run: &(f64, f64, f64, String)| run.3.trim().chars().next();
                    let (Some(one), Some(two)) = (kind(run), kind(other)) else {
                        continue;
                    };
                    assert!(
                        told(&report, one, two),
                        "document {case}, page {number}: {run:?} and {other:?}, {report:?}"
                    );
                }
            }
        }
        assert_eq!(shown, expected, "document {case}: {report:?}");
        meeting += usize::from(meet);
    }
    // Some draw text over other text, and some do not.
    assert!((1..RANDOM_DOCUMENTS).contains(&meeting), "{meeting}");
}
