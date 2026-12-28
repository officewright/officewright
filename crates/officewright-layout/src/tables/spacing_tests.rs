//! Tables with spacing between their cells (`tables::spacing`): cells of exact lines of 20 pt
//! of the test font at 10 pt, whose baseline is 16 pt below the top of its line and whose `A`
//! is 6 pt wide, with the margins of 5.4 pt that cells have at their sides by default. A
//! spacing of 3 pt makes gaps of 6 pt.

use officewright_core::Pt;

use super::tests::{cell, document, fixed_props, glyphs, laid, lines, row};
use super::{Drawn, MAX_COLUMN};
use crate::ir::{
    Block, Cell, CellMargins, CompatMode, PreferredWidth, Row, RowHeight, RunStyleId, Table,
    TableAlignment, TableProps, VerticalMerge,
};

/// Where a cell's text starts from the left edge of its box.
const MARGIN: f64 = 5.4;

/// The baseline of a line from its top.
const BASELINE: f64 = 16.0;

/// The properties of a table of fixed layout with spacing of `value` points.
fn spaced(value: f64) -> TableProps {
    fixed_props().with_cell_spacing(Pt(value))
}

/// A cell of one line of `text`.
fn one(style: RunStyleId, text: &str) -> Cell {
    cell(vec![lines(style, 1, text)])
}

/// A table of `rows` in a grid of columns `grid` wide.
fn table(grid: &[f64], props: TableProps, rows: Vec<Row>) -> Table {
    Table::default()
        .with_grid(grid.iter().map(|&width| Pt(width)))
        .with_props(props)
        .with_rows(rows)
}

/// Where each text of the bands `drawn`, one under the other, has the left edge of its cell's
/// box and the top of its line.
fn texts(drawn: &[Drawn]) -> Vec<(String, f64, f64)> {
    let mut top = 0.0;
    let mut texts = Vec::new();
    for band in drawn {
        for (x, y, text) in glyphs(band) {
            texts.push((text, round(x - MARGIN), round(top + y - BASELINE)));
        }
        top += band.height.0;
    }
    texts
}

/// `value` without what sums of positions lose.
fn round(value: f64) -> f64 {
    (value * 1e6).round() / 1e6
}

/// The heights of the bands `drawn`.
fn heights(drawn: &[Drawn]) -> Vec<f64> {
    drawn.iter().map(|band| round(band.height.0)).collect()
}

/// `(text, x, y)` with an owned text.
fn at(text: &str, x: f64, y: f64) -> (String, f64, f64) {
    (text.to_owned(), x, y)
}

#[test]
fn the_gap_between_cells_is_twice_the_value_and_comes_out_of_the_cells() {
    // Two rows of three columns of 100 pt. The columns keep their widths; a gap of 6 pt is
    // between two cells, half of it from each, and between a cell and the table's edge, all of
    // it from the cell. So it is down: above each row, and below the last.
    let (document, style) = document(CompatMode::Word2013);
    let rows = |last: &str| {
        row(vec![
            one(style, "A"),
            one(style, "B"),
            // A line that needs all the room a cell of 91 pt leaves between its margins, 80.2
            // pt: 13 letters of 6 pt, not 14.
            cell(vec![lines(style, 1, last)]),
        ])
    };
    let spaced_table = table(
        &[100.0; 3],
        spaced(3.0),
        vec![rows(&"A".repeat(13)), rows("C")],
    );
    let (grid, drawn) = laid(&document, &spaced_table, (400.0, &[]));
    assert_eq!(grid, [0.0, 100.0, 200.0, 300.0]);
    assert_eq!(
        texts(&drawn),
        [
            at("A", 6.0, 6.0),
            at("B", 103.0, 6.0),
            at(&"A".repeat(13), 203.0, 6.0),
            at("A", 6.0, 32.0),
            at("B", 103.0, 32.0),
            at("C", 203.0, 32.0),
        ]
    );
    assert_eq!(heights(&drawn), [26.0, 32.0]);
    // One letter more does not fit.
    let wider = table(&[100.0; 3], spaced(3.0), vec![rows(&"A".repeat(14))]);
    let (_, drawn) = laid(&document, &wider, (400.0, &[]));
    assert_eq!(heights(&drawn), [6.0 + 40.0 + 6.0]);
}

