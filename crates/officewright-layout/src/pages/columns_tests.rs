//! Text in the columns of a section (`pages::columns`): pages of 300 by 200 pt with margins
//! of 20, so a body from 20 to 280 across and from 20 to 180 down, which holds eight exact
//! lines of 20 pt of the test font at 10 pt. Its `A` is 6 pt and its space 2.5 pt: a word
//! `AAAA` is 24 pt, and `k` words are `26.5 k - 2.5`, so 4 fit a column of 120, 3 fit one of
//! 80 and 6 one of 160. A line's baseline is 16 pt below its top.

use std::ops::Range;

use officewright_core::{Color, PageSize, Pt};

use super::columns;
use super::columns::column_body;
use super::{Page, Paginated, paginate, paginate_wrapping};
use crate::display::{DisplayItem, LineStyle};
use crate::fonts::Fonts;
use crate::ir::{
    AnchoredObject, Block, Border, BorderSide, BreakClear, Cell, Column, Columns, CompatFlag,
    CompatMode, Document, DocumentSettings, Field, FieldKind, HorizontalAnchor,
    HorizontalPlacement, HorizontalReference, ImageData, ImageFormat, Inline, Insets, LineSpacing,
    Margins, Note, NoteId, NoteKind, NotePosition, NoteProps, NoteSeparators, ObjectContent,
    PageSetup, Paragraph, ParagraphProps, Picture, PreferredWidth, Row, RunFonts, RunStyle,
    RunStyleId, Section, SectionStart, Size, Spacing, Table, TableBorders, TableLayout, TableProps,
    VerticalAnchor, VerticalPlacement, VerticalReference, Wrap,
};
use crate::report::LayoutReport;
use crate::shape::Shaper;
use crate::testing::{book, minimal};

pub(super) fn setup() -> PageSetup {
    PageSetup::new(PageSize::new(Pt(300.0), Pt(200.0))).with_margins(
        Margins::default()
            .with_top(Pt(20.0))
            .with_bottom(Pt(20.0))
            .with_left(Pt(20.0))
            .with_right(Pt(20.0)),
    )
}

/// Exact lines of 20 pt, `before` above and `after` below, without widow control.
fn spaced(before: f64, after: f64) -> ParagraphProps {
    ParagraphProps::default()
        .with_widow_control(false)
        .with_spacing(
            Spacing::default()
                .with_line(LineSpacing::Exact(Pt(20.0)))
                .with_before(Pt(before))
                .with_after(Pt(after)),
        )
}

pub(super) fn exact() -> ParagraphProps {
    spaced(0.0, 0.0)
}

pub(super) fn paragraph(style: RunStyleId, inlines: Vec<Inline>, props: ParagraphProps) -> Block {
    Paragraph::new(style)
        .with_props(props)
        .with_inlines(inlines)
        .into()
}

/// A paragraph of `count` lines of `A`.
fn lines(style: RunStyleId, count: usize, props: ParagraphProps) -> Block {
    let mut inlines = Vec::new();
    for line in 0..count {
        if line > 0 {
            inlines.push(Inline::line_break(BreakClear::None, style));
        }
        inlines.push(Inline::text("A", style));
    }
    paragraph(style, inlines, props)
}

/// `count` paragraphs of a line.
fn one_line_each(style: RunStyleId, count: usize) -> Vec<Block> {
    (0..count).map(|_| lines(style, 1, exact())).collect()
}

/// `count` words `AAAA`, a space between each two.
pub(super) fn words(count: usize, style: RunStyleId) -> Inline {
    Inline::text(vec!["AAAA"; count].join(" "), style)
}

/// Two columns of 120, 20 apart: from 20 to 140 and from 160 to 280.
fn two() -> Columns {
    Columns::default().with_count(2).with_spacing(Pt(20.0))
}

/// Columns of the widths `widths`, 20 apart.
pub(super) fn wide(widths: &[f64]) -> Columns {
    Columns::default().with_widths(widths.iter().map(|&width| {
        Column::default()
            .with_width(Pt(width))
            .with_spacing(Pt(20.0))
    }))
}

/// A document of the test font at 10 pt with the sections `make` gives, in compatibility
/// mode `mode`.
fn document_in(
    mode: CompatMode,
    make: impl FnOnce(RunStyleId, &mut Document) -> Vec<Section>,
) -> Document {
    let mut document = Document::new(DocumentSettings::default().with_compat_mode(mode));
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0)),
    );
    for section in make(style, &mut document) {
        document.add_section(section);
    }
    document
}

pub(super) fn document(make: impl FnOnce(RunStyleId, &mut Document) -> Vec<Section>) -> Document {
    document_in(CompatMode::Word2013, make)
}

/// A document of one section in `columns` that holds the blocks `make` gives.
fn in_columns(columns: Columns, make: impl FnOnce(RunStyleId) -> Vec<Block>) -> Document {
    document(|style, _| {
        vec![
            Section::new(setup())
                .with_columns(columns)
                .with_blocks(make(style)),
        ]
    })
}

/// `document` laid out, which must hold what the layout relies on
/// (`fuzzing::check_pages`), and the messages of the report.
fn lay(document: &Document) -> (Paginated, Vec<String>) {
    #[cfg(feature = "fuzzing")]
    crate::fuzzing::check_pages(&book(vec![minimal()]), document, 10_000)
        .expect("pages as they should be");
    lay_unchecked(document)
}

/// [`lay`] for a document whose footnotes go on over pages without text, which
/// `check_pages` does not count.
pub(super) fn lay_unchecked(document: &Document) -> (Paginated, Vec<String>) {
    let book = book(vec![minimal()]);
    let mut fonts = Fonts::new(&book);
    let mut shaper = Shaper::new();
    let laid = paginate(document, &mut fonts, &mut shaper, 10_000).expect("pages");
    (laid, messages(&fonts.into_report()))
}

fn messages(report: &LayoutReport) -> Vec<String> {
    report
        .iter()
        .map(|entry| entry.message().to_owned())
        .collect()
}

/// What is in an area: the parts of paragraphs, each with its lines and its top.
type Filled = Vec<(usize, Range<usize>, f64)>;

fn filled(page: &Page) -> Vec<Filled> {
    (0..page.areas.len())
        .map(|area| {
            page.area_fragments(area)
                .iter()
                .map(|f| (f.paragraph, f.lines.clone(), f.top.0))
                .collect()
        })
        .collect()
}

/// Every page of `document` as what its areas hold.
fn areas(document: &Document) -> Vec<Vec<Filled>> {
    lay(document).0.pages.iter().map(filled).collect()
}

/// `count` paragraphs of a line from paragraph `first`, from `top` down.
fn run_of(first: usize, count: usize, top: f64) -> Filled {
    (0..count)
        .map(|n| (first + n, 0..1, top + 20.0 * n as f64))
        .collect()
}

/// The texts `page` draws, each with where it starts.
pub(super) fn texts(page: &Page) -> Vec<(String, f64, f64)> {
    page.items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Glyphs(run) => Some((
                run.clusters.iter().map(|c| c.text.as_str()).collect(),
                run.origin.x.0,
                run.origin.y.0,
            )),
            _ => None,
        })
        .collect()
}

/// Where the lines that `page` draws start, each once, by column and down it.
fn starts(page: &Page) -> Vec<(f64, f64)> {
    let mut starts: Vec<(f64, f64)> = Vec::new();
    for (_, x, y) in texts(page) {
        match starts.iter_mut().find(|(_, line)| *line == y && x < 140.0) {
            Some((start, _)) => *start = start.min(x),
            None => starts.push((x, y)),
        }
    }
    starts
}

#[test]
fn text_fills_the_columns_of_a_page_one_after_the_other() {
    // Eight lines a column, 20 of them: two columns, then half of the first of page 2.
    let document = in_columns(two(), |style| one_line_each(style, 20));
    let (laid, messages) = lay(&document);
    let pages: Vec<_> = laid.pages.iter().map(filled).collect();
    assert_eq!(
        pages,
        [
            vec![run_of(0, 8, 20.0), run_of(8, 8, 20.0)],
            vec![run_of(16, 4, 20.0)],
        ]
    );
    let starts = starts(&laid.pages[0]);
    let down = |x: f64| (0..8).map(move |n| (x, 36.0 + 20.0 * f64::from(n)));
    assert_eq!(starts, down(20.0).chain(down(160.0)).collect::<Vec<_>>());
    assert!(messages.is_empty(), "{messages:?}");
}

#[test]
fn a_paragraph_goes_on_from_one_column_to_the_next_and_to_the_next_page() {
    // 40 words, 4 a line in a column of 120: ten lines, eight in the first column.
    let document = in_columns(two(), |style| {
        vec![
            paragraph(style, vec![words(40, style)], exact()),
            lines(style, 8, exact()),
        ]
    });
    assert_eq!(
        areas(&document),
        [
            vec![
                vec![(0, 0..8, 20.0)],
                vec![(0, 8..10, 20.0), (1, 0..6, 60.0)]
            ],
            vec![vec![(1, 6..8, 20.0)]],
        ]
    );
}

#[test]
fn columns_share_the_width_or_take_their_own_from_the_left_margin() {
    // The left edge and the width of each column of a body from 20 to 280.
    let of = |columns: Columns| {
        let section = Section::new(setup()).with_columns(columns);
        (0..50)
            .map_while(|column| {
                column_body(
                    (&section, columns::column_count(&section)),
                    column,
                    (Pt(20.0), Pt(180.0)),
                )
            })
            .map(|body| {
                assert_eq!((body.top, body.bottom), (Pt(20.0), Pt(180.0)));
                (body.left.0, body.width.0)
            })
            .collect::<Vec<_>>()
    };
    let equal = |count: u16, spacing: f64| {
        Columns::default()
            .with_count(count)
            .with_spacing(Pt(spacing))
    };
    assert_eq!(of(Columns::default()), [(20.0, 260.0)]);
    assert_eq!(of(two()), [(20.0, 120.0), (160.0, 120.0)]);
    assert_eq!(
        of(equal(3, 10.0)),
        [(20.0, 80.0), (110.0, 80.0), (200.0, 80.0)]
    );
    // Own widths and the space after each, whatever that of equal columns is, and past the
    // right margin.
    assert_eq!(
        of(wide(&[80.0, 160.0]).with_count(5)),
        [(20.0, 80.0), (120.0, 160.0)]
    );
    assert_eq!(of(wide(&[200.0, 200.0])), [(20.0, 200.0), (240.0, 200.0)]);
    // One column is as wide as the body, whatever width it is given.
    assert_eq!(of(wide(&[80.0])), [(20.0, 260.0)]);
    // Spaces that take more than the body leave columns of no width.
    assert_eq!(
        of(equal(3, 200.0)),
        [(20.0, 0.0), (220.0, 0.0), (420.0, 0.0)]
    );
    // As many as Word allows, and places that stay finite.
    assert_eq!(of(equal(0, 0.0)).len(), 1);
    assert_eq!(of(equal(u16::MAX, 0.0)).len(), 45);
    assert_eq!(of(wide(&[1.0; 46])).len(), 45);
    let far = of(wide(&[f64::MAX; 45]));
    assert!(
        far.iter()
            .all(|(left, width)| left.is_finite() && width.is_finite())
    );
    let far = of(equal(45, f64::MAX));
    assert!(
        far.iter()
            .all(|(left, width)| left.is_finite() && width.is_finite())
    );
}

#[test]
fn a_column_break_goes_on_in_the_next_column_and_a_page_break_on_the_next_page() {
    // In a paragraph, and at the end of one: a line, a column break, a line; then a column
    // break from the last column, and a page break from the first.
    let document = in_columns(two(), |style| {
        let text = || Inline::text("A", style);
        vec![
            paragraph(
                style,
                vec![text(), Inline::column_break(style), text()],
                exact(),
            ),
            paragraph(style, vec![text(), Inline::column_break(style)], exact()),
            paragraph(
                style,
                vec![text(), Inline::page_break(style), text()],
                exact(),
            ),
            paragraph(style, vec![text(), Inline::page_break(style)], exact()),
            lines(style, 1, exact()),
        ]
    });
    assert_eq!(
        areas(&document),
        [
            vec![
                vec![(0, 0..1, 20.0)],
                vec![(0, 1..2, 20.0), (1, 0..1, 40.0)]
            ],
            vec![vec![(2, 0..1, 20.0)]],
            vec![vec![(2, 1..2, 20.0), (3, 0..1, 40.0)]],
            vec![vec![(4, 0..1, 20.0)]],
        ]
    );
}

