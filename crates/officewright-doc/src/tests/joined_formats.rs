//! The conditional formats of tables that Word joins into one (#758): tables of one style
//! count their rows together, as Word's reference of
//! `word-rules/E-tables-joined-formats.docx` shows.

use super::table_styles::{group_borders, open_with, side_widths};
use super::*;

/// A `w:tblLook` with every option on, or off.
pub(super) const ON: &str = r#"<w:tblLook w:firstRow="1" w:lastRow="1" w:firstColumn="1" w:lastColumn="1" w:noHBand="0" w:noVBand="0"/>"#;
pub(super) const OFF: &str = r#"<w:tblLook w:firstRow="0" w:lastRow="0" w:firstColumn="0" w:lastColumn="0" w:noHBand="1" w:noVBand="1"/>"#;

/// The styles Joined and Other, banding rows by one, and Pairs, banding rows by two, each
/// shading the first and last row and column and the row bands.
pub(super) fn styles() -> String {
    [("Joined", 1), ("Other", 1), ("Pairs", 2)]
        .iter()
        .map(|(id, band)| {
            let parts: String = [
                ("firstRow", "808080"),
                ("lastRow", "969696"),
                ("firstCol", "ACACAC"),
                ("lastCol", "BEBEBE"),
                ("band1Horz", "D0D0D0"),
                ("band2Horz", "E8E8E8"),
            ]
            .iter()
            .map(|(kind, fill)| {
                format!(r#"<w:tblStylePr w:type="{kind}"><w:tcPr><w:shd w:val="clear" w:fill="{fill}"/></w:tcPr></w:tblStylePr>"#)
            })
            .collect();
            format!(r#"<w:style w:type="table" w:styleId="{id}"><w:name w:val="{id}"/><w:tblPr><w:tblStyleRowBandSize w:val="{band}"/></w:tblPr>{parts}</w:style>"#)
        })
        .collect()
}

/// A table of `columns` columns with these `w:tblPr` children, a row for each of `rows`,
/// which says whether it is a header row.
fn table_of(properties: &str, rows: &[bool], columns: usize) -> String {
    let cells = "<w:tc><w:p/></w:tc>".repeat(columns);
    let rows: String = rows
        .iter()
        .map(|header| {
            let header = if *header {
                "<w:trPr><w:tblHeader/></w:trPr>"
            } else {
                ""
            };
            format!("<w:tr>{header}{cells}</w:tr>")
        })
        .collect();
    format!("<w:tbl><w:tblPr>{properties}</w:tblPr><w:tblGrid/>{rows}</w:tbl>")
}

/// The `w:tblStyle` of a style, then `look`.
pub(super) fn in_style(style: &str, look: &str) -> String {
    format!(r#"<w:tblStyle w:val="{style}"/>{look}"#)
}

/// A table of three columns in the style Joined with every option on.
fn joined(rows: usize) -> String {
    table_of(&in_style("Joined", ON), &vec![false; rows], 3)
}

/// The tables among `blocks`, those in content controls too, in document order.
fn tables_of<'a>(blocks: impl Iterator<Item = Block<'a>> + 'a) -> Vec<Table<'a>> {
    let blocks: Box<dyn Iterator<Item = Block<'a>> + 'a> = Box::new(blocks);
    blocks
        .flat_map(|block| match block {
            Block::Table(table) => vec![table],
            Block::ContentControl(control) => tables_of(control.blocks()),
            _ => Vec::new(),
        })
        .collect()
}

/// The tables of the body.
pub(super) fn body_tables(document: &Document) -> Vec<Table<'_>> {
    document
        .sections()
        .flat_map(|section| tables_of(section.blocks()))
        .collect()
}

/// What the row of a cell is, by the conditions the cell meets: `first`, `last`, the
/// bands `A` and `B`, or `-`; joined by `+` when it is several.
fn row_part(conditions: &[TableStyleCondition]) -> String {
    let names: Vec<&str> = conditions
        .iter()
        .filter_map(|condition| match condition {
            TableStyleCondition::FirstRow => Some("first"),
            TableStyleCondition::LastRow => Some("last"),
            TableStyleCondition::OddRowBand => Some("A"),
            TableStyleCondition::EvenRowBand => Some("B"),
            _ => None,
        })
        .collect();
    if names.is_empty() {
        "-".to_owned()
    } else {
        names.join("+")
    }
}

/// What each row of `tables` is, the tables separated by `|`.
fn parts_of<'a>(formats: &mut Formats<'a>, tables: &[Table<'a>]) -> String {
    let tables: Vec<String> = tables
        .iter()
        .map(|table| {
            let rows: Vec<String> = table
                .rows()
                .filter_map(|row| row.cells().next())
                .map(|cell| row_part(&formats.cell_conditions(cell)))
                .collect();
            rows.join(" ")
        })
        .collect();
    tables.join(" | ")
}

/// What each row of the body's tables is, in a document of these blocks with the styles
/// of [`styles`].
pub(super) fn parts(body: &str) -> String {
    let document = open_with(&styles(), &format!("{body}<w:p/>"));
    parts_of(&mut document.formats(), &body_tables(&document))
}

#[test]
fn counts_the_rows_of_two_joined_tables_of_one_style_as_word_does() {
    // Word's reference of word-rules/E-tables-joined-formats.docx: the fill of every cell,
    // and the w:cnfStyle of every row of the copy Word saved.
    let four = [false; 4];
    let header = [true, false, false, false];
    let on = in_style("Joined", ON);
    let off = in_style("Joined", OFF);
    let joined_with = |second: String| parts(&format!("{}{second}", joined(4)));
    // Case 01, every option on; the bands run on through both tables.
    assert_eq!(joined_with(joined(4)), "first A B A | B A B last");
    // Cases 02 and 06, the second table in another style, or without one, which gives no
    // size of bands.
    assert_eq!(
        joined_with(table_of(&in_style("Other", ON), &four, 3)),
        "first A B last | first A B last"
    );
    assert_eq!(
        joined_with(table_of(ON, &four, 3)),
        "first A B last | first - - last"
    );
    // Case 03, the second table's options off: the first table has no last row.
    assert_eq!(
        joined_with(table_of(&off, &four, 3)),
        "first A B A | - - - -"
    );
    // Case 04, the first table's options off: the second table has no first row, and its
    // options do not move the bands by one.
    assert_eq!(
        parts(&format!("{}{}", table_of(&off, &four, 3), joined(4))),
        "- - - - | A B A last"
    );
    // Not in the reference: after an odd number of rows the bands still count from the
    // first table's first row, a hypothesis (case 09 of E-tables-joined-bands, #1042).
    let five = table_of(&off, &[false; 5], 3);
    assert_eq!(
        parts(&format!("{five}{}", joined(4))),
        "- - - - - | B A B last"
    );
    // Case 05, a header row at the top of each table.
    let headed = table_of(&on, &header, 3);
    assert_eq!(
        parts(&format!("{headed}{headed}")),
        "first A B A | B A B last"
    );
    // Case 07, the second table of four columns.
    assert_eq!(
        joined_with(table_of(&on, &four, 4)),
        "first A B A | B A B last"
    );
    // Case 08, one table of eight rows.
    assert_eq!(parts(&joined(8)), "first A B A B A B last");
    // Case 09, five rows, then four.
    assert_eq!(
        parts(&format!("{}{}", joined(5), joined(4))),
        "first A B A B | A B A last"
    );
}

#[test]
fn counts_the_columns_of_each_joined_table_on_its_own() {
    // Case 07 of E-tables-joined-formats for the first and last columns; the bands of
    // columns count so too, which no reference shows yet.
    let column_style = r#"<w:style w:type="table" w:styleId="Columns"><w:name w:val="Columns"/><w:tblPr><w:tblStyleColBandSize w:val="1"/></w:tblPr></w:style>"#;
    let table = |columns| table_of(&in_style("Columns", ON), &[false; 2], columns);
    let document = open_with(column_style, &format!("{}{}<w:p/>", table(3), table(5)));
    let mut formats = document.formats();
    let columns: Vec<String> = body_tables(&document)
        .iter()
        .flat_map(|table| table.rows())
        .map(|row| {
            let cells: Vec<&str> = row
                .cells()
                .map(|cell| {
                    let conditions = formats.cell_conditions(cell);
                    let of = |condition| conditions.contains(&condition);
                    match () {
                        () if of(TableStyleCondition::FirstColumn) => "first",
                        () if of(TableStyleCondition::LastColumn) => "last",
                        () if of(TableStyleCondition::OddColumnBand) => "A",
                        () if of(TableStyleCondition::EvenColumnBand) => "B",
                        () => "-",
                    }
                })
                .collect();
            cells.join(" ")
        })
        .collect();
    assert_eq!(
        columns,
        [
            "first A last",
            "first A last",
            "first A B A last",
            "first A B A last"
        ]
    );
    // The corners are those of the joined table's first and last rows.
    let corners = [
        TableStyleCondition::TopLeftCell,
        TableStyleCondition::TopRightCell,
        TableStyleCondition::BottomLeftCell,
        TableStyleCondition::BottomRightCell,
    ];
    let cornered: Vec<Vec<usize>> = body_tables(&document)
        .iter()
        .flat_map(|table| table.rows())
        .map(|row| {
            let cells = row.cells().enumerate();
            cells
                .filter(|(_, cell)| {
                    let conditions = formats.cell_conditions(*cell);
                    corners.iter().any(|corner| conditions.contains(corner))
                })
                .map(|(column, _)| column)
                .collect()
        })
        .collect();
    assert_eq!(cornered, [vec![0, 2], vec![], vec![], vec![0, 4]]);
}

#[test]
fn counts_three_tables_together_and_a_run_that_another_style_interrupts_apart() {
    // Hypotheses, which word-rules/E-tables-joined-bands.docx asks Word about (#758).
    let (four, one) = (joined(4), joined(1));
    assert_eq!(
        parts(&format!("{four}{four}{four}")),
        "first A B A | B A B A | B A B last"
    );
    assert_eq!(
        parts(&format!("{four}{one}{four}")),
        "first A B A | B | A B A last"
    );
    assert_eq!(
        parts(&format!("{four}{four}{one}")),
        "first A B A | B A B A | last"
    );
    let other = table_of(&in_style("Other", ON), &[false; 4], 3);
    assert_eq!(
        parts(&format!("{four}{other}{four}")),
        "first A B last | first A B last | first A B last"
    );
    assert_eq!(
        parts(&format!("{other}{four}{four}")),
        "first A B last | first A B A | B A B last"
    );
    // The options of a table between the first and the last format only its own rows, and
    // the bands count on through them.
    let off = table_of(&in_style("Joined", OFF), &[false; 3], 3);
    assert_eq!(
        parts(&format!("{four}{off}{four}")),
        "first A B A | - - - | A B A last"
    );
}

#[test]
fn bands_the_rows_of_joined_tables_by_the_style_s_band_size() {
    // A band of two rows that begins in one table goes on in the next. No reference shows
    // it yet.
    let pairs = |look: &str, rows: usize| table_of(&in_style("Pairs", look), &vec![false; rows], 3);
    assert_eq!(
        parts(&format!("{}{}", pairs(ON, 4), pairs(ON, 6))),
        "first A A B | B A A B B last"
    );
    assert_eq!(
        parts(&format!("{}{}", pairs(OFF, 5), pairs(ON, 6))),
        "- - - - - | A B B A A last"
    );
}

#[test]
fn goes_on_with_the_header_rows_at_the_top_in_the_next_table() {
    // A table all of header rows, then one that begins with a header row: these are the
    // header rows at the top of the joined table; no reference shows it yet.
    let table = |look: &str, rows: &[bool]| table_of(&in_style("Joined", look), rows, 3);
    let second = table(ON, &[true, false, false]);
    assert_eq!(
        parts(&format!("{}{second}", table(ON, &[true, true]))),
        "first first | first A last"
    );
    // Header rows below another row are none of them.
    assert_eq!(
        parts(&format!("{}{second}", table(ON, &[true, false]))),
        "first A | B A last"
    );
    // A row takes the first row's format by its own table's options only, and the bands
    // start below the header rows by the first table's.
    let row_bands = r#"<w:tblLook w:firstRow="0" w:lastRow="0" w:firstColumn="0" w:lastColumn="0" w:noHBand="0" w:noVBand="1"/>"#;
    assert_eq!(
        parts(&format!(
            "{}{}",
            table(ON, &[true]),
            table(row_bands, &[true, false, false])
        )),
        "first | - A B"
    );
    assert_eq!(
        parts(&format!("{}{second}", table(row_bands, &[true]))),
        "A | B A last"
    );
}

#[test]
fn compares_the_styles_in_effect_of_joined_tables() {
    // Tables without a w:tblStyle, or with one that names no table style, have the default
    // table style. Word saves two tables without one as one table
    // (word-rules/E-table-header-repeat-off.docx, case 03), as it does two of one style.
    let default = r#"<w:style w:type="table" w:default="1" w:styleId="Plain"><w:name w:val="Plain"/><w:tblPr><w:tblStyleRowBandSize w:val="1"/></w:tblPr></w:style>"#;
    let styles = format!("{default}{}", styles());
    let parts = |styles: &str, first: &str, second: &str| {
        let table = |properties: &str| table_of(properties, &[false; 3], 2);
        let body = format!("{}{}<w:p/>", table(first), table(second));
        let document = open_with(styles, &body);
        parts_of(&mut document.formats(), &body_tables(&document))
    };
    let together = "first A B | A B last";
    let apart = "first A last | first A last";
    assert_eq!(parts(&styles, ON, ON), together);
    assert_eq!(parts(&styles, ON, &in_style("Plain", ON)), together);
    assert_eq!(parts(&styles, &in_style("Unknown", ON), ON), together);
    assert_eq!(parts(&styles, ON, &in_style("Joined", ON)), apart);
    // Without a default table style they have none, which gives no bands.
    assert_eq!(parts("", ON, ON), "first - - | - - last");
}

#[test]
fn leaves_tables_without_rows_out_of_those_it_counts() {
    // The translation leaves them out of the joined table: neither their style nor their
    // options count.
    let four = joined(4);
    let empty = |style: &str, look: &str| table_of(&in_style(style, look), &[], 3);
    for between in [empty("Joined", ON), empty("Other", ON)] {
        assert_eq!(
            parts(&format!("{four}{between}{four}")),
            "first A B A |  | B A B last"
        );
    }
    let (off, four) = (empty("Joined", OFF), &four);
    assert_eq!(
        parts(&format!("{off}{four}{four}{off}")),
        " | first A B A | B A B last | "
    );
}

#[test]
fn gives_the_borders_of_a_format_to_the_joined_table_s_group_of_cells() {
    // A format's borders go around its group of cells in the joined table and inside it,
    // so the seam of two tables is inside the groups that go on through it. No reference
    // shows it yet.
    let style = |kind: &str| {
        format!(
            r#"<w:style w:type="table" w:styleId="Group"><w:name w:val="Group"/><w:tblPr><w:tblStyleRowBandSize w:val="2"/><w:tblStyleColBandSize w:val="1"/></w:tblPr><w:tblStylePr w:type="{kind}">{}</w:tblStylePr></w:style>"#,
            group_borders()
        )
    };
    // The top and the bottom borders of the cell at `column` of each row of two tables: 1
    // and 1.5 pt at the edges of the group, 3 pt inside it.
    let borders_with = |kind: &str, tables: [(&str, &[bool]); 2], column: usize| {
        let body: String = tables
            .iter()
            .map(|(look, rows)| {
                let look = in_style("Group", &format!("<w:tblLook {look}/>"));
                table_of(&look, rows, 3)
            })
            .collect();
        let document = open_with(&style(kind), &format!("{body}<w:p/>"));
        let mut formats = document.formats();
        let cells: Vec<TableCell<'_>> = body_tables(&document)
            .iter()
            .flat_map(|table| table.rows())
            .filter_map(|row| row.cells().nth(column))
            .collect();
        cells
            .into_iter()
            .map(|cell| {
                let [top, bottom, _, _] = side_widths(&mut formats, cell);
                (top.unwrap_or(0.0), bottom.unwrap_or(0.0))
            })
            .collect::<Vec<_>>()
    };
    let borders = |kind: &str, look: &str, [first, second]: [&[bool]; 2], column: usize| {
        borders_with(kind, [(look, first), (look, second)], column)
    };
    let look = |on: &str| {
        let off = r#"w:firstRow="0" w:lastRow="0" w:firstColumn="0" w:lastColumn="0" w:noHBand="1" w:noVBand="1""#;
        match on {
            "noHBand" | "noVBand" => {
                off.replace(&format!(r#"w:{on}="1""#), &format!(r#"w:{on}="0""#))
            }
            _ => off.replace(&format!(r#"w:{on}="0""#), &format!(r#"w:{on}="1""#)),
        }
    };
    let (row, two): (&[bool], &[bool]) = (&[false], &[false; 2]);
    let (none, top, inside, bottom, whole) =
        ((0.0, 0.0), (1.0, 3.0), (3.0, 3.0), (3.0, 1.5), (1.0, 1.5));
    // Columns go on through both tables.
    for (kind, option, column) in [
        ("firstCol", "firstColumn", 0),
        ("lastCol", "lastColumn", 2),
        ("band1Vert", "noVBand", 0),
    ] {
        assert_eq!(
            borders(kind, &look(option), [two, two], column),
            [top, inside, inside, bottom],
            "{kind}"
        );
    }
    // A band of two rows across the seam is one group.
    assert_eq!(
        borders("band1Horz", &look("noHBand"), [row, two], 0),
        [top, bottom, none]
    );
    // The first row is the first table's, the last the second's.
    assert_eq!(
        borders("firstRow", &look("firstRow"), [two, two], 0),
        [whole, none, none, none]
    );
    assert_eq!(
        borders("lastRow", &look("lastRow"), [two, two], 0),
        [none, none, none, whole]
    );
    // The last row lies below the bands: the row before it ends one, in another table too.
    let bands_and_last_row = look("noHBand").replace(r#"w:lastRow="0""#, r#"w:lastRow="1""#);
    assert_eq!(
        borders("band1Horz", &bands_and_last_row, [row, row], 0),
        [whole, none]
    );
    // So it does when only the second table's options have a last row.
    assert_eq!(
        borders_with(
            "band1Horz",
            [(&look("noHBand"), row), (&bands_and_last_row, row)],
            0
        ),
        [whole, none]
    );
    // Header rows that go on in the second table are one group.
    assert_eq!(
        borders("firstRow", &look("firstRow"), [&[true], &[true, false]], 0),
        [top, bottom, none]
    );
}

#[test]
fn gives_the_rows_and_the_text_of_joined_tables_their_formats() {
    // The row properties and what the style gives text go by the same parts.
    let style = r#"<w:style w:type="table" w:styleId="Row"><w:name w:val="Row"/><w:tblStylePr w:type="firstRow"><w:rPr><w:b/></w:rPr><w:trPr><w:cantSplit/></w:trPr></w:tblStylePr></w:style>"#;
    let table = table_of(&in_style("Row", ON), &[false; 2], 1);
    let document = open_with(style, &format!("{table}{table}<w:p/>"));
    let mut formats = document.formats();
    let rows: Vec<TableRow<'_>> = body_tables(&document)
        .iter()
        .flat_map(|table| table.rows())
        .collect();
    let given: Vec<(bool, bool)> = rows
        .iter()
        .map(|&row| {
            let Some(Block::Paragraph(paragraph)) =
                row.cells().next().and_then(|cell| cell.blocks().next())
            else {
                panic!("a paragraph");
            };
            (
                formats.row_properties(row).cant_split() == Some(true),
                formats.paragraph_mark(paragraph).bold(),
            )
        })
        .collect();
    assert_eq!(
        given,
        [(true, true), (false, false), (false, false), (false, false)]
    );
}

/// What stands between two tables, and whether they are joined all the same.
const BETWEEN: [(&str, bool); 8] = [
    ("", true),
    // A custom XML element is seen through: around nothing, it is nothing.
    (r#"<w:customXml w:element="x"></w:customXml>"#, true),
    ("<w:p/>", false),
    (r#"<w:bookmarkStart w:id="1" w:name="b"/>"#, false),
    (r#"<w:bookmarkEnd w:id="1"/>"#, false),
    (r#"<w:permEnd w:id="1"/>"#, false),
    (
        r#"<w:p><w:pPr><w:rPr><w:del w:id="1" w:author="a"/></w:rPr></w:pPr></w:p>"#,
        false,
    ),
    ("<w:sdt><w:sdtContent><w:p/></w:sdtContent></w:sdt>", false),
];

#[test]
fn counts_together_only_tables_with_nothing_between_them() {
    for (between, together) in BETWEEN {
        let expected = if together {
            "first A | B last"
        } else {
            "first last | first last"
        };
        assert_eq!(
            parts(&format!("{}{between}{}", joined(2), joined(2))),
            expected,
            "{between}"
        );
    }
    // A table after a custom XML element follows the tables in it, while those of a
    // content control follow only each other.
    let two = format!("{}{}", joined(2), joined(2));
    let xml = format!(
        r#"<w:customXml w:element="x">{two}</w:customXml>{}"#,
        joined(1)
    );
    assert_eq!(parts(&xml), "first A | B A | last");
    let control = |inside: &str| format!("<w:sdt><w:sdtContent>{inside}</w:sdtContent></w:sdt>");
    assert_eq!(
        parts(&format!("{}{}{}", joined(2), control(&two), joined(2))),
        "first last | first A | B last | first last"
    );
    // Not even with nothing in the cells, whose paragraphs would come between the tables.
    for table in [joined(2), joined(2).replace("<w:p/>", "")] {
        let one = control(&table);
        assert_eq!(parts(&format!("{one}{one}")), "first last | first last");
    }
}

/// A `w:tblpPr` that makes a table float, and one that Word ignores.
const FLOATING: &str = r#"<w:tblpPr w:vertAnchor="text" w:horzAnchor="margin" w:tblpY="475"/>"#;
const IGNORED: &str = "<w:tblpPr/>";

/// A table of two rows in the style Joined, every option on, with this `w:tblpPr`.
fn positioned(position: &str) -> String {
    let look = format!("{position}{ON}");
    table_of(&in_style("Joined", &look), &[false; 2], 3)
}

#[test]
fn counts_a_floating_table_by_itself() {
    let (table, floating) = (positioned(""), positioned(FLOATING));
    assert_eq!(
        parts(&format!("{table}{floating}{table}{table}{floating}")),
        "first last | first last | first A | B last | first last"
    );
    // One whose position Word ignores is in the text.
    assert_eq!(
        parts(&format!("{table}{}", positioned(IGNORED))),
        "first A | B last"
    );
}

/// The parts of the rows of the tables of every story: `body` holds the blocks `inside`
/// it, in the place `place` names.
fn parts_in(place: &str, inside: &str) -> String {
    let root = |name: &str, inside: &str| format!(r#"<w:{name} xmlns:w="{W}">{inside}</w:{name}>"#);
    let styles = ("styles", "styles.xml", root("styles", &styles()));
    let blocks = format!("{inside}<w:p/>");
    let (body, part) = match place {
        "cell" => (
            format!("<w:tbl><w:tr><w:tc>{blocks}</w:tc></w:tr></w:tbl><w:p/>"),
            None,
        ),
        "text box" => (
            format!(
                r#"<w:p><w:r><w:pict xmlns:v="urn:schemas-microsoft-com:vml"><v:shape style="width:100pt;height:50pt"><v:textbox><w:txbxContent>{blocks}</w:txbxContent></v:textbox></v:shape></w:pict></w:r></w:p>"#
            ),
            None,
        ),
        "header" => (
            r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rId1"/></w:sectPr>"#
                .to_owned(),
            Some(("header", "header1.xml", root("hdr", &blocks))),
        ),
        _ => (
            r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#.to_owned(),
            Some((
                "footnotes",
                "footnotes.xml",
                root(
                    "footnotes",
                    &format!(r#"<w:footnote w:id="1">{blocks}</w:footnote>"#),
                ),
            )),
        ),
    };
    let parts: Vec<_> = std::iter::once(styles).chain(part).collect();
    let document = with_parts(&body, &parts);
    let first = document.sections().next().unwrap();
    let tables = match place {
        "cell" => {
            let row = body_tables(&document)[0].rows().next().unwrap();
            tables_of(row.cells().next().unwrap().blocks())
        }
        "text box" => {
            let Some(Block::Paragraph(paragraph)) = first.blocks().next() else {
                panic!("a paragraph");
            };
            let run = paragraph.runs().next().unwrap();
            let Some(RunContent::VmlDrawing(drawing)) = run.content().next() else {
                panic!("a VML drawing");
            };
            tables_of(drawing.text_boxes().next().unwrap().blocks())
        }
        "header" => tables_of(first.header(HeaderFooterKind::Default).unwrap().blocks()),
        _ => tables_of(document.footnote(1).unwrap().blocks()),
    };
    parts_of(&mut document.formats(), &tables)
}

#[test]
fn counts_joined_tables_in_cells_text_boxes_headers_and_notes() {
    let table = positioned("");
    for place in ["cell", "text box", "header", "note"] {
        assert_eq!(
            parts_in(place, &format!("{table}{table}")),
            "first A | B last",
            "{place}"
        );
        // Word ignores the position of a table in a note, which does not float (MS-OI29500
        // §17.4.57(b)). It ignores that of a table in a text box too, which floats here
        // all the same (#1041).
        let expected = if place == "note" {
            "first A | B last"
        } else {
            "first last | first last"
        };
        assert_eq!(
            parts_in(place, &format!("{table}{}", positioned(FLOATING))),
            expected,
            "{place}"
        );
    }
}

#[test]
fn counts_joined_tables_in_rows_and_cells_that_a_content_control_wraps() {
    // As a repeating section of a form has them.
    let control = |inside: &str| format!("<w:sdt><w:sdtContent>{inside}</w:sdtContent></w:sdt>");
    let cell = format!("<w:tc>{}{}<w:p/></w:tc>", joined(2), joined(2));
    let row = |inside: &str| format!("<w:tr>{inside}</w:tr>");
    for (wrapped, inside) in [
        ("the row", control(&row(&cell))),
        ("the cell", row(&control(&cell))),
        ("both", control(&row(&control(&cell)))),
    ] {
        let body = format!("<w:tbl><w:tblPr/><w:tblGrid/>{inside}</w:tbl><w:p/>");
        let document = open_with(&styles(), &body);
        let outer = body_tables(&document)[0].rows().next().unwrap();
        let tables = tables_of(outer.cells().next().unwrap().blocks());
        assert_eq!(
            parts_of(&mut document.formats(), &tables),
            "first A | B last",
            "{wrapped}"
        );
    }
}

#[test]
fn gives_a_last_row_its_row_properties_as_its_own_table_s_options_say() {
    let style = r#"<w:style w:type="table" w:styleId="Row"><w:name w:val="Row"/><w:tblStylePr w:type="lastRow"><w:trPr><w:cantSplit/></w:trPr></w:tblStylePr></w:style>"#;
    let kept = |first: &str, second: &str| {
        let table = |look| table_of(&in_style("Row", look), &[false; 2], 1);
        let document = open_with(style, &format!("{}{}<w:p/>", table(first), table(second)));
        let mut formats = document.formats();
        body_tables(&document)
            .iter()
            .flat_map(|table| table.rows())
            .map(|row| formats.row_properties(row).cant_split() == Some(true))
            .collect::<Vec<bool>>()
    };
    assert_eq!(kept(ON, ON), [false, false, false, true]);
    assert_eq!(kept(OFF, ON), [false, false, false, true]);
    assert_eq!(kept(ON, OFF), [false; 4]);
}

#[test]
fn counts_the_rows_of_many_joined_tables_once() {
    // 2,000 joined tables of two rows, with tables without rows among them, asked in
    // either order: each row is counted once for all the tables, not once per table.
    const TABLES: usize = 2_000;
    let pair = format!("{}{}", joined(2), joined(0));
    let document = open_with(&styles(), &format!("{}<w:p/>", pair.repeat(TABLES)));
    let tables = body_tables(&document);
    assert_eq!(tables.len(), 2 * TABLES);
    let ask = |tables: &mut dyn Iterator<Item = &Table<'_>>| {
        let mut formats = document.formats();
        let mut lasts = 0;
        for table in tables {
            formats.table_properties(*table);
            for cell in table.rows().flat_map(|row| row.cells()) {
                let conditions = formats.cell_conditions(cell);
                lasts += usize::from(conditions.contains(&TableStyleCondition::LastRow));
            }
        }
        // Three cells of one last row, however many tables.
        assert_eq!(lasts, 3);
        assert_eq!(formats.work().tables, 2 * TABLES);
        assert_eq!(formats.work().counted_rows, 2 * TABLES);
    };
    ask(&mut tables.iter());
    ask(&mut tables.iter().rev());
}

#[cfg(feature = "pdf")]
mod translated {
    //! The formats in the layout IR's joined table.

    use officewright_layout::ir;

    use super::super::layout::translate;
    use super::*;

    /// The fill of the middle cell of each row of each table among the first section's
    /// blocks, `-` for none, the tables separated by `|`.
    fn fills(body: &str) -> String {
        let document = open_with(&styles(), &format!("{body}<w:p/>"));
        let translation = translate(&document);
        let tables: Vec<String> = translation.document().sections()[0]
            .blocks()
            .iter()
            .filter_map(|block| match block {
                ir::Block::Table(table) => Some(table),
                _ => None,
            })
            .map(|table| {
                let rows: Vec<String> = table
                    .rows()
                    .iter()
                    .map(|row| match row.cells()[1].shading() {
                        Some(shading) => match shading.fill() {
                            ir::ColorValue::Rgb(color) => format!("{:02X}", color.red()),
                            other => format!("{other:?}"),
                        },
                        None => "-".to_owned(),
                    })
                    .collect();
                rows.join(" ")
            })
            .collect();
        tables.join(" | ")
    }

    #[test]
    fn fills_the_rows_of_a_joined_table_as_word_does() {
        // Cases 01, 03 and 04 of word-rules/E-tables-joined-formats.docx: the first row's
        // fill is 80, the last's 96, the bands' D0 and E8.
        let off = table_of(&in_style("Joined", OFF), &[false; 4], 3);
        let on = joined(4);
        assert_eq!(fills(&format!("{on}{on}")), "80 D0 E8 D0 E8 D0 E8 96");
        assert_eq!(fills(&format!("{on}{off}")), "80 D0 E8 D0 - - - -");
        assert_eq!(fills(&format!("{off}{on}")), "- - - - D0 E8 D0 96");
    }

    #[test]
    fn counts_together_the_tables_the_translation_joins() {
        // One IR table has one first row and one last row; two have two of each.
        let (table, floating) = (positioned(""), positioned(FLOATING));
        let bodies = BETWEEN
            .iter()
            .map(|(between, together)| (format!("{table}{between}{table}"), *together))
            .chain([
                (format!("{table}{floating}"), false),
                (format!("{floating}{table}"), false),
                (format!("{floating}{floating}"), false),
                (format!("{table}{}", positioned(IGNORED)), true),
                (format!("{table}{}{table}", joined(0)), true),
            ]);
        for (body, together) in bodies {
            let expected = if together {
                "80 D0 E8 96"
            } else {
                "80 96 | 80 96"
            };
            assert_eq!(fills(&body), expected, "{body}");
        }
        // The first of the tables joined does not go on with the floating one before it.
        assert_eq!(
            fills(&format!("{floating}{table}{table}")),
            "80 96 | 80 D0 E8 96"
        );
    }
}
