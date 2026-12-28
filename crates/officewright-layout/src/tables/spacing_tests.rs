//! Tables with spacing between their cells (`tables::spacing`): cells of exact lines of 20 pt
//! of the test font at 10 pt, whose baseline is 16 pt below the top of its line and whose `A`
//! is 6 pt wide, with the margins of 5.4 pt that cells have at their sides by default. A
//! spacing of 3 pt makes gaps of 6 pt.

use officewright_core::{Color, PageSize, Pt};

use super::tests::{
    SIMPLIFIED, borders, boxed, cell, document, drawn_lines, fixed_props, glyphs, laid, lines, row,
    rule_in, rule_of, side, squares,
};
use super::{Drawn, MAX_COLUMN, report_unsupported};
use crate::display::DisplayItem;
use crate::fonts::Fonts;
use crate::ir::{
    AnchorHorizontalAlign, Block, BorderSide, BorderStyle, Cell, CellBorders, CellMargins,
    ColorValue, CompatMode, Document, ImageData, ImageFormat, Inline, InlineObject, Insets,
    LineRoomWidth, Margins, ObjectContent, PageSetup, Paragraph, Picture, PreferredWidth, Row,
    RowHeight, RunStyleId, Section, Shading, Size, Table, TableAlignment, TableBorders,
    TableLayout, TableProps, VerticalMerge,
};
use crate::pages::paginate;
use crate::report::Location;
use crate::shape::Shaper;
use crate::testing::{book, minimal};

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
fn a_column_is_as_wide_as_a_picture_with_its_margins_and_the_gaps() {
    // A table of LibreOffice's test document `floattable-del-empty`, which Word saved: a picture
    // of 68.65 pt that reaches 1.5 and 0.35 pt past its frame, with cell margins and a spacing
    // of 0.75 pt, in a column Word made 75 pt wide.
    let (mut document, style) = document(CompatMode::Word2010);
    let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
    let picture = Inline::Object(
        InlineObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(68.65), Pt(103.8)),
        )
        .with_effect_extent(Insets::default().with_left(Pt(1.5)).with_right(Pt(0.35))),
    );
    let margins = CellMargins::default()
        .with_start(Pt(0.75))
        .with_end(Pt(0.75));
    let held = Paragraph::new(style).with_inlines([picture]);
    let table = table(
        &[69.0],
        TableProps::default().with_cell_spacing(Pt(0.75)),
        vec![row(vec![
            cell(vec![held.into()]).with_margins(Some(margins)),
        ])],
    );
    let (grid, _) = laid(&document, &table, (400.0, &[]));
    assert_eq!(round(grid[1] - grid[0]), 75.0);
}