#[test]
fn a_page_break_before_a_paragraph_starts_a_page_from_any_column() {
    // From the first column, from below eight lines, which fill it, and after a column break,
    // from the top of the second.
    let document = in_columns(two(), |style| {
        let mut blocks = one_line_each(style, 1);
        blocks.push(lines(style, 8, exact().with_page_break_before(true)));
        blocks.push(paragraph(
            style,
            vec![Inline::text("A", style), Inline::column_break(style)],
            exact().with_page_break_before(true),
        ));
        blocks.push(lines(style, 1, exact().with_page_break_before(true)));
        blocks
    });
    assert_eq!(
        areas(&document),
        [
            vec![run_of(0, 1, 20.0)],
            vec![vec![(1, 0..8, 20.0)]],
            vec![vec![(2, 0..1, 20.0)], vec![]],
            vec![vec![(3, 0..1, 20.0)]],
        ]
    );
}

#[test]
fn the_space_above_a_paragraph_is_dropped_at_the_top_of_a_column() {
    // Eight lines, then a paragraph with 10 pt before: at the top of the second column
    // without it, and below another line there with it.
    let document = in_columns(two(), |style| {
        let mut blocks = one_line_each(style, 8);
        blocks.push(lines(style, 1, spaced(10.0, 0.0)));
        blocks.push(lines(style, 1, spaced(10.0, 0.0)));
        blocks
    });
    assert_eq!(
        areas(&document),
        [vec![
            run_of(0, 8, 20.0),
            vec![(8, 0..1, 20.0), (9, 0..1, 50.0)]
        ]]
    );
}

#[test]
fn keep_and_widow_rules_take_a_column_for_a_page() {
    // Six lines, then what does not fit in the two lines left below them.
    let after_six = |make: &dyn Fn(RunStyleId) -> Vec<Block>| {
        let document = in_columns(two(), |style| {
            let mut blocks = one_line_each(style, 6);
            blocks.extend(make(style));
            blocks
        });
        let (laid, messages) = lay(&document);
        assert_eq!(laid.pages.len(), 1);
        assert!(messages.is_empty(), "{messages:?}");
        filled(&laid.pages[0])
    };
    // Lines kept together.
    assert_eq!(
        after_six(&|style| vec![lines(style, 3, exact().with_keep_lines(true))]),
        [run_of(0, 6, 20.0), vec![(6, 0..3, 20.0)]]
    );
    // Three lines under widow control, which keeps two on each side.
    assert_eq!(
        after_six(&|style| vec![lines(style, 3, exact().with_widow_control(true))]),
        [run_of(0, 6, 20.0), vec![(6, 0..3, 20.0)]]
    );
    // A line kept with the next, one kept with a paragraph of two lines kept together.
    assert_eq!(
        after_six(&|style| vec![
            lines(style, 1, exact().with_keep_next(true)),
            lines(style, 2, exact().with_keep_lines(true)),
        ]),
        [run_of(0, 6, 20.0), vec![(6, 0..1, 20.0), (7, 0..2, 40.0)]]
    );
    // Of two lines kept with the next, the last goes on with it.
    assert_eq!(
        after_six(&|style| vec![
            lines(style, 2, exact().with_keep_next(true)),
            lines(style, 1, exact()),
        ]),
        [
            {
                let mut first = run_of(0, 6, 20.0);
                first.push((6, 0..1, 140.0));
                first
            },
            vec![(6, 1..2, 20.0), (7, 0..1, 40.0)]
        ]
    );
}

#[test]
fn a_chain_goes_on_from_no_lines_before_a_paragraph_split_over_columns() {
    // Kept with the next: `first`, that ends a line above the end of the first column, and a
    // paragraph of two lines, one in each column; then eight lines kept together, which the
    // second column has no room for. Moving what is kept could not bring them to the last
    // line of the two, so all of it stays.
    let case = |first: &dyn Fn(RunStyleId) -> Vec<Block>| {
        let document = in_columns(two(), |style| {
            let mut blocks = first(style);
            blocks.push(lines(style, 2, exact().with_keep_next(true)));
            blocks.push(lines(style, 8, exact().with_keep_lines(true)));
            blocks
        });
        let (laid, messages) = lay(&document);
        assert!(
            messages
                .iter()
                .any(|m| m.starts_with("paragraphs kept with the next one do not fit")),
            "{messages:?}"
        );
        laid.pages.iter().map(filled).collect::<Vec<_>>()
    };
    // Seven lines, the last of which could go on with the two.
    assert_eq!(
        case(&|style| vec![lines(style, 7, exact().with_keep_next(true))]),
        [
            vec![
                vec![(0, 0..7, 20.0), (1, 0..1, 160.0)],
                vec![(1, 1..2, 20.0)]
            ],
            vec![vec![(2, 0..8, 20.0)]]
        ]
    );
    // A paragraph of a line, which could go whole.
    let alone = |style| {
        let mut blocks = one_line_each(style, 6);
        blocks.push(lines(style, 1, exact().with_keep_next(true)));
        blocks
    };
    let mut column = run_of(0, 7, 20.0);
    column.push((7, 0..1, 160.0));
    assert_eq!(
        case(&alone),
        [
            vec![column, vec![(7, 1..2, 20.0)]],
            vec![vec![(8, 0..8, 20.0)]]
        ]
    );
}

#[test]
fn a_chain_that_no_column_holds_is_split_and_reported() {
    // Nine lines, each kept with the next, after one line: the chain moves to the second
    // column, once, and goes on to the next page.
    let document = in_columns(two(), |style| {
        let mut blocks = one_line_each(style, 1);
        blocks.extend((0..9).map(|_| lines(style, 1, exact().with_keep_next(true))));
        blocks.push(lines(style, 1, exact()));
        blocks
    });
    let (laid, messages) = lay(&document);
    assert_eq!(
        laid.pages.iter().map(filled).collect::<Vec<_>>(),
        [
            vec![run_of(0, 1, 20.0), run_of(1, 8, 20.0)],
            vec![run_of(9, 2, 20.0)]
        ]
    );
    assert!(
        messages
            .iter()
            .any(|m| m.starts_with("paragraphs kept with the next one do not fit")),
        "{messages:?}"
    );
}

#[test]
fn a_paragraph_is_fitted_to_each_column_it_goes_on_to() {
    // Columns of 80 and 160: 3 words a line, then 6. Of 48 words, 24 fill the first column,
    // and 24 take four lines of the second.
    let document = in_columns(wide(&[80.0, 160.0]), |style| {
        vec![paragraph(style, vec![words(48, style)], exact())]
    });
    let (laid, messages) = lay(&document);
    let page = &laid.pages[0];
    assert_eq!(
        filled(page),
        [vec![(0, 0..8, 20.0)], vec![(0, 8..12, 20.0)]]
    );
    // Where the last letter of the widest line between two places across ends.
    let widest = |from: f64, to: f64| {
        page.items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Glyphs(run) if (from..to).contains(&run.origin.x.0) => Some(run),
                _ => None,
            })
            .flat_map(|run| {
                let letters = run.clusters.iter().filter(|c| c.text == "A");
                letters
                    .flat_map(|c| &c.glyphs)
                    .map(|glyph| run.origin.x.0 + glyph.x.0 + 6.0)
            })
            .fold(0.0, f64::max)
    };
    assert_eq!((widest(0.0, 120.0), widest(120.0, 300.0)), (97.0, 276.5));
    assert!(messages.is_empty(), "{messages:?}");
    // From the wide column to the narrow one of the next page as well, and each word once.
    let document = in_columns(wide(&[80.0, 160.0]), |style| {
        vec![paragraph(style, vec![words(90, style)], exact())]
    });
    let (laid, _) = lay(&document);
    assert_eq!(
        laid.pages.iter().map(filled).collect::<Vec<_>>(),
        [
            vec![vec![(0, 0..8, 20.0)], vec![(0, 8..16, 20.0)]],
            vec![vec![(0, 16..22, 20.0)]],
        ]
    );
    let letters: usize = laid
        .pages
        .iter()
        .flat_map(texts)
        .map(|(text, ..)| text.matches('A').count())
        .sum();
    assert_eq!(letters, 4 * 90);
}

#[test]
fn a_paragraph_moved_to_another_column_or_back_is_fitted_to_it() {
    // Kept together, 18 words take six lines of the first column, where five are left, and
    // three of the second.
    let document = in_columns(wide(&[80.0, 160.0]), |style| {
        let mut blocks = one_line_each(style, 3);
        blocks.push(paragraph(
            style,
            vec![words(18, style)],
            exact().with_keep_lines(true),
        ));
        blocks
    });
    assert_eq!(
        areas(&document),
        [vec![run_of(0, 3, 20.0), vec![(3, 0..3, 20.0)]]]
    );
    // A paragraph that starts with the page's number moves from page 1, which it was laid out
    // for, to page 2, and goes over the three columns of that: laid out again for page 2 from
    // the last of them, it is fitted to the first again.
    let document = in_columns(wide(&[60.0, 100.0, 60.0]), |style| {
        let number = Inline::Field(Field::new(FieldKind::Page, style));
        vec![
            lines(style, 23, exact()),
            paragraph(
                style,
                vec![number, Inline::text(" ", style), words(60, style)],
                exact().with_widow_control(true),
            ),
        ]
    });
    let (laid, _) = lay(&document);
    let pages: Vec<_> = laid.pages.iter().map(filled).collect();
    // Two words a line in 60, three in 100: 1 + 60 words from the top of page 2.
    assert_eq!(pages[0].last(), Some(&vec![(0, 16..23, 20.0)]));
    assert_eq!(
        pages[1],
        [
            vec![(1, 0..8, 20.0)],
            vec![(1, 8..16, 20.0)],
            vec![(1, 16..24, 20.0)]
        ]
    );
    let first = texts(&laid.pages[1]);
    assert_eq!(first[0].0, "2 AAAA AAAA");
}

#[test]
fn lines_of_a_paragraph_kept_with_the_next_go_back_to_the_column_they_came_from() {
    // Columns of 80, 160 and 80. 42 words take eight lines of the first column and three of
    // the second, where five lines are kept together after them: they fit below. With six
    // lines kept together they do not, and the last line goes on to the third column,
    // fitted to it.
    let case = |kept: usize| {
        let document = in_columns(wide(&[80.0, 160.0, 80.0]), |style| {
            vec![
                paragraph(style, vec![words(42, style)], exact().with_keep_next(true)),
                lines(style, kept, exact().with_keep_lines(true)),
            ]
        });
        areas(&document)
    };
    assert_eq!(
        case(5),
        [vec![
            vec![(0, 0..8, 20.0)],
            vec![(0, 8..11, 20.0), (1, 0..5, 80.0)]
        ]]
    );
    assert_eq!(
        case(6),
        [vec![
            vec![(0, 0..8, 20.0)],
            vec![(0, 8..10, 20.0)],
            vec![(0, 10..12, 20.0), (1, 0..6, 60.0)]
        ]]
    );
}

#[test]
fn a_long_paragraph_is_laid_out_again_for_columns_of_another_width_up_to_a_bound() {
    // A paragraph of `count` words over columns of 80 and 160: 72 words a page, so that one
    // of 600 goes on to a column of another width 16 times. Allowed four times its own cost,
    // it is laid out again four times; the lines after keep the width of the column before,
    // and all of them are placed.
    let book = book(vec![minimal()]);
    let lay = |count: usize, budget: usize| {
        let document = in_columns(wide(&[80.0, 160.0]), |style| {
            vec![paragraph(style, vec![words(count, style)], exact())]
        });
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let laid = paginate_wrapping(
            &document,
            (&mut fonts, &mut shaper),
            1000,
            (
                (usize::MAX, usize::MAX, usize::MAX),
                (0, budget, super::MAX_NUMBERED),
            ),
            Vec::new,
        )
        .expect("pages");
        let letters: usize = laid
            .sink
            .iter()
            .flat_map(texts)
            .map(|(text, ..)| text.matches('A').count())
            .sum();
        assert_eq!(letters, 4 * count);
        (laid.sink.len(), messages(&fonts.into_report()))
    };
    let bounded = |messages: &[String]| {
        messages
            .iter()
            .any(|m| m.starts_with("paragraphs that go on to columns of another width"))
    };
    let (pages, messages) = lay(600, super::MAX_COLUMN_LAID);
    assert_eq!(pages, 9);
    assert!(!bounded(&messages), "{messages:?}");
    let (_, messages) = lay(600, 0);
    assert!(bounded(&messages), "{messages:?}");
    // One of 1,500 words, over 41 columns, takes more than a document of its size may.
    let (_, messages) = lay(1500, super::MAX_COLUMN_LAID);
    assert!(bounded(&messages), "{messages:?}");
}

