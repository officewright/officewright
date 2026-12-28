//! Rows that a vertically merged cell ties together, cut where a page ends
//! (`tables::Prepared::cut`): the pages and lines of `float_table_tests`, whose body holds
//! eight lines, and tables of columns 80 pt wide without margins or borders, unless a test
//! says otherwise. Each cell holds one paragraph of numbered lines: `m1 m2`.

use officewright_core::{Color, Pt};

use super::float_table_tests::{document, line, setup, spaced};
use super::{Page, paginate};
use crate::display::DisplayItem;
use crate::fonts::Fonts;
use crate::ir::{
    Block, Border, BorderSide, Cell, CellMargins, CellVerticalAlign, ColorValue, Columns,
    CompatMode, Document, Field, FieldKind, HeaderFooterSet, Inline, Note, NoteKind, Paragraph,
    Row, RowHeight, RunFonts, RunStyle, RunStyleId, Section, Shading, Table, TableBorders,
    TableLayout, TableProps, VerticalMerge,
};
use crate::shape::Shaper;
use crate::tables;
use crate::testing::{book, minimal};

/// How many random tables the last test lays out.
const RANDOM_TABLES: usize = 200;

const MODES: [CompatMode; 2] = [CompatMode::Word2013, CompatMode::Word2010];

/// The pages of `document`, which are as the layout relies on (`fuzzing::check_pages`), and
/// the messages of its report.
fn checked(document: &Document) -> (Vec<Page>, Vec<String>) {
    let book = book(vec![minimal()]);
    #[cfg(feature = "fuzzing")]
    if let Err(problem) = crate::fuzzing::check_pages(&book, document, 2000) {
        panic!("{problem}");
    }
    let mut fonts = Fonts::new(&book);
    let laid = paginate(document, &mut fonts, &mut Shaper::new(), 2000).expect("pages");
    let report = fonts.into_report();
    let messages = report.entries().iter().map(|e| e.message().to_owned());
    // The test font has no digits and few letters.
    let messages =
        messages.filter(|message| !message.contains("glyph") && !message.contains("font"));
    (laid.pages, messages.collect())
}

/// The pages of a document of mode `mode` that holds what `make` gives, and its report.
fn pages_in(
    mode: CompatMode,
    make: impl FnOnce(RunStyleId) -> Vec<Block>,
) -> (Vec<Page>, Vec<String>) {
    checked(&document(mode, |style| {
        vec![Section::new(setup()).with_blocks(make(style))]
    }))
}

/// A paragraph of `count` lines, `name` with its number each, that may be cut anywhere.
fn numbered(style: RunStyleId, name: &str, count: usize) -> Block {
    let mut inlines = Vec::new();
    for at in 1..=count {
        if at > 1 {
            inlines.push(Inline::line_break(crate::ir::BreakClear::None, style));
        }
        inlines.push(Inline::text(format!("{name}{at}"), style));
    }
    Paragraph::new(style)
        .with_props(spaced(0.0, 0.0).with_widow_control(false))
        .with_inlines(inlines)
        .into()
}

fn cell(style: RunStyleId, name: &str, count: usize) -> Cell {
    Cell::default().with_blocks([numbered(style, name, count)])
}

/// The first cell of a merge.
fn top(style: RunStyleId, name: &str, count: usize) -> Cell {
    cell(style, name, count).with_vertical_merge(VerticalMerge::Restart)
}

/// A cell that goes on the merge above it.
fn on(style: RunStyleId) -> Cell {
    cell(style, "", 0).with_vertical_merge(VerticalMerge::Continue)
}

fn row(cells: impl IntoIterator<Item = Cell>) -> Row {
    Row::default().with_cells(cells)
}

fn table(rows: Vec<Row>) -> Table {
    let columns = rows.iter().map(|row| row.cells().len()).max().unwrap_or(1);
    Table::default()
        .with_props(TableProps::default().with_layout(TableLayout::Fixed))
        .with_grid(vec![Pt(80.0); columns])
        .with_rows(rows)
}

/// `count` lines of text.
fn before(style: RunStyleId, count: usize) -> Vec<Block> {
    (0..count).map(|_| line(style, "T")).collect()
}

/// `above` lines of text and a table of `rows`.
fn after_text(style: RunStyleId, above: usize, rows: Vec<Row>) -> Vec<Block> {
    let mut blocks = before(style, above);
    blocks.push(table(rows).into());
    blocks
}

/// Rows `a`, `b`, `c`, … of three lines beside a merged cell of `lines` lines `m`, `edit`ed.
fn six_rows(style: RunStyleId, lines: usize, edit: impl Fn(Cell) -> Cell) -> Vec<Row> {
    ["a", "b", "c", "d", "e", "f"]
        .iter()
        .enumerate()
        .map(|(at, name)| {
            let merged = if at == 0 {
                edit(top(style, "m", lines))
            } else {
                on(style)
            };
            row([merged, cell(style, name, 3)])
        })
        .collect()
}

/// The text of `page` in column `column` of a table, from the left margin: each run of lines
/// under one another as the place of its first line in the body, in lines from its top, and
/// the lines' text.
fn column(page: &Page, column: usize) -> String {
    let mut found: Vec<(f64, String)> = page
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Glyphs(run) => {
                let at = ((run.origin.x.0 - 20.0) / 80.0).floor();
                let text: String = run.clusters.iter().map(|c| c.text.as_str()).collect();
                (at == column as f64).then_some(((run.origin.y.0 - 36.0) / 20.0, text))
            }
            _ => None,
        })
        .collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = String::new();
    let mut last = f64::NEG_INFINITY;
    for (at, text) in found {
        if (at - last - 1.0).abs() > 1e-6 {
            let gap = if out.is_empty() { "" } else { " | " };
            out.push_str(&format!("{gap}{}:", (at * 100.0).round() / 100.0));
        }
        out.push_str(&format!(" {text}"));
        last = at;
    }
    out
}

