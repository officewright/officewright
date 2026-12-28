//! The copies Word saved of three documents of `word-rules/`, whose rows carry table
//! property exceptions (`w:tblPrEx`) where the documents have tables of their own: Word's
//! references are drawn from the copies, so a copy is laid out as its document. It reads
//! `tests/corpus` at the root of the repository, so it is left out of the published crate.
#![cfg(feature = "pdf")]

use std::path::Path;

use officewright_doc::{Block, Document};
use officewright_layout::ir;

/// What a cell shows of its table's properties and its own: its sides (top, start, bottom,
/// end) and its margins, its table's where it has none, and its shading.
type Shown = ([ir::BorderSide; 4], ir::CellMargins, Option<ir::Shading>);

/// A side that is not written is none.
fn side(own: ir::BorderSide, table: ir::BorderSide) -> ir::BorderSide {
    match (own, table) {
        (ir::BorderSide::Inherit, ir::BorderSide::Inherit) => ir::BorderSide::None,
        (ir::BorderSide::Inherit, table) => table,
        (own, _) => own,
    }
}

/// What each cell of a table shows, row by row.
fn shown(table: &ir::Table) -> Vec<Vec<Shown>> {
    let of_table = table.props().borders();
    let edge = |outer: bool, edge: ir::BorderSide, inside: ir::BorderSide| {
        if outer { edge } else { inside }
    };
    let rows = table.rows();
    rows.iter()
        .enumerate()
        .map(|(at, row)| {
            let cells = row.cells();
            cells
                .iter()
                .enumerate()
                .map(|(column, cell)| {
                    let (own, across, down) = (
                        cell.borders(),
                        of_table.inside_horizontal(),
                        of_table.inside_vertical(),
                    );
                    let (first, last) = (column == 0, column + 1 == cells.len());
                    let sides = [
                        side(own.top(), edge(at == 0, of_table.top(), across)),
                        side(own.start(), edge(first, of_table.start(), down)),
                        side(
                            own.bottom(),
                            edge(at + 1 == rows.len(), of_table.bottom(), across),
                        ),
                        side(own.end(), edge(last, of_table.end(), down)),
                    ];
                    let margins = cell.margins().unwrap_or(table.props().cell_margins());
                    (sides, margins, cell.shading())
                })
                .collect()
        })
        .collect()
}

/// The tables of a document of the corpus, what their cells show, and what the translation
/// lists of the rows' exceptions.
fn tables(document: &Document) -> (Vec<Vec<Vec<Shown>>>, Vec<String>) {
    let translation = document.to_layout_ir();
    let tables = translation
        .document()
        .sections()
        .iter()
        .flat_map(|section| section.blocks())
        .filter_map(|block| match block {
            ir::Block::Table(table) => Some(shown(table)),
            _ => None,
        })
        .collect();
    let listed = translation
        .left_out()
        .iter()
        .map(ToString::to_string)
        .filter(|entry| entry.contains("exceptions"))
        .collect();
    (tables, listed)
}

#[test]
fn lays_the_copies_word_saved_out_as_their_documents() {
    for (name, count, excepted) in [
        ("E-table-cell-margins-nil", 4, 4),
        ("E-table-header-repeat-off", 5, 3),
        ("E-tables-joined-formats", 9, 8),
    ] {
        let [written, copy] = ["word-rules", "resaved/word-rules"].map(|folder| {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(format!("../../tests/corpus/{folder}/{name}.docx"));
            Document::open(path).unwrap()
        });
        let (expected, listed) = tables(&written);
        assert_eq!((expected.len(), listed.len()), (count, 0), "{name}");
        let (copied, listed) = tables(&copy);
        assert_eq!(copied, expected, "{name}");
        assert_eq!(listed, [""; 0], "{name}");
        // The copies are those with the exceptions.
        let rows = copy
            .sections()
            .flat_map(|section| section.blocks())
            .filter_map(|block| match block {
                Block::Table(table) => Some(table),
                _ => None,
            })
            .flat_map(|table| table.rows().collect::<Vec<_>>())
            .filter(|row| row.table_property_exceptions() != Default::default())
            .count();
        assert_eq!(rows, excepted, "{name}");
    }
}