/// A picture of `size` in `document`, `across` from its column's start and at its
/// paragraph's top, wrapped as `wrap` says.
fn picture(document: &mut Document, size: (f64, f64), across: f64, wrap: Wrap) -> Inline {
    let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
    Inline::anchored(
        AnchoredObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(size.0), Pt(size.1)),
            HorizontalAnchor::default()
                .with_relative_to(HorizontalReference::Column)
                .with_placement(HorizontalPlacement::Offset(Pt(across))),
            VerticalAnchor::default()
                .with_relative_to(VerticalReference::Paragraph)
                .with_placement(VerticalPlacement::Offset(Pt(0.0))),
        )
        .with_wrap(wrap),
    )
}

/// A document of 8 lines of the first of two columns, then a paragraph of `count` words
/// that holds `picture`, in the second.
fn with_picture(size: (f64, f64), across: f64, wrap: Wrap, count: usize) -> Document {
    document(|style, document| {
        let picture = picture(document, size, across, wrap);
        let mut blocks = one_line_each(style, 8);
        blocks.push(paragraph(
            style,
            vec![picture, words(count, style)],
            exact(),
        ));
        vec![
            Section::new(setup())
                .with_columns(two())
                .with_blocks(blocks),
        ]
    })
}

fn pictures(page: &Page) -> Vec<(f64, f64)> {
    page.items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Image(image) => Some((image.at.x.0, image.at.y.0)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_floating_object_is_placed_from_its_column() {
    let (laid, messages) = lay(&with_picture((30.0, 10.0), 5.0, Wrap::None, 1));
    assert_eq!(pictures(&laid.pages[0]), [(165.0, 20.0)]);
    assert!(messages.is_empty(), "{messages:?}");
}

#[test]
fn a_floating_object_keeps_text_out_of_the_columns_it_reaches_into() {
    // A picture 40 high, with text above and below it, at the start of the second column:
    // the text of that column goes 40 down.
    let (laid, messages) = lay(&with_picture((30.0, 40.0), 0.0, Wrap::TopAndBottom, 1));
    let page = &laid.pages[0];
    assert_eq!(pictures(page), [(160.0, 20.0)]);
    assert_eq!(texts(page).last(), Some(&("AAAA".to_owned(), 160.0, 76.0)));
    assert!(messages.is_empty(), "{messages:?}");
    // One that reaches into the first column from the second as well: its text was placed
    // before, which is reported.
    let (_, messages) = lay(&with_picture((60.0, 40.0), -40.0, Wrap::TopAndBottom, 1));
    assert_eq!(
        messages,
        [
            "text in the columns before the one that anchors a floating object does not wrap \
             around it yet: it runs over or under it"
        ]
    );
    // One in the first column, 40 high: the text of the second stays at the top, and goes
    // around the part of one that reaches into it.
    let beside = |width: f64| {
        let document = document(|style, document| {
            let picture = picture(document, (width, 40.0), 0.0, Wrap::TopAndBottom);
            vec![Section::new(setup()).with_columns(two()).with_blocks(vec![
                paragraph(
                    style,
                    vec![
                        picture,
                        Inline::text("A", style),
                        Inline::column_break(style),
                        Inline::text("A", style),
                    ],
                    exact(),
                ),
                lines(style, 1, exact()),
            ])]
        });
        let (laid, _) = lay(&document);
        texts(&laid.pages[0])
            .iter()
            .map(|&(_, x, y)| (x, y))
            .collect::<Vec<_>>()
    };
    assert_eq!(beside(100.0), [(20.0, 76.0), (160.0, 36.0), (160.0, 56.0)]);
    assert_eq!(beside(200.0), [(20.0, 76.0), (160.0, 76.0), (160.0, 96.0)]);
}

/// A table of `rows` rows of one cell of one line over a column 100 pt wide, the first a
/// header row.
fn table(style: RunStyleId, rows: usize) -> Block {
    let row = |n: usize| {
        let text = if n == 0 { "B" } else { "A" };
        Row::default().with_header(n == 0).with_cells(vec![
            Cell::default().with_blocks([paragraph(
                style,
                vec![Inline::text(text, style)],
                exact(),
            )]),
        ])
    };
    Table::default()
        .with_grid([Pt(100.0)])
        .with_rows((0..rows).map(row).collect::<Vec<_>>())
        .into()
}

#[test]
fn an_object_that_reaches_the_text_of_a_column_before_is_reported() {
    // Of two columns 20 apart, `before` lines in the first and `above` in the second, then one
    // that anchors a picture 40 high, `across` from its column, 9 from the text at its sides
    // and `up` above its paragraph.
    let case = |before: usize, above: usize, across: f64, up: f64| {
        let document = document(|style, document| {
            let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
            let picture = Inline::anchored(
                AnchoredObject::new(
                    ObjectContent::Picture(Picture::new(image)),
                    Size::new(Pt(30.0), Pt(40.0)),
                    HorizontalAnchor::default()
                        .with_relative_to(HorizontalReference::Column)
                        .with_placement(HorizontalPlacement::Offset(Pt(across))),
                    VerticalAnchor::default()
                        .with_relative_to(VerticalReference::Paragraph)
                        .with_placement(VerticalPlacement::Offset(Pt(-up))),
                )
                .with_wrap(Wrap::Square)
                .with_distances(Insets::default().with_left(Pt(9.0)).with_right(Pt(9.0))),
            );
            let mut blocks = one_line_each(style, before - 1);
            blocks.push(paragraph(
                style,
                vec![Inline::text("A", style), Inline::column_break(style)],
                exact(),
            ));
            blocks.extend(one_line_each(style, above));
            blocks.push(paragraph(
                style,
                vec![picture, Inline::text("A", style)],
                exact(),
            ));
            vec![
                Section::new(setup())
                    .with_columns(two())
                    .with_blocks(blocks),
            ]
        });
        let (_, messages) = lay(&document);
        let has = |start: &str| messages.iter().any(|m| m.starts_with(start));
        (
            has("text in the columns before the one that anchors a floating object"),
            has("text above the paragraph that anchors a floating object"),
        )
    };
    let neither = (false, false);
    // At the column's start, its distance ends in the gap; 15 to the left, it is in the first
    // column.
    assert_eq!(case(8, 0, 0.0, 0.0), neither);
    assert_eq!(case(8, 0, -15.0, 0.0), (true, false));
    // Beside the first line of the first column, and below its last: 40 down, with one line
    // there or three.
    assert_eq!(case(1, 2, -15.0, 0.0), neither);
    assert_eq!(case(3, 2, -15.0, 0.0), (true, false));
    // Over the line above its paragraph, and to the left of it, over the first column alone.
    assert_eq!(case(1, 3, 0.0, 10.0), (false, true));
    assert_eq!(case(8, 3, -60.0, 10.0), (true, false));
    // At the top of its column nothing is above it, whatever the column before holds.
    assert_eq!(case(1, 0, 0.0, 10.0), neither);
}

#[test]
fn a_table_goes_on_in_the_next_column_below_its_header_rows() {
    // A header row and nine rows after two lines: six rows in the first column, the header
    // row again and four in the second.
    let document = in_columns(two(), |style| {
        let mut blocks = one_line_each(style, 2);
        blocks.push(table(style, 10));
        blocks
    });
    let (laid, messages) = lay(&document);
    assert_eq!(laid.pages.len(), 1);
    let page = &laid.pages[0];
    let counts: Vec<usize> = filled(page).iter().map(Vec::len).collect();
    assert_eq!(counts, [2 + 6, 1 + 4]);
    let headers: Vec<(f64, f64)> = texts(page)
        .iter()
        .filter(|(text, ..)| text == "B")
        .map(|&(_, x, y)| (x, y))
        .collect();
    assert_eq!(headers.len(), 2);
    assert_eq!(headers[1].0 - headers[0].0, 140.0);
    assert_eq!((headers[0].1, headers[1].1), (76.0, 36.0));
    // The test font has no `B`.
    assert!(
        messages.iter().all(|m| m.starts_with("no font has")),
        "{messages:?}"
    );
}

/// How far right the last glyph `page` draws on any line starts.
fn reach(page: &Page) -> f64 {
    page.items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Glyphs(run) => Some(run),
            _ => None,
        })
        .flat_map(|run| {
            let glyphs = run.clusters.iter().flat_map(|cluster| &cluster.glyphs);
            glyphs.map(|glyph| run.origin.x.0 + glyph.x.0)
        })
        .fold(0.0, f64::max)
}

#[test]
fn a_paragraph_kept_with_a_table_goes_to_its_column() {
    // Seven lines and one kept with a table, whose only row goes to the second column.
    let document = in_columns(two(), |style| {
        let mut blocks = one_line_each(style, 7);
        blocks.push(lines(style, 1, exact().with_keep_next(true)));
        blocks.push(table(style, 1));
        blocks
    });
    assert_eq!(
        areas(&document),
        [vec![
            run_of(0, 7, 20.0),
            vec![(7, 0..1, 20.0), (8, 0..1, 40.0)]
        ]]
    );
}

#[test]
fn a_table_keeps_the_widths_of_the_column_it_starts_in() {
    // Eight lines fill the first column; then a table with a header row, every cell of it of
    // two words, which starts in the narrow second column and goes on in the wide first one
    // of page 2: its rows, and its header row there, are as high as in the narrow one.
    let document = in_columns(wide(&[180.0, 60.0]), |style| {
        let mut blocks = one_line_each(style, 8);
        let row = |header: bool| {
            let text = paragraph(style, vec![words(2, style)], exact());
            Row::default()
                .with_header(header)
                .with_cells([Cell::default().with_blocks([text])])
        };
        blocks.push(
            Table::default()
                .with_props(TableProps::default().with_width(PreferredWidth::Percent(100.0)))
                .with_grid([Pt(180.0)])
                .with_rows((0..8).map(|n| row(n == 0)).collect::<Vec<_>>())
                .into(),
        );
        blocks
    });
    let (laid, _) = lay(&document);
    let heights = |page: usize, area: usize| -> Vec<f64> {
        let page = &laid.pages[page];
        let rows = page.area_fragments(area);
        rows.iter().map(|row| row.height.0).collect()
    };
    let first = heights(0, 1);
    assert!(first[0] > 20.0 && first.len() == 4, "{first:?}");
    let next = heights(1, 0);
    assert!(next.len() == 4, "{next:?}");
    for height in first.iter().chain(&next) {
        assert_eq!(*height, first[0], "{first:?} then {next:?}");
    }
}

#[test]
fn a_row_taller_than_a_column_is_cut_at_the_top_of_one() {
    // A row of ten lines that may not split, after a line and a column break: the second
    // column holds nothing else, so the row starts there.
    let document = in_columns(two(), |style| {
        let cell = Cell::default().with_blocks([lines(style, 10, exact())]);
        let row = Row::default().with_cant_split(true).with_cells([cell]);
        vec![
            paragraph(
                style,
                vec![Inline::text("A", style), Inline::column_break(style)],
                exact(),
            ),
            Table::default()
                .with_grid([Pt(100.0)])
                .with_rows([row])
                .into(),
        ]
    });
    assert_eq!(
        areas(&document),
        [
            vec![run_of(0, 1, 20.0), vec![(1, 0..1, 20.0)]],
            vec![vec![(1, 1..2, 20.0)]]
        ]
    );
}