/// Columns 0 and 1 of each of `pages`.
fn columns(pages: &[Page]) -> Vec<[String; 2]> {
    pages
        .iter()
        .map(|page| [column(page, 0), column(page, 1)])
        .collect()
}

#[test]
fn a_page_ends_between_tied_rows_and_inside_them() {
    // Case 01 of the rule document `E-table-vmerge-pages`: two lines of text and six tied rows
    // of three lines beside a merged cell of one: rows a and b end page 1, the page ends
    // inside row e after two lines, and the merged cell's line is on page 1 only.
    for mode in MODES {
        let (pages, report) = pages_in(mode, |style| {
            after_text(style, 2, six_rows(style, 1, |cell| cell))
        });
        assert_eq!(
            columns(&pages),
            [
                ["0: T T m1", "2: a1 a2 a3 b1 b2 b3"],
                ["", "0: c1 c2 c3 d1 d2 d3 e1 e2"],
                ["", "0: e3 f1 f2 f3"],
            ],
            "{mode:?}"
        );
        assert_eq!(report, [] as [&str; 0]);
    }
}

#[test]
fn a_merged_cell_goes_on_from_the_line_it_stopped_at() {
    // Case 02: the merged cell has fourteen lines, which fill its part of each page.
    for mode in MODES {
        let (pages, _) = pages_in(mode, |style| {
            after_text(style, 2, six_rows(style, 16, |cell| cell))
        });
        assert_eq!(
            columns(&pages),
            [
                ["0: T T m1 m2 m3 m4 m5 m6", "2: a1 a2 a3 b1 b2 b3"],
                [
                    "0: m7 m8 m9 m10 m11 m12 m13 m14",
                    "0: c1 c2 c3 d1 d2 d3 e1 e2"
                ],
                ["0: m15 m16", "0: e3 f1 f2 f3"],
            ],
            "{mode:?}"
        );
    }
}

#[test]
fn a_merged_cell_stops_at_the_last_row_a_page_takes_whole() {
    // Rows of a least height of 50 pt, two and a half lines, beside a merged cell of eight
    // lines: the page takes three rows, 150 pt, whose bottom the merged cell's text stops
    // above, though its page has room for a line more, but no row does.
    let (pages, _) = pages_in(CompatMode::Word2013, |style| {
        let rows = (0..4).map(|at| {
            let merged = if at == 0 {
                top(style, "m", 9)
            } else {
                on(style)
            };
            row([merged, cell(style, "r", 1)]).with_height(RowHeight::AtLeast(Pt(50.0)))
        });
        vec![table(rows.collect()).into()]
    });
    assert_eq!(
        columns(&pages),
        [
            ["0: m1 m2 m3 m4 m5 m6 m7", "0: r1 | 2.5: r1 | 5: r1"],
            ["0: m8 m9", "0: r1"],
        ]
    );
}

#[test]
fn a_row_is_cut_inside_only_where_its_least_height_fits_and_has_it_on_each_page() {
    // A row of two lines, one of five and at least 50 pt, and one of a line, under three and
    // under four lines of text, the first two tied or not: with 60 pt left the second is cut
    // after three lines, and its other two take 50 pt, two and a half lines, on the next page;
    // with 40 pt left, where two lines would fit, it moves whole.
    let second = |text: &[&str]| text.iter().map(|&page| page.to_owned()).collect::<Vec<_>>();
    for (mode, tied) in MODES
        .into_iter()
        .flat_map(|mode| [(mode, true), (mode, false)])
    {
        let placed = |above| {
            let (pages, _) = pages_in(mode, |style| {
                let next = if tied { on(style) } else { cell(style, "n", 1) };
                let first = if tied {
                    top(style, "m", 1)
                } else {
                    cell(style, "m", 1)
                };
                let rows = vec![
                    row([first, cell(style, "a", 2)]),
                    row([next, cell(style, "b", 5)]).with_height(RowHeight::AtLeast(Pt(50.0))),
                    row([cell(style, "k", 1), cell(style, "c", 1)]),
                ];
                after_text(style, above, rows)
            });
            let pages = columns(&pages);
            pages.iter().map(|page| page[1].clone()).collect::<Vec<_>>()
        };
        let cut = second(&["3: a1 a2 b1 b2 b3", "0: b4 b5 | 2.5: c1"]);
        assert_eq!(placed(3), cut, "{mode:?} {tied}");
        let moved = second(&["4: a1 a2", "0: b1 b2 b3 b4 b5 c1"]);
        assert_eq!(placed(4), moved, "{mode:?} {tied}");
    }
}

#[test]
fn the_second_of_two_tied_rows_is_cut_inside_unless_it_stays_on_one_page() {
    // Cases 03 and 04: a row of two lines and one of seven under two lines of text, the
    // page ending inside the second; with `w:cantSplit` on it, before it.
    let rows = |style, keep| {
        vec![
            row([top(style, "m", 1), cell(style, "a", 2)]),
            row([on(style), cell(style, "b", 7)]).with_cant_split(keep),
        ]
    };
    for mode in MODES {
        let (pages, _) = pages_in(mode, |style| after_text(style, 2, rows(style, false)));
        assert_eq!(
            columns(&pages),
            [["0: T T m1", "2: a1 a2 b1 b2 b3 b4"], ["", "0: b5 b6 b7"]],
            "{mode:?}"
        );
        let (pages, _) = pages_in(mode, |style| after_text(style, 2, rows(style, true)));
        assert_eq!(
            columns(&pages),
            [["0: T T m1", "2: a1 a2"], ["", "0: b1 b2 b3 b4 b5 b6 b7"]],
            "{mode:?}"
        );
    }
    // On the first row it keeps that row together, and the band goes on under it.
    let (pages, _) = pages_in(CompatMode::Word2013, |style| {
        let mut rows = rows(style, false);
        rows[0] = row([top(style, "m", 1), cell(style, "a", 3)]).with_cant_split(true);
        after_text(style, 6, rows)
    });
    assert_eq!(
        columns(&pages),
        [
            ["0: T T T T T T", ""],
            ["0: m1", "0: a1 a2 a3 b1 b2 b3 b4 b5"],
            ["", "0: b6 b7"],
        ]
    );
}