#[test]
fn a_merged_cell_covers_the_gaps_between_the_cells_it_joins() {
    // A cell over two columns, with 177.2 pt between its margins, the gap between the columns
    // in them, without which 171.2 pt were left: 29 letters are 174 pt. Below it a cell over two
    // rows with three lines, 60 pt: its rows are a line high each, with the gap of 6 pt between
    // them 46 pt together, so the last is 14 pt taller.
    let (document, style) = document(CompatMode::Word2013);
    let letters = "A".repeat(29);
    let table = table(
        &[100.0; 2],
        spaced(3.0),
        vec![
            row(vec![one(style, &letters).with_grid_span(2)]),
            row(vec![
                cell(vec![lines(style, 3, "B")]).with_vertical_merge(VerticalMerge::Restart),
                one(style, "C"),
            ]),
            row(vec![
                Cell::default().with_vertical_merge(VerticalMerge::Continue),
                one(style, "D"),
            ]),
            row(vec![one(style, "E"), one(style, "F")]),
        ],
    );
    let (_, drawn) = laid(&document, &table, (400.0, &[]));
    assert_eq!(
        heights(&drawn),
        [6.0 + 20.0, 6.0 + 20.0 + 6.0 + 34.0, 6.0 + 20.0 + 6.0]
    );
    let below = texts(&drawn[1..]);
    assert_eq!(
        below,
        [
            at("B", 6.0, 6.0),
            at("B", 6.0, 26.0),
            at("B", 6.0, 46.0),
            at("C", 103.0, 6.0),
            at("D", 103.0, 32.0),
            at("E", 6.0, 72.0),
            at("F", 103.0, 72.0),
        ]
    );
}

#[test]
fn a_row_of_exact_height_holds_its_gap_and_one_of_least_height_has_it_besides() {
    // Rows of exactly and of at least 40 pt with a line each, then one of a line.
    let (document, style) = document(CompatMode::Word2013);
    for (height, below) in [
        (RowHeight::Exact(Pt(40.0)), 40.0),
        (RowHeight::AtLeast(Pt(40.0)), 46.0),
        (RowHeight::Auto, 26.0),
    ] {
        let table = table(
            &[100.0],
            spaced(3.0),
            vec![
                row(vec![one(style, "A")]).with_height(height),
                row(vec![one(style, "B")]),
            ],
        );
        let (_, drawn) = laid(&document, &table, (400.0, &[]));
        assert_eq!(
            texts(&drawn),
            [at("A", 6.0, 6.0), at("B", 6.0, below + 6.0)],
            "{height:?}"
        );
        assert_eq!(heights(&drawn), [below, 32.0], "{height:?}");
    }
}

#[test]
fn columns_fitted_to_their_cells_have_the_gaps_beside_the_width_of_each() {
    // Word's own numbers in LibreOffice's test document `all_gaps_word` (spacing of 1 pt): cells
    // of 49.55 and 49.6 pt in columns 3 pt wider at the table's edges and 2 pt wider inside; so
    // the cells here, of 50 pt, with a spacing of 3 pt. A cell over two columns of 109 pt has the
    // gap between them in its width.
    let (document, style) = document(CompatMode::Word2013);
    let wide = |width: f64| one(style, "A").with_width(PreferredWidth::Points(Pt(width)));
    let props = TableProps::default().with_cell_spacing(Pt(3.0));
    let cells = |widths: &[f64]| row(widths.iter().map(|&width| wide(width)).collect());
    let one_each = table(&[10.0; 3], props.clone(), vec![cells(&[50.0; 3])]);
    let (grid, _) = laid(&document, &one_each, (400.0, &[]));
    assert_eq!(grid, [0.0, 59.0, 115.0, 174.0]);
    let over_two = table(
        &[10.0; 3],
        props.clone(),
        vec![row(vec![wide(109.0).with_grid_span(2), wide(50.0)])],
    );
    let (grid, _) = laid(&document, &over_two, (400.0, &[]));
    assert_eq!([grid[2], grid[3]].map(round), [118.0, 177.0]);
    // What the text of a cell without a width needs: 5 letters, the margins and the gaps.
    let text = table(&[10.0], props, vec![row(vec![one(style, "AAAAA")])]);
    let (grid, _) = laid(&document, &text, (400.0, &[]));
    assert_eq!(round(grid[1]), round(30.0 + 2.0 * MARGIN + 12.0));
}