#[test]
fn the_line_that_closes_a_table_is_in_its_column() {
    // A table with borders in the second column that goes on to the next page.
    let document = in_columns(two(), |style| {
        let line = BorderSide::Line(Border::default().with_width(Pt(1.0)));
        let borders = TableBorders::default()
            .with_top(line)
            .with_bottom(line)
            .with_inside_horizontal(line);
        let row = || {
            let cell = Cell::default().with_blocks([lines(style, 1, exact())]);
            Row::default().with_cells([cell])
        };
        vec![
            paragraph(
                style,
                vec![Inline::text("A", style), Inline::column_break(style)],
                exact(),
            ),
            Table::default()
                .with_props(TableProps::default().with_borders(borders))
                .with_grid([Pt(100.0)])
                .with_rows((0..9).map(|_| row()).collect::<Vec<_>>())
                .into(),
        ]
    });
    let (laid, _) = lay(&document);
    assert_eq!(laid.pages.len(), 2);
    let page = &laid.pages[0];
    let rows = page.area_fragments(1);
    let bottom = rows.last().map(|row| row.top.0 + row.height.0).unwrap();
    let drawn = drawn_lines(page);
    // One above each row, and the one below the last.
    assert_eq!(drawn.len(), rows.len() + 1, "{drawn:?}");
    assert!(drawn.iter().all(|&(from, ..)| from > 140.0), "{drawn:?}");
    assert!(drawn.iter().any(|&(.., y)| y >= bottom), "{drawn:?}");
}

#[test]
fn a_table_is_fitted_to_the_column_its_first_row_starts_in() {
    // Eight lines fill the first column; then a table as wide as its column, of a cell of
    // eight words.
    let case = |widths: &[f64], broken: bool| {
        let document = in_columns(wide(widths), |style| {
            let mut blocks = if broken {
                vec![paragraph(
                    style,
                    vec![Inline::text("A", style), Inline::column_break(style)],
                    exact(),
                )]
            } else {
                one_line_each(style, 8)
            };
            let cell =
                Cell::default().with_blocks([paragraph(style, vec![words(8, style)], exact())]);
            blocks.push(
                Table::default()
                    .with_props(TableProps::default().with_width(PreferredWidth::Percent(100.0)))
                    .with_grid([Pt(180.0)])
                    .with_rows([Row::default().with_cells([cell])])
                    .into(),
            );
            blocks
        });
        let (laid, messages) = lay(&document);
        assert_eq!(laid.pages.len(), 1);
        assert!(messages.is_empty(), "{messages:?}");
        let page = &laid.pages[0];
        let area = page.areas[1].body;
        let row = &page.area_fragments(1)[0];
        let end = area.left.0 + area.width.0;
        assert!(reach(page) < end, "text to {} past {end}", reach(page));
        row.height.0
    };
    // A table that comes to the second column as it does not fit in the first is as one
    // that starts there after a column break: in the narrow column and in the wide one.
    assert_eq!(case(&[180.0, 60.0], false), case(&[180.0, 60.0], true));
    assert_eq!(case(&[60.0, 180.0], false), case(&[60.0, 180.0], true));
    assert!(case(&[180.0, 60.0], false) > case(&[60.0, 180.0], false));
}

#[test]
fn a_table_is_reported_beside_the_floating_objects_of_its_columns() {
    // A picture 40 high at the top of the first of two columns, `width` wide, its line and
    // three more below it, then a table of `rows` rows; or the table after a column break.
    let case = |width: f64, broken: bool, rows: usize| {
        let document = document(|style, document| {
            let mut inlines = vec![
                picture(document, (width, 40.0), 0.0, Wrap::TopAndBottom),
                Inline::text("A", style),
            ];
            if broken {
                inlines.push(Inline::column_break(style));
            }
            let mut blocks = vec![paragraph(style, inlines, exact())];
            if !broken {
                blocks.extend(one_line_each(style, 3));
            }
            blocks.push(table(style, rows));
            vec![
                Section::new(setup())
                    .with_columns(two())
                    .with_blocks(blocks),
            ]
        });
        let (_, messages) = lay(&document);
        messages
            .iter()
            .any(|m| m.starts_with("tables do not wrap around floating objects"))
    };
    // In the second column, beside a picture that ends in the first, or that reaches into it.
    assert!(!case(100.0, true, 2));
    assert!(case(200.0, true, 2));
    // Below the picture in the first column, and, of more rows, beside it in the second.
    assert!(!case(200.0, false, 2));
    assert!(case(200.0, false, 6));
    assert!(!case(100.0, false, 6));
}

#[test]
fn a_column_break_at_the_end_of_the_last_column_starts_no_page_without_text() {
    // Two columns, each of a line that ends in a column break, and a continuous section
    // without text: nothing goes on after the second break.
    let document = document(|style, _| {
        let broken = || {
            let inlines = vec![Inline::text("A", style), Inline::column_break(style)];
            paragraph(style, inlines, exact())
        };
        vec![
            Section::new(setup())
                .with_columns(two())
                .with_blocks(vec![broken(), broken()]),
            Section::new(setup()).with_start(SectionStart::Continuous),
        ]
    });
    let (laid, messages) = lay(&document);
    let pages: Vec<_> = laid.pages.iter().map(filled).collect();
    assert_eq!(pages, [[run_of(0, 1, 20.0), run_of(1, 1, 20.0)]]);
    assert!(messages.is_empty(), "{messages:?}");
}

#[test]
fn a_page_break_before_a_next_column_section_starts_a_page() {
    // One line that ends in a page break in the first or the second of the columns, then a
    // section of the same columns that starts in the next column.
    let case = |before: usize, columns: Columns| {
        areas(&document(|style, _| {
            let mut blocks = one_line_each(style, before);
            blocks.push(paragraph(
                style,
                vec![Inline::text("A", style), Inline::page_break(style)],
                exact(),
            ));
            vec![
                Section::new(setup())
                    .with_columns(columns.clone())
                    .with_blocks(blocks),
                Section::new(setup())
                    .with_columns(columns.clone())
                    .with_start(SectionStart::NextColumn)
                    .with_blocks(one_line_each(style, 2)),
            ]
        }))
    };
    assert_eq!(
        case(0, two()),
        [vec![run_of(0, 1, 20.0)], vec![run_of(1, 2, 20.0)]]
    );
    let three = Columns::default().with_count(3).with_spacing(Pt(20.0));
    assert_eq!(
        case(8, three),
        [
            vec![run_of(0, 8, 20.0), run_of(8, 1, 20.0)],
            vec![run_of(9, 2, 20.0)]
        ]
    );
}

#[test]
fn a_next_column_section_starts_a_page_whatever_the_columns() {
    // Word's render of `E-columns-break.docx`, case 05: after a section of the same two
    // columns that fills part of the first.
    let case = |first: usize, columns: Columns, page: PageSetup| {
        areas(&document(|style, _| {
            vec![
                Section::new(setup())
                    .with_columns(two())
                    .with_blocks(one_line_each(style, first)),
                Section::new(page)
                    .with_columns(columns)
                    .with_start(SectionStart::NextColumn)
                    .with_blocks(vec![lines(style, 1, spaced(10.0, 0.0))]),
            ]
        }))
    };
    let on_a_new_page = [vec![run_of(0, 3, 20.0)], vec![vec![(3, 0..1, 30.0)]]];
    assert_eq!(case(3, two(), setup()), on_a_new_page);
    assert_eq!(
        case(9, two(), setup()),
        [
            vec![run_of(0, 8, 20.0), run_of(8, 1, 20.0)],
            vec![vec![(9, 0..1, 30.0)]]
        ]
    );
    // After other columns, or another page.
    assert_eq!(case(3, wide(&[80.0, 160.0]), setup()), on_a_new_page);
    assert_eq!(case(3, Columns::default(), setup()), on_a_new_page);
    let other = setup().with_size(PageSize::new(Pt(400.0), Pt(200.0)));
    assert_eq!(case(3, two(), other), on_a_new_page);
}

#[test]
fn a_page_field_in_a_later_column_of_its_page_shows_that_page() {
    // A paragraph over two columns with the page's number in its last line: on its first
    // page, though not in its first column.
    let split = |lines: usize| {
        let document = in_columns(two(), |style| {
            let mut inlines = Vec::new();
            for _ in 0..lines {
                inlines.push(Inline::text("A", style));
                inlines.push(Inline::line_break(BreakClear::None, style));
            }
            inlines.push(Inline::Field(Field::new(FieldKind::Page, style)));
            vec![paragraph(style, inlines, exact())]
        });
        lay(&document)
            .1
            .iter()
            .any(|m| m.contains("a PAGE field of a paragraph split over pages"))
    };
    assert!(!split(12));
    assert!(split(16));
}

#[test]
fn columns_narrower_than_a_letter_or_of_no_width_take_time_in_proportion() {
    // 45 columns of no width and of half a letter: each letter is a line of its own, and
    // every line is placed, eight a column.
    const LETTERS: usize = 5_000;
    for spacing in [5.9, 100.0] {
        let columns = Columns::default()
            .with_count(45)
            .with_spacing(Pt(spacing - 0.4));
        let document = in_columns(columns, |style| {
            vec![paragraph(
                style,
                vec![Inline::text("A".repeat(LETTERS), style)],
                exact(),
            )]
        });
        let started = std::time::Instant::now();
        let (laid, _) = lay(&document);
        assert_eq!(laid.lines, [LETTERS]);
        assert_eq!(laid.pages.len(), LETTERS.div_ceil(8 * 45));
        assert!(
            started.elapsed() < LINEAR,
            "{LETTERS} letters took {:?}",
            started.elapsed()
        );
    }
}

/// The longest a document of the tests above may take, far more than it does.
const LINEAR: std::time::Duration = std::time::Duration::from_secs(10);

/// A document of Word 2013 and later with the sections `make` gives from the text's style:
/// its footnotes, whose texts are `notes` lines long each, are under an exact 20 pt line of
/// the separator, and going on under one of the continuation separator.
fn with_notes(
    notes: &[usize],
    make: impl FnOnce(RunStyleId, &[NoteId]) -> Vec<Section>,
) -> Document {
    document(|style, document| {
        let special = |inline| [paragraph(style, vec![inline], exact())];
        document.set_note_separators(
            NoteKind::Footnote,
            NoteSeparators::default()
                .with_separator(special(Inline::separator(style)))
                .with_continuation_separator(special(Inline::continuation_separator(style))),
        );
        let ids: Vec<NoteId> = notes
            .iter()
            .map(|&count| {
                document.add_note(Note::new(
                    NoteKind::Footnote,
                    [lines(style, count, exact())],
                ))
            })
            .collect();
        make(style, &ids)
    })
}

/// A line that references `note`, with a custom mark, which draws nothing.
pub(super) fn referencing(style: RunStyleId, note: NoteId) -> Block {
    let inlines = vec![
        Inline::text("A", style),
        Inline::note_reference(note, true, style),
    ];
    paragraph(style, inlines, exact())
}

/// The lines `page` draws, by where they start and end across and where they are down it.
fn drawn_lines(page: &Page) -> Vec<(f64, f64, f64)> {
    page.items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Line(line) => Some((line.from.x.0, line.to.x.0, line.from.y.0)),
            _ => None,
        })
        .collect()
}

/// Where the lines of text `page` draws start, by column and down it.
fn places(page: &Page) -> Vec<(f64, f64)> {
    let mut places: Vec<(f64, f64)> = texts(page).iter().map(|&(_, x, y)| (x, y)).collect();
    places.sort_by(|a, b| a.partial_cmp(b).expect("finite places"));
    places
}

/// `count` baselines from that of the line whose top is `top`, across at `x`.
fn down(x: f64, top: f64, count: usize) -> Vec<(f64, f64)> {
    (0..count)
        .map(|n| (x, top + 16.0 + 20.0 * n as f64))
        .collect()
}

/// What the report says of a section in columns with footnotes.
const NOTES_APART: &str = "footnotes in columns stand in the column of their reference, where Word \
                           sets those of a page in one block across its foot";

#[test]
fn each_section_in_columns_with_footnotes_is_reported() {
    // Sections of two lines, each with a note: in two columns, in one, in two, and in two that
    // a continuous section joins to the next, so that they are laid out in one.
    let document = with_notes(&[1; 8], |style, notes| {
        let section = |start, columns: Columns, notes: &[NoteId]| {
            let blocks: Vec<Block> = notes.iter().map(|&note| referencing(style, note)).collect();
            Section::new(setup())
                .with_start(start)
                .with_columns(columns)
                .with_blocks(blocks)
        };
        let next = SectionStart::NextPage;
        vec![
            section(next, two(), &notes[..2]),
            section(next, Columns::default(), &notes[2..4]),
            section(next, two(), &notes[4..6]),
            section(next, two(), &notes[6..]),
            section(SectionStart::Continuous, Columns::default(), &[]),
        ]
    });
    let book = book(vec![minimal()]);
    let mut fonts = Fonts::new(&book);
    paginate(&document, &mut fonts, &mut Shaper::new(), 100).expect("pages");
    let report = fonts.into_report();
    let places: Vec<String> = report
        .iter()
        .filter(|entry| entry.message() == NOTES_APART)
        .map(|entry| entry.location().to_string())
        .collect();
    assert_eq!(places, ["sections[0]", "sections[2]"]);
}