#[test]
fn a_tied_row_that_stays_on_one_page_and_is_taller_is_cut_on_a_page_of_its_own() {
    // As a single row with `w:cantSplit` taller than a page is.
    let (pages, _) = pages_in(CompatMode::Word2013, |style| {
        let rows = vec![
            row([top(style, "m", 1), cell(style, "a", 2)]),
            row([on(style), cell(style, "b", 11)]).with_cant_split(true),
        ];
        after_text(style, 2, rows)
    });
    assert_eq!(
        columns(&pages),
        [
            ["0: T T m1", "2: a1 a2"],
            ["", "0: b1 b2 b3 b4 b5 b6 b7 b8"],
            ["", "0: b9 b10 b11"],
        ]
    );
}

#[test]
fn a_merged_cell_taller_than_its_rows_fills_the_pages_after_them() {
    // Case 05: a merged cell of nineteen lines beside two rows of one: it makes the second
    // taller, which three pages cut.
    for mode in MODES {
        let (pages, report) = pages_in(mode, |style| {
            let rows = vec![
                row([top(style, "m", 19), cell(style, "a", 1)]),
                row([on(style), cell(style, "b", 1)]),
            ];
            let mut blocks = after_text(style, 2, rows);
            blocks.push(line(style, "T"));
            blocks
        });
        assert_eq!(
            columns(&pages),
            [
                ["0: T T m1 m2 m3 m4 m5 m6", "2: a1 b1"],
                ["0: m7 m8 m9 m10 m11 m12 m13 m14", ""],
                ["0: m15 m16 m17 m18 m19 T", ""],
            ],
            "{mode:?}"
        );
        assert_eq!(report, [] as [&str; 0]);
    }
}

#[test]
fn a_cut_merged_cell_starts_at_the_top_of_each_part_and_a_whole_one_is_aligned() {
    // Case 06, a hypothesis until a Word render (`tables::Prepared::aligns`): the text of a
    // merged cell that pages cut is at the top of its part on each, as that of a cell of a
    // row cut inside is.
    for align in [CellVerticalAlign::Center, CellVerticalAlign::Bottom] {
        let (pages, _) = pages_in(CompatMode::Word2013, |style| {
            after_text(
                style,
                2,
                six_rows(style, 8, |cell| cell.with_vertical_align(align)),
            )
        });
        assert_eq!(column(&pages[0], 0), "0: T T m1 m2 m3 m4 m5 m6");
        assert_eq!(column(&pages[1], 0), "0: m7 m8");
        // Rows of a band that goes on, whose merged cell is whole on the page: two merges
        // one under the other, tied by a third beside them.
        let (pages, _) = pages_in(CompatMode::Word2013, |style| {
            let short = |name| top(style, name, 1).with_vertical_align(align);
            let rows = vec![
                row([short("m"), cell(style, "a", 3), top(style, "x", 1)]),
                row([on(style), cell(style, "b", 2), on(style)]),
                row([short("n"), cell(style, "c", 3), on(style)]),
                row([on(style), cell(style, "d", 2), on(style)]),
            ];
            vec![table(rows).into()]
        });
        let (first, second) = match align {
            CellVerticalAlign::Center => ("2: m1 | 5: n1", ""),
            _ => ("4: m1 n1", ""),
        };
        assert_eq!(column(&pages[0], 0), first);
        assert_eq!(column(&pages[1], 0), second);
        assert_eq!(column(&pages[1], 1), "0: d1 d2");
    }
}

#[test]
fn header_rows_are_repeated_above_the_rest_of_tied_rows() {
    // Case 07: a header row above the merge.
    for mode in MODES {
        let (pages, _) = pages_in(mode, |style| {
            let mut rows = vec![row([cell(style, "h", 1), cell(style, "k", 1)]).with_header(true)];
            rows.extend(six_rows(style, 9, |cell| cell));
            after_text(style, 2, rows)
        });
        assert_eq!(
            columns(&pages),
            [
                ["0: T T h1 m1 m2 m3 m4 m5", "2: k1 a1 a2 a3 b1 b2"],
                ["0: h1 m6 m7 m8 m9", "0: k1 b3 c1 c2 c3 d1 d2 d3"],
                ["0: h1", "0: k1 e1 e2 e3 f1 f2 f3"],
            ],
            "{mode:?}"
        );
    }
}

#[test]
fn header_rows_are_not_repeated_where_the_tied_row_left_has_no_room_under_them() {
    // The rest of the band starts with a row that stays on one page and takes seven of the
    // eight lines: it fits under no header rows of two lines, but on the page alone.
    let (pages, _) = pages_in(CompatMode::Word2013, |style| {
        let rows = vec![
            row([cell(style, "h", 2), cell(style, "k", 2)]).with_header(true),
            row([top(style, "m", 1), cell(style, "a", 1)]),
            row([on(style), cell(style, "b", 7)]).with_cant_split(true),
        ];
        after_text(style, 2, rows)
    });
    assert_eq!(
        columns(&pages),
        [
            ["0: T T h1 h2 m1", "2: k1 k2 a1"],
            ["", "0: b1 b2 b3 b4 b5 b6 b7"],
        ]
    );
}