#[test]
fn a_table_as_wide_as_its_column_is_wider_by_its_gaps_before_word_2013() {
    // Word wrote the columns of tables 100 % wide in the modes of Word 2007 and 2010 as wide
    // as the text of the page, the margins of the first and the last cell and four times the
    // spacing (Apache POI's `bug57031`, less its borders, and LibreOffice's `tdf106724`, which
    // has none): the text of the first cell lines up with the paragraphs. From Word 2013 on the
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

/// What the bands `drawn` draw one under the other, a character for each square of 1 pt: `#` for
/// a border, `:` for shading and `.` for nothing; a line of squares as often as it is there one
/// after the other.
fn picture(drawn: &[Drawn]) -> Vec<(usize, String)> {
    let mut picture: Vec<(usize, String)> = Vec::new();
    for line in squares(&drawn.iter().collect::<Vec<_>>(), 1.0) {
        let line: String = line.into_iter().collect();
        match picture.last_mut() {
            Some((count, last)) if *last == line => *count += 1,
            _ => picture.push((1, line)),
        }
    }
    picture
}

/// A picture to compare with [`picture`].
fn drawing(lines: &[(usize, &str)]) -> Vec<(usize, String)> {
    lines
        .iter()
        .map(|&(count, line)| (count, line.to_owned()))
        .collect()
}

/// A cell of one line of `text` with no margins at its sides.
fn bare(style: RunStyleId, text: &str) -> Cell {
    let margins = CellMargins::default().with_start(Pt(0.0)).with_end(Pt(0.0));
    one(style, text).with_margins(Some(margins))
}

/// Shading of a grey `level`.
fn grey(level: u8) -> Option<Shading> {
    Some(Shading::default().with_fill(ColorValue::Rgb(Color::rgb(level, level, level))))
}

#[test]
fn every_cell_has_a_frame_and_the_table_an_outline_round_them_all() {
    // Borders of 1 pt round the table and between its cells, and a spacing of 1 pt: the outline
    // in the grid's edges, the gaps of 2 pt, and the frames inside the boxes, those at the
    // table's edges too; one cell is shaded, up to its frame.
    let (document, style) = document(CompatMode::Word2013);
    let cells = |shading| {
        row(vec![
            bare(style, "A").with_shading(shading),
            bare(style, "B"),
        ])
    };
    let table = table(
        &[20.0; 2],
        spaced(1.0).with_borders(borders(1.0)),
        vec![cells(None), cells(grey(9))],
    );
    let (grid, drawn) = laid(&document, &table, (400.0, &[]));
    assert_eq!(grid, [0.0, 20.0, 40.0]);
    // The lines are 20 pt high, with 1 pt of the frame above and below them.
    assert_eq!(heights(&drawn), [1.0 + 2.0 + 22.0, 2.0 + 22.0 + 2.0 + 1.0]);
    assert_eq!(
        picture(&drawn),
        drawing(&[
            (1, "########################################"),
            (2, "#......................................#"),
            (1, "#..################..################..#"),
            (20, "#..#..............#..#..............#..#"),
            (1, "#..################..################..#"),
            (2, "#......................................#"),
            (1, "#..################..################..#"),
            (20, "#..#::::::::::::::#..#..............#..#"),
            (1, "#..################..################..#"),
            (2, "#......................................#"),
            (1, "########################################"),
        ])
    );
}

#[test]
fn double_borders_have_closed_corners_and_the_table_s_shading_only_the_gaps() {
    // Double borders of 1 pt, 3 pt wide, but single ones beside the cells, save at the start of
    // the second; the table is shaded, and so is that cell: the gaps up to the inner stroke of the outline, the cell from
    // the inner strokes of its frame on. The other cell has no shading.
    let (document, style) = document(CompatMode::Word2013);
    let double = side(BorderStyle::Double, 1.0);
    let borders = TableBorders::default()
        .with_top(double)
        .with_start(double)
        .with_bottom(double)
        .with_end(double)
        .with_inside_horizontal(double)
        .with_inside_vertical(side(BorderStyle::Single, 1.0));
    let table = table(
        &[24.0; 2],
        spaced(1.0).with_borders(borders).with_shading(grey(9)),
        vec![row(vec![
            bare(style, "A"),
            bare(style, "B")
                .with_borders(CellBorders::default().with_start(double))
                .with_shading(grey(3)),
        ])],
    );
    let (_, drawn) = laid(&document, &table, (400.0, &[]));
    assert_eq!(
        picture(&drawn),
        drawing(&[
            (1, "################################################"),
            (1, "#..............................................#"),
            (1, "#.############################################.#"),
            (2, "#.#::::::::::::::::::::::::::::::::::::::::::#.#"),
            (1, "#.#::##################::##################::#.#"),
            (1, "#.#::#................#::#................#::#.#"),
            (1, "#.#::##################::#.################::#.#"),
            (20, "#.#::#................#::#.#::::::::::::::#::#.#"),
            (1, "#.#::##################::#.################::#.#"),
            (1, "#.#::#................#::#................#::#.#"),
            (1, "#.#::##################::##################::#.#"),
            (2, "#.#::::::::::::::::::::::::::::::::::::::::::#.#"),
            (1, "#.############################################.#"),
            (1, "#..............................................#"),
            (1, "################################################"),
        ])
    );
}

#[test]
fn the_outline_goes_round_rows_that_start_and_end_elsewhere() {
    // Rows over the second column, over all three, over the last two, then over the first alone
    // and over the last alone, which have no column in common.
    let (document, style) = document(CompatMode::Word2013);
    let cells = |count: usize| row((0..count).map(|_| bare(style, "A")).collect());
    let table = table(
        &[10.0, 16.0, 10.0],
        spaced(1.0).with_borders(borders(1.0)).with_shading(grey(9)),
        vec![
            cells(1).with_grid_before(1),
            cells(3),
            cells(2).with_grid_before(1),
            cells(1),
            cells(1).with_grid_before(2),
        ],
    );
    let (_, drawn) = laid(&document, &table, (400.0, &[]));
    assert_eq!(
        picture(&drawn),
        drawing(&[
            (1, "..........################"),
            (2, "..........#::::::::::::::#"),
            (1, "..........#::##########::#"),
            (20, "..........#::#........#::#"),
            (1, "###########::##########::###########"),
            (2, "#::::::::::::::::::::::::::::::::::#"),
            (1, "#::######::##############::######::#"),
            (20, "#::#....#::#............#::#....#::#"),
            (1, "#::######::##############::######::#"),
            (2, "#::::::::::::::::::::::::::::::::::#"),
            (1, "###########::############::######::#"),
            (20, "..........#::#..........#::#....#::#"),
            (1, "###########::############::######::#"),
            (2, "#::::::::##::::::::::::::::::::::::#"),
            (1, "#::####::###########################"),
            (20, "#::#..#::#"),
            (1, "#::####::#................##########"),
            (2, "#::::::::#................#::::::::#"),
            (1, "##########................#::####::#"),
            (20, "..........................#::#..#::#"),
            (1, "..........................#::####::#"),
            (2, "..........................#::::::::#"),
            (1, "..........................##########"),
        ])
    );
}

#[test]
fn rows_a_merged_cell_ties_have_their_gaps_shaded_up_to_its_box() {
    // A row over all three columns and one over the second alone, which a merged cell fills, then
    // the two the other way round. The gap between them is shaded on both sides of the box, as
    // wide as the wider row, and none of the box is, whose sides are those of its first cell.
    let (document, style) = document(CompatMode::Word2013);
    let picture_of = |wide_first: bool| {
        let merged = |first: bool| {
            bare(style, "A").with_vertical_merge(if first {
                VerticalMerge::Restart
            } else {
                VerticalMerge::Continue
            })
        };
        let wide = row(vec![bare(style, "A"), merged(wide_first), bare(style, "A")]);
        let narrow = row(vec![merged(!wide_first)]).with_grid_before(1);
        let rows = if wide_first {
            vec![wide, narrow]
        } else {
            vec![narrow, wide]
        };
        let props = spaced(1.0).with_borders(borders(1.0)).with_shading(grey(9));
        let table = table(&[10.0, 12.0, 10.0], props, rows);
        picture(&laid(&document, &table, (400.0, &[])).1)
    };
    assert_eq!(
        picture_of(true),
        drawing(&[
            (1, "################################"),
            (2, "#::::::::::::::::::::::::::::::#"),
            (1, "#::######::##########::######::#"),
            (20, "#::#....#::#........#::#....#::#"),
            (1, "#::######::#........#::######::#"),
            (2, "#::::::::::#........#::::::::::#"),
            (1, "############........############"),
            (18, "..........##........##"),
            (1, "..........############"),
            (2, "..........#::::::::::#"),
            (1, "..........############"),
        ])
    );
    assert_eq!(
        picture_of(false),
        drawing(&[
            (1, "..........############"),
            (2, "..........#::::::::::#"),
            (1, "..........#::######::#"),
            (19, "..........#::#....#::#"),
            (1, "###########::#....#::###########"),
            (2, "#::::::::::::#....#::::::::::::#"),
            (1, "#::######::::#....#::::######::#"),
            (20, "#::#....#::::#....#::::#....#::#"),
            (1, "#::######::::######::::######::#"),
            (2, "#::::::::::::::::::::::::::::::#"),
            (1, "################################"),
        ])
    );
}

#[test]
fn a_merged_cell_has_one_frame_over_the_gaps_it_covers() {
    // A cell over two rows, whose last one gives the frame its bottom border, 2 pt thick, but
    // not its other sides, nor its row the room of a top border; and one over two columns. The
    // table's shading is not in the gaps they cover.
    let (document, style) = document(CompatMode::Word2013);
    let thick = boxed(side(BorderStyle::Single, 2.0)).with_top(side(BorderStyle::Single, 3.0));
    let table = table(
        &[16.0; 2],
        spaced(1.0).with_borders(borders(1.0)).with_shading(grey(9)),
        vec![
            row(vec![
                bare(style, "A").with_vertical_merge(VerticalMerge::Restart),
                bare(style, "B"),
            ]),
            row(vec![
                bare(style, "")
                    .with_vertical_merge(VerticalMerge::Continue)
                    .with_borders(thick),
                bare(style, "C"),
            ]),
            row(vec![bare(style, "D").with_grid_span(2)]),
        ],
    );
    let (_, drawn) = laid(&document, &table, (400.0, &[]));
    assert_eq!(
        picture(&drawn),
        drawing(&[
            (1, "################################"),
            (2, "#::::::::::::::::::::::::::::::#"),
            (1, "#::############::############::#"),
            (20, "#::#..........#::#..........#::#"),
            (1, "#::#..........#::############::#"),
            (2, "#::#..........#::::::::::::::::#"),
            (1, "#::#..........#::############::#"),
            (19, "#::#..........#::#..........#::#"),
            (1, "#::############::#..........#::#"),
            (1, "#::############::############::#"),
            (2, "#::::::::::::::::::::::::::::::#"),
            (1, "#::##########################::#"),
            (20, "#::#........................#::#"),
            (1, "#::##########################::#"),
            (2, "#::::::::::::::::::::::::::::::#"),
            (1, "################################"),
        ])
    );
}

#[test]
fn neighbours_keep_their_own_borders_and_none_of_theirs_gives_way() {
    // Between two cells that share their border the heavier is drawn, and none where one of them
    // says `nil`. Apart, each draws its own: 3 pt beside 1 pt; and one with a side `nil` has none
    // there while the others keep theirs, the outline included.
    let (document, style) = document(CompatMode::Word2013);
    let borders_of = |start, end| CellBorders::default().with_start(start).with_end(end);
    let heavy = side(BorderStyle::Single, 3.0);
    let table = table(
        &[16.0; 3],
        spaced(1.0).with_borders(borders(1.0)),
        vec![row(vec![
            bare(style, "A").with_borders(borders_of(BorderSide::Nil, heavy)),
            bare(style, "B").with_borders(borders_of(BorderSide::Inherit, BorderSide::Nil)),
            bare(style, "C").with_borders(borders_of(BorderSide::Inherit, BorderSide::None)),
        ])],
    );
    let (_, drawn) = laid(&document, &table, (400.0, &[]));
    assert_eq!(
        picture(&drawn)[3],
        (
            20,
            "#...........###..#...............#.............#".to_owned()
        )
    );
}

#[test]
fn a_cell_at_the_table_s_edge_has_the_borders_between_cells_there_too() {
    // The table's outer borders alone make no frame, and those between cells alone make a whole
    // one, round the only cell of a table; one of no width is none.
    let (document, style) = document(CompatMode::Word2013);
    let line = |width| side(BorderStyle::Single, width);
    let drawn = |borders| {
        let table = table(
            &[20.0],
            spaced(1.0).with_borders(borders),
            vec![row(vec![bare(style, "A")])],
        );
        laid(&document, &table, (400.0, &[])).1
    };
    let outer = TableBorders::default()
        .with_top(line(2.0))
        .with_start(line(2.0))
        .with_bottom(line(2.0))
        .with_end(line(2.0));
    assert_eq!(
        picture(&drawn(outer)),
        drawing(&[
            (2, "####################"),
            (24, "##................##"),
            (2, "####################"),
        ])
    );
    let inside = |across| {
        TableBorders::default()
            .with_inside_horizontal(line(across))
            .with_inside_vertical(line(1.0))
    };
    let framed = drawn(inside(1.0));
    assert_eq!(heights(&framed), [2.0 + 22.0 + 2.0]);
    let round_the_box = [
        (2.0, 2.5, 18.0, 2.5, 1.0),
        (2.5, 2.0, 2.5, 24.0, 1.0),
        (17.5, 2.0, 17.5, 24.0, 1.0),
        (2.0, 23.5, 18.0, 23.5, 1.0),
    ];
    assert_eq!(drawn_lines(&framed[0]), round_the_box);
    let beside = drawn(inside(0.0));
    assert_eq!(heights(&beside), [2.0 + 20.0 + 2.0]);
    assert_eq!(
        drawn_lines(&beside[0]),
        [(2.5, 2.0, 2.5, 22.0, 1.0), (17.5, 2.0, 17.5, 22.0, 1.0)]
    );
}

#[test]
fn text_stands_between_the_borders_of_its_row_s_boxes_and_at_its_margin_from_their_sides() {
    // Top borders of 1 and 4 pt in a row, with a top margin of 5 pt in one cell: the text of both
    // starts 4 + 5 pt below the gap. Side borders take nothing from it, nor add to the columns.
    // The box of the first cell has a bottom border of 2 pt.
    let (document, style) = document(CompatMode::Word2013);
    let line = |width| side(BorderStyle::Single, width);
    let margins = CellMargins::default().with_top(Pt(5.0));
    let cells = |height| {
        row(vec![
            one(style, "A")
                .with_margins(Some(margins))
                .with_borders(boxed(line(1.0)).with_bottom(line(2.0))),
            one(style, "B").with_borders(boxed(BorderSide::None).with_top(line(4.0))),
        ])
        .with_height(height)
    };
    let table = |height| {
        table(
            &[100.0; 2],
            spaced(3.0).with_borders(TableBorders::default().with_top(line(1.5))),
            vec![cells(height)],
        )
    };
    for (height, tall) in [
        (RowHeight::Auto, 4.0 + 5.0 + 20.0 + 2.0),
        // The least height has the margins and the borders besides.
        (RowHeight::AtLeast(Pt(40.0)), 4.0 + 5.0 + 40.0 + 2.0),
        // An exact one has the outline, the gap and the borders in it.
        (RowHeight::Exact(Pt(60.0)), 60.0 - 7.5),
    ] {
        let (_, drawn) = laid(&document, &table(height), (400.0, &[]));
        assert_eq!(
            texts(&drawn),
            [at("A", 6.0, 16.5), at("B", 103.0, 16.5)],
            "{height:?}"
        );
        assert_eq!(heights(&drawn), [7.5 + tall + 6.0], "{height:?}");
    }
}

#[test]
fn a_merged_cell_s_text_ends_on_the_border_of_its_box() {
    // A merge of three lines over two rows of one, its box with borders of 2 pt and a bottom
    // margin of 9 pt, which its text runs over: it needs its top border, 60 pt and its bottom one.
    // The boxes beside it have no borders.
    let (document, style) = document(CompatMode::Word2013);
    let margins = CellMargins::default().with_bottom(Pt(9.0));
    let framed = boxed(side(BorderStyle::Single, 2.0));
    let table = table(
        &[100.0; 2],
        spaced(3.0),
        vec![
            row(vec![
                cell(vec![lines(style, 3, "A")])
                    .with_margins(Some(margins))
                    .with_borders(framed)
                    .with_vertical_merge(VerticalMerge::Restart),
                one(style, "B"),
            ]),
            row(vec![
                Cell::default()
                    .with_borders(framed)
                    .with_vertical_merge(VerticalMerge::Continue),
                one(style, "C"),
            ]),
        ],
    );
    let (_, drawn) = laid(&document, &table, (400.0, &[]));
    assert_eq!(heights(&drawn), [6.0 + 2.0 + 60.0 + 2.0 + 6.0]);
}

#[test]
fn a_merged_cell_s_text_is_cut_at_the_border_of_its_box() {
    // Five lines in a merge of two rows of an exact height of 20 pt, the gaps above them in it:
    // the box is 34 pt high, and its bottom border 2 pt of that.
    let (document, style) = document(CompatMode::Word2013);
    let merged = |merge| {
        row(vec![
            cell(vec![lines(style, 5, "A")])
                .with_borders(boxed(side(BorderStyle::Single, 2.0)))
                .with_vertical_merge(merge),
        ])
        .with_height(RowHeight::Exact(Pt(20.0)))
    };
    let table = table(
        &[100.0],
        spaced(3.0),
        vec![
            merged(VerticalMerge::Restart),
            merged(VerticalMerge::Continue),
        ],
    );
    let (_, drawn) = laid(&document, &table, (400.0, &[]));
    assert_eq!(heights(&drawn), [40.0 + 6.0]);
    let clips: Vec<(f64, f64)> = drawn[0]
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::PushClip { at, height, .. } => Some((at.y.0, height.0)),
            _ => None,
        })
        .collect();
    assert_eq!(clips, [(6.0, 34.0 - 2.0)]);
}