#[test]
fn footnotes_are_at_the_foot_of_their_column() {
    // A line with a note of one line in each of two columns, the second after a column
    // break: each note at the foot of its own column, under a separator as wide as that.
    let document = with_notes(&[1, 2], |style, notes| {
        let blocks = vec![
            referencing(style, notes[0]),
            paragraph(style, vec![Inline::column_break(style)], exact()),
            referencing(style, notes[1]),
        ];
        vec![
            Section::new(setup())
                .with_columns(two())
                .with_blocks(blocks),
        ]
    });
    let (laid, messages) = lay(&document);
    assert_eq!(laid.pages.len(), 1);
    let page = &laid.pages[0];
    assert_eq!(
        drawn_lines(page),
        [(20.0, 140.0, 153.75), (160.0, 280.0, 133.75)]
    );
    let expected = [
        down(20.0, 20.0, 1),
        down(20.0, 160.0, 1),
        down(160.0, 20.0, 1),
        down(160.0, 140.0, 2),
    ];
    assert_eq!(places(page), expected.concat());
    assert_eq!(messages, [NOTES_APART]);
}

#[test]
fn the_footnote_of_a_chain_that_moves_is_at_the_foot_of_its_new_column() {
    // Seven lines and one kept with the next, which has a note and goes to the second column:
    // it takes the line before it along, and is placed there again with its note.
    let document = with_notes(&[1], |style, notes| {
        let mut blocks = one_line_each(style, 7);
        blocks.push(lines(style, 1, exact().with_keep_next(true)));
        blocks.push(referencing(style, notes[0]));
        vec![
            Section::new(setup())
                .with_columns(two())
                .with_blocks(blocks),
        ]
    });
    let (laid, messages) = lay(&document);
    assert_eq!(laid.pages.len(), 1);
    let page = &laid.pages[0];
    assert_eq!(filled(page), [run_of(0, 7, 20.0), run_of(7, 2, 20.0)]);
    let second = [down(160.0, 20.0, 2), down(160.0, 160.0, 1)].concat();
    assert_eq!(places(page), [down(20.0, 20.0, 7), second].concat());
    assert_eq!(drawn_lines(page).len(), 1);
    assert_eq!(messages, [NOTES_APART]);
}

#[test]
fn a_floating_object_of_a_footnote_is_placed_from_its_column() {
    let document = document(|style, document| {
        let picture = picture(document, (30.0, 10.0), 5.0, Wrap::None);
        let text = paragraph(style, vec![picture, Inline::text("A", style)], exact());
        let note = document.add_note(Note::new(NoteKind::Footnote, [text]));
        let mut blocks = one_line_each(style, 8);
        blocks.push(referencing(style, note));
        vec![
            Section::new(setup())
                .with_columns(two())
                .with_blocks(blocks),
        ]
    });
    let (laid, _) = lay(&document);
    let places = pictures(&laid.pages[0]);
    assert_eq!(places.len(), 1);
    assert_eq!(places[0].0, 165.0);
}

#[test]
fn a_footnote_goes_on_in_the_next_column_and_on_the_next_page() {
    // A line with a note of 20 lines, then a line: the note takes six lines below its line
    // and seven of the second column, under a continuation separator each, and goes on
    // beside the next line on page 2.
    let document = with_notes(&[20], |style, notes| {
        let blocks = vec![referencing(style, notes[0]), lines(style, 1, exact())];
        vec![
            Section::new(setup())
                .with_columns(two())
                .with_blocks(blocks),
        ]
    });
    let (laid, _) = lay(&document);
    let [first, second] = &laid.pages[..] else {
        panic!("{} pages", laid.pages.len());
    };
    let expected = [
        down(20.0, 20.0, 1),
        down(20.0, 60.0, 6),
        down(160.0, 40.0, 7),
    ];
    assert_eq!(places(first), expected.concat());
    assert_eq!(filled(first), [run_of(0, 1, 20.0), vec![]]);
    assert_eq!(filled(second), [vec![], run_of(1, 1, 20.0)]);
    let expected = [down(20.0, 40.0, 7), down(160.0, 20.0, 1)];
    assert_eq!(places(second), expected.concat());
}

#[test]
fn a_footnote_is_fitted_to_the_column_it_goes_on_to() {
    // Columns of 80 and 160, of 3 and of 6 words a line, no separators, and a note of 39
    // words below `before` lines. Below two lines, six lines of it, 18 words, are in the
    // first column, and the 21 left take four of the second. Below one, seven, 21 words: the
    // note goes on from the start of the line of the second column that holds the next, which
    // is reported.
    let case = |before: usize| {
        let document = document(|style, document| {
            let note = document.add_note(Note::new(
                NoteKind::Footnote,
                [paragraph(style, vec![words(39, style)], exact())],
            ));
            let mut blocks = one_line_each(style, before - 1);
            blocks.push(referencing(style, note));
            vec![
                Section::new(setup())
                    .with_columns(wide(&[80.0, 160.0]))
                    .with_blocks(blocks),
            ]
        });
        let (laid, messages) = lay(&document);
        assert_eq!(laid.pages.len(), 1);
        let mut rows: Vec<f64> = places(&laid.pages[0])
            .iter()
            .filter(|(x, _)| *x >= 120.0)
            .map(|&(_, y)| y)
            .collect();
        rows.sort_by(f64::total_cmp);
        rows.dedup();
        assert_eq!(rows, [116.0, 136.0, 156.0, 176.0]);
        let letters: usize = texts(&laid.pages[0])
            .iter()
            .map(|(text, ..)| text.matches("AAAA").count())
            .sum();
        let reported = messages.iter().any(|m| m.contains("of another width"));
        (letters, reported)
    };
    assert_eq!(case(2), (39, false));
    assert_eq!(case(1), (39 + 3, true));
}

#[test]
fn a_row_s_footnotes_are_at_the_foot_of_its_column() {
    // Six lines, then a row of a line that references a note: it goes to the second column,
    // with the note at its foot.
    let document = with_notes(&[1], |style, notes| {
        let row = Row::default().with_cells(vec![
            Cell::default().with_blocks([referencing(style, notes[0])]),
        ]);
        let mut blocks = one_line_each(style, 6);
        blocks.push(
            Table::default()
                .with_grid([Pt(100.0)])
                .with_rows(vec![row])
                .into(),
        );
        vec![
            Section::new(setup())
                .with_columns(two())
                .with_blocks(blocks),
        ]
    });
    let (laid, _) = lay(&document);
    assert_eq!(laid.pages.len(), 1);
    assert_eq!(drawn_lines(&laid.pages[0]), [(160.0, 280.0, 153.75)]);
    let counts: Vec<usize> = filled(&laid.pages[0]).iter().map(Vec::len).collect();
    assert_eq!(counts, [6, 1]);
}

#[test]
fn a_footnote_over_many_columns_takes_time_in_proportion() {
    // A note of 10,000 words over columns of 80 and of 160, seven lines of it a column: laid
    // out once for each width, not for each column, also with the page's number in it.
    const WORDS: usize = 10_000;
    let started = std::time::Instant::now();
    for number in [false, true] {
        let document = document(|style, document| {
            let mut inlines = vec![words(WORDS, style)];
            if number {
                inlines.push(Inline::Field(Field::new(FieldKind::Page, style)));
            }
            let note = document.add_note(Note::new(
                NoteKind::Footnote,
                [paragraph(style, inlines, exact())],
            ));
            vec![
                Section::new(setup())
                    .with_columns(wide(&[80.0, 160.0]))
                    .with_blocks(vec![referencing(style, note)]),
            ]
        });
        let (laid, _) = lay_unchecked(&document);
        assert!(laid.pages.len() > WORDS / 80, "{} pages", laid.pages.len());
    }
    assert!(
        started.elapsed() < LINEAR,
        "{WORDS} words of a note took {:?}",
        started.elapsed()
    );
}

#[test]
fn a_long_footnote_is_laid_out_again_for_columns_of_another_width_up_to_a_bound() {
    // A note of `count` words over `columns`, laid out again for columns of another width by
    // its own text and `budget`: its pages, whether that was too little, and the most layouts
    // of it held at a time.
    let book = book(vec![minimal()]);
    let lay = |count: usize, columns: &Columns, page: PageSetup, budget: usize| {
        let document = document(|style, document| {
            let text = paragraph(style, vec![words(count, style)], exact());
            let note = document.add_note(Note::new(NoteKind::Footnote, [text]));
            vec![
                Section::new(page)
                    .with_columns(columns.clone())
                    .with_blocks(vec![referencing(style, note)]),
            ]
        });
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let laid = paginate_wrapping(
            &document,
            (&mut fonts, &mut shaper),
            1000,
            (
                (usize::MAX, usize::MAX, usize::MAX),
                (0, budget, super::MAX_NUMBERED),
            ),
            Vec::new,
        )
        .expect("pages");
        let letters: usize = laid
            .sink
            .iter()
            .flat_map(texts)
            .map(|(text, ..)| text.matches('A').count())
            .sum();
        // The line of the note's reference, and the note, of which a line may come twice where
        // it goes on to a column of another width.
        assert!(letters > 4 * count, "{letters} letters of {count} words");
        let bounded = messages(&fonts.into_report())
            .iter()
            .any(|m| m.starts_with("footnotes that go on to columns or pages of another width"));
        (laid.sink, bounded, laid.note_layouts_held)
    };
    // Over columns of two widths, once for each, however many columns it is in; over those of
    // three, for two of them.
    let (pages, bounded, held) = lay(5_000, &wide(&[80.0, 160.0]), setup(), 0);
    assert!(pages.len() > 50, "{} pages", pages.len());
    assert_eq!((bounded, held), (false, 2));
    let (_, bounded, held) = lay(5_000, &wide(&[50.0, 60.0, 110.0]), setup(), 0);
    assert_eq!((bounded, held), (true, 2));
    // Over 45 columns, each of a width of its own, 23 lines high: a note of a page and more
    // is laid out for each of them only where nothing bounds it. In the last, 69 wide, are two
    // words a line then, else one, as in the columns before.
    let widths: Vec<f64> = (0..45).map(|n| 25.0 + f64::from(n)).collect();
    let page = setup().with_size(PageSize::new(Pt(1580.0), Pt(500.0)));
    let columns = wide(&widths);
    let last = |budget: usize| {
        let (pages, bounded, held) = lay(3_000, &columns, page, budget);
        let left = pages[0].areas[44].body.left.0;
        assert!(reach(&pages[0]) > left);
        (reach(&pages[0]) > left + 25.0, bounded, held)
    };
    assert_eq!(last(usize::MAX), (true, false, 45));
    // Its own 15,000 characters once more, and the 65,536 beside them, are five.
    assert_eq!(last(super::MAX_COLUMN_LAID), (false, true, 6));
    // A long one has two, and little more for those 65,536 characters.
    let (_, bounded, held) = lay(40_000, &columns, page, super::MAX_COLUMN_LAID);
    assert_eq!((bounded, held), (true, 2));
    // A short one is laid out for each of the columns it goes on to.
    assert!(!lay(300, &columns, page, super::MAX_COLUMN_LAID).1);
}