#[test]
fn merges_of_different_lengths_side_by_side_go_on_each_from_its_own_line() {
    // Case 08: column 0 merged over rows 1 to 4, column 1 over rows 2 to 5, the page ending
    // inside row 3; each merged cell goes on from its own line and ends with its own row.
    for mode in MODES {
        let (pages, _) = pages_in(mode, |style| {
            let rows = vec![
                row([top(style, "m", 7), cell(style, "x", 1), cell(style, "a", 2)]),
                row([on(style), top(style, "n", 6), cell(style, "b", 2)]),
                row([on(style), on(style), cell(style, "c", 3)]),
                row([on(style), on(style), cell(style, "d", 1)]),
                row([cell(style, "y", 1), on(style), cell(style, "e", 1)]),
                row([
                    cell(style, "z", 1),
                    cell(style, "w", 1),
                    cell(style, "f", 1),
                ]),
            ];
            after_text(style, 2, rows)
        });
        let found: Vec<[String; 3]> = pages
            .iter()
            .map(|page| [column(page, 0), column(page, 1), column(page, 2)])
            .collect();
        assert_eq!(
            found,
            [
                [
                    "0: T T m1 m2 m3 m4 m5 m6",
                    "2: x1 | 4: n1 n2 n3 n4",
                    "2: a1 a2 b1 b2 c1 c2"
                ],
                ["0: m7 | 2: y1 z1", "0: n5 n6 | 3: w1", "0: c3 d1 e1 f1"],
            ],
            "{mode:?}"
        );
    }
}

#[test]
fn rows_without_a_merge_break_where_tied_ones_do() {
    // Case 09, the control of case 01.
    let (pages, _) = pages_in(CompatMode::Word2013, |style| {
        let rows = ["a", "b", "c", "d", "e", "f"];
        let rows = rows.map(|name| row([cell(style, "s", 1), cell(style, name, 3)]));
        after_text(style, 2, rows.into())
    });
    let seconds: Vec<String> = pages.iter().map(|page| column(page, 1)).collect();
    assert_eq!(
        seconds,
        [
            "2: a1 a2 a3 b1 b2 b3",
            "0: c1 c2 c3 d1 d2 d3 e1 e2",
            "0: e3 f1 f2 f3"
        ]
    );
}

#[test]
fn widow_control_holds_in_tied_rows_from_word_2013_on() {
    // A row of three lines under one whose merge it ends: the page has room for two of them,
    // which widow control sends on with the third, and with them the row; before Word 2013
    // cells have none. The merged cell's five lines: four, the fifth alone on page 2, where
    // widow control sends the fourth with it.
    let of = |mode| {
        let (pages, _) = pages_in(mode, |style| {
            let kept = |name: &str, count| {
                let Block::Paragraph(paragraph) = numbered(style, name, count) else {
                    unreachable!()
                };
                Cell::default().with_blocks([Block::Paragraph(
                    paragraph.with_props(spaced(0.0, 0.0).with_widow_control(true)),
                )])
            };
            let rows = vec![
                row([
                    kept("m", 5).with_vertical_merge(VerticalMerge::Restart),
                    kept("a", 2),
                ]),
                row([on(style), kept("b", 3)]),
            ];
            after_text(style, 4, rows)
        });
        columns(&pages)
    };
    assert_eq!(
        of(CompatMode::Word2013),
        [
            ["0: T T T T m1 m2", "4: a1 a2"],
            ["0: m3 m4 m5", "0: b1 b2 b3"]
        ]
    );
    assert_eq!(
        of(CompatMode::Word2010),
        [
            ["0: T T T T m1 m2 m3 m4", "4: a1 a2 b1 b2"],
            ["0: m5", "0: b3"]
        ]
    );
}