#[test]
fn a_table_as_wide_as_its_column_is_wider_by_its_gaps_before_word_2013() {
    // Word wrote the columns of tables 100 % wide in the modes of Word 2007 and 2010 as wide
    // as the text of the page, the margins of the first and the last cell and four times the
    // spacing (Apache POI's `bug57031`, LibreOffice's `TCTagMisMatch` and `tdf106724`, less their
    // borders): the text of the first cell lines up with the paragraphs. From Word 2013 on the
    // table is as wide as the text, and so is one nested in a cell in every mode.
    let props = TableProps::default()
        .with_cell_spacing(Pt(3.0))
        .with_width(PreferredWidth::Percent(100.0));
    let edges = |mode, props: &TableProps| {
        let (document, style) = document(mode);
        let table = table(
            &[100.0; 2],
            props.clone(),
            vec![row(vec![one(style, "A"), one(style, "B")])],
        );
        let (grid, drawn) = laid(&document, &table, (400.0, &[]));
        (round(grid[0]), round(grid[2]), texts(&drawn)[0].1)
    };
    let reach = MARGIN + 6.0;
    assert_eq!(
        edges(CompatMode::Word2010, &props),
        (round(-reach), round(400.0 + reach), -MARGIN)
    );
    assert_eq!(edges(CompatMode::Word2013, &props), (0.0, 400.0, 6.0));
    // A centred table is not pulled out in any mode.
    let centred = props
        .with_alignment(TableAlignment::Center)
        .with_width(PreferredWidth::Points(Pt(300.0)));
    for mode in [CompatMode::Word2010, CompatMode::Word2013] {
        assert_eq!(edges(mode, &centred), (50.0, 350.0, 56.0), "{mode:?}");
    }
}

#[test]
fn a_table_nested_in_a_spaced_cell_is_measured_with_its_gaps() {
    // A table of one column of 50 pt in a cell whose width its content decides: the outer
    // column is the inner table, the cell's margins and its gaps.
    let (document, style) = document(CompatMode::Word2013);
    let inner = table(&[50.0], spaced(3.0), vec![row(vec![one(style, "A")])]);
    let blocks: Vec<Block> = vec![inner.into(), lines(style, 1, "B")];
    let outer = table(
        &[10.0],
        TableProps::default().with_cell_spacing(Pt(3.0)),
        vec![row(vec![cell(blocks)])],
    );
    let (grid, drawn) = laid(&document, &outer, (400.0, &[]));
    assert_eq!(round(grid[1]), round(50.0 + 2.0 * MARGIN + 12.0));
    // The outer gap, the inner gap and the line, the inner gap, the line below, the outer gap.
    assert_eq!(heights(&drawn), [6.0 + 6.0 + 20.0 + 6.0 + 20.0 + 6.0]);
    assert_eq!(
        texts(&drawn),
        [at("A", round(6.0 + MARGIN + 6.0), 12.0), at("B", 6.0, 38.0)]
    );
}

#[test]
fn a_gap_wider_than_the_columns_leaves_cells_no_width() {
    // Columns of 10, 0 and 2000 pt and a spacing up to the largest, with cells past the grid:
    // every text starts between the grid lines of its cell, and heights are finite.
    let (document, style) = document(CompatMode::Word2010);
    let none = CellMargins::default().with_start(Pt(0.0)).with_end(Pt(0.0));
    for value in [4.9, 5.1, 100.0, 1e9] {
        let cells = || {
            (0..5)
                .map(|_| one(style, "A").with_margins(Some(none)))
                .collect()
        };
        let table = table(
            &[10.0, 0.0, 10.0, 2000.0],
            spaced(value),
            vec![row(cells()), row(cells()).with_grid_before(2)],
        );
        let (grid, drawn) = laid(&document, &table, (400.0, &[]));
        assert_eq!(round(grid[4] - grid[3]), MAX_COLUMN);
        for band in &drawn {
            assert!(band.height.0.is_finite() && band.height.0 > 0.0);
            for (x, _, _) in glyphs(band) {
                assert!((grid[0]..=grid[4]).contains(&x), "{value}: {x} in {grid:?}");
            }
        }
    }
}

#[test]
fn a_piece_of_a_cut_row_keeps_the_gap_below_it() {
    // A row of ten lines, cut in a room of 76 pt: the gap above it, three lines and the gap
    // below them, 72 pt; in 71 pt two lines fit. The next piece has the gap above it again.
    let (document, style) = document(CompatMode::Word2010);
    let table = table(
        &[100.0],
        spaced(3.0),
        vec![
            row(vec![cell(vec![lines(style, 10, "A")])]),
            row(vec![one(style, "B")]),
        ],
    );
    let pieces = super::tests::pieces(&document, &table, 0, &[76.0, 71.0, 1000.0]);
    assert_eq!(heights(&pieces), [72.0, 52.0, 6.0 + 100.0]);
    for piece in &pieces {
        assert_eq!(texts(std::slice::from_ref(piece))[0], at("A", -MARGIN, 6.0));
    }
}