#[test]
fn a_row_of_least_height_has_no_room_for_the_bottom_border_of_a_merge_it_starts() {
    let (document, style) = document(CompatMode::Word2013);
    let merged = |merge| {
        one(style, "A")
            .with_borders(CellBorders::default().with_bottom(side(BorderStyle::Single, 6.0)))
            .with_vertical_merge(merge)
    };
    let table = table(
        &[100.0; 2],
        spaced(3.0),
        vec![
            row(vec![merged(VerticalMerge::Restart), one(style, "B")])
                .with_height(RowHeight::AtLeast(Pt(40.0))),
            row(vec![merged(VerticalMerge::Continue), one(style, "C")]),
        ],
    );
    let (_, drawn) = laid(&document, &table, (400.0, &[]));
    assert_eq!(heights(&drawn), [6.0 + 40.0 + 6.0 + 20.0 + 6.0]);
}

#[test]
fn a_row_of_merged_cells_alone_is_a_line_and_the_top_border_of_their_boxes_high() {
    // The bottom border of the box is in the merge's last row.
    let (document, style) = document(CompatMode::Word2013);
    let framed = boxed(side(BorderStyle::Single, 2.0));
    let merged = |merge| {
        row(vec![
            one(style, "A")
                .with_borders(framed)
                .with_vertical_merge(merge),
        ])
    };
    let table = table(
        &[100.0],
        spaced(3.0),
        vec![merged(VerticalMerge::Restart), row(vec![one(style, "B")])],
    );
    let (_, drawn) = laid(&document, &table, (400.0, &[]));
    assert_eq!(heights(&drawn), [6.0 + 22.0 + 2.0, 6.0 + 20.0 + 6.0]);
    let table = Table::default()
        .with_grid([Pt(100.0)])
        .with_props(spaced(3.0))
        .with_rows(vec![
            merged(VerticalMerge::Restart),
            merged(VerticalMerge::Continue).with_height(RowHeight::Exact(Pt(50.0))),
        ]);
    let (_, drawn) = laid(&document, &table, (400.0, &[]));
    assert_eq!(heights(&drawn), [6.0 + 22.0 + 50.0 + 6.0]);
}