#[test]
fn tied_rows_of_an_exact_height_are_not_cut_inside() {
    // LibreOffice's tdf128959.docx, whose page breaks Word marked: a merged cell over three
    // rows of an exact height has as many lines on a page as the rows the page takes hold,
    // and goes on on the next. Here rows of 30 pt: the page of 40 pt left takes one, a line
    // of the merged cell with it; its last line past the rows is cut off.
    let (pages, _) = pages_in(CompatMode::Word2013, |style| {
        let rows = (0..3).map(|at| {
            let merged = if at == 0 {
                top(style, "m", 5)
            } else {
                on(style)
            };
            row([merged, cell(style, "r", 1)]).with_height(RowHeight::Exact(Pt(30.0)))
        });
        after_text(style, 6, rows.collect())
    });
    assert_eq!(column(&pages[0], 0), "0: T T T T T T m1");
    assert_eq!(column(&pages[0], 1), "6: r1");
    assert_eq!(column(&pages[1], 1), "0: r1 | 1.5: r1");
    // 60 pt for four lines: three, the fourth past them left out by the clip.
    assert_eq!(column(&pages[1], 0), "0: m2 m3 m4 m5");
    let clips = |page: &Page| {
        page.items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::PushClip { at, height, .. } => Some((at.y.0, height.0)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(clips(&pages[0]), []);
    assert_eq!(clips(&pages[1]), [(20.0, 60.0)]);
}

/// The rectangles and the lines across or down of `page` in `color`: left, top, right and
/// bottom.
fn boxes(page: &Page, color: Color) -> Vec<[f64; 4]> {
    let boxes = page.items.iter().filter_map(|item| match item {
        DisplayItem::Rect {
            at,
            width,
            height,
            color: of,
        } if *of == color => Some([at.x.0, at.y.0, at.x.0 + width.0, at.y.0 + height.0]),
        DisplayItem::Line(line) if line.color == color => {
            let half = line.width.0 / 2.0;
            let (from, to) = (line.from, line.to);
            Some(if from.y == to.y {
                [from.x.0, from.y.0 - half, to.x.0, from.y.0 + half]
            } else {
                [from.x.0 - half, from.y.0, from.x.0 + half, to.y.0]
            })
        }
        _ => None,
    });
    boxes.collect()
}

#[test]
fn a_page_that_ends_in_a_merged_cell_closes_it_and_the_next_opens_it() {
    // Borders of 2 pt and a shaded merged cell: on page 1 a line under both columns below
    // the last row, on page 2 one over both above the first, as at the cut of a single row
    // (a hypothesis until a Word render, `tables::Prepared::closed_line`); inside the merged
    // cell none.
    let blue = Color::rgb(0, 0, 200);
    let grey = Color::rgb(200, 200, 200);
    let (pages, _) = pages_in(CompatMode::Word2013, |style| {
        let side = BorderSide::Line(
            Border::default()
                .with_width(Pt(2.0))
                .with_color(ColorValue::Rgb(blue)),
        );
        let borders = TableBorders::default()
            .with_top(side)
            .with_start(side)
            .with_bottom(side)
            .with_end(side)
            .with_inside_horizontal(side)
            .with_inside_vertical(side);
        let shading = Shading::default().with_fill(ColorValue::Rgb(grey));
        let rows = vec![
            row([
                top(style, "m", 1).with_shading(Some(shading)),
                cell(style, "a", 2),
            ]),
            row([on(style), cell(style, "b", 2)]),
            row([on(style), cell(style, "c", 2)]),
        ];
        let table = table(rows).with_props(
            TableProps::default()
                .with_layout(TableLayout::Fixed)
                .with_borders(borders),
        );
        let mut blocks = before(style, 3);
        blocks.push(table.into());
        blocks
    });
    assert_eq!(pages.len(), 2);
    // Rows from 80: a line of 2, 40 of text, a line, 40, the closing line: 166; the third
    // row would end at 208.
    let across = |page: &Page, y: f64| -> f64 {
        boxes(page, blue)
            .iter()
            .filter(|[left, top, right, bottom]| {
                (top - y).abs() < 1e-6 && (bottom - y - 2.0).abs() < 1e-6 && right - left > 2.5
            })
            .map(|[left, _, right, _]| right - left)
            .sum()
    };
    let (whole, half) = (across(&pages[0], 80.0), across(&pages[0], 122.0));
    assert!(whole > 155.0, "{:?}", boxes(&pages[0], blue));
    assert!(half > 70.0 && half < 90.0, "{half}");
    assert!((across(&pages[0], 164.0) - whole).abs() < 2.5);
    // The third row on page 2, from the top of the body.
    assert!((across(&pages[1], 20.0) - whole).abs() < 2.5);
    assert!((across(&pages[1], 62.0) - whole).abs() < 2.5);
    // The merged cell's shading on both, between the lines.
    let shaded = |page: &Page| {
        let found = boxes(page, grey);
        (
            found.iter().map(|b| b[1]).fold(f64::INFINITY, f64::min),
            found.iter().map(|b| b[3]).fold(0.0, f64::max),
        )
    };
    let (from, to) = shaded(&pages[0]);
    assert!(
        (80.0..=82.0).contains(&from) && (164.0..=166.0).contains(&to),
        "{from} {to}"
    );
    let (from, to) = shaded(&pages[1]);
    assert!(
        (20.0..=22.0).contains(&from) && (62.0..=64.0).contains(&to),
        "{from} {to}"
    );
}

#[test]
fn the_margins_of_a_merged_cell_are_kept_on_each_page() {
    // Margins of 10 pt above and below the merged cell's text: of the 120 pt its rows take on
    // page 1 it has 100, five lines, and on page 2 it starts 10 pt down.
    let (pages, _) = pages_in(CompatMode::Word2013, |style| {
        after_text(
            style,
            2,
            six_rows(style, 8, |cell| {
                let margins = CellMargins::default()
                    .with_top(Pt(10.0))
                    .with_bottom(Pt(10.0));
                cell.with_margins(Some(margins))
            }),
        )
    });
    let merged: Vec<String> = pages
        .iter()
        .map(|page| {
            let text = column(page, 0);
            text[text.find('m').map_or(0, |at| at - 1)..].to_owned()
        })
        .collect();
    assert_eq!(merged[0], " m1 m2 m3 m4 m5");
    assert_eq!(merged[1], " m6 m7 m8");
    assert!(
        column(&pages[1], 0).starts_with("0.5: m6"),
        "{}",
        column(&pages[1], 0)
    );
}

/// The style of the test font at 10 pt in `document`, and a footnote of `count` lines `N`.
fn note(document: &mut Document, style: RunStyleId, count: usize) -> crate::ir::NoteId {
    document.add_note(Note::new(NoteKind::Footnote, [numbered(style, "N", count)]))
}

fn test_document(mode: CompatMode) -> (Document, RunStyleId) {
    let settings = crate::ir::DocumentSettings::default().with_compat_mode(mode);
    let mut document = Document::new(settings);
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0)),
    );
    (document, style)
}

#[test]
fn the_footnotes_of_a_merged_cell_s_lines_are_on_the_pages_of_those_lines() {
    // A merged cell of three paragraphs of four lines, each referencing a note of a line in
    // its last, beside rows of three lines. A page holds its lines and the notes of those it
    // takes, no more and no fewer.
    for mode in MODES {
        let (mut document, style) = test_document(mode);
        let notes: Vec<_> = (0..3).map(|_| note(&mut document, style, 1)).collect();
        let merged = notes.iter().zip(["m", "n", "o"]).map(|(note, name)| {
            let Block::Paragraph(paragraph) = numbered(style, name, 4) else {
                unreachable!()
            };
            let mut inlines = paragraph.inlines().to_vec();
            inlines.push(Inline::text("=", style));
            inlines.push(Inline::note_reference(*note, false, style));
            Block::Paragraph(paragraph.with_inlines(inlines))
        });
        let merged = Cell::default()
            .with_vertical_merge(VerticalMerge::Restart)
            .with_blocks(merged.collect::<Vec<_>>());
        let mut rows = six_rows(style, 1, |_| Cell::default());
        rows[0] = row([merged, cell(style, "a", 3)]);
        document.add_section(Section::new(setup()).with_blocks(vec![Block::from(table(rows))]));
        let (pages, report) = checked(&document);
        let mut noted = 0;
        let mut lines = Vec::new();
        for page in &pages {
            let texts: Vec<String> = page
                .items
                .iter()
                .filter_map(|item| match item {
                    DisplayItem::Glyphs(run) => {
                        Some(run.clusters.iter().map(|c| c.text.as_str()).collect())
                    }
                    _ => None,
                })
                .collect();
            let referenced = texts.iter().filter(|t| t.contains('=')).count();
            let below = texts.iter().filter(|t| t.starts_with('N')).count();
            assert_eq!(referenced, below, "{mode:?} {texts:?}");
            noted += below;
            lines.extend(
                texts
                    .into_iter()
                    .filter(|t| !t.starts_with('N') && t.len() > 1),
            );
        }
        assert_eq!(noted, 3, "{mode:?}");
        // Every line once.
        lines.sort();
        let mut once = lines.clone();
        once.dedup();
        assert_eq!(lines.len(), 12 + 18, "{mode:?} {lines:?}");
        assert_eq!(once, lines, "{mode:?}");
        assert!(pages.len() > 2 && report.is_empty(), "{mode:?} {report:?}");
    }
}