#[test]
fn columns_a_continuous_section_follows_are_reported_as_not_balanced() {
    // A line and a column break, then lines: eight fill the second column of the first page,
    // and the others are on the next, whose columns Word balances before a continuous
    // section, as the break is not on it.
    let report = |after: usize, start, flag: Option<_>| {
        let mode = flag.unwrap_or(CompatMode::Word2013);
        let mut settings = DocumentSettings::default().with_compat_mode(mode);
        if flag.is_some() {
            let other = CompatFlag::Other("noColumnBalance".to_owned());
            settings = settings.with_compat_flags([other]);
        }
        let mut document = Document::new(settings);
        let style = document
            .add_run_style(RunStyle::default().with_fonts(RunFonts::new("Officewright Test")));
        let mut blocks = vec![broken_line(style, Inline::column_break)];
        blocks.extend(one_line_each(style, after));
        document.add_section(
            Section::new(setup())
                .with_columns(two())
                .with_blocks(blocks),
        );
        document.add_section(
            Section::new(setup())
                .with_start(start)
                .with_blocks(one_line_each(style, 1)),
        );
        let (_, messages) = lay(&document);
        messages.iter().any(|m| m.contains("not balanced"))
    };
    let below = SectionStart::Continuous;
    assert!(report(10, below, None));
    assert!(report(10, below, Some(CompatMode::Word2013)));
    // Before Word 2013 the option against it, one line, a break on the page, another start:
    // Word balances nothing.
    assert!(!report(10, below, Some(CompatMode::Word2010)));
    assert!(!report(9, below, None));
    assert!(!report(8, below, None));
    assert!(!report(10, SectionStart::NextPage, None));
}

#[test]
fn footnotes_beneath_the_text_of_a_column_are_so_as_its_section_says() {
    // A line and a column break in the first column, then a line that references a note of
    // one line: right below its line, or at the foot of its column.
    let case = |position: NotePosition| {
        let document = with_notes(&[1], |style, notes| {
            let broken = vec![Inline::text("A", style), Inline::column_break(style)];
            vec![
                Section::new(setup())
                    .with_columns(two())
                    .with_footnotes(NoteProps::footnotes().with_position(position))
                    .with_blocks(vec![
                        paragraph(style, broken, exact()),
                        referencing(style, notes[0]),
                    ]),
            ]
        });
        drawn_lines(&lay(&document).0.pages[0])
    };
    assert_eq!(case(NotePosition::BeneathText), [(160.0, 280.0, 53.75)]);
    assert_eq!(case(NotePosition::PageBottom), [(160.0, 280.0, 153.75)]);
}

#[test]
fn a_page_number_in_a_footnote_over_columns_is_that_of_the_page_it_stands_on() {
    // A note of a paragraph of `before` words, the number of its page, if it has one, and
    // `after` words, in lines of four words; or with the number in a table between them. Six
    // lines of it are below its line, seven in the second column, and what is left is on
    // page 2 and those after it.
    let case = |before: usize, number: Option<bool>, after: usize, columns: Columns| {
        let document = document(|style, document| {
            let field = || Inline::Field(Field::new(FieldKind::Page, style));
            let blocks = match number {
                Some(true) => {
                    let cell =
                        Cell::default().with_blocks([paragraph(style, vec![field()], exact())]);
                    let table = Table::default()
                        .with_grid([Pt(100.0)])
                        .with_rows([Row::default().with_cells([cell])]);
                    vec![
                        paragraph(style, vec![words(before, style)], exact()),
                        table.into(),
                        paragraph(style, vec![words(after, style)], exact()),
                    ]
                }
                in_text => {
                    let mut inlines = Vec::new();
                    if in_text.is_some() {
                        // A number in its first line, which is on its first page.
                        inlines.extend([field(), Inline::text(" ", style)]);
                    }
                    inlines.push(words(before, style));
                    if in_text.is_some() {
                        inlines.extend([Inline::text(" ", style), field()]);
                    }
                    inlines.extend([Inline::text(" ", style), words(after, style)]);
                    vec![paragraph(style, inlines, exact())]
                }
            };
            let note = document.add_note(Note::new(NoteKind::Footnote, blocks));
            vec![
                Section::new(setup())
                    .with_columns(columns)
                    .with_blocks(vec![referencing(style, note)]),
            ]
        });
        let (laid, messages) = lay_unchecked(&document);
        assert!(!messages.iter().any(|m| m.contains("page number")));
        // The numbers each page shows.
        laid.pages
            .iter()
            .map(|page| {
                let texts = texts(page).into_iter().map(|(text, ..)| text);
                texts.collect::<String>().replace(['A', ' '], "")
            })
            .collect::<Vec<String>>()
    };
    // In the part on page 2, in its text or in a table.
    assert_eq!(case(76, Some(false), 4, two()), ["1", "2"]);
    assert_eq!(case(60, Some(true), 4, two()), ["", "2"]);
    assert_eq!(case(76, None, 4, two()), ["", ""]);
    // In the part on its first page, in either column, it is that page's, however many the
    // note goes on to.
    assert_eq!(case(8, Some(false), 70, two()), ["11", ""]);
    assert_eq!(case(8, Some(true), 70, two()), ["1", ""]);
    assert_eq!(case(40, Some(false), 100, two()), ["11", "", ""]);
    // Over the columns of one page alone, the number is that page's.
    assert_eq!(case(40, Some(false), 0, two()), ["11"]);
    // The same in one column, of lines of eight words, six on its page.
    assert_eq!(case(8, Some(false), 70, Columns::default()), ["11", ""]);
    assert_eq!(case(76, Some(false), 4, Columns::default()), ["1", "2"]);
}

/// A line that ends in a break.
fn broken_line(style: RunStyleId, line_end: fn(RunStyleId) -> Inline) -> Block {
    paragraph(
        style,
        vec![Inline::text("A", style), line_end(style)],
        exact(),
    )
}

#[test]
fn columns_that_a_continuous_section_break_joins_are_laid_out_in_one() {
    // Two sections of a line, the first with a break after it where one is given: the width of
    // the area each paragraph is in, page by page, and what the report says of columns.
    // `E-rule-cell-width.docx`, `E-columns-fill.docx` and `E-columns-start.docx`.
    const JOINED: &str = "text in columns that a continuous section break joins to another \
                          section is laid out in one column";
    const NEW_PAGE: &str = "a continuous section with another page size or other margins, or \
                            after columns, starts on a new page";
    type End = Option<fn(RunStyleId) -> Inline>;
    let case = |(first, end): (Columns, End), (second, start, page): (Columns, _, PageSetup)| {
        let document = document(|style, _| {
            let line = match end {
                Some(end) => vec![broken_line(style, end)],
                None => one_line_each(style, 1),
            };
            vec![
                Section::new(setup()).with_columns(first).with_blocks(line),
                Section::new(page)
                    .with_start(start)
                    .with_columns(second)
                    .with_blocks(one_line_each(style, 1)),
            ]
        });
        let (laid, messages) = lay(&document);
        let width = |page: &Page, area: usize| page.areas[area].body.width.0;
        let widths: Vec<Vec<f64>> = laid
            .pages
            .iter()
            .map(|page| page.fragments.iter().map(|f| width(page, f.area)).collect())
            .collect();
        let said: Vec<&str> = [JOINED, NEW_PAGE]
            .into_iter()
            .filter(|said| messages.iter().any(|message| message == said))
            .collect();
        (widths, said)
    };
    let one = Columns::default;
    let below = |columns: Columns| (columns, SectionStart::Continuous, setup());
    let nothing = Vec::<&str>::new;
    // On the page they share: columns below a section, above one, and both.
    assert_eq!(
        case((one(), None), below(one())),
        (vec![vec![260.0; 2]], nothing())
    );
    for (first, second) in [(one(), two()), (two(), one()), (two(), two())] {
        assert_eq!(
            case((first, None), below(second)),
            (vec![vec![260.0; 2]], vec![JOINED])
        );
    }
    // Not joined: another start, and a page break between the two.
    let next = (one(), SectionStart::NextPage, setup());
    assert_eq!(
        case((two(), None), next),
        (vec![vec![120.0], vec![260.0]], nothing())
    );
    let page_break: End = Some(Inline::page_break);
    assert_eq!(
        case((two(), page_break), below(one())),
        (vec![vec![120.0], vec![260.0]], nothing())
    );
    // From the last column, the only one here, a column break starts a page too.
    for end in [Inline::page_break, Inline::column_break] {
        assert_eq!(
            case((one(), Some(end)), below(two())),
            (vec![vec![260.0], vec![120.0]], nothing())
        );
    }
    // Columns on a page of their own, which other margins start.
    let narrower = setup().with_margins(setup().margins().with_left(Pt(40.0)));
    assert_eq!(
        case((one(), None), (two(), SectionStart::Continuous, narrower)),
        (vec![vec![260.0], vec![110.0]], vec![NEW_PAGE])
    );
}

#[test]
fn columns_with_a_column_break_are_laid_out_before_a_continuous_section() {
    // Two lines with a column break between them, which keeps Word from balancing the columns
    // (`E-columns-break.docx`, case 02a), then a continuous section, which starts a page: also
    // one in columns, on a page of its own then.
    for (columns, width) in [(Columns::default(), 260.0), (two(), 120.0)] {
        let document = document(|style, _| {
            let mut broken = vec![broken_line(style, Inline::column_break)];
            broken.extend(one_line_each(style, 1));
            vec![
                Section::new(setup())
                    .with_columns(two())
                    .with_blocks(broken),
                Section::new(setup())
                    .with_start(SectionStart::Continuous)
                    .with_columns(columns)
                    .with_blocks(one_line_each(style, 1)),
            ]
        });
        let (laid, messages) = lay(&document);
        assert_eq!(laid.pages.len(), 2);
        assert_eq!(laid.pages[0].areas.len(), 2);
        assert_eq!(laid.pages[1].areas[0].body.width, Pt(width));
        assert!(messages.iter().any(|m| m.contains("starts on a new page")));
        assert!(!messages.iter().any(|m| m.contains("in one column")));
    }
}