#[test]
fn the_table_s_shading_is_not_the_background_of_its_text() {
    // On black shading text of automatic colour is white: in a cell of its own shading, not in
    // one that has the table's in the gaps beside it.
    let (document, style) = document(CompatMode::Word2013);
    let table = table(
        &[100.0; 2],
        spaced(3.0).with_shading(grey(0)),
        vec![row(vec![
            one(style, "A"),
            one(style, "B").with_shading(grey(0)),
        ])],
    );
    let (_, drawn) = laid(&document, &table, (400.0, &[]));
    let colors: Vec<Color> = drawn[0]
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Glyphs(run) => Some(run.color),
            _ => None,
        })
        .collect();
    assert_eq!(colors, [Color::BLACK, Color::WHITE]);
}

#[test]
fn the_outer_borders_are_inside_the_grid() {
    // Word wrote the columns of tables 100 % wide before Word 2013's mode wider than the text of
    // the page by both outer borders too, over the margins and four times the spacing (Apache
    // POI's `bug57031`, with borders of 0.25 pt). The first cell's text still lines up with the
    // paragraphs.
    let line = |width| side(BorderStyle::Single, width);
    let borders = TableBorders::default()
        .with_start(line(1.0))
        .with_end(side(BorderStyle::Double, 0.5))
        // Borders between cells have no part in it.
        .with_inside_vertical(line(8.0));
    let props = TableProps::default()
        .with_cell_spacing(Pt(3.0))
        .with_borders(borders)
        .with_width(PreferredWidth::Percent(100.0));
    let edges = |mode| {
        let (document, style) = document(mode);
        let cells = || row(vec![one(style, "A"), one(style, "B")]);
        let table = table(&[100.0; 2], props.clone(), vec![cells(), cells()]);
        let (grid, drawn) = laid(&document, &table, (400.0, &[]));
        (round(grid[0]), round(grid[2]), texts(&drawn)[0].1)
    };
    let reach = MARGIN + 6.0;
    assert_eq!(
        edges(CompatMode::Word2010),
        (round(-reach - 1.0), round(400.0 + reach + 1.5), -MARGIN)
    );
    assert_eq!(edges(CompatMode::Word2013), (0.0, 400.0, 7.0));
    // They are beside the width a cell of the first and the last column has, as the gaps are.
    let (document, style) = document(CompatMode::Word2013);
    let wide = || one(style, "A").with_width(PreferredWidth::Points(Pt(50.0)));
    let fitted = table(
        &[10.0; 2],
        props.with_width(PreferredWidth::Auto),
        vec![row(vec![wide(), wide()])],
    );
    let (grid, _) = laid(&document, &fitted, (400.0, &[]));
    assert_eq!(grid, [0.0, 60.0, 120.5]);
}