#[test]
fn a_note_of_a_tied_row_above_counts_as_one_its_page_holds_before_word_2013() {
    // Rows of four lines, of one whose note has two lines, and of one whose note has one, for
    // which the page has no room: before Word 2013 that line stays beside the note of the row
    // above it and its own note goes to the next page, from then on it moves there with it;
    // tied or not.
    for (mode, tied) in MODES
        .into_iter()
        .flat_map(|mode| [(mode, true), (mode, false)])
    {
        let (mut document, style) = test_document(mode);
        let noted = |document: &mut Document, name: &str, count: usize| {
            let reference = Inline::note_reference(note(document, style, count), false, style);
            let paragraph =
                Paragraph::new(style).with_inlines([Inline::text(name, style), reference]);
            Cell::default().with_blocks([Block::from(paragraph)])
        };
        let next = |at: usize| match at {
            0 if tied => top(style, "m", 1),
            _ if tied => on(style),
            _ => cell(style, "m", 1),
        };
        let rows = vec![
            row([next(0), cell(style, "a", 4)]),
            row([next(1), noted(&mut document, "b", 2)]),
            row([next(2), noted(&mut document, "c", 1)]),
        ];
        document.add_section(Section::new(setup()).with_blocks(vec![Block::from(table(rows))]));
        let (pages, _) = checked(&document);
        let texts = |page: &Page| {
            let runs = page.items.iter().filter_map(|item| match item {
                DisplayItem::Glyphs(run) => {
                    let text: String = run.clusters.iter().map(|c| c.text.as_str()).collect();
                    (text.starts_with(['b', 'c', 'N'])).then_some(text)
                }
                _ => None,
            });
            runs.collect::<Vec<_>>().join(" ")
        };
        let expected = if mode == CompatMode::Word2013 {
            ["b1 N1 N2", "c2 N1"]
        } else {
            ["b1 c2 N1 N2", "N1"]
        };
        let found: Vec<String> = pages.iter().map(texts).collect();
        assert_eq!(found, expected, "{mode:?} {tied}");
    }
}

#[test]
fn tied_rows_are_cut_at_the_foot_of_each_column() {
    let document = document(CompatMode::Word2013, |style| {
        vec![
            Section::new(setup())
                .with_columns(Columns::default().with_count(2).with_spacing(Pt(20.0)))
                .with_blocks(after_text(style, 2, six_rows(style, 8, |cell| cell))),
        ]
    });
    let (pages, _) = checked(&document);
    assert_eq!(pages.len(), 2);
    // The first column's cells start at 20 and 100, the second's at 160 and 240.
    let at = |page: &Page, x: f64| -> String {
        let texts = page.items.iter().filter_map(|item| match item {
            DisplayItem::Glyphs(run) if (x..x + 40.0).contains(&run.origin.x.0) => Some(
                run.clusters
                    .iter()
                    .map(|c| c.text.as_str())
                    .collect::<String>(),
            ),
            _ => None,
        });
        texts.collect::<Vec<_>>().join(" ")
    };
    assert_eq!(at(&pages[0], 20.0), "T T m1 m2 m3 m4 m5 m6");
    assert_eq!(at(&pages[0], 160.0), "m7 m8");
    assert_eq!(at(&pages[0], 240.0), "c1 c2 c3 d1 d2 d3 e1 e2");
    assert_eq!(at(&pages[1], 100.0), "e3 f1 f2 f3");
}

#[test]
fn tied_rows_of_a_header_stay_whole() {
    // A header is one piece, whatever its height.
    let document = document(CompatMode::Word2013, |style| {
        let rows = vec![
            row([top(style, "m", 1), cell(style, "a", 2)]),
            row([on(style), cell(style, "b", 1)]),
        ];
        let header: Vec<Block> = vec![table(rows).into(), line(style, "T")];
        vec![
            Section::new(setup())
                .with_headers(HeaderFooterSet::default().with_primary(header))
                .with_blocks(before(style, 6)),
        ]
    });
    let (pages, _) = checked(&document);
    let rows: Vec<String> = pages.iter().map(|page| column(page, 1)).collect();
    // From the header's distance of 10 pt, half a line above the body's top; the body, which
    // starts under it, has two lines on page 2.
    assert_eq!(rows, ["-0.5: a1 a2 b1", "-0.5: a1 a2 b1"]);
}

#[test]
fn tied_rows_of_a_table_in_a_cell_go_to_the_next_page_whole() {
    let (pages, _) = pages_in(CompatMode::Word2013, |style| {
        let inner = vec![
            row([top(style, "m", 1), cell(style, "a", 2)]),
            row([on(style), cell(style, "b", 2)]),
        ];
        let outer = Cell::default().with_blocks([
            numbered(style, "x", 2),
            table(inner).into(),
            numbered(style, "y", 1),
        ]);
        after_text(style, 4, vec![row([outer])])
    });
    assert_eq!(
        columns(&pages),
        [
            ["0: T T T T x1 x2", ""],
            ["0: m1 | 4: y1", "0: a1 a2 b1 b2"]
        ]
    );
}