#[test]
fn a_line_between_columns_goes_down_to_the_deepest() {
    // Columns of 120 with 20 between them on each page: where the section asks for it, half a
    // point of black in the middle of the gap, from the top to the end of the deepest.
    let case = |columns: Columns, blocks: &dyn Fn(RunStyleId) -> Vec<Block>| {
        let document = document(|style, _| {
            vec![
                Section::new(setup())
                    .with_columns(columns)
                    .with_blocks(blocks(style)),
            ]
        });
        let (laid, _) = lay(&document);
        laid.pages
            .iter()
            .map(|page| {
                page.items
                    .iter()
                    .filter_map(|item| match item {
                        DisplayItem::Line(line) => {
                            assert_eq!(
                                (line.width, line.style, line.color),
                                (Pt(0.5), LineStyle::Solid, Color::BLACK)
                            );
                            assert_eq!(line.from.x, line.to.x);
                            Some((line.from.x.0, line.from.y.0, line.to.y.0))
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };
    let lined = || two().with_separator(true);
    // Eight lines and three, then three and five after a column break.
    assert_eq!(
        case(lined(), &|style| one_line_each(style, 11)),
        [[(150.0, 20.0, 180.0)]]
    );
    let deeper_second = |style| {
        let mut blocks = one_line_each(style, 2);
        blocks.push(paragraph(
            style,
            vec![Inline::text("A", style), Inline::column_break(style)],
            exact(),
        ));
        blocks.extend(one_line_each(style, 5));
        blocks
    };
    assert_eq!(case(lined(), &deeper_second), [[(150.0, 20.0, 120.0)]]);
    assert_eq!(
        case(lined(), &|style| one_line_each(style, 19)),
        // The second page's text is in its first column alone.
        [vec![(150.0, 20.0, 180.0)], vec![]]
    );
    // None unless the section asks, nor in one column.
    assert_eq!(case(two(), &|style| one_line_each(style, 11)), [vec![]]);
    let one = Columns::default().with_separator(true);
    assert_eq!(case(one, &|style| one_line_each(style, 3)), [vec![]]);
    // One in each gap of columns of their own widths, wherever that is.
    let own = wide(&[50.0, 80.0, 60.0]).with_separator(true);
    let gaps = case(own, &|style| one_line_each(style, 17));
    assert_eq!(gaps, [[(80.0, 20.0, 180.0), (180.0, 20.0, 180.0)]]);
}

#[test]
fn a_column_of_footnotes_alone_has_no_line_before_it() {
    // A line with a note of 20 lines, then a line, in two columns with a line between them:
    // on page 1 the second column holds nothing but the rest of the note, and on page 2 the
    // first, with the next line in the second.
    let document = with_notes(&[20], |style, notes| {
        let blocks = vec![referencing(style, notes[0]), lines(style, 1, exact())];
        vec![
            Section::new(setup())
                .with_columns(two().with_separator(true))
                .with_blocks(blocks),
        ]
    });
    let (laid, _) = lay(&document);
    let between: Vec<Vec<_>> = laid
        .pages
        .iter()
        .map(|page| {
            let mut lines = drawn_lines(page);
            lines.retain(|(from, to, _)| from == to);
            lines
        })
        .collect();
    assert_eq!(between, [vec![], vec![(150.0, 150.0, 20.0)]]);
}

/// A document in two columns of a line that references a note of `note`, after `before` lines,
/// under an exact 20 pt line of the separator, the notes at `position`.
fn with_note_of(
    before: usize,
    position: NotePosition,
    note: impl FnOnce(RunStyleId) -> Vec<Block>,
) -> Document {
    document(|style, document| {
        let special = |inline| [paragraph(style, vec![inline], exact())];
        document.set_note_separators(
            NoteKind::Footnote,
            NoteSeparators::default()
                .with_separator(special(Inline::separator(style)))
                .with_continuation_separator(special(Inline::continuation_separator(style))),
        );
        let note = document.add_note(Note::new(NoteKind::Footnote, note(style)));
        let mut blocks = one_line_each(style, before);
        blocks.push(referencing(style, note));
        vec![
            Section::new(setup())
                .with_columns(two())
                .with_footnotes(NoteProps::footnotes().with_position(position))
                .with_blocks(blocks),
        ]
    })
}

#[test]
fn a_section_that_starts_past_columns_of_a_footnote_s_rest_drops_its_space_above() {
    // A line with a note of `count` lines, six of them below it. The next section starts page
    // 2 with a paragraph of 50 pt before, in the first column that seven lines of the note do
    // not fill: at its top the paragraph is not at its section's start.
    let case = |count: usize| {
        let document = with_notes(&[count], |style, notes| {
            let section = |block| {
                Section::new(setup())
                    .with_columns(two())
                    .with_blocks(vec![block])
            };
            let first = exact().with_spacing(
                Spacing::default()
                    .with_line(LineSpacing::Exact(Pt(20.0)))
                    .with_before(Pt(50.0)),
            );
            vec![
                section(referencing(style, notes[0])),
                section(lines(style, 1, first)),
            ]
        });
        let (laid, _) = lay(&document);
        laid.pages.iter().map(filled).collect::<Vec<_>>()
    };
    let first = vec![run_of(0, 1, 20.0)];
    let next = run_of(1, 1, 20.0);
    // Past the first column of page 2, and past both of them.
    assert_eq!(case(15), [first.clone(), vec![vec![], next.clone()]]);
    assert_eq!(case(22), [first, vec![vec![], vec![]], vec![next]]);
}

#[test]
fn the_space_after_a_footnote_counts_in_the_room_of_its_column() {
    // Five lines, then one that references a note of a line: with the separator they fill the
    // column, and with 12 pt after the note they do not fit, so that the line goes to the
    // next column, where its note ends 12 pt above the foot.
    let case = |after: f64| {
        let document = with_note_of(5, NotePosition::PageBottom, |style| {
            let spacing = Spacing::default()
                .with_line(LineSpacing::Exact(Pt(20.0)))
                .with_after(Pt(after));
            vec![lines(style, 1, exact().with_spacing(spacing))]
        });
        let (laid, _) = lay(&document);
        let counts: Vec<usize> = filled(&laid.pages[0]).iter().map(Vec::len).collect();
        (counts, drawn_lines(&laid.pages[0]))
    };
    assert_eq!(case(0.0), (vec![6], vec![(20.0, 140.0, 153.75)]));
    assert_eq!(case(12.0), (vec![5, 1], vec![(160.0, 280.0, 141.75)]));
}

#[test]
fn a_footnote_beneath_the_text_too_tall_for_its_column_starts_at_the_top() {
    // A line and its note of a line of 20 pt in the first column, and in the second the rest
    // of it, a line of 180 pt, taller than the column: beneath the text as at the foot, it is
    // under its separator at the top of the column.
    let case = |position| {
        let document = with_note_of(0, position, |style| {
            let tall =
                exact().with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(180.0))));
            vec![lines(style, 1, exact()), lines(style, 1, tall)]
        });
        drawn_lines(&lay(&document).0.pages[0])
    };
    let second = (160.0, 280.0, 33.75);
    assert_eq!(
        case(NotePosition::BeneathText),
        [(20.0, 140.0, 53.75), second]
    );
    assert_eq!(
        case(NotePosition::PageBottom),
        [(20.0, 140.0, 153.75), second]
    );
}

#[test]
fn a_chain_that_starts_past_columns_of_a_footnote_s_rest_moves_whole() {
    // A line with a note of 22 lines, whose rest fills both columns of page 2 and leaves the
    // first of page 3 room for five lines. The next section's three paragraphs of two lines,
    // each kept together and with the next, take six: they go to the second column whole.
    let document = with_notes(&[22], |style, notes| {
        let kept = |next| {
            let props = exact().with_keep_next(next).with_keep_lines(true);
            lines(style, 2, props)
        };
        let section = |blocks| {
            Section::new(setup())
                .with_columns(two())
                .with_blocks(blocks)
        };
        vec![
            section(vec![referencing(style, notes[0])]),
            section(vec![kept(true), kept(true), kept(false)]),
        ]
    });
    let (laid, _) = lay(&document);
    let last = laid.pages.last().map(filled).unwrap_or_default();
    assert_eq!(laid.pages.len(), 3);
    assert_eq!(
        last,
        [
            vec![],
            vec![(1, 0..2, 20.0), (2, 0..2, 60.0), (3, 0..2, 100.0)]
        ]
    );
}

#[test]
fn a_paragraph_that_begins_with_a_column_break_starts_with_the_text_after_it() {
    use crate::ir::{Indent, Level, LevelTextPart, ListDefinition, ListInstance, ListItem};
    // A line, then a list item with 24 pt above it that begins with a column break: its
    // label, its first-line indent of 30 pt and the space above it go with its text to the
    // second column, whose 160 pt that is fitted to. At the top of the column the space is
    // dropped from Word 2013 on and kept before, as after a page break: hypotheses until a
    // Word render.
    for (mode, down) in [(CompatMode::Word2013, 0.0), (CompatMode::Word2010, 24.0)] {
        let document = document_in(mode, |style, document| {
            let level = Level::default().with_text([LevelTextPart::Literal("Á".into())]);
            let list = document.add_list(ListDefinition::default().with_levels([level]));
            let instance = document.add_list_instance(ListInstance::new(list));
            let spacing = Spacing::default()
                .with_line(LineSpacing::Exact(Pt(20.0)))
                .with_before(Pt(24.0));
            let props = exact()
                .with_spacing(spacing)
                .with_indent(Indent::default().with_first_line(Pt(30.0)));
            let item = Paragraph::new(style)
                .with_props(props)
                .with_list(Some(ListItem::new(instance, 0, style)))
                .with_inlines([Inline::column_break(style), words(12, style)]);
            vec![
                Section::new(setup())
                    .with_columns(wide(&[80.0, 160.0]))
                    .with_blocks(vec![lines(style, 1, exact()), item.into()]),
            ]
        });
        let (laid, _) = lay(&document);
        assert_eq!(laid.pages.len(), 1, "{mode:?}");
        let page = &laid.pages[0];
        let tops: Vec<Vec<f64>> = filled(page)
            .iter()
            .map(|column| column.iter().map(|(.., top)| *top).collect())
            .collect();
        assert_eq!(tops, [vec![20.0, 40.0], vec![20.0 + down]], "{mode:?}");
        let texts: Vec<(String, f64, f64)> = page
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Glyphs(run) => Some((
                    run.clusters.iter().map(|c| c.text.as_str()).collect(),
                    run.origin.x.0,
                    run.origin.y.0,
                )),
                _ => None,
            })
            .filter(|(text, ..): &(String, f64, f64)| text != " ")
            .collect();
        // The label 30 pt into the column, the text at the tab after it: three words of
        // 24 pt, 2.5 pt apart, to the column's end at 280, then six on a line and the rest.
        let line = |text: &str, x: f64, y: f64| (text.to_owned(), x, y + down);
        let expected = [
            ("A".to_owned(), 20.0, 36.0),
            line("Á", 150.0, 36.0),
            line("AAAA AAAA AAAA", 192.0, 36.0),
            line("AAAA AAAA AAAA AAAA AAAA AAAA", 120.0, 56.0),
            line("AAAA AAAA AAAA", 120.0, 76.0),
        ];
        assert_eq!(texts, expected, "{mode:?}");
    }
}

/// A document in mode `mode` of one section in `columns`, its footnotes under an exact
/// 20 pt line of a separator, that holds the blocks `make` gives; `make` gets what adds a
/// footnote of the block it is given.
fn noted_in(
    mode: CompatMode,
    columns: Columns,
    make: impl FnOnce(RunStyleId, &mut dyn FnMut(Block) -> NoteId) -> Vec<Block>,
) -> Document {
    document_in(mode, |style, document| {
        let special = |inline| [paragraph(style, vec![inline], exact())];
        document.set_note_separators(
            NoteKind::Footnote,
            NoteSeparators::default()
                .with_separator(special(Inline::separator(style)))
                .with_continuation_separator(special(Inline::continuation_separator(style))),
        );
        let mut add = |block| document.add_note(Note::new(NoteKind::Footnote, [block]));
        let blocks = make(style, &mut add);
        vec![
            Section::new(setup())
                .with_columns(columns)
                .with_blocks(blocks),
        ]
    })
}

/// How many parts of paragraphs and tables are in each area of each page.
fn counts(laid: &Paginated) -> Vec<Vec<usize>> {
    let page = |page: &Page| filled(page).iter().map(Vec::len).collect();
    laid.pages.iter().map(page).collect()
}

#[test]
fn a_column_takes_no_line_after_that_of_a_footnote_it_cuts() {
    // Two lines, the third (60 to 80) referencing a note of five lines with widow control,
    // and three lines more. Under the separator the column has room for four lines of the
    // note, and widow control leaves two for the next: three stay, 20 pt above them free,
    // which the fourth line does not take. It goes to the next column, not the next page.
    for mode in [CompatMode::Word2013, CompatMode::Word2010] {
        let document = noted_in(mode, two(), |style, note| {
            let note = note(lines(style, 5, exact().with_widow_control(true)));
            let mut blocks = one_line_each(style, 2);
            blocks.push(referencing(style, note));
            blocks.extend(one_line_each(style, 3));
            blocks
        });
        let (laid, _) = lay(&document);
        assert_eq!(counts(&laid), [[3, 3]], "{mode:?}");
        let mut expected = down(20.0, 20.0, 3);
        expected.extend(down(20.0, 120.0, 3));
        expected.extend(down(160.0, 20.0, 3));
        expected.extend(down(160.0, 140.0, 2));
        assert_eq!(places(&laid.pages[0]), expected, "{mode:?}");
    }
}

#[test]
fn a_line_whose_footnote_cannot_start_stays_only_in_a_column_that_holds_one_before_word_2013() {
    // The first column holds a line with a note of a line and five lines more, which with the
    // separator fill it. The line in the second that references another such note is there
    // where the note cannot start under it. Before Word 2013 it stays, its note going wholly
    // to the next page, where the second column holds a note already; one in the first column
    // does not count (a hypothesis).
    let case = |mode, noted: bool| {
        let document = noted_in(mode, two(), |style, note| {
            let mut add = || note(lines(style, 1, exact()));
            let mut blocks = vec![referencing(style, add())];
            blocks.extend(one_line_each(style, 5));
            if noted {
                blocks.push(referencing(style, add()));
                blocks.extend(one_line_each(style, 4));
            } else {
                blocks.extend(one_line_each(style, 7));
            }
            blocks.push(referencing(style, add()));
            blocks.extend(one_line_each(style, 1));
            blocks
        });
        counts(&lay(&document).0)
    };
    use CompatMode::{Word2010, Word2013};
    assert_eq!(case(Word2010, true), [vec![6, 6], vec![1]]);
    assert_eq!(case(Word2013, true), [vec![6, 5], vec![2]]);
    assert_eq!(case(Word2010, false), [vec![6, 7], vec![2]]);
    assert_eq!(case(Word2013, false), [vec![6, 7], vec![2]]);
}