/// What the pages of a document of one section show, whose body is 60 pt wide and `height` high
/// and holds `table` alone, from the top left corner of the body.
fn pages(document: &mut Document, table: Table, height: f64) -> Vec<Drawn> {
    let size = PageSize::new(Pt(60.0), Pt(height));
    let setup = PageSetup::new(size).with_margins(
        Margins::default()
            .with_top(Pt(0.0))
            .with_bottom(Pt(0.0))
            .with_left(Pt(0.0))
            .with_right(Pt(0.0)),
    );
    document.add_section(Section::new(setup).with_blocks([table.into()]));
    let book = book(vec![minimal()]);
    let mut fonts = Fonts::new(&book);
    let laid = paginate(document, &mut fonts, &mut Shaper::new(), 100).expect("pages");
    laid.pages
        .iter()
        .map(|page| Drawn {
            height: Pt(height),
            items: page.items.clone(),
            held: 0,
        })
        .collect()
}

#[test]
fn a_page_ends_below_the_gap_and_the_next_starts_with_one() {
    // A header row and three rows of a line, on pages that hold two of them: header rows are
    // repeated with the top of the outline and the gap below them, a page that ends between two
    // rows shows the gap below the last and leaves the outline open, and the last row closes it.
    for mode in [CompatMode::Word2010, CompatMode::Word2013] {
        let (mut document, style) = document(mode);
        let cells = |text: &str| row(vec![bare(style, text)]);
        let table = table(
            &[20.0],
            spaced(1.0)
                .with_borders(borders(1.0))
                .with_shading(grey(9))
                .with_alignment(TableAlignment::Center),
            vec![cells("A").with_header(true), cells("B"), cells("C")],
        );
        let framed = [
            (1, "....................#::##############::#"),
            (20, "....................#::#............#::#"),
            (1, "....................#::##############::#"),
        ];
        let gap = (2, "....................#::::::::::::::::::#");
        let edge = (1, "....................####################");
        let mut first = vec![edge, gap];
        first.extend(framed);
        first.push(gap);
        first.extend(framed);
        let mut last = first.clone();
        first.push(gap);
        last.extend([gap, edge]);
        // 1 + 2 + 22 + 2 + 22 + 2 pt, and 1 more for the border below the last row.
        let pages = pages(&mut document, table, 52.5);
        let pictures: Vec<_> = pages.chunks(1).map(picture).collect();
        assert_eq!(pictures, [drawing(&first), drawing(&last)], "{mode:?}");
    }
}

#[test]
fn a_nested_table_has_the_gap_shaded_where_it_goes_on_to_a_page() {
    // The bands of a table in a cell are drawn before the page cuts them, so that the gap at the
    // top of a page is one the band before has shaded, on its own page. Rows of a line, a page
    // to each: over both columns, over the second alone, over both again, and over the first
    // alone. The gap is as it is between the two rows, the outline round the wider.
    let (_, style) = document(CompatMode::Word2013);
    let cells = |count: usize| row((0..count).map(|_| bare(style, "A")).collect());
    let shaded = table(
        &[14.0, 16.0],
        spaced(1.0).with_borders(borders(1.0)).with_shading(grey(9)),
        vec![cells(2), cells(1).with_grid_before(1), cells(2), cells(1)],
    );
    let margins = CellMargins::default().with_start(Pt(0.0)).with_end(Pt(0.0));
    let around = cell(vec![shaded.into()]).with_margins(Some(margins));
    let nested = table(&[60.0], fixed_props(), vec![row(vec![around])]);
    let pages = pages(&mut document(CompatMode::Word2013).0, nested, 30.0);
    let pictures: Vec<_> = pages.chunks(1).map(picture).collect();
    let gap = (2, "#::::::::::::::::::::::::::::#");
    let both = [
        (1, "#::##########::############::#"),
        (20, "#::#........#::#..........#::#"),
        (1, "#::##########::############::#"),
        gap,
    ];
    let edge = (1, "##############################");
    let first = [&[edge, gap][..], &both].concat();
    let third = [&[gap][..], &both].concat();
    let second = [
        gap,
        (1, "###############::##########::#"),
        (20, "..............#::#........#::#"),
        (1, "..............#::##########::#"),
        (2, "..............#::::::::::::::#"),
    ];
    let last = [
        gap,
        (1, "#::########::#################"),
        (20, "#::#......#::#"),
        (1, "#::########::#"),
        (2, "#::::::::::::#"),
        (1, "##############"),
    ];
    assert_eq!(pictures, [&first[..], &second, &third, &last].map(drawing));
}