#[test]
fn the_rest_of_the_table_follows_tied_rows_that_were_cut() {
    let (pages, _) = pages_in(CompatMode::Word2013, |style| {
        let mut rows = six_rows(style, 1, |cell| cell);
        rows.truncate(3);
        rows.push(row([cell(style, "s", 1), cell(style, "t", 1)]));
        rows.push(row([top(style, "n", 1), cell(style, "u", 2)]));
        rows.push(row([on(style), cell(style, "v", 3)]));
        after_text(style, 2, rows)
    });
    assert_eq!(
        columns(&pages),
        [
            ["0: T T m1", "2: a1 a2 a3 b1 b2 b3"],
            ["3: s1 n1", "0: c1 c2 c3 t1 u1 u2 v1 v2"],
            ["", "0: v3"],
        ]
    );
}

#[test]
fn a_page_field_in_a_tied_row_of_a_later_page_is_reported() {
    // The band is laid out with the values of the page it starts on; the row with the field
    // is whole on page 2.
    let of = |above: usize| {
        pages_in(CompatMode::Word2013, |style| {
            let field = Inline::Field(Field::new(FieldKind::Page, style));
            let page = Paragraph::new(style)
                .with_props(spaced(0.0, 0.0))
                .with_inlines([field]);
            let rows = vec![
                row([top(style, "m", 1), cell(style, "a", 3)]),
                row([on(style), Cell::default().with_blocks([page.into()])]),
            ];
            after_text(style, above, rows)
        })
    };
    let (pages, report) = of(5);
    assert_eq!(column(&pages[1], 1), "0: 1");
    assert_eq!(
        report,
        [
            "a PAGE field in table rows a merged cell ties together shows the number of the page \
          the first of them starts on"
        ]
    );
    // On the page the band starts on it is right.
    let (_, report) = of(4);
    assert_eq!(report, [] as [&str; 0]);
}

#[test]
fn a_tied_row_of_more_cells_than_word_holds_is_not_cut_inside_and_reported() {
    let of = |cells: usize| {
        pages_in(CompatMode::Word2013, |style| {
            let wide = |first: Cell| {
                let mut row = vec![first];
                row.extend((2..cells).map(|_| cell(style, "w", 1)));
                row.push(cell(style, "b", 4));
                row
            };
            let table = table(vec![row(wide(top(style, "m", 1))), row(wide(on(style)))])
                .with_grid(vec![Pt(24.0); cells]);
            let mut blocks = before(style, 2);
            blocks.push(table.into());
            blocks
        })
    };
    let lines = |page: &Page| {
        let texts = page.items.iter().filter(|item| match item {
            DisplayItem::Glyphs(run) => run.clusters.first().is_some_and(|c| c.text == "b"),
            _ => false,
        });
        texts.count()
    };
    let (pages, report) = of(63);
    assert_eq!(pages.iter().map(lines).collect::<Vec<_>>(), [6, 2]);
    assert!(!report.iter().any(|m| m.contains("63 cells")), "{report:?}");
    let (pages, report) = of(64);
    assert_eq!(pages.iter().map(lines).collect::<Vec<_>>(), [4, 4]);
    assert!(report.iter().any(|m| m.contains("63 cells")), "{report:?}");
}

#[test]
fn a_long_band_and_a_long_merged_cell_cost_no_more_than_their_length() {
    // Twice the tied rows, or lines of the merged cell, take twice the work: a page looks at
    // the rows it takes and one more, and tries as many ends of the merged cell's text as
    // it takes lines.
    let work = |rows: usize, lines: usize| {
        tables::ROWS_TRIED.with(|tried| tried.set(0));
        tables::FIT_TRIES.with(|tries| tries.set(0));
        let document = document(CompatMode::Word2013, |style| {
            let rows = (0..rows).map(|at| {
                let merged = if at == 0 {
                    top(style, "m", lines)
                } else {
                    on(style)
                };
                row([merged, cell(style, "r", 1)])
            });
            vec![Section::new(setup()).with_blocks([Block::from(table(rows.collect()))])]
        });
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let laid = paginate(&document, &mut fonts, &mut Shaper::new(), 2000).expect("pages");
        assert_eq!(laid.pages.len(), rows.max(lines).div_ceil(8));
        (
            tables::ROWS_TRIED.with(std::cell::Cell::get),
            tables::FIT_TRIES.with(std::cell::Cell::get),
        )
    };
    for (rows, lines) in [(800, 1), (800, 800), (2, 800)] {
        let (tried, tries) = work(rows, lines);
        let length = rows.max(lines);
        assert!(
            tried <= 3 * length,
            "{rows} rows, {lines} lines: {tried} rows tried"
        );
        assert!(
            tries <= 6 * length,
            "{rows} rows, {lines} lines: {tries} ends tried"
        );
    }
}

/// Numbers below a limit, the same on every run.
fn random(mut state: u64) -> impl FnMut(u64) -> u64 {
    move |limit| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 16) % limit
    }
}