#[test]
fn the_first_footnote_of_a_column_keeps_its_space_less_that_after_the_one_of_the_column_before() {
    // A line with a note of a line and `after` below it ends the first column; one with a
    // note of a line and 10 pt above it is in the second: the separator is above that note by
    // what of the 10 pt the space after the note before does not cover, as on a page.
    let case = |after: f64| {
        let document = noted_in(CompatMode::Word2013, two(), |style, note| {
            let first = note(lines(style, 1, spaced(0.0, after)));
            let second = note(lines(style, 1, spaced(10.0, 0.0)));
            let inlines = vec![
                Inline::text("A", style),
                Inline::note_reference(first, true, style),
                Inline::column_break(style),
            ];
            vec![
                paragraph(style, inlines, exact()),
                referencing(style, second),
            ]
        });
        drawn_lines(&lay(&document).0.pages[0])
    };
    for (after, second) in [(0.0, 143.75), (4.0, 147.75), (20.0, 153.75)] {
        let first = (20.0, 140.0, 153.75 - after);
        assert_eq!(case(after), [first, (160.0, 280.0, second)], "{after}");
    }
}

#[test]
fn a_table_goes_on_past_a_column_the_rest_of_a_footnote_leaves_no_room_for_its_header_rows() {
    // A header row and a row that references a note of `count` lines, five of them below it,
    // then a row. Over the rest the second column has room for the header row and that row
    // where the rest is of five lines, but where it is of six for the header row alone, which
    // does not stand there without the row: both are on the next page.
    let case = |count: usize| {
        let document = noted_in(CompatMode::Word2013, two(), |style, note| {
            let note = note(lines(style, count, exact()));
            let row = |block| Row::default().with_cells([Cell::default().with_blocks([block])]);
            let rows = vec![
                row(lines(style, 1, exact())).with_header(true),
                row(referencing(style, note)),
                row(lines(style, 1, exact())),
            ];
            let table = Table::default().with_grid([Pt(100.0)]).with_rows(rows);
            vec![table.into(), lines(style, 1, exact())]
        });
        let (laid, _) = lay(&document);
        let page = |page: &Page| filled(page);
        laid.pages.iter().map(page).collect::<Vec<_>>()
    };
    let piece = |piece: usize, top: f64| (0, piece..piece + 1, top);
    let first = vec![piece(0, 20.0), piece(1, 40.0)];
    let next = vec![piece(2, 20.0), piece(3, 40.0)];
    let after = |mut pieces: Filled| {
        pieces.push((1, 0..1, 60.0));
        pieces
    };
    let line = vec![(1, 0..1, 20.0)];
    assert_eq!(case(10), [vec![first.clone(), next.clone()], vec![line]]);
    assert_eq!(case(11), [vec![first, vec![]], vec![after(next)]]);
}

#[test]
fn a_position_tab_is_measured_from_the_column_its_line_is_in() {
    use crate::ir::{Indent, PositionTab, PositionTabAlignment, PositionTabBase};
    // A paragraph of nine lines, each a letter, a tab to the middle or the end and two
    // letters, in columns of 80 and 160: eight lines in the first, from 20 to 100, and one in
    // the second, from 120 to 280. The start indent of 10 moves the middle of the indents.
    let case = |alignment, base| {
        let document = in_columns(wide(&[80.0, 160.0]), |style| {
            let tab = PositionTab::default()
                .with_alignment(alignment)
                .with_base(base);
            let mut inlines = Vec::new();
            for line in 0..9 {
                if line > 0 {
                    inlines.push(Inline::line_break(BreakClear::None, style));
                }
                inlines.push(Inline::text("A", style));
                inlines.push(Inline::position_tab(tab, style));
                inlines.push(Inline::text("AA", style));
            }
            let props = exact().with_indent(Indent::default().with_start(Pt(10.0)));
            vec![paragraph(style, inlines, props)]
        });
        let (laid, _) = lay(&document);
        assert_eq!(counts(&laid), [[1, 1]]);
        let places = places(&laid.pages[0]);
        let across = |y: f64, column: Range<f64>| -> Vec<f64> {
            let inside = places
                .iter()
                .filter(|(x, at)| *at == y && column.contains(x));
            inside.map(|(x, _)| *x).collect()
        };
        (across(176.0, 20.0..120.0), across(36.0, 120.0..280.0))
    };
    use PositionTabAlignment::{Center, End};
    use PositionTabBase::{Indents, Margins};
    assert_eq!(
        case(Center, Margins),
        (vec![30.0, 54.0], vec![130.0, 194.0])
    );
    assert_eq!(
        case(Center, Indents),
        (vec![30.0, 59.0], vec![130.0, 199.0])
    );
    for base in [Margins, Indents] {
        assert_eq!(case(End, base), (vec![30.0, 88.0], vec![130.0, 268.0]));
    }
}

/// A row of a cell for each of `blocks`.
fn row_of(blocks: Vec<Block>) -> Row {
    Row::default().with_cells([Cell::default().with_blocks(blocks)])
}

#[test]
fn a_row_s_footnote_needs_the_separator_s_room_in_a_column_that_holds_none() {
    // The first column holds a line with a note of a line and five more, which with the
    // separator fill it. In the second, a row under five lines references such a note, for
    // which it leaves just the 40 pt: the row stays there. Under six it leaves 20 and goes to
    // the next page.
    let case = |before: usize| {
        let document = noted_in(CompatMode::Word2013, two(), |style, note| {
            let mut add = || note(lines(style, 1, exact()));
            let mut blocks = vec![referencing(style, add())];
            blocks.extend(one_line_each(style, 5 + before));
            let row = row_of(vec![referencing(style, add())]);
            let table = Table::default().with_grid([Pt(100.0)]).with_rows([row]);
            blocks.push(table.into());
            blocks
        });
        counts(&lay(&document).0)
    };
    assert_eq!(case(5), [[6, 6]]);
    assert_eq!(case(6), [vec![6, 6], vec![1]]);
}

#[test]
fn a_row_s_line_whose_footnote_cannot_start_stays_only_in_a_column_that_holds_one_before_word_2013()
{
    // As for the lines of the body: under the last lines of the second column, a row of two
    // lines, the second referencing a note that cannot start under it. It is cut above that
    // line, but not before Word 2013 where the second column holds a note already, which the
    // first does in every case.
    let case = |mode, noted: bool| {
        let document = noted_in(mode, two(), |style, note| {
            let mut add = || note(lines(style, 1, exact()));
            let mut blocks = vec![referencing(style, add())];
            blocks.extend(one_line_each(style, 5));
            if noted {
                blocks.push(referencing(style, add()));
                blocks.extend(one_line_each(style, 3));
            } else {
                blocks.extend(one_line_each(style, 6));
            }
            let row = row_of(vec![lines(style, 1, exact()), referencing(style, add())]);
            let table = Table::default().with_grid([Pt(100.0)]).with_rows([row]);
            blocks.push(table.into());
            blocks.extend(one_line_each(style, 1));
            blocks
        });
        let laid = lay(&document).0;
        // The lines of the text in the second column, and those at the top of the next page.
        let text = |page: usize, x: f64, end: f64| {
            let places = places(&laid.pages[page]);
            let inside = places
                .iter()
                .filter(|&&(at, y)| at >= x && at < x + 120.0 && y < end);
            inside.count()
        };
        (
            text(0, 160.0, if noted { 140.0 } else { 180.0 }),
            text(1, 20.0, 100.0),
        )
    };
    use CompatMode::{Word2010, Word2013};
    assert_eq!(case(Word2010, true), (6, 1));
    assert_eq!(case(Word2013, true), (5, 2));
    assert_eq!(case(Word2010, false), (7, 2));
    assert_eq!(case(Word2013, false), (7, 2));
}

#[test]
fn the_footnote_before_the_first_of_a_column_is_that_of_the_nearest_column_before() {
    // A line in each of three columns that references a note of a line: 0 and 20 pt after the
    // first two, 10 above the third, which the 20 of the second cover.
    let document = noted_in(CompatMode::Word2013, two().with_count(3), |style, note| {
        let mut column = |before, after, last: bool| {
            let id = note(lines(style, 1, spaced(before, after)));
            let mut inlines = vec![
                Inline::text("A", style),
                Inline::note_reference(id, true, style),
            ];
            if !last {
                inlines.push(Inline::column_break(style));
            }
            paragraph(style, inlines, exact())
        };
        vec![
            column(0.0, 0.0, false),
            column(0.0, 20.0, false),
            column(10.0, 0.0, true),
        ]
    });
    let down: Vec<f64> = drawn_lines(&lay(&document).0.pages[0])
        .iter()
        .map(|(.., y)| *y)
        .collect();
    assert_eq!(down, [153.75, 133.75, 153.75]);
}

#[test]
fn a_paragraph_kept_together_and_taller_than_a_column_is_split_at_the_top_of_one() {
    // One line, and a paragraph of nine kept together: it goes to the second column, which
    // holds nothing, and on to the next page from there.
    let document = in_columns(two(), |style| {
        vec![
            lines(style, 1, exact()),
            lines(style, 9, exact().with_keep_lines(true)),
        ]
    });
    assert_eq!(
        areas(&document),
        [
            vec![run_of(0, 1, 20.0), vec![(1, 0..8, 20.0)]],
            vec![vec![(1, 8..9, 20.0)]]
        ]
    );
}

#[test]
fn header_rows_under_a_floating_table_wait_for_a_row_whose_footnote_has_no_room_there() {
    use super::float_table_tests::{floating, on_page};
    // A floating table over the second column down to `bottom`, under which the header row of
    // 20 pt stands with a row of 20 that references a note, 40 with its separator: they need
    // 80 of the column's room, down to 180. Where that is not there, both are on the next
    // page, and the column holds no header row alone.
    let case = |bottom: f64| {
        let document = noted_in(CompatMode::Word2013, two(), |style, note| {
            let note = note(lines(style, 1, exact()));
            let rows = vec![
                row_of(vec![lines(style, 1, exact())]).with_header(true),
                row_of(vec![lines(style, 6, exact())]),
                row_of(vec![referencing(style, note)]),
            ];
            let table = Table::default().with_grid([Pt(60.0)]).with_rows(rows);
            vec![
                floating(style, (100.0, bottom - 20.0), on_page(150.0, 20.0)),
                lines(style, 1, exact()),
                table.into(),
            ]
        });
        let laid = lay(&document).0;
        laid.pages
            .iter()
            .map(|page| {
                let tops = |column: &Filled| column.iter().map(|part| part.2).collect();
                filled(page).iter().map(tops).collect()
            })
            .collect::<Vec<Vec<Vec<f64>>>>()
    };
    let first = vec![20.0, 40.0, 60.0];
    assert_eq!(case(100.0), [[first.clone(), vec![100.0, 120.0]]]);
    assert_eq!(case(110.0), [vec![first, vec![]], vec![vec![20.0, 40.0]]]);
}

#[test]
fn a_table_of_a_column_that_reaches_past_the_edge_of_its_page_is_reported() {
    // Columns of 150 and 50 pt for a letter each, in the text or in a footnote: from the
    // first column of the page, at 20, the second letter is at 175.4, and from the second, at
    // 160, at 315.4, past the edge of the page of 300, where no reader sees it.
    const PAST: &str = "a table, or what it holds, reaches past an edge of its page, and does not \
                        show there";
    let case = |second: bool, noted: bool| {
        let document = noted_in(CompatMode::Word2013, two(), |style, note| {
            let cell = || Cell::default().with_blocks([lines(style, 1, exact())]);
            let table: Block = Table::default()
                .with_props(TableProps::default().with_layout(TableLayout::Fixed))
                .with_grid([Pt(150.0), Pt(50.0)])
                .with_rows([Row::default().with_cells([cell(), cell()])])
                .into();
            let mut blocks = one_line_each(style, if second { 8 } else { 0 });
            blocks.push(if noted {
                referencing(style, note(table))
            } else {
                table
            });
            blocks
        });
        let (laid, messages) = lay(&document);
        assert_eq!(laid.pages.len(), 1);
        let texts = texts(&laid.pages[0]);
        let right = texts.iter().map(|(_, x, _)| *x).fold(0.0, f64::max);
        let told = messages.iter().filter(|message| *message == PAST).count();
        (right, told)
    };
    for noted in [false, true] {
        assert_eq!(case(false, noted), (175.4, 0), "{noted}");
        assert_eq!(case(true, noted), (315.4, 1), "{noted}");
    }
}