#[test]
fn no_shading_is_drawn_after_a_border_it_touches() {
    // A viewer colours every pixel a filled area touches, so shading drawn after a border that
    // ends where it starts can hide a thin one. A header row and rows that start and end
    // elsewhere, one of them cut, on pages of three or four lines.
    let (mut document, style) = document(CompatMode::Word2013);
    let cells = |count: usize| row((0..count).map(|_| bare(style, "A")).collect());
    let tall = cell(vec![lines(style, 6, "A")]);
    let table = table(
        &[20.0; 3],
        spaced(1.0).with_borders(borders(0.5)).with_shading(grey(9)),
        vec![
            cells(2).with_grid_before(1).with_header(true),
            cells(3),
            cells(1).with_grid_before(1),
            row(vec![tall, bare(style, "B")]),
            cells(3),
            cells(1),
            cells(1).with_grid_before(2),
        ],
    );
    let pages = pages(&mut document, table, 90.0);
    assert!(pages.len() > 2, "{}", pages.len());
    // Whether the ranges share more than a point, and whether they share one at all.
    let along = |a: (f64, f64), b: (f64, f64)| a.0.max(b.0) + 1e-6 < a.1.min(b.1);
    let touch = |a: (f64, f64), b: (f64, f64)| a.0.max(b.0) <= a.1.min(b.1) + 1e-6;
    let (mut borders, mut fills) = (Vec::new(), 0);
    for (number, page) in pages.iter().enumerate() {
        borders.clear();
        for item in &page.items {
            match item {
                DisplayItem::Line(line) => {
                    let half = line.width.0 / 2.0;
                    let (from, to) = (line.from, line.to);
                    borders.push(if from.y == to.y {
                        (true, (from.x.0, to.x.0), (from.y.0 - half, from.y.0 + half))
                    } else {
                        (
                            false,
                            (from.y.0, to.y.0),
                            (from.x.0 - half, from.x.0 + half),
                        )
                    });
                }
                DisplayItem::Rect {
                    at, width, height, ..
                } => {
                    fills += 1;
                    let across = (at.x.0, at.x.0 + width.0);
                    let down = (at.y.0, at.y.0 + height.0);
                    for &(level, length, thickness) in &borders {
                        let (beside, over) = if level {
                            (across, down)
                        } else {
                            (down, across)
                        };
                        assert!(
                            !(along(length, beside) && touch(thickness, over)),
                            "page {number}: {across:?} {down:?} over {level} {length:?} {thickness:?}"
                        );
                    }
                }
                _ => {}
            }
        }
        assert!(!borders.is_empty());
    }
    assert!(fills > 0);
}

#[test]
fn each_piece_of_a_cut_row_has_whole_frames_and_the_outline_goes_on() {
    // The first row of a table, of three lines and one, cut after two of the three: the frames
    // of both boxes are closed in each piece, the outline is open below the first, and the
    // second starts below the top border again, as below any row's top border.
    let (document, style) = document(CompatMode::Word2010);
    let margins = CellMargins::default().with_start(Pt(0.0)).with_end(Pt(0.0));
    let table = table(
        &[14.0; 2],
        // In this mode a table is pulled out by the gap and the border at its start.
        spaced(1.0).with_borders(borders(1.0)).with_indent(Pt(3.0)),
        vec![
            row(vec![
                cell(vec![lines(style, 3, "A")]).with_margins(Some(margins)),
                bare(style, "B"),
            ]),
            row(vec![bare(style, "C"), bare(style, "D")]),
        ],
    );
    let pieces = super::tests::pieces(&document, &table, 0, &[47.5, 100.0]);
    assert_eq!(heights(&pieces), [3.0 + 42.0 + 2.0, 3.0 + 22.0]);
    let framed = |count| {
        [
            (1, "############################"),
            (2, "#..........................#"),
            (1, "#..##########..##########..#"),
            (count, "#..#........#..#........#..#"),
            (1, "#..##########..##########..#"),
            (2, "#..........................#"),
        ]
    };
    assert_eq!(picture(&pieces[..1]), drawing(&framed(40)));
    assert_eq!(picture(&pieces[1..]), drawing(&framed(20)[..5]));
}

