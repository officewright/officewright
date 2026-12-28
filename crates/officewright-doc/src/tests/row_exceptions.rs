//! What a row sets for itself in place of its table (`w:tblPrEx`), as Word writes it for
//! the rows of tables it joins, and the cell margins of a table style's conditional
//! formats.

use super::joined_formats::{OFF, ON, body_tables, in_style, parts, styles};
use super::table_styles::open_with;
use super::*;

/// A row of `cells` cells with these exceptions, none when empty, and these `w:trPr`
/// children.
fn row(exceptions: &str, properties: &str, cells: usize) -> String {
    let exceptions = if exceptions.is_empty() {
        String::new()
    } else {
        format!("<w:tblPrEx>{exceptions}</w:tblPrEx>")
    };
    format!(
        "<w:tr>{exceptions}<w:trPr>{properties}</w:trPr>{}</w:tr>",
        "<w:tc><w:p/></w:tc>".repeat(cells)
    )
}

/// A table with these `w:tblPr` children and rows, of three columns of 50 pt.
fn table(properties: &str, rows: &[String]) -> String {
    format!(
        "<w:tbl><w:tblPr>{properties}</w:tblPr><w:tblGrid>{}</w:tblGrid>{}</w:tbl>",
        r#"<w:gridCol w:w="1000"/>"#.repeat(3),
        rows.concat()
    )
}

/// What each row of a table in the style Joined is, its options and each row's own given.
fn row_parts(options: &str, rows: &[&str]) -> String {
    let rows: Vec<String> = rows.iter().map(|own| row(own, "", 3)).collect();
    parts(&table(&in_style("Joined", options), &rows))
}

#[test]
fn takes_the_options_a_row_sets_for_itself() {
    // A table of Word's w:tblLook with every option on or off, and rows with the other.
    assert_eq!(row_parts(ON, &["", "", "", ""]), "first A B last");
    // The bands start at the first row when its own options do not format it apart.
    assert_eq!(row_parts(ON, &[OFF, "", "", ""]), "- B A last");
    assert_eq!(row_parts(ON, &["", OFF, "", ""]), "first - B last");
    assert_eq!(row_parts(ON, &["", "", "", OFF]), "first A B -");
    assert_eq!(row_parts(OFF, &[ON, "", "", ""]), "first - - -");
    assert_eq!(row_parts(OFF, &["", ON, "", ""]), "- B - -");
    assert_eq!(row_parts(OFF, &["", "", "", ON]), "- - - last");
    // Cases 03 and 04 of the copy Word saved of word-rules/E-tables-joined-formats.docx,
    // by the w:cnfStyle Word wrote into each row.
    assert_eq!(
        row_parts(ON, &["", "", "", "", OFF, OFF, OFF, OFF]),
        "first A B A - - - -"
    );
    assert_eq!(
        row_parts(OFF, &["", "", "", "", ON, ON, ON, ON]),
        "- - - - A B A last"
    );
}

#[test]
fn reads_a_row_s_options_as_a_table_s() {
    // The mask of w:val, and one option written, which turns the others on: no bands.
    let mask = r#"<w:tblLook w:val="0600"/>"#;
    assert_eq!(row_parts(ON, &["", mask, "", ""]), "first - B last");
    let one = r#"<w:tblLook w:firstRow="0"/>"#;
    assert_eq!(row_parts(ON, &["", one, "", one]), "first - B last");
    // An empty w:tblLook turns them all off, that for no bands too, and so does one whose
    // values are not options.
    let empty = "<w:tblLook/>";
    let wrong = r#"<w:tblLook w:val="none" w:firstRow="maybe"/>"#;
    assert_eq!(row_parts(ON, &[empty, "", "", wrong]), "A B A B");
    // Exceptions without options leave the table's.
    let width = r#"<w:tblW w:w="100" w:type="dxa"/>"#;
    assert_eq!(row_parts(ON, &[width, width, "", ""]), "first A B last");
}

#[test]
fn takes_the_options_for_columns_a_row_sets_for_itself() {
    // What each cell of the second of two rows is: the first or the last column, the bands
    // A and B of columns of one, or `-`.
    let columns = |options: &str, own: &str| {
        let style = r#"<w:style w:type="table" w:styleId="Columns"><w:name w:val="Columns"/><w:tblPr><w:tblStyleColBandSize w:val="1"/></w:tblPr></w:style>"#;
        let rows = [row("", "", 4), row(own, "", 4)];
        let body = format!("{}<w:p/>", table(&in_style("Columns", options), &rows));
        let document = open_with(style, &body);
        let mut formats = document.formats();
        let tables = body_tables(&document);
        let row = tables[0].rows().nth(1).unwrap();
        let cells: Vec<String> = row
            .cells()
            .map(|cell| {
                let conditions = formats.cell_conditions(cell);
                let names: String = conditions
                    .iter()
                    .filter_map(|condition| match condition {
                        TableStyleCondition::FirstColumn => Some("first"),
                        TableStyleCondition::LastColumn => Some("last"),
                        TableStyleCondition::OddColumnBand => Some("A"),
                        TableStyleCondition::EvenColumnBand => Some("B"),
                        _ => None,
                    })
                    .collect();
                if names.is_empty() { "-".into() } else { names }
            })
            .collect();
        cells.join(" ")
    };
    let look = |first: u8, last: u8, no_bands: u8| {
        format!(
            r#"<w:tblLook w:firstRow="0" w:lastRow="0" w:firstColumn="{first}" w:lastColumn="{last}" w:noHBand="1" w:noVBand="{no_bands}"/>"#
        )
    };
    assert_eq!(columns(ON, ""), "first A B last");
    assert_eq!(columns(OFF, ""), "- - - -");
    assert_eq!(columns(ON, OFF), "- - - -");
    assert_eq!(columns(OFF, &look(1, 0, 1)), "first - - -");
    assert_eq!(columns(OFF, &look(0, 1, 1)), "- - - last");
    assert_eq!(columns(OFF, &look(0, 0, 0)), "A B A B");
    assert_eq!(columns(ON, &look(1, 1, 1)), "first - - last");
}