#[test]
fn random_rows_break_where_they_do_without_the_merge_beside_them() {
    // Rows of one to six lines, some with `w:cantSplit`, and in one table some referencing
    // footnotes, in another some of a least height, beside a merged cell of a line over all
    // of them, or beside a cell of a line each: every line of theirs and every line of the
    // notes is at the same place.
    let mut below = random(0x2545_f491_4f6c_dd1d);
    for case in 0..RANDOM_TABLES {
        let mode = MODES[below(2) as usize];
        let above = below(8) as usize;
        let header = below(4) == 0;
        let noted = below(2) == 0;
        let rows: Vec<_> = (0..2 + below(8))
            .map(|_| {
                let least = (!noted && below(4) == 0).then(|| 10.0 * below(12) as f64);
                let note = if noted { below(8) } else { 0 };
                (1 + below(6) as usize, note, below(5) == 0, least)
            })
            .collect();
        let places = |tied: bool| {
            let (mut document, style) = test_document(mode);
            let mut of_table = Vec::new();
            if header {
                of_table.push(row([cell(style, "h", 1), cell(style, "k", 1)]).with_header(true));
            }
            for (at, &(count, noted, keep, least)) in rows.iter().enumerate() {
                let Block::Paragraph(paragraph) = numbered(style, &format!("r{at}l"), count) else {
                    unreachable!()
                };
                let mut inlines = paragraph.inlines().to_vec();
                if (1..=3).contains(&noted) {
                    let note = note(&mut document, style, noted as usize);
                    inlines.push(Inline::note_reference(note, false, style));
                }
                let text = Cell::default()
                    .with_blocks([Block::Paragraph(paragraph.with_inlines(inlines))]);
                let first = match at {
                    0 if tied => top(style, "m", 1),
                    _ if tied => on(style),
                    _ => cell(style, "m", 1),
                };
                let height = least.map_or(RowHeight::Auto, |least| RowHeight::AtLeast(Pt(least)));
                let row = row([first, text]).with_cant_split(keep).with_height(height);
                of_table.push(row);
            }
            let blocks = after_text(style, above, of_table);
            document.add_section(Section::new(setup()).with_blocks(blocks));
            let (pages, _) = checked(&document);
            let texts = pages.iter().enumerate().flat_map(|(at, page)| {
                page.items.iter().filter_map(move |item| match item {
                    DisplayItem::Glyphs(run) => {
                        let text: String = run.clusters.iter().map(|c| c.text.as_str()).collect();
                        let y = (run.origin.y.0 * 1000.0).round() / 1000.0;
                        (!text.starts_with('m')).then_some((at, y, text))
                    }
                    _ => None,
                })
            });
            texts.collect::<Vec<_>>()
        };
        assert_eq!(
            places(true),
            places(false),
            "table {case}: {mode:?} {above} {rows:?}"
        );
    }
}

#[test]
fn every_line_of_random_tied_rows_is_on_one_page_and_in_order() {
    let mut below = random(0x9e37_79b9_7f4a_7c15);
    for case in 0..RANDOM_TABLES {
        let mode = MODES[below(2) as usize];
        let (mut document, style) = test_document(mode);
        let columns = 2 + below(2) as usize;
        let count = 2 + below(9) as usize;
        let mut names = Vec::new();
        let mut merging = vec![false; columns];
        let mut rows = Vec::new();
        for at in 0..count {
            let mut cells = Vec::new();
            for (column, merging) in merging.iter_mut().enumerate() {
                if at > 0 && *merging && below(4) > 0 {
                    cells.push(on(style));
                    continue;
                }
                *merging = column + 1 < columns && below(3) > 0;
                let name = format!("c{at}x{column}l");
                let lines = 1 + below(if *merging { 20 } else { 6 }) as usize;
                let Block::Paragraph(paragraph) = numbered(style, &name, lines) else {
                    unreachable!()
                };
                let mut inlines = paragraph.inlines().to_vec();
                if below(12) == 0 {
                    let note = note(&mut document, style, 1 + below(4) as usize);
                    inlines.push(Inline::text("=", style));
                    inlines.push(Inline::note_reference(note, false, style));
                }
                let paragraph = paragraph.with_inlines(inlines);
                let widow = below(2) == 0;
                let paragraph = paragraph
                    .with_props(spaced(0.0, below(2) as f64 * 5.0).with_widow_control(widow));
                let align = [
                    CellVerticalAlign::Top,
                    CellVerticalAlign::Center,
                    CellVerticalAlign::Bottom,
                ][below(3) as usize];
                let mut cell = Cell::default()
                    .with_blocks([Block::Paragraph(paragraph)])
                    .with_vertical_align(align);
                if *merging {
                    cell = cell.with_vertical_merge(VerticalMerge::Restart);
                }
                names.push((name, lines));
                cells.push(cell);
            }
            let mut row = row(cells)
                .with_cant_split(below(5) == 0)
                .with_header(at == 0 && below(4) == 0);
            if below(4) == 0 {
                row = row.with_height(RowHeight::AtLeast(Pt(10.0 * below(12) as f64)));
            }
            rows.push(row);
        }
        let header = rows[0].header();
        let above = below(8) as usize;
        let blocks = after_text(style, above, rows);
        document.add_section(Section::new(setup()).with_blocks(blocks));
        let (pages, _) = checked(&document);
        let texts: Vec<String> = pages
            .iter()
            .flat_map(|page| &page.items)
            .filter_map(|item| match item {
                DisplayItem::Glyphs(run) => {
                    Some(run.clusters.iter().map(|c| c.text.as_str()).collect())
                }
                _ => None,
            })
            .collect();
        // No row is taller than a page or kept from being cut on one of its own.
        let lowest = pages
            .iter()
            .flat_map(|page| &page.items)
            .map(|item| match item {
                DisplayItem::Glyphs(run) => run.origin.y.0,
                _ => 0.0,
            });
        let lowest = lowest.fold(0.0, f64::max);
        assert!(lowest <= 176.0 + 1e-6, "table {case}: a line at {lowest}");
        for (name, lines) in names {
            if header && name.starts_with("c0x") {
                continue;
            }
            let found: Vec<usize> = texts
                .iter()
                .filter_map(|text| text.strip_prefix(&name)?.split('=').next()?.parse().ok())
                .collect();
            let wanted: Vec<usize> = (1..=lines).collect();
            assert_eq!(found, wanted, "table {case}, {name}");
        }
    }
}