#[test]
fn a_cell_with_no_room_for_a_frame_has_none() {
    // Columns narrower than the gaps, and an exact row lower than them: the outline alone, and
    // nothing of negative size.
    let (document, style) = document(CompatMode::Word2013);
    let table = table(
        &[10.0, 3.0, 10.0],
        spaced(3.0).with_borders(borders(1.0)).with_shading(grey(9)),
        vec![
            row(vec![
                bare(style, "A").with_shading(grey(3)),
                bare(style, "B").with_shading(grey(3)),
                bare(style, "C").with_shading(grey(3)),
            ])
            .with_height(RowHeight::Exact(Pt(5.0))),
        ],
    );
    let (_, drawn) = laid(&document, &table, (400.0, &[]));
    assert_eq!(heights(&drawn), [7.0 + 7.0]);
    assert_eq!(
        picture(&drawn),
        drawing(&[
            (1, "#######################"),
            (12, "#:::::::::::::::::::::#"),
            (1, "#######################"),
        ])
    );
    for item in &drawn[0].items {
        if let DisplayItem::Rect { width, height, .. } = item {
            assert!(width.0 > 0.0 && height.0 > 0.0);
        }
    }
    // In a row as high as its text the boxes are lines without width, and still have none.
    let double = side(BorderStyle::Double, 2.0);
    let one_box = |grid: f64| {
        let cell = bare(style, "A").with_borders(boxed(double));
        let table = super::spacing_tests::table(&[grid], spaced(3.0), vec![row(vec![cell])]);
        let (_, drawn) = laid(&document, &table, (400.0, &[]));
        drawn_lines(&drawn[0])
    };
    assert_eq!(one_box(10.0), []);
    // One 3 pt wide has the outer strokes, and no inner ones along it: they would end before
    // they start.
    let lines = one_box(15.0);
    assert!(
        lines
            .iter()
            .all(|line| line.0 <= line.2 && line.1 <= line.3),
        "{lines:?}"
    );
    let along = lines.iter().filter(|line| line.1 == line.3);
    assert_eq!(along.count(), 2, "{lines:?}");
}

#[test]
fn both_strokes_of_a_double_outline_go_round_rows_that_start_and_end_elsewhere() {
    let (document, style) = document(CompatMode::Word2013);
    let double = side(BorderStyle::Double, 1.0);
    let outer = TableBorders::default()
        .with_top(double)
        .with_start(double)
        .with_bottom(double)
        .with_end(double);
    let cells = |count: usize| row((0..count).map(|_| bare(style, "A")).collect());
    let table = table(
        &[12.0, 16.0, 12.0],
        spaced(1.0).with_borders(outer).with_shading(grey(9)),
        vec![
            cells(1).with_grid_before(1),
            cells(3),
            cells(1).with_grid_before(1),
        ],
    );
    let (_, drawn) = laid(&document, &table, (400.0, &[]));
    // In an inner corner each stroke goes on to the far side of the border it meets; the table's
    // shading is in the gaps alone, beside the narrower rows too.
    assert_eq!(
        picture(&drawn),
        drawing(&[
            (1, "............################"),
            (1, "............#..............#"),
            (1, "............#.############.#"),
            (2, "............#.#::::::::::#.#"),
            (17, "............#.#::......::#.#"),
            (1, "###############::......::###############"),
            (1, "#...........#.#::......::#.#...........#"),
            (1, "#.#############::......::#############.#"),
            (2, "#.#::::::::::::::::::::::::::::::::::#.#"),
            (20, "#.#::......::..............::......::#.#"),
            (2, "#.#::::::::::::::::::::::::::::::::::#.#"),
            (1, "#.#############::......::#############.#"),
            (1, "#...........#.#::......::#.#...........#"),
            (1, "###############::......::###############"),
            (17, "............#.#::......::#.#"),
            (2, "............#.#::::::::::#.#"),
            (1, "............#.############.#"),
            (1, "............#..............#"),
            (1, "............################"),
        ])
    );
}

#[test]
fn a_table_of_many_cells_draws_in_proportion_to_them() {
    // Each cell is a box of four borders, a shading and a gap; ten times the cells draw ten times
    // as much, merged ones too.
    let (document, _) = document(CompatMode::Word2013);
    let items = |rows: usize| {
        let cells = |merge| {
            row((0..20)
                .map(|_| {
                    Cell::default()
                        .with_shading(grey(3))
                        .with_vertical_merge(merge)
                })
                .collect())
        };
        let rows = (0..rows).map(|at| {
            cells(if at % 5 == 0 {
                VerticalMerge::Restart
            } else {
                VerticalMerge::Continue
            })
        });
        let table = table(
            &[20.0; 20],
            spaced(1.0).with_borders(borders(1.0)).with_shading(grey(9)),
            rows.collect(),
        );
        let (_, drawn) = laid(&document, &table, (400.0, &[]));
        drawn.iter().map(|band| band.items.len()).sum::<usize>()
    };
    let (few, many) = (items(100), items(1000));
    assert!(many <= 10 * few, "{few} {many}");
}

#[test]
fn inset_and_outset_borders_are_reported_where_cells_stand_apart() {
    // Word draws them in three dimensions there, and as single lines in other tables
    // (MS-OI29500 2.1.528 b).
    let reported = |value: f64, borders: TableBorders, own: CellBorders| {
        let (_, style) = document(CompatMode::Word2013);
        let cells = ["A", "B"].map(|text| one(style, text).with_borders(own));
        let cells = row(cells.to_vec());
        let props = spaced(value).with_borders(borders);
        let table = table(&[40.0; 2], props, vec![cells]);
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        report_unsupported(&table, &Location::default(), &mut fonts);
        let report = fonts.into_report();
        let messages: Vec<String> = report
            .entries()
            .iter()
            .map(|entry| entry.message().to_owned())
            .collect();
        messages
    };
    let entry = [
        "inset and outset borders of a table with spacing between its cells are drawn as single \
         lines",
    ];
    let none = (TableBorders::default(), CellBorders::default());
    let (inset, outset) = (
        side(BorderStyle::Inset, 1.0),
        side(BorderStyle::Outset, 1.0),
    );
    for borders in [
        none.0.with_top(outset),
        none.0.with_start(inset),
        none.0.with_bottom(outset),
        none.0.with_end(inset),
        none.0.with_inside_horizontal(outset),
        none.0.with_inside_vertical(inset),
    ] {
        assert_eq!(reported(1.0, borders, none.1), entry, "{borders:?}");
        assert!(reported(0.0, borders, none.1).is_empty(), "{borders:?}");
    }
    for own in [
        none.1.with_top(outset),
        none.1.with_start(inset),
        none.1.with_bottom(outset),
        none.1.with_end(inset),
    ] {
        assert_eq!(reported(1.0, none.0, own), entry, "{own:?}");
        assert!(reported(0.0, none.0, own).is_empty(), "{own:?}");
    }
    // Neither other borders nor those of no width, which are not drawn, are; nor are the
    // table's borders between cells where every cell has its own.
    let single = side(BorderStyle::Single, 1.0);
    let covered = (none.1.with_top(single).with_start(single))
        .with_bottom(single)
        .with_end(single);
    let between = none
        .0
        .with_inside_horizontal(inset)
        .with_inside_vertical(inset);
    assert!(reported(1.0, between, covered).is_empty());
    assert_eq!(reported(1.0, between, none.1.with_top(single)), entry);
    let double = none.1.with_top(side(BorderStyle::Double, 1.0));
    let without_width = none.1.with_top(side(BorderStyle::Inset, 0.0));
    assert!(reported(1.0, borders(1.0), double).is_empty());
    assert!(reported(1.0, borders(1.0), without_width).is_empty());
}

