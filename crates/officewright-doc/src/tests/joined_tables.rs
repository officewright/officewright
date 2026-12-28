//! Tables with nothing between them, which Word joins into one (#701): Word's re-saved
//! copy of `word-rules/E-table-header-repeat-off.docx`, case 03, has one table where the
//! document has two, and its render lays the second table's rows out right after the
//! first's.

use officewright_layout::ir;

use super::layout::{describe, translate};
use super::*;

/// A table of `rows` rows, one cell per column of `grid` (widths in twips) holding
/// `name` and its place, with these `w:tblPr` children.
fn table(properties: &str, grid: &[u32], rows: usize, name: &str) -> String {
    let columns: String = grid
        .iter()
        .map(|width| format!(r#"<w:gridCol w:w="{width}"/>"#))
        .collect();
    let rows: String = (1..=rows)
        .map(|row| {
            let cells: String = (1..=grid.len())
                .map(|cell| {
                    format!("<w:tc><w:p><w:r><w:t>{name}{row}.{cell}</w:t></w:r></w:p></w:tc>")
                })
                .collect();
            format!("<w:tr>{cells}</w:tr>")
        })
        .collect();
    format!("<w:tbl><w:tblPr>{properties}</w:tblPr><w:tblGrid>{columns}</w:tblGrid>{rows}</w:tbl>")
}

/// `w:tblBorders` of single lines of these sizes in eighths of a point: top, left,
/// bottom, right, insideH, insideV; 0 for a side not written.
pub(super) fn borders(sizes: [u32; 6]) -> String {
    let sides = ["top", "left", "bottom", "right", "insideH", "insideV"];
    let sides: String = sides
        .iter()
        .zip(sizes)
        .filter(|(_, size)| *size > 0)
        .map(|(side, size)| format!(r#"<w:{side} w:val="single" w:sz="{size}" w:color="000000"/>"#))
        .collect();
    format!("<w:tblBorders>{sides}</w:tblBorders>")
}

/// A cell's side: its width for a line, else what it is.
pub(super) fn side(side: ir::BorderSide) -> String {
    match side {
        ir::BorderSide::Line(border) => format!("{}", border.width().0),
        ir::BorderSide::Inherit => "inherit".into(),
        ir::BorderSide::None => "none".into(),
        ir::BorderSide::Nil => "nil".into(),
        other => format!("{other:?}"),
    }
}

/// A cell's sides: top, start, bottom, end.
pub(super) fn sides(cell: &ir::Cell) -> [String; 4] {
    let borders = cell.borders();
    [
        side(borders.top()),
        side(borders.start()),
        side(borders.bottom()),
        side(borders.end()),
    ]
}

/// The blocks of the first section.
fn blocks(translation: &Translation) -> &[ir::Block] {
    translation.document().sections()[0].blocks()
}

/// The only table of the first section's blocks, which are that table and a paragraph.
pub(super) fn joined(translation: &Translation) -> &ir::Table {
    match blocks(translation) {
        [ir::Block::Table(table), ir::Block::Paragraph(_)] => table,
        other => panic!("not one table and a paragraph: {other:?}"),
    }
}

/// The grid of a table, in points rounded to hundredths.
fn grid(table: &ir::Table) -> Vec<f64> {
    table
        .grid()
        .iter()
        .map(|width| (width.0 * 100.0).round() / 100.0)
        .collect()
}

/// The grid spans of a row's cells.
fn spans(row: &ir::Row) -> Vec<u16> {
    row.cells().iter().map(ir::Cell::grid_span).collect()
}

/// The text of a row's cells.
fn texts(row: &ir::Row) -> Vec<String> {
    row.cells()
        .iter()
        .map(|cell| match cell.blocks() {
            [ir::Block::Paragraph(paragraph)] => paragraph
                .inlines()
                .iter()
                .filter_map(|inline| describe(inline).strip_prefix("text ").map(str::to_owned))
                .collect(),
            other => panic!("not one paragraph: {other:?}"),
        })
        .collect()
}

#[test]
fn joins_two_tables_with_nothing_between_them_into_one() {
    // Case 03 of E-table-header-repeat-off: a table of three columns of 3008 twips with
    // borders of 6 pt, then at once one of two columns of 4513 twips with thinner ones.
    let first = table(
        &format!(
            r#"<w:tblW w:w="9026" w:type="dxa"/>{}<w:tblLayout w:type="fixed"/>"#,
            borders([48; 6])
        ),
        &[3008, 3008, 3008],
        2,
        "a",
    );
    // Each side of the second table's borders a size of its own, and its first cell a top
    // border of its own.
    let second = table(
        &format!(r#"<w:tblW w:w="9026" w:type="dxa"/>{}<w:tblLayout w:type="fixed"/>"#, borders([4, 12, 8, 16, 2, 6])),
        &[4513, 4513],
        2,
        "b",
    )
    .replacen(
        "<w:tc><w:p>",
        r#"<w:tc><w:tcPr><w:tcBorders><w:top w:val="double" w:sz="24"/></w:tcBorders></w:tcPr><w:p>"#,
        1,
    );
    let translation = translate(&open(&format!("{first}{second}<w:p/>")));
    let table = joined(&translation);
    // The first table's properties, with its borders.
    assert_eq!(table.props().layout(), ir::TableLayout::Fixed);
    assert_eq!(side(table.props().borders().top()), "6");
    // A column between each two edges of both grids: 3008, 4513, 6016, 9024 and 9026
    // twips.
    assert_eq!(grid(table), [150.4, 75.25, 75.15, 150.4, 0.1]);
    let rows = table.rows();
    assert_eq!(rows.len(), 4);
    let text: Vec<Vec<String>> = rows.iter().map(texts).collect();
    assert_eq!(
        text,
        [
            vec!["a1.1", "a1.2", "a1.3"],
            vec!["a2.1", "a2.2", "a2.3"],
            vec!["b1.1", "b1.2"],
            vec!["b2.1", "b2.2"],
        ]
    );
    // The first table's rows keep their columns and take the joined table's borders.
    for row in &rows[..2] {
        assert_eq!(spans(row), [1, 2, 1]);
        assert_eq!((row.grid_before(), row.grid_after()), (0, 0));
        for cell in row.cells() {
            assert_eq!(sides(cell), ["inherit", "inherit", "inherit", "inherit"]);
        }
    }
    // The second table's rows keep theirs: inside edges take its insideH (0.25 pt) and
    // insideV (0.75 pt), the row's ends its left (1.5 pt) and right (2 pt), the joined
    // table's last row its bottom (1 pt), and a cell its own border (3 pt).
    for row in &rows[2..] {
        assert_eq!(spans(row), [2, 3]);
    }
    assert_eq!(sides(&rows[2].cells()[0]), ["3", "1.5", "0.25", "0.75"]);
    assert_eq!(sides(&rows[2].cells()[1]), ["0.25", "0.75", "0.25", "2"]);
    assert_eq!(sides(&rows[3].cells()[0]), ["0.25", "1.5", "1", "0.75"]);
    assert_eq!(sides(&rows[3].cells()[1]), ["0.25", "0.75", "1", "2"]);
    // Nothing is lost that the rows' cells do not keep.
    assert!(
        translation.left_out().is_empty(),
        "{:?}",
        translation.left_out()
    );
}

#[test]
fn keeps_tables_apart_that_a_paragraph_separates() {
    let first = table("", &[3000], 1, "a");
    let second = table("", &[4000], 1, "b");
    let translation = translate(&open(&format!("{first}<w:p/>{second}<w:p/>")));
    let kinds: Vec<&str> = blocks(&translation)
        .iter()
        .map(|block| match block {
            ir::Block::Table(_) => "table",
            ir::Block::Paragraph(_) => "paragraph",
            _ => "other",
        })
        .collect();
    assert_eq!(kinds, ["table", "paragraph", "table", "paragraph"]);
}

#[test]
fn joins_three_tables_and_ends_the_last_with_its_bottom() {
    // The middle table's last row is inside the joined table: its bottom is its insideH;
    // only the last table's last row takes its bottom. A border a table does not write is
    // none, not the joined table's. A row's only cell is its first and last: it takes its
    // table's left and right borders, not the insideV.
    let first = table(&borders([8; 6]), &[2000], 1, "a");
    let middle = table(&borders([4, 20, 24, 28, 12, 4]), &[2000], 2, "b");
    let last = table(&borders([0, 0, 16, 0, 0, 0]), &[2000], 2, "c");
    let translation = translate(&open(&format!("{first}{middle}{last}<w:p/>")));
    let table = joined(&translation);
    assert_eq!(grid(table), [100.0]);
    let rows = table.rows();
    assert_eq!(rows.len(), 5);
    let bottoms: Vec<String> = rows
        .iter()
        .map(|row| side(row.cells()[0].borders().bottom()))
        .collect();
    assert_eq!(bottoms, ["inherit", "1.5", "1.5", "none", "2"]);
    assert_eq!(sides(&rows[1].cells()[0]), ["1.5", "2.5", "1.5", "3.5"]);
    assert_eq!(sides(&rows[2].cells()[0]), ["1.5", "2.5", "1.5", "3.5"]);
    assert_eq!(sides(&rows[3].cells()[0]), ["none", "none", "none", "none"]);
}

#[test]
fn gives_the_rows_of_a_joined_table_its_cell_margins_and_shading() {
    // The second table's cell margins and shading go to its cells that have none of their
    // own; a cell's own margins are filled from its table's.
    let first = table(&borders([4; 6]), &[3000, 3000], 1, "a");
    let second = table(
        r#"<w:shd w:val="clear" w:fill="FFFF00"/><w:tblCellMar><w:left w:w="200" w:type="dxa"/><w:right w:w="300" w:type="dxa"/></w:tblCellMar>"#,
        &[3000, 3000],
        1,
        "b",
    )
    .replacen(
        "<w:tc><w:p>",
        r#"<w:tc><w:tcPr><w:tcMar><w:left w:w="40" w:type="dxa"/></w:tcMar><w:shd w:val="clear" w:fill="FF0000"/></w:tcPr><w:p>"#,
        1,
    );
    let translation = translate(&open(&format!("{first}{second}<w:p/>")));
    let table = joined(&translation);
    let margins = |cell: &ir::Cell| cell.margins().map(|m| (m.start().0, m.end().0));
    // The fill's colour.
    let fill = |cell: &ir::Cell| {
        cell.shading()
            .map(|shading| format!("{:?}", shading.fill()))
    };
    let [own, plain] = &table.rows()[1].cells() else {
        panic!("two cells");
    };
    assert_eq!(margins(own), Some((2.0, 15.0)));
    assert_eq!(margins(plain), Some((10.0, 15.0)));
    let rgb = |red: u8, green: u8, blue: u8| {
        Some(format!(
            "Rgb(Color {{ red: {red}, green: {green}, blue: {blue} }})"
        ))
    };
    assert_eq!(fill(own), rgb(255, 0, 0));
    assert_eq!(fill(plain), rgb(255, 255, 0));
    // The first table's cells keep the joined table's margins and no shading.
    for cell in table.rows()[0].cells() {
        assert_eq!((margins(cell), fill(cell)), (None, None));
    }
    // Borders, margins and shading are all the second table's rows keep: nothing is lost.
    assert!(
        translation.left_out().is_empty(),
        "{:?}",
        translation.left_out()
    );
}

#[test]
fn gives_the_frames_of_a_joined_table_whose_cells_stand_apart_its_inside_borders() {
    // Where cells stand apart, each has a frame of the table's borders between cells, at the
    // table's edges too, and the table's shading fills the gaps alone: so the later table's
    // cells take neither its outer borders nor its shading, as those of the first do not. The
    // outline and the shading of the gaps are the joined table's, and borders between cells
    // that are its too are left to the layout.
    let spacing = r#"<w:tblCellSpacing w:w="100" w:type="dxa"/>"#;
    let yellow = r#"<w:shd w:val="clear" w:fill="FFFF99"/>"#;
    let red = r#"<w:tc><w:tcPr><w:tcBorders><w:left w:val="single" w:sz="24"/></w:tcBorders><w:shd w:val="clear" w:fill="FF0000"/></w:tcPr><w:p>"#;
    let outer = [8, 16, 24, 32, 4, 12];
    let entries = |first: &str, second: &str| {
        let first = table(first, &[3000, 3000], 1, "a");
        let second = table(second, &[3000, 3000], 2, "b").replacen("<w:tc><w:p>", red, 1);
        translate(&open(&format!("{first}{second}<w:p/>")))
    };
    let props = |sizes: [u32; 6], shading: &str| format!("{spacing}{}{shading}", borders(sizes));
    let same = props(outer, yellow);
    let other = props([8, 16, 24, 32, 6, 20], yellow);
    for (second, across, down) in [(&same, "inherit", "inherit"), (&other, "0.75", "2.5")] {
        let translation = entries(&same, second);
        let rows = joined(&translation).rows();
        for (row, cells) in [(1, ["3", down]), (2, [down, down])] {
            for (cell, start) in rows[row].cells().iter().zip(cells) {
                assert_eq!(sides(cell), [across, start, across, down], "row {row}");
            }
        }
        let filled: Vec<bool> = rows
            .iter()
            .flat_map(ir::Row::cells)
            .map(|cell| cell.shading().is_some())
            .collect();
        assert_eq!(filled, [false, false, true, false, false, false]);
        assert!(translation.left_out().is_empty());
    }
    // The spacing of the first table decides, since the later one's rows take it.
    let green = r#"<w:shd w:val="clear" w:fill="99FF99"/>"#;
    let sizes = [8, 8, 16, 16, 6, 20];
    let plain = format!("{}{green}", borders(sizes));
    let (spaced, first) = (props(sizes, green), format!("{}{yellow}", borders(outer)));
    for (first, second, frames) in [(&same, &plain, true), (&first, &spaced, false)] {
        let translation = entries(first, second);
        let last = &joined(&translation).rows()[2].cells()[1];
        let expected = if frames { ["0.75", "2.5"] } else { ["2", "2"] };
        assert_eq!(sides(last)[2..], expected, "{frames}");
        assert_eq!(last.shading().is_none(), frames);
    }
    // What of the later table the outline and the gaps do not show is listed; its borders
    // between cells, which its frames show, and its top border, which no table between two
    // rows has, are not.
    let lists = |second: &str| !entries(&same, second).left_out().is_empty();
    assert!(lists(&props(outer, "")));
    assert!(lists(&props(outer, green)));
    assert!(lists(&props([8, 8, 24, 32, 4, 12], yellow)));
    assert!(lists(&props([8, 16, 8, 32, 4, 12], yellow)));
    assert!(lists(&props([8, 16, 24, 8, 4, 12], yellow)));
    assert!(!lists(&props([16, 16, 24, 32, 8, 8], yellow)));
}

#[test]
fn lists_the_table_properties_a_joined_table_loses() {
    // A later table's indent, width, alignment, layout, cell spacing or right-to-left
    // order, or no shading under a first table that has one, which its rows cannot keep,
    // is listed once; borders, margins and shading are not.
    let entries = |first: &str, second: &str| -> Vec<String> {
        let body = format!(
            "{}{}<w:p/>",
            table(first, &[3000], 1, "a"),
            table(second, &[3000], 1, "b")
        );
        translate(&open(&body))
            .left_out()
            .iter()
            .map(|entry| format!("{}: {}", entry.location(), entry.message()))
            .collect()
    };
    let listed = |first: &str, second: &str| {
        let entries = entries(first, second);
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert!(
            entries[0].starts_with(
                "sections[0].blocks[0]: the row's table property exceptions are not applied"
            ),
            "{entries:?}"
        );
    };
    listed("", r#"<w:tblInd w:w="720" w:type="dxa"/>"#);
    listed("", r#"<w:tblW w:w="5000" w:type="pct"/>"#);
    listed("", r#"<w:jc w:val="center"/>"#);
    listed("", r#"<w:tblLayout w:type="fixed"/>"#);
    listed("", r#"<w:tblCellSpacing w:w="40" w:type="dxa"/>"#);
    listed("", r#"<w:bidiVisual/>"#);
    listed(r#"<w:shd w:val="clear" w:fill="EEEEEE"/>"#, "");
    let kept = [
        borders([8; 6]),
        r#"<w:shd w:val="clear" w:fill="EEEEEE"/>"#.into(),
        r#"<w:tblCellMar><w:left w:w="200" w:type="dxa"/></w:tblCellMar>"#.into(),
    ];
    for second in kept {
        assert!(entries("", &second).is_empty(), "{second}");
    }
}

#[test]
fn places_the_rows_of_joined_tables_on_the_joined_grid() {
    // Grids of 50 and 50 pt, and of four columns of 25 pt: edges at 0, 25, 50, 75 and
    // 100 pt, the shared ones once.
    // The first table's rows: two cells; a column before one cell; one cell and a column
    // after it.
    let first_rows = concat!(
        r#"<w:tr><w:trPr><w:gridBefore w:val="1"/></w:trPr><w:tc><w:p/></w:tc></w:tr>"#,
        r#"<w:tr><w:trPr><w:gridAfter w:val="1"/></w:trPr><w:tc><w:p/></w:tc></w:tr>"#,
    );
    let first =
        table("", &[1000, 1000], 1, "a").replace("</w:tbl>", &format!("{first_rows}</w:tbl>"));
    let second = table("", &[500, 500, 500, 500], 0, "b");
    let rows = concat!(
        // Columns before and after its cell.
        r#"<w:tr><w:trPr><w:gridBefore w:val="1"/><w:gridAfter w:val="1"/></w:trPr><w:tc><w:p/></w:tc></w:tr>"#,
        // A cell merged over the first two columns by w:hMerge, then one spanning three
        // columns where the grid has two more.
        r#"<w:tr><w:tc><w:tcPr><w:hMerge w:val="restart"/></w:tcPr><w:p/></w:tc><w:tc><w:tcPr><w:hMerge/></w:tcPr><w:p/></w:tc><w:tc><w:tcPr><w:gridSpan w:val="3"/></w:tcPr><w:p/></w:tc></w:tr>"#,
    );
    let second = second.replace("</w:tbl>", &format!("{rows}</w:tbl>"));
    let translation = translate(&open(&format!("{first}{second}<w:p/>")));
    let table = joined(&translation);
    assert_eq!(grid(table), [25.0, 25.0, 25.0, 25.0]);
    let rows = table.rows();
    let placed = |row: &ir::Row| (row.grid_before(), spans(row), row.grid_after());
    // A column of 50 pt of the first grid is two of the joined grid, before, in and after
    // the cells.
    assert_eq!(placed(&rows[0]), (0, vec![2, 2], 0));
    assert_eq!(placed(&rows[1]), (2, vec![2], 0));
    assert_eq!(placed(&rows[2]), (0, vec![2], 2));
    assert_eq!(placed(&rows[3]), (1, vec![1], 1));
    // Past the joined grid's end, as far past as past its own.
    assert_eq!(placed(&rows[4]), (0, vec![2, 3], 0));
}

#[test]
fn numbers_the_rows_of_a_joined_table_through_it() {
    // What a later table's row lists is placed in the joined table, after the rows of the
    // tables before it.
    let first = table("", &[3000], 2, "a");
    let second = table("", &[3000], 1, "b").replacen(
        "<w:tc><w:p>",
        "<w:tc><w:tcPr><w:tcFitText/></w:tcPr><w:p>",
        1,
    );
    let translation = translate(&open(&format!("{first}{second}<w:p/>")));
    let entries: Vec<String> = translation
        .left_out()
        .iter()
        .map(|entry| format!("{}: {}", entry.location(), entry.message()))
        .collect();
    assert_eq!(
        entries,
        [
            "sections[0].blocks[0].rows[2].cells[0]: the cell's text fitting (w:tcFitText) is not applied"
        ]
    );
}

#[test]
fn joins_tables_with_nothing_between_them_in_a_cell() {
    let inner = format!(
        "{}{}<w:p/>",
        table("", &[1000], 1, "a"),
        table("", &[1000], 1, "b")
    );
    let body = format!(
        r#"<w:tbl><w:tblGrid><w:gridCol w:w="3000"/></w:tblGrid><w:tr><w:tc>{inner}</w:tc></w:tr></w:tbl><w:p/>"#
    );
    let translation = translate(&open(&body));
    let ir::Block::Table(outer) = &blocks(&translation)[0] else {
        panic!("a table");
    };
    match outer.rows()[0].cells()[0].blocks() {
        [ir::Block::Table(table), ir::Block::Paragraph(_)] => assert_eq!(table.rows().len(), 2),
        other => panic!("not one table and a paragraph: {other:?}"),
    }
}

#[test]
fn leaves_a_table_without_rows_out_of_those_it_joins() {
    // A table without rows is left out, listed, and gives the table after it none of its
    // properties.
    let empty = format!(
        r#"<w:tbl><w:tblPr><w:jc w:val="center"/>{}</w:tblPr><w:tblGrid><w:gridCol w:w="500"/></w:tblGrid></w:tbl>"#,
        borders([48; 6])
    );
    let next = table(&borders([4; 6]), &[3000], 1, "a");
    let translation = translate(&open(&format!("{empty}{next}<w:p/>")));
    let table = joined(&translation);
    assert_eq!(side(table.props().borders().top()), "0.5");
    assert_eq!(table.props().alignment(), ir::TableAlignment::Start);
    assert_eq!(grid(table), [150.0]);
    assert_eq!(sides(&table.rows()[0].cells()[0]), ["inherit"; 4]);
    let messages: Vec<&str> = translation
        .left_out()
        .iter()
        .map(|entry| entry.message())
        .collect();
    assert_eq!(messages, ["a table without rows is left out"]);
}

#[test]
fn keeps_a_floating_table_apart_from_the_tables_beside_it() {
    // Word's re-saved copies of business/form-gsa-reseller-form.docx and
    // form-gsa-pacs-series-form.docx keep a table and the floating table after it apart.
    let floating = r#"<w:tblpPr w:leftFromText="180" w:rightFromText="180" w:vertAnchor="text" w:horzAnchor="margin" w:tblpY="475"/>"#;
    let body = format!(
        "{}{}{}<w:p/>",
        table("", &[3000], 1, "a"),
        table(floating, &[3000], 1, "b"),
        table("", &[3000], 1, "c"),
    );
    let translation = translate(&open(&body));
    // Whether each block is a table that floats, and how many rows it has.
    let tables: Vec<Option<(bool, usize)>> = blocks(&translation)
        .iter()
        .map(|block| match block {
            ir::Block::Table(table) => {
                Some((table.props().position().is_some(), table.rows().len()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        tables,
        [Some((false, 1)), Some((true, 1)), Some((false, 1)), None]
    );
    // A w:tblpPr that Word ignores leaves the table in the text: it is joined.
    let body = format!(
        "{}{}<w:p/>",
        table("", &[3000], 1, "a"),
        table("<w:tblpPr/>", &[3000], 1, "b")
    );
    assert_eq!(joined(&translate(&open(&body))).rows().len(), 2);
}

#[test]
fn ends_a_joined_table_with_the_bottom_of_its_last_row_with_cells() {
    // A row without cells is left out (Word reports it as damaged, MS-OI29500 2.1.178 a):
    // the row before it is the joined table's last and takes the bottom border, 3 pt, not
    // the insideH of 0.5 pt.
    let first = table(&borders([8; 6]), &[2000], 1, "a");
    let last = table(&borders([0, 0, 24, 0, 4, 0]), &[2000], 1, "b")
        .replace("</w:tbl>", "<w:tr/></w:tbl>");
    let translation = translate(&open(&format!("{first}{last}<w:p/>")));
    let table = joined(&translation);
    let rows = table.rows();
    assert_eq!(rows.len(), 2);
    assert_eq!(side(rows[1].cells()[0].borders().bottom()), "3");
    let messages: Vec<&str> = translation
        .left_out()
        .iter()
        .map(|entry| entry.message())
        .collect();
    assert_eq!(messages, ["a row without cells is left out"]);
}

#[test]
fn gives_a_cell_over_a_column_of_no_width_a_column_of_the_joined_grid() {
    // The second table's middle column has no width: its edges are one edge of the joined
    // grid, and the cell over it still spans a column, as a cell spans at least one. So the
    // cells after it lie a column further on, the last past the joined grid, where the table
    // on its own keeps its column of no width; no reference shows what Word does.
    let first = table("", &[1000, 1000], 1, "a");
    let second = table("", &[1000, 0, 1000], 1, "b");
    let translation = translate(&open(&format!("{first}{second}<w:p/>")));
    let table = joined(&translation);
    assert_eq!(grid(table), [50.0, 50.0]);
    assert_eq!(spans(&table.rows()[0]), [1, 1]);
    assert_eq!(spans(&table.rows()[1]), [1, 1, 1]);
}

#[test]
fn gives_the_cells_past_a_narrower_table_s_grid_the_joined_grid_s_next_columns() {
    // The first table's grid is one column of 50 pt, the second's three: a cell of the first
    // past its own grid takes the joined grid's next column, as far past its own grid's
    // end as it lies.
    let row = "<w:tr><w:tc><w:p/></w:tc><w:tc><w:p/></w:tc></w:tr>";
    let first = table("", &[1000], 1, "a").replace("</w:tbl>", &format!("{row}</w:tbl>"));
    let second = table("", &[1000, 1000, 1000], 1, "b");
    let translation = translate(&open(&format!("{first}{second}<w:p/>")));
    let table = joined(&translation);
    assert_eq!(grid(table), [50.0, 50.0, 50.0]);
    let rows = table.rows();
    let placed = |row: &ir::Row| (row.grid_before(), spans(row), row.grid_after());
    assert_eq!(placed(&rows[0]), (0, vec![1], 0));
    assert_eq!(placed(&rows[1]), (0, vec![1, 1], 0));
    assert_eq!(placed(&rows[2]), (0, vec![1, 1, 1], 0));
}

#[test]
fn leaves_a_table_without_rows_out_on_its_own_and_lists_it() {
    let empty = r#"<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="500"/></w:tblGrid></w:tbl>"#;
    let translation = translate(&open(&format!("{empty}<w:p/>")));
    assert!(
        matches!(blocks(&translation), [ir::Block::Paragraph(_)]),
        "{:?}",
        blocks(&translation)
    );
    let messages: Vec<&str> = translation
        .left_out()
        .iter()
        .map(|entry| entry.message())
        .collect();
    assert_eq!(messages, ["a table without rows is left out"]);
}

#[test]
fn counts_the_columns_after_a_row_s_cells_from_where_its_last_cell_ends() {
    // The first table's columns are 50 and 25 pt, the second's three of 25 pt: the joined
    // grid has three columns of 25 pt. The first table's row has one cell over its first
    // column and its second column after it: two columns of the joined grid, then one.
    let row = r#"<w:tr><w:trPr><w:gridAfter w:val="1"/></w:trPr><w:tc><w:p/></w:tc></w:tr>"#;
    let first = table("", &[1000, 500], 0, "a").replace("</w:tbl>", &format!("{row}</w:tbl>"));
    let second = table("", &[500, 500, 500], 1, "b");
    let translation = translate(&open(&format!("{first}{second}<w:p/>")));
    let table = joined(&translation);
    assert_eq!(grid(table), [25.0, 25.0, 25.0]);
    let row = &table.rows()[0];
    assert_eq!(
        (row.grid_before(), spans(row), row.grid_after()),
        (0, vec![2], 1)
    );
}