#[test]
fn takes_a_row_s_options_in_header_rows_and_joined_tables() {
    let properties = in_style("Joined", ON);
    // Two header rows, the second with no options on: still above the bands.
    let header = "<w:tblHeader/>";
    let rows = [
        row("", header, 3),
        row(OFF, header, 3),
        row("", "", 3),
        row("", "", 3),
    ];
    assert_eq!(parts(&table(&properties, &rows)), "first - A last");
    // Of joined tables, the first row and the last are those of them all.
    let plain = row("", "", 3);
    let first = table(&properties, &[row(OFF, "", 3), plain.clone()]);
    let last = table(&properties, &[plain, row(OFF, "", 3)]);
    assert_eq!(parts(&format!("{first}{last}")), "- B | A -");
}

#[test]
fn gives_a_row_the_row_properties_of_the_formats_its_own_options_turn_on() {
    let styles = format!(
        "{}{}",
        styles(),
        r#"<w:style w:type="table" w:styleId="Heads"><w:name w:val="Heads"/><w:tblStylePr w:type="firstRow"><w:trPr><w:tblHeader/></w:trPr></w:tblStylePr></w:style>"#
    );
    for (own, header) in [("", Some(true)), (OFF, None)] {
        let rows = [row(own, "", 1), row("", "", 1)];
        let body = format!("{}<w:p/>", table(&in_style("Heads", ON), &rows));
        let document = open_with(&styles, &body);
        let mut formats = document.formats();
        let tables = body_tables(&document);
        let first = tables[0].rows().next().unwrap();
        assert_eq!(formats.row_properties(first).header(), header);
    }
}

#[cfg(feature = "pdf")]
mod translated {
    //! In the layout IR.

    use officewright_core::Pt;
    use officewright_layout::ir;

    use super::super::joined_tables::{borders, joined, sides};
    use super::super::layout::translate;
    use super::*;

    const INHERIT: [&str; 4] = ["inherit"; 4];