/// The entries of the report of a table with spacing of `value` points and the borders
/// `borders`, whose only cell has borders of its own, `own`.
fn entries(value: f64, borders: TableBorders, own: CellBorders) -> Vec<String> {
    let (_, style) = document(CompatMode::Word2013);
    let rows = vec![row(vec![one(style, "A").with_borders(own)])];
    let table = table(&[40.0], spaced(value).with_borders(borders), rows);
    let book = book(vec![minimal()]);
    let mut fonts = Fonts::new(&book);
    report_unsupported(&table, &Location::default(), &mut fonts);
    let report = fonts.into_report();
    let messages = report.entries().iter().map(|entry| entry.message());
    messages.map(str::to_owned).collect()
}

#[test]
fn a_border_of_several_lines_is_one_line_where_cells_stand_apart_and_reported() {
    // What Word draws there is not known (#1097): the lines and the places of borders of one
    // line as wide.
    let (document, style) = document(CompatMode::Word2013);
    let of = |kind: BorderStyle| {
        let line = side(kind, 1.0);
        let around = TableBorders::default()
            .with_top(line)
            .with_start(line)
            .with_bottom(line)
            .with_end(line);
        (around, boxed(line))
    };
    let laid_out = |kind: BorderStyle| {
        let (around, own) = of(kind);
        let cells = || vec![one(style, "A").with_borders(own), one(style, "A")];
        let rows = vec![row(cells()), row(cells())];
        let table = table(&[40.0, 40.0], spaced(3.0).with_borders(around), rows);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        let drawn: Vec<_> = bands.iter().map(drawn_lines).collect();
        (drawn, texts(&bands), heights(&bands))
    };
    let single = laid_out(BorderStyle::Single);
    let several = [
        BorderStyle::Triple,
        BorderStyle::ThinThickSmallGap,
        BorderStyle::ThickThinSmallGap,
        BorderStyle::ThinThickThinSmallGap,
    ];
    for kind in several {
        assert_eq!(laid_out(kind), single, "{kind:?}");
    }
    let entry = [
        "table borders are not drawn yet as Word draws them in a table with spacing between its \
         cells: borders of several lines other than double ones, of waves, of stroked dashes or \
         with a relief are drawn as one line of their width",
    ];
    let none = (TableBorders::default(), CellBorders::default());
    let relief = [BorderStyle::Inset, BorderStyle::Outset];
    for kind in several.into_iter().chain(SIMPLIFIED) {
        let (around, own) = of(kind);
        if relief.contains(&kind) {
            // These have an entry of their own.
            assert_ne!(entries(3.0, around, own), entry, "{kind:?}");
            assert_eq!(entries(3.0, around, own).len(), 1, "{kind:?}");
            continue;
        }
        assert_eq!(entries(3.0, around, none.1), entry, "{kind:?}");
        assert_eq!(entries(3.0, none.0, own), entry, "{kind:?}");
        assert!(entries(0.0, around, own).is_empty(), "{kind:?}");
    }
    for kind in [BorderStyle::Single, BorderStyle::Thick, BorderStyle::Double] {
        let (around, own) = of(kind);
        assert!(entries(3.0, around, own).is_empty(), "{kind:?}");
    }
}

#[test]
fn a_horizontal_rule_is_as_wide_as_the_text_of_a_cell_that_stands_apart() {
    // A cell in a column of 200 pt: 191 pt between the gap of 6 pt at the table's edge and half
    // of the one beside the next cell, 180.2 inside its margins, for which a rule there is given.
    // The outline and the frames are triple, one line wide here, and the text and the rule start
    // at the margin whatever the frame is.
    let blue = Color::rgb(0, 0, 255);
    let line = side(BorderStyle::Triple, 8.0);
    for mode in [CompatMode::Word2010, CompatMode::Word2013] {
        let (document, style) = document(mode);
        let laid_out = |layout: TableLayout, word: usize, own: CellBorders| {
            let rule = (
                AnchorHorizontalAlign::Left,
                LineRoomWidth::Room,
                200.0 - 9.0 - 10.8,
            );
            let rule = cell(vec![rule_in(style, 180.2, rule, blue)])
                .with_width(PreferredWidth::Points(Pt(191.0)))
                .with_borders(own);
            let rows = vec![row(vec![rule, one(style, &"A".repeat(word))])];
            let props = spaced(3.0).with_layout(layout);
            rule_of(&document, &table(&[200.0, 200.0], props, rows), blue)
        };
        for own in [CellBorders::default(), boxed(line)] {
            let ((start, width), columns, past) = laid_out(TableLayout::Fixed, 1, own);
            assert_eq!(round(columns[0]), 200.0);
            assert_eq!((round(start), round(width)), (11.4, 180.2), "{mode:?}");
            assert!(!past);
            // Beside a long word the column is narrower than the grid says.
            let ((start, width), columns, past) = laid_out(TableLayout::Autofit, 100, own);
            assert!(columns[0] < 190.0, "{columns:?}");
            assert_eq!(round(start), 11.4, "{mode:?}");
            assert!((width - (columns[0] - 9.0 - 10.8)).abs() < 1e-6, "{mode:?}");
            assert!(!past);
        }
    }
}