    /// `w:tblCellMar` of these sides, each a name and a width in twips.
    fn margins(sides: &[(&str, i32)]) -> String {
        let sides: String = sides
            .iter()
            .map(|(side, width)| format!(r#"<w:{side} w:w="{width}" w:type="dxa"/>"#))
            .collect();
        format!("<w:tblCellMar>{sides}</w:tblCellMar>")
    }

    /// The translation of a table and a paragraph, with these styles.
    fn translated(styles: &str, body: &str) -> Translation {
        translate(&open_with(styles, &format!("{body}<w:p/>")))
    }

    /// The sides of the first and the last cell of each row: top, start, bottom, end.
    fn edges(translation: &Translation) -> Vec<[[String; 4]; 2]> {
        let rows = joined(translation).rows().iter();
        rows.map(|row| {
            let cells = row.cells();
            [&cells[0], &cells[cells.len() - 1]].map(sides)
        })
        .collect()
    }

    /// The margins of a cell, its table's where it has none: top, start, bottom, end.
    fn inside(table: &ir::Table, cell: &ir::Cell) -> [f64; 4] {
        let margins = cell.margins().unwrap_or(table.props().cell_margins());
        [
            margins.top(),
            margins.start(),
            margins.bottom(),
            margins.end(),
        ]
        .map(|margin| margin.0)
    }

    /// The margins of each cell of a table, row by row.
    fn all_inside(translation: &Translation) -> Vec<Vec<[f64; 4]>> {
        let table = joined(translation);
        let rows = table.rows().iter();
        rows.map(|row| row.cells().iter().map(|cell| inside(table, cell)).collect())
            .collect()
    }

    /// What the translation lists, with its place.
    fn left_out(translation: &Translation) -> Vec<String> {
        let entries = translation.left_out().iter();
        entries
            .map(|entry| {
                let location = entry.location().to_string();
                let place = location.strip_prefix("sections[0].blocks[0]");
                format!("{}: {}", place.unwrap_or(&location), entry.message())
            })
            .collect()
    }

    /// A table with borders of 1 pt whose row `at` of `count` has borders of 0.25, 0.5,
    /// 1.5, 2, 2.5 and 3 pt at the top, left, bottom, right, insideH and insideV.
    fn bordered(at: usize, count: usize) -> String {
        let own = borders([2, 4, 12, 16, 20, 24]);
        let rows: Vec<String> = (0..count)
            .map(|index| row(if index == at { &own } else { "" }, "", 3))
            .collect();
        table(&borders([8; 6]), &rows)
    }

    #[test]
    fn gives_a_row_the_borders_it_sets_for_itself() {
        // Above and below, an inside row has its own insideH; the first row its own top,
        // the last its own bottom, and the only row both.
        for (at, count, top, bottom) in [
            (0, 3, "0.25", "2.5"),
            (1, 3, "2.5", "2.5"),
            (2, 3, "2.5", "1.5"),
            (0, 1, "0.25", "1.5"),
        ] {
            let translation = translated("", &bordered(at, count));
            let edges = edges(&translation);
            assert_eq!(edges.len(), count);
            for (index, [first, last]) in edges.iter().enumerate() {
                if index == at {
                    assert_eq!(*first, [top, "0.5", bottom, "3"], "{at} of {count}");
                    assert_eq!(*last, [top, "3", bottom, "2"], "{at} of {count}");
                } else {
                    assert_eq!(
                        (first, last),
                        (&INHERIT.map(Into::into), &INHERIT.map(Into::into))
                    );
                }
            }
            assert_eq!(left_out(&translation), [""; 0]);
        }
    }

    /// The sides of every cell of a table's row.
    fn row_sides(translation: &Translation, at: usize) -> Vec<[String; 4]> {
        let row = &joined(translation).rows()[at];
        row.cells().iter().map(sides).collect()
    }

    #[test]
    fn leaves_the_sides_where_a_row_has_its_table_s_borders_to_the_table() {
        // A table with lines around it alone, whose middle row is longer than the others and
        // sets its left border: the layout draws the table's top and bottom border over and
        // under its last cell, which has none above or below it, and no line elsewhere.
        let rows = [
            row("", "", 2),
            row(&borders([0, 16, 0, 0, 0, 0]), "", 3),
            row("", "", 2),
        ];
        let translation = translated("", &table(&borders([8, 8, 8, 8, 0, 0]), &rows));
        let mut first = INHERIT;
        first[1] = "2";
        assert_eq!(row_sides(&translation, 1), [first, INHERIT, INHERIT]);
    }

    #[test]
    fn takes_a_row_s_outer_borders_where_no_cell_lies_across() {
        let own = borders([2, 4, 12, 16, 20, 24]);
        let sides_of = |rows: &[String], at: usize| {
            row_sides(&translated("", &table(&borders([8; 6]), rows)), at)
        };
        let (short, long) = (row("", "", 2), row("", "", 3));
        let excepted = row(&own, "", 3);
        // The top 0.25 pt and the bottom 1.5 pt beside a shorter row, insideH 2.5 pt else.
        let last = |above: &str, below: &str| [above, "3", below, "2"].map(str::to_owned);
        for (above, below, top, bottom) in [
            (&short, &short, "0.25", "1.5"),
            (&short, &long, "0.25", "2.5"),
            (&long, &short, "2.5", "1.5"),
            (&long, &long, "2.5", "2.5"),
        ] {
            let rows = [above.clone(), excepted.clone(), below.clone()];
            let sides = sides_of(&rows, 1);
            assert_eq!(sides[0], ["2.5", "0.5", "2.5", "3"]);
            assert_eq!(sides[1], ["2.5", "3", "2.5", "3"]);
            assert_eq!(sides[2], last(top, bottom));
        }
        // A row without cells is left out, so the one after it is the next.
        let empty = "<w:tr/>".to_owned();
        let rows = [
            short.clone(),
            empty.clone(),
            excepted.clone(),
            empty.clone(),
            short.clone(),
        ];
        let sides = sides_of(&rows, 1);
        assert_eq!(sides[1], ["2.5", "3", "2.5", "3"]);
        assert_eq!(sides[2], last("0.25", "1.5"));
        // Rows that start later, by a column the excepted row has a cell in.
        let later = row("", r#"<w:gridBefore w:val="1"/>"#, 2);
        let sides = sides_of(&[later.clone(), excepted.clone(), later], 1);
        assert_eq!(sides[0], ["0.25", "0.5", "1.5", "3"]);
        assert_eq!(sides[1], ["2.5", "3", "2.5", "3"]);
        // An excepted row that starts later, past the one cell above and below it.
        let one = row("", "", 1);
        let late = row(&own, r#"<w:gridBefore w:val="1"/>"#, 2);
        let sides = sides_of(&[one.clone(), late, one], 1);
        assert_eq!(sides[0], ["0.25", "0.5", "1.5", "3"]);
        assert_eq!(sides[1], last("0.25", "1.5"));
        // A cell with others across from a part of it alone has one border there: insideH.
        let wide = row(&own, "", 2).replace(
            "</w:tc><w:tc>",
            r#"</w:tc><w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr>"#,
        );
        let sides = sides_of(&[short.clone(), wide.clone(), short], 1);
        assert_eq!(sides[1], last("2.5", "2.5"));
        let far = row("", r#"<w:gridBefore w:val="2"/>"#, 1);
        let sides = sides_of(&[far.clone(), wide.clone(), far], 1);
        assert_eq!(sides[1], last("2.5", "2.5"));
        // A cell that continues a merge above and below counts with the one it widens.
        let cell = |properties: &str| {
            format!("<w:tc><w:tcPr>{properties}</w:tcPr><w:p><w:r><w:t>c</w:t></w:r></w:p></w:tc>")
        };
        let merging = [r#"<w:hMerge w:val="restart"/>"#, "<w:hMerge/>"];
        let merged = format!("<w:tr>{}{}</w:tr>", cell(""), merging.map(cell).concat());
        let sides = sides_of(&[merged.clone(), excepted.clone(), merged], 1);
        assert_eq!(sides[2], last("2.5", "2.5"));
        // The span counts of a cell above and below too.
        let covering = wide.replace(&format!("<w:tblPrEx>{own}</w:tblPrEx>"), "");
        let sides = sides_of(&[covering.clone(), excepted, covering], 1);
        assert_eq!(sides[2], last("2.5", "2.5"));
    }

    #[test]
    fn gives_a_joined_table_s_cells_past_the_one_above_an_outer_border() {
        // The second table is wider than the first: 150 pt in columns of 50 pt after 75 pt in
        // one. Its second cell has the first table's across from a part of it, its third none.
        let sides_after = |columns: &[u32], second: [u32; 6]| {
            let grid: String = columns
                .iter()
                .map(|width| format!(r#"<w:gridCol w:w="{width}"/>"#))
                .collect();
            let first = table(&borders([8, 8, 8, 8, 0, 0]), &[row("", "", columns.len())])
                .replace(&r#"<w:gridCol w:w="1000"/>"#.repeat(3), &grid);
            let second = table(&borders(second), &[row("", "", 3), row("", "", 3)]);
            let translation = translated("", &format!("{first}{second}"));
            [1, 2].map(|at| row_sides(&translation, at))
        };
        let sides_under = |second: [u32; 6]| sides_after(&[1500], second);
        // Borders as the first table's are left to the layout, which draws the outer border
        // over the third cell; they are so too where the left one alone is another.
        assert_eq!(
            sides_under([8, 8, 8, 8, 0, 0]),
            [vec![INHERIT; 3], vec![INHERIT; 3]]
        );
        let mut start = INHERIT;
        start[1] = "2";
        let rows = vec![start, INHERIT, INHERIT];
        assert_eq!(sides_under([8, 16, 8, 8, 0, 0]), [rows.clone(), rows]);
        // Borders of its own throughout: the top over the third cell alone.
        assert_eq!(
            sides_under([2, 4, 12, 16, 20, 24]),
            [
                [
                    ["2.5", "0.5", "2.5", "3"],
                    ["2.5", "3", "2.5", "3"],
                    ["0.25", "3", "2.5", "2"]
                ],
                [
                    ["2.5", "0.5", "1.5", "3"],
                    ["2.5", "3", "1.5", "3"],
                    ["2.5", "3", "1.5", "2"]
                ]
            ]
        );
        // After a table of 50 pt in two columns, only the first cell has cells above it.
        let [under, _] = sides_after(&[500, 500], [2, 4, 12, 16, 20, 24]);
        let tops: Vec<&str> = under.iter().map(|sides| sides[0].as_str()).collect();
        assert_eq!(tops, ["2.5", "0.25", "0.25"]);
    }

    #[test]
    fn counts_the_cells_of_columns_without_a_width_in_joined_tables() {
        // Two columns of 75 pt in the first table, of 1 pt lines; the second's have no width
        // or one of them alone has, so that its cells take the first's columns one by one.
        let grid = |columns: &str, table: String| {
            table.replace(&r#"<w:gridCol w:w="1000"/>"#.repeat(3), columns)
        };
        let [none, zero, wide] =
            ["", r#" w:w="0""#, r#" w:w="1500""#].map(|width| format!("<w:gridCol{width}/>"));
        let box_of = |size: u32| borders([size, size, size, size, 0, 0]);
        let of = |count: usize| row("", "", count);
        let first = grid(&wide.repeat(2), table(&box_of(8), &[of(2)]));
        for columns in [
            none.repeat(2),
            zero.repeat(2),
            format!("{none}{wide}"),
            format!("{wide}{zero}"),
        ] {
            // Lines of 2 pt around the second table alone, but at its top, where it has the
            // first's cells above it; a third table as the first after it.
            let second = grid(&columns, table(&box_of(16), &[of(2), of(2), of(2)]));
            let translation = translated("", &format!("{first}{second}{first}"));
            let [start, end] = [1, 3].map(|side| {
                let mut sides = INHERIT;
                sides[side] = "2";
                sides
            });
            for at in 1..4 {
                assert_eq!(
                    row_sides(&translation, at),
                    [start, end],
                    "{columns}, row {at}"
                );
            }
            assert_eq!(row_sides(&translation, 4), [INHERIT; 2], "{columns}");
        }
        // Lines all of its own: its last cell has none above or below it beside a shorter
        // row, and one at its bottom, where the third table has two cells of three.
        let own = borders([2, 4, 12, 16, 20, 24]);
        let second = grid(&none.repeat(3), table(&own, &[of(3), of(2), of(3)]));
        let third = grid(&wide.repeat(2), table(&own, &[of(2), of(2)]));
        let translation = translated("", &format!("{first}{second}{third}"));
        let ends = |at: usize| {
            let sides = row_sides(&translation, at).into_iter();
            sides
                .map(|[top, _, bottom, _]| format!("{top} {bottom}"))
                .collect::<Vec<_>>()
        };
        assert_eq!(ends(1), ["2.5 2.5", "2.5 2.5", "0.25 1.5"]);
        assert_eq!(ends(2), ["2.5 2.5", "2.5 2.5"]);
        assert_eq!(ends(3), ["2.5 2.5", "2.5 2.5", "0.25 1.5"]);
        assert_eq!(ends(4), ["2.5 2.5", "2.5 2.5"]);
        assert_eq!(ends(5), ["2.5 1.5", "2.5 1.5"]);
    }

    #[test]
    fn lays_a_row_s_borders_over_its_table_s_and_its_style_s() {
        // The style gives the right border, the table the left, the row the inside ones.
        let style = format!(
            r#"<w:style w:type="table" w:styleId="Lines"><w:name w:val="Lines"/><w:tblPr>{}</w:tblPr></w:style>"#,
            borders([8, 8, 8, 16, 8, 8])
        );
        let own = borders([0, 0, 0, 0, 24, 12]);
        let properties = format!(
            r#"<w:tblStyle w:val="Lines"/>{}"#,
            borders([0, 4, 0, 0, 0, 0])
        );
        let body = table(
            &properties,
            &[row("", "", 2), row(&own, "", 2), row("", "", 2)],
        );
        let edges = edges(&translated(&style, &body));
        // The sides the row leaves out stay the table's.
        assert_eq!(edges[1][0], ["3", "inherit", "3", "1.5"]);
        assert_eq!(edges[1][1], ["3", "1.5", "3", "inherit"]);
        assert_eq!(edges[2][0], INHERIT);
    }

    #[test]
    fn keeps_a_cell_s_own_borders_over_those_of_its_row() {
        // A cell's none is looked up in the table, so in the row; a border of the row that
        // is nil, or none, is so for its cells, and one of a style that is not one is none,
        // as a table's is over its style's.
        let own = r#"<w:tblBorders><w:left w:val="nil"/><w:right w:val="none"/><w:insideH w:val="wrong"/><w:insideV w:val="single" w:sz="4"/></w:tblBorders>"#;
        let cell = r#"<w:tcPr><w:tcBorders><w:top w:val="double" w:sz="24"/><w:end w:val="none"/></w:tcBorders></w:tcPr>"#;
        let excepted = row(own, "", 2).replacen("<w:tc>", &format!("<w:tc>{cell}"), 1);
        let body = table(
            &borders([8; 6]),
            &[row("", "", 2), excepted, row("", "", 2)],
        );
        let edges = edges(&translated("", &body));
        assert_eq!(edges[1][0], ["3", "nil", "none", "0.5"]);
        assert_eq!(edges[1][1], ["none", "0.5", "none", "none"]);
    }

    #[test]
    fn gives_a_row_the_cell_margins_it_sets_for_itself() {
        // The table's margins 1, 2, 3 and 4 pt; a row with another at the top alone, at the
        // left as nil, which is 0 as for a table, and at the right with a width that is not
        // one, which leaves the table's. A cell's own margin wins, its others the row's.
        let of_table = margins(&[("top", 20), ("left", 40), ("bottom", 60), ("right", 80)]);
        let top = margins(&[("top", 200)]);
        let rest = r#"<w:tblCellMar><w:left w:w="5" w:type="nil"/><w:right w:w="wide" w:type="dxa"/></w:tblCellMar>"#;
        let cell = r#"<w:tcPr><w:tcMar><w:bottom w:w="300" w:type="dxa"/></w:tcMar></w:tcPr>"#;
        let excepted = row(&top, "", 2).replacen("<w:tc>", &format!("<w:tc>{cell}"), 1);
        let rows = [row("", "", 1), excepted, row(rest, "", 1), row("", "", 1)];
        let translation = translated("", &table(&of_table, &rows));
        let plain = [1.0, 2.0, 3.0, 4.0];
        assert_eq!(
            all_inside(&translation),
            [
                vec![plain],
                vec![[10.0, 2.0, 15.0, 4.0], [10.0, 2.0, 3.0, 4.0]],
                vec![[1.0, 0.0, 3.0, 4.0]],
                vec![plain],
            ]
        );
        // The rows around it take the table's, and no row but for its margins is changed.
        let table = joined(&translation);
        assert_eq!(table.rows()[0].cells()[0].margins(), None);
        for row in table.rows() {
            assert_eq!(sides(&row.cells()[0]), INHERIT);
        }
        assert_eq!(left_out(&translation), [""; 0]);
    }

    #[test]
    fn leaves_the_shading_of_a_row_with_exceptions_to_its_table() {
        // The table's own is drawn under all its cells.
        let shading = r#"<w:shd w:val="clear" w:fill="FF0000"/>"#;
        let own = format!("{}{}", borders([4; 6]), margins(&[("left", 0)]));
        let translation = translated("", &table(shading, &[row(&own, "", 1)]));
        let table = joined(&translation);
        assert!(table.props().shading().is_some());
        assert_eq!(table.rows()[0].cells()[0].shading(), None);
    }

    #[test]
    fn keeps_a_joined_table_s_shading_in_a_row_with_exceptions() {
        // The first table has none, so the second's goes to its cells.
        let shading = r#"<w:shd w:val="clear" w:fill="FF0000"/>"#;
        let rows = [row("", "", 1), row(&margins(&[("left", 0)]), "", 1)];
        let body = format!("{}{}", table("", &rows), table(shading, &rows));
        let translation = translated("", &body);
        let rows = joined(&translation).rows().iter();
        let shaded: Vec<bool> = rows.map(|row| row.cells()[0].shading().is_some()).collect();
        assert_eq!(shaded, [false, false, true, true]);
    }

    #[test]
    fn lays_a_row_s_cell_margins_over_its_style_s() {
        // As Word's copy of word-rules/E-table-cell-margins-nil.docx has them, the table with
        // the same: the style's 10 pt on the other sides. The first and the last row, and a
        // header row, which stays one.
        let style = format!(
            r#"<w:style w:type="table" w:styleId="Ten"><w:name w:val="Ten"/><w:tblPr>{}</w:tblPr></w:style>"#,
            margins(&[("top", 200), ("left", 200), ("bottom", 200), ("right", 200)])
        );
        let (left, bottom) = (margins(&[("left", 0)]), margins(&[("bottom", 40)]));
        let rows = [
            row(&left, "<w:tblHeader/>", 1),
            row("", "", 1),
            row(&bottom, "", 1),
        ];
        let translation = translated(&style, &table(r#"<w:tblStyle w:val="Ten"/>"#, &rows));
        assert_eq!(
            all_inside(&translation).concat(),
            [[10.0, 0.0, 10.0, 10.0], [10.0; 4], [10.0, 10.0, 2.0, 10.0]]
        );
        assert!(joined(&translation).rows()[0].header());
    }

    #[test]
    fn keeps_the_place_of_the_cells_of_a_row_with_exceptions() {
        // A column before the row's cells, a cell over two columns, and a cell of the
        // second row merged with the one above it, which takes its own row's borders.
        let own = format!(
            "{}{}",
            borders([8, 16, 8, 8, 8, 8]),
            margins(&[("left", 100)])
        );
        let merged = |value: &str| {
            row("", "", 1).replace(
                "<w:tc>",
                &format!(
                    r#"<w:tc><w:tcPr><w:gridSpan w:val="2"/><w:vMerge w:val="{value}"/></w:tcPr>"#
                ),
            )
        };
        let before = r#"<w:trPr><w:gridBefore w:val="1"/></w:trPr>"#;
        let place = |row: String| row.replace("<w:trPr></w:trPr>", before);
        let continues = place(merged("continue"))
            .replace("<w:tr>", &format!("<w:tr><w:tblPrEx>{own}</w:tblPrEx>"));
        let rows = [place(merged("restart")), continues, row("", "", 3)];
        let translation = translated("", &table(&borders([4; 6]), &rows));
        let rows = joined(&translation).rows();
        for row in &rows[..2] {
            assert_eq!((row.grid_before(), row.grid_after()), (1, 0));
            assert_eq!(row.cells().len(), 1);
            assert_eq!(row.cells()[0].grid_span(), 2);
        }
        let cell = &rows[1].cells()[0];
        assert_eq!(cell.vertical_merge(), ir::VerticalMerge::Continue);
        assert_eq!(sides(cell), ["1", "2", "1", "1"]);
        assert_eq!(cell.margins().unwrap().start(), Pt(5.0));
        assert_eq!(sides(&rows[0].cells()[0]), INHERIT);
        assert_eq!(sides(&rows[2].cells()[0]), INHERIT);
    }

    #[test]
    fn lays_the_exceptions_of_a_joined_table_s_row_over_its_own_table_s() {
        // The first table's borders are 1 pt, the second's 2 pt; the last row of each sets
        // its inside ones to 0.5 pt, and its left margin.
        let own = format!(
            "{}{}",
            borders([0, 0, 0, 0, 4, 4]),
            margins(&[("left", 100)])
        );
        let rows = [row("", "", 1), row(&own, "", 1)];
        let first = table(&borders([8; 6]), &rows);
        let second = table(
            &format!("{}{}", borders([16; 6]), margins(&[("right", 200)])),
            &rows,
        );
        let translation = translated("", &format!("{first}{second}"));
        let edges: Vec<[String; 4]> = edges(&translation)
            .into_iter()
            .map(|[first, _]| first)
            .collect();
        assert_eq!(edges[0], INHERIT);
        assert_eq!(edges[1], ["0.5", "inherit", "0.5", "inherit"]);
        assert_eq!(edges[2], ["2"; 4]);
        assert_eq!(edges[3], ["0.5", "2", "2", "2"]);
        assert_eq!(
            all_inside(&translation).concat(),
            [
                [0.0, 5.4, 0.0, 5.4],
                [0.0, 5.0, 0.0, 5.4],
                [0.0, 5.4, 0.0, 10.0],
                [0.0, 5.0, 0.0, 10.0]
            ]
        );
    }

    #[test]
    fn lists_only_the_exceptions_it_does_not_apply() {
        let all = concat!(
            r#"<w:tblW w:w="5000" w:type="dxa"/><w:jc w:val="center"/>"#,
            r#"<w:tblCellSpacing w:w="40" w:type="dxa"/><w:tblInd w:w="300" w:type="dxa"/>"#,
            r#"<w:shd w:val="clear" w:fill="FF0000"/><w:tblLayout w:type="fixed"/>"#
        );
        let entry = |at: usize, names: &str| {
            format!(
                ".rows[{at}]: the row's table property exceptions ({names}) are not applied; the table's are used"
            )
        };
        let listed =
            |properties: &str, rows: &[String]| left_out(&translated("", &table(properties, rows)));
        // Word takes the width, the indent and the layout from the first row alone.
        let applied = format!("{}{}{OFF}", borders([4; 6]), margins(&[("left", 0)]));
        let rows = [
            row(&format!("{applied}{all}"), "", 1),
            row(&format!("{applied}{all}"), "", 1),
            row(&applied, "", 1),
        ];
        assert_eq!(
            listed("", &rows),
            [
                entry(0, "width, layout, indent, alignment, shading, cell spacing"),
                entry(1, "alignment, shading, cell spacing"),
            ]
        );
        // Those that are the table's anyway change nothing; nor does a layout of autofit,
        // which Word ignores, or an element a w:tblPrEx may not hold.
        let same = all.replace(r#"<w:shd w:val="clear" w:fill="FF0000"/>"#, "");
        assert_eq!(listed(&same, &[row(&same, "", 1)]), [""; 0]);
        let rest = r#"<w:tblLayout w:type="autofit"/><w:tblStyle w:val="None"/><w:bidiVisual/><w:tblpPr w:tblpX="100"/>"#;
        let fixed = r#"<w:tblLayout w:type="fixed"/>"#;
        for properties in ["", fixed] {
            assert_eq!(listed(properties, &[row(rest, "", 1)]), [""; 0]);
        }
        // One alone, for the place of its name.
        for (element, name) in [
            (r#"<w:tblW w:w="50" w:type="pct"/>"#, "width"),
            (r#"<w:jc w:val="right"/>"#, "alignment"),
            (
                r#"<w:tblCellSpacing w:w="40" w:type="dxa"/>"#,
                "cell spacing",
            ),
            (r#"<w:tblInd w:w="-40" w:type="dxa"/>"#, "indent"),
            (r#"<w:shd w:val="clear" w:fill="FF0000"/>"#, "shading"),
            (fixed, "layout"),
        ] {
            assert_eq!(listed("", &[row(element, "", 1)]), [entry(0, name)]);
        }
    }

    #[test]
    fn frames_the_cells_of_a_row_that_stand_apart_and_lists_its_outer_borders() {
        // Where cells stand apart, the frames show a row's own borders between cells, at the
        // table's edges too, and the outline is the table's alone: the row's own there is
        // listed, where the row lies beside it.
        let listed = |sizes: [[u32; 6]; 3], spacing: &str| {
            let rows = sizes.map(|sizes| row(&borders(sizes), "", 2));
            let properties = format!("{spacing}{}", borders([8; 6]));
            let translation = translated("", &table(&properties, &rows));
            let frames = [0, 1, 2].map(|row| row_sides(&translation, row));
            (frames, left_out(&translation))
        };
        let apart = r#"<w:tblCellSpacing w:w="100" w:type="dxa"/>"#;
        let entry = |at: usize| {
            format!(
                ".rows[{at}]: the row's table property exceptions (outer borders) are not applied; the table's are used"
            )
        };
        let (frames, entries) = listed([[8, 8, 8, 8, 4, 12]; 3], apart);
        for row in &frames {
            assert_eq!(
                row[..],
                [["0.5", "1.5", "0.5", "1.5"], ["0.5", "1.5", "0.5", "1.5"]]
            );
        }
        assert!(entries.is_empty(), "{entries:?}");
        // Top, left, bottom and right: the sides are beside every row, the top beside the
        // first and the bottom beside the last.
        let (own, sides) = ([8; 6], [[0, 1, 2], [0, 1, 2]]);
        for (at, rows) in [(0, &[0][..]), (1, &sides[0]), (2, &[2]), (3, &sides[1])] {
            let mut other = own;
            other[at] = 24;
            let expected: Vec<String> = rows.iter().map(|&row| entry(row)).collect();
            assert_eq!(listed([other; 3], apart).1, expected, "side {at}");
            assert!(listed([other; 3], "").1.is_empty(), "side {at}");
        }
        // A row that sets no borders loses none, though its own table's are not the outline's:
        // the entry of the joined tables names those.
        let [first, second] =
            [8, 24].map(|size| format!("{apart}{}", borders([size, size, size, size, 8, 8])));
        let first = table(&first, &[row("", "", 2)]);
        let second = table(&second, &[row(&margins(&[("left", 100)]), "", 2)]);
        let entries = left_out(&translated("", &format!("{first}{second}")));
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert!(!entries[0].contains("(outer borders)"), "{entries:?}");
    }

    #[test]
    fn frames_the_cells_of_a_joined_table_s_row_that_stand_apart_with_the_row_s_borders() {
        // The second table is like the first; its last row has borders of its own, and its
        // right and bottom ones lie beside the outline, which is the first table's.
        let own = borders([24, 8, 24, 16, 4, 12]);
        let apart = r#"<w:tblCellSpacing w:w="100" w:type="dxa"/>"#;
        let properties = format!("{apart}{}", borders([8; 6]));
        let first = table(&properties, &[row("", "", 2)]);
        let second = table(&properties, &[row("", "", 2), row(&own, "", 2)]);
        let translation = translated("", &format!("{first}{second}"));
        assert_eq!(row_sides(&translation, 0), [INHERIT; 2]);
        assert_eq!(row_sides(&translation, 1), [INHERIT; 2]);
        assert_eq!(
            row_sides(&translation, 2),
            [["0.5", "1.5", "0.5", "1.5"]; 2]
        );
        assert_eq!(
            left_out(&translation),
            [
                ".rows[2]: the row's table property exceptions (outer borders) are not applied; the table's are used"
            ]
        );
    }

    #[test]
    fn compares_the_exceptions_of_a_joined_table_s_row_with_the_first_table_s() {
        // The IR's table is aligned as the first; the second is centred.
        let [start, center] = ["left", "center"].map(|jc| format!(r#"<w:jc w:val="{jc}"/>"#));
        let second = table(&center, &[row(&start, "", 1), row(&center, "", 1)]);
        let body = format!("{}{second}", table(&start, &[row("", "", 1)]));
        let listed = left_out(&translated("", &body));
        let of_rows: Vec<&str> = listed
            .iter()
            .filter_map(|entry| entry.split_once(": the row's table property exceptions ("))
            .map(|(place, _)| place)
            .collect();
        assert_eq!(of_rows, [".rows[2]"]);
    }

    #[test]
    fn takes_the_first_row_with_cells_for_the_table_s_first() {
        // Its top border is the table's, and its width would count.
        let own = format!(
            r#"<w:tblW w:w="5000" w:type="dxa"/>{}"#,
            borders([2, 4, 12, 16, 20, 24])
        );
        let rows = ["<w:tr/>".to_owned(), row(&own, "", 1), row(&own, "", 1)];
        let translation = translated("", &table(&borders([8; 6]), &rows));
        assert_eq!(row_sides(&translation, 0), [["0.25", "0.5", "2.5", "2"]]);
        assert_eq!(
            left_out(&translation),
            [
                ".rows[0]: a row without cells is left out",
                ".rows[0]: the row's table property exceptions (width) are not applied; the table's are used"
            ]
        );
    }

    /// The style Parts, based on Under: Under gives margins of 10 pt and, in the first row,
    /// a top margin of 1 pt and a left one of 2 pt; Parts gives the first row a left margin of
    /// 3 pt, the first column a bottom one of 4 pt, the last column a top one of 5 pt, and the
    /// bands of rows a right one of 6 pt.
    fn parts_style() -> String {
        let part = |kind: &str, sides: &[(&str, i32)]| {
            format!(
                r#"<w:tblStylePr w:type="{kind}"><w:tblPr>{}</w:tblPr></w:tblStylePr>"#,
                margins(sides)
            )
        };
        let whole = margins(&[("top", 200), ("left", 200), ("bottom", 200), ("right", 200)]);
        format!(
            r#"<w:style w:type="table" w:styleId="Under"><w:name w:val="Under"/><w:tblPr>{whole}</w:tblPr>{}</w:style><w:style w:type="table" w:styleId="Parts"><w:name w:val="Parts"/><w:basedOn w:val="Under"/><w:tblPr><w:tblStyleRowBandSize w:val="1"/></w:tblPr>{}{}{}{}</w:style>"#,
            part("firstRow", &[("top", 20), ("left", 40)]),
            part("firstRow", &[("left", 60)]),
            part("firstCol", &[("bottom", 80), ("left", 500)]),
            part("lastCol", &[("top", 100)]),
            part("band1Horz", &[("right", 120), ("top", 500)]),
        )
    }

    #[test]
    fn gives_the_cells_of_a_format_s_part_its_cell_margins_in_words_order() {
        let rows = [row("", "", 3), row("", "", 3), row("", "", 3)];
        let look = ON.replace(r#"w:lastRow="1""#, r#"w:lastRow="0""#);
        let translation = translated(&parts_style(), &table(&in_style("Parts", &look), &rows));
        assert_eq!(
            all_inside(&translation),
            [
                // The first row over the columns; the column's bottom stays.
                vec![
                    [1.0, 3.0, 4.0, 10.0],
                    [1.0, 3.0, 10.0, 10.0],
                    [1.0, 3.0, 10.0, 10.0]
                ],
                // The odd band, the columns over it.
                vec![
                    [25.0, 25.0, 4.0, 6.0],
                    [25.0, 10.0, 10.0, 6.0],
                    [5.0, 10.0, 10.0, 6.0]
                ],
                // The even band, which has no format.
                vec![[10.0, 25.0, 4.0, 10.0], [10.0; 4], [5.0, 10.0, 10.0, 10.0]],
            ]
        );
        assert_eq!(left_out(&translation), [""; 0]);
        // A cell no format gives margins has none of its own; without the options, no cell.
        let table_of = |look: &str| table(&in_style("Parts", look), &rows);
        assert_eq!(joined(&translation).rows()[2].cells()[1].margins(), None);
        let off = translated(&parts_style(), &table_of(OFF));
        for cell in joined(&off).rows().iter().flat_map(|row| row.cells()) {
            assert_eq!(cell.margins(), None);
        }
    }

    #[test]
    fn lays_written_cell_margins_over_those_of_a_conditional_format() {
        // The first row's format gives the top 1 pt and the left 3 pt; the table writes the
        // top, the row the left, and the second cell the bottom.
        let cell = r#"<w:tcPr><w:tcMar><w:bottom w:w="300" w:type="dxa"/></w:tcMar></w:tcPr>"#;
        let only_first_row = r#"<w:tblLook w:firstRow="1" w:lastRow="0" w:firstColumn="0" w:lastColumn="0" w:noHBand="1" w:noVBand="1"/>"#;
        let styled = |own: &str, exceptions: &str| {
            let first = row(exceptions, "", 2).replacen(
                "</w:tc><w:tc>",
                &format!("</w:tc><w:tc>{cell}"),
                1,
            );
            let properties = format!(r#"<w:tblStyle w:val="Parts"/>{own}{only_first_row}"#);
            let body = table(&properties, &[first, row("", "", 1)]);
            all_inside(&translated(&parts_style(), &body))
        };
        let (top, left) = (margins(&[("top", 400)]), margins(&[("left", 600)]));
        assert_eq!(
            styled("", ""),
            [
                vec![[1.0, 3.0, 10.0, 10.0], [1.0, 3.0, 15.0, 10.0]],
                vec![[10.0; 4]]
            ]
        );
        assert_eq!(
            styled(&top, ""),
            [
                vec![[20.0, 3.0, 10.0, 10.0], [20.0, 3.0, 15.0, 10.0]],
                vec![[20.0, 10.0, 10.0, 10.0]]
            ]
        );
        assert_eq!(
            styled(&top, &left),
            [
                vec![[20.0, 30.0, 10.0, 10.0], [20.0, 30.0, 15.0, 10.0]],
                vec![[20.0, 10.0, 10.0, 10.0]]
            ]
        );
        // The row's over the table's, on the same side.
        assert_eq!(styled(&left, &margins(&[("left", 0)]))[0][0][1], 0.0);
    }

    #[test]
    fn names_the_table_properties_of_conditional_formats_it_does_not_apply() {
        let listed = |properties: &str| {
            let style = format!(
                r#"<w:style w:type="table" w:styleId="Some"><w:name w:val="Some"/><w:tblStylePr w:type="firstRow"><w:tblPr>{properties}</w:tblPr></w:tblStylePr></w:style>"#
            );
            let body = table(&in_style("Some", ON), &[row("", "", 1)]);
            left_out(&translated(&style, &body))
        };
        let entry = |names: &str| {
            format!(
                ": the table properties ({names}) of the table style's conditional formats are not applied"
            )
        };
        assert_eq!(listed(&margins(&[("left", 0)])), [""; 0]);
        let elements = [
            (r#"<w:jc w:val="center"/>"#.to_owned(), "alignment"),
            (r#"<w:tblInd w:w="40" w:type="dxa"/>"#.to_owned(), "indent"),
            (borders([4; 6]), "borders"),
            (
                r#"<w:shd w:val="clear" w:fill="FF0000"/>"#.to_owned(),
                "shading",
            ),
            (
                r#"<w:tblCellSpacing w:w="40" w:type="dxa"/>"#.to_owned(),
                "cell spacing",
            ),
        ];
        for (element, name) in &elements {
            assert_eq!(listed(element), [entry(name)]);
        }
        let (all, names): (Vec<String>, Vec<&str>) = elements.into_iter().unzip();
        assert_eq!(listed(&all.concat()), [entry(&names.join(", "))]);
    }
}
