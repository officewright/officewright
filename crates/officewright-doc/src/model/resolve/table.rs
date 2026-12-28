//! What table styles give tables, rows and cells (ECMA-376 Part 1, §17.7.6): the style
//! with the styles it is based on, its conditional formats for the parts of the table
//! that the table's `w:tblLook` turns on, and the table's own properties over them.
//!
//! The parts of each table (which rows and cells are its first row, its bands, its
//! corners) are worked out once per table, for all its rows and cells at once, so asking
//! about every cell of a table costs one pass over the table. Tables that Word joins into
//! one count their rows together where they have one style ([`CountedRows`]); their rows
//! are counted once for all of them.

use std::collections::HashMap;
use std::sync::Arc;

use super::character::CharacterLevel;
use super::paragraph::ParagraphLevel;
use super::{Formats, Layer, style_index};
use crate::model::table_properties::GroupEdges;
use crate::model::{
    CellMargins, Document, Kind, Node, Style, StyleKind, Table, TableBorders, TableCell,
    TableCellProperties, TableLook, TableProperties, TableRow, TableRowProperties,
    TableStyleCondition,
};

/// The conditional formats Word applies, in the order it applies them, later ones over
/// earlier ones (MS-OI29500 §17.7.6.6(a)); the whole table's it ignores (§17.18.89(a)).
const ORDER: [TableStyleCondition; 12] = [
    TableStyleCondition::OddRowBand,
    TableStyleCondition::EvenRowBand,
    TableStyleCondition::OddColumnBand,
    TableStyleCondition::EvenColumnBand,
    TableStyleCondition::FirstColumn,
    TableStyleCondition::LastColumn,
    TableStyleCondition::FirstRow,
    TableStyleCondition::LastRow,
    TableStyleCondition::TopLeftCell,
    TableStyleCondition::TopRightCell,
    TableStyleCondition::BottomLeftCell,
    TableStyleCondition::BottomRightCell,
];

/// The bit of a condition in a set of conditions: its place in [`ORDER`].
fn bit(condition: TableStyleCondition) -> u16 {
    ORDER
        .iter()
        .position(|&known| known == condition)
        .map_or(0, |place| 1 << place)
}

/// The table, row and cell properties one part of a table style gives, and what it
/// gives the paragraphs and runs of its cells.
#[derive(Clone, Debug, Default)]
struct TablePart {
    table: TableProperties,
    row: TableRowProperties,
    cell: TableCellProperties,
    paragraph: ParagraphLevel,
    character: CharacterLevel,
}

impl TablePart {
    fn overlay(&mut self, above: &Self) {
        self.table.overlay(&above.table);
        self.row.overlay(&above.row);
        self.cell.overlay(&above.cell);
        self.paragraph.overlay(&above.paragraph);
        self.character.overlay(&above.character);
    }
}

/// What a table style gives the paragraphs and runs of the cells that meet a set of its
/// conditions: the style's own, then its conditional formats', in Word's order
/// ([`ORDER`]). In the hierarchy of a paragraph in a cell it lies between the document
/// defaults and the paragraph's list level and style (ECMA-376 Part 1, §17.7.2).
#[derive(Debug)]
pub(super) struct TableText {
    /// Tells the layers apart, for the caches of what lies over them.
    pub(super) id: u64,
    pub(super) paragraph: ParagraphLevel,
    pub(super) character: CharacterLevel,
}

/// What a table style gives with the styles it is based on: its own properties, and each
/// conditional format it has, by its place in [`ORDER`], boxed so that a style with few
/// formats takes little room.
#[derive(Clone, Debug, Default)]
pub(super) struct TableStyleLevel {
    whole: TablePart,
    conditions: [Option<Box<TablePart>>; 12],
}

impl Layer for TableStyleLevel {
    fn of_style(document: &Document, index: usize) -> Self {
        let Some(data) = document.styles.styles.get(index) else {
            return Self::default();
        };
        let style = Style::from_data(document, data);
        if style.kind() != StyleKind::Table {
            return Self::default();
        }
        let mut level = Self {
            whole: TablePart {
                table: style.table_properties().of_table_style(false),
                row: style.row_properties().of_table_style(),
                cell: style.cell_properties().of_table_style(false),
                paragraph: ParagraphLevel::of_table_style(&style.paragraph_properties()),
                character: CharacterLevel::of(&style.run_properties()),
            },
            ..Self::default()
        };
        // Of two conditional formats of one type, the first counts, as for elements
        // written twice elsewhere; our choice, not yet confirmed against Word (#172).
        let mut seen = 0u16;
        for format in style.conditional_formats() {
            // Word neither applies nor keeps a whole-table conditional format (MS-OI29500
            // §17.18.89(a)).
            if format.condition() == TableStyleCondition::WholeTable {
                continue;
            }
            let bit = bit(format.condition());
            if seen & bit != 0 {
                continue;
            }
            seen |= bit;
            let part = TablePart {
                table: format.table_properties().of_table_style(true),
                row: format.row_properties().of_table_style(),
                cell: format.cell_properties().of_table_style(true),
                paragraph: ParagraphLevel::of_table_style(&format.paragraph_properties()),
                character: CharacterLevel::of(&format.run_properties()),
            };
            if let Some(slot) = ORDER
                .iter()
                .position(|&known| known == format.condition())
                .and_then(|place| level.conditions.get_mut(place))
            {
                *slot = Some(Box::new(part));
            }
        }
        level
    }

    fn overlay(&mut self, above: &Self) {
        self.whole.overlay(&above.whole);
        for (below, above) in self.conditions.iter_mut().zip(&above.conditions) {
            if let Some(above) = above {
                below.get_or_insert_with(Box::default).overlay(above);
            }
        }
    }
}

/// What is worked out once per table: its style's level, its properties in effect, and
/// the conditions each of its rows and cells meets.
#[derive(Debug)]
pub(super) struct TableContext {
    style: Option<Arc<TableStyleLevel>>,
    /// The place of the table's style among the styles.
    style_index: Option<usize>,
    properties: TableProperties,
    /// The cell margins the table itself writes, without its style's.
    margins: Option<CellMargins>,
    look: TableLook,
    rows: HashMap<u32, RowPlace>,
    cells: HashMap<u32, CellPlace>,
}

/// Where a row is among the parts of its table.
#[derive(Clone, Debug, Default)]
struct RowPlace {
    /// The conditions the row meets.
    conditions: u16,
    /// The cell margins the row sets for itself (`w:tblPrEx`); boxed, as few rows do.
    margins: Option<Box<CellMargins>>,
}

/// Where a cell is among the parts of its table.
#[derive(Clone, Copy, Debug, Default)]
struct CellPlace {
    /// The conditions the cell meets.
    conditions: u16,
    /// The conditions any cell of its row meets.
    row: u16,
    /// Its row, by its place among the document's nodes.
    row_index: u32,
    /// For each condition the cell meets, by its place in [`ORDER`], 4 bits: whether the
    /// cell's top, bottom, start and end lie on the edges of the condition's group of
    /// cells.
    edges: u64,
}

const TOP: u64 = 1;
const BOTTOM: u64 = 2;
const START: u64 = 4;
const END: u64 = 8;

impl CellPlace {
    fn meets(&mut self, condition: TableStyleCondition, edges: u64) {
        let bit = bit(condition);
        self.conditions |= bit;
        self.edges |= edges << (4 * bit.trailing_zeros());
    }

    fn edges(self, place: usize) -> GroupEdges {
        let edges = self.edges >> (4 * place);
        GroupEdges {
            top: edges & TOP != 0,
            bottom: edges & BOTTOM != 0,
            start: edges & START != 0,
            end: edges & END != 0,
        }
    }
}

/// How many [`TableText`]s the resolver keeps at a time, with the style chains laid over
/// them: one per table style and set of conditions that cells use, so a few per table
/// style in practice.
const MAX_TABLE_TEXTS: usize = 256;

/// The cell a paragraph is in, the innermost; none for one in no cell.
fn cell_of(document: &Document, node: &Node) -> Option<u32> {
    let mut current = node;
    for _ in 0..document.nodes.len() {
        let parent = document.node(current.parent)?;
        match parent.kind {
            Kind::Cell => return Some(current.parent),
            Kind::Table { .. } | Kind::Row => return None,
            _ => current = parent,
        }
    }
    None
}

/// Where a table's rows are among those its style's formats for the first row, the last
/// row and the row bands count: its own, or, for tables that Word joins into one
/// ([`JoinedTables`](crate::model::JoinedTables)), those of the tables of its style that
/// follow each other. Word's reference of `word-rules/E-tables-joined-formats.docx` shows
/// it, in the fills and in the `w:cnfStyle` of the copy Word saved (#758):
///
/// - two tables of one style have one first row, one last row and bands that run on
///   through both (cases 01, 05, 07 and 09), while a table of another style, or without
///   one beside a table that has one, counts by itself (cases 02 and 06);
/// - each row takes the options of its own table's `w:tblLook`, which the copy writes as the
///   row's own (`w:tblPrEx`, [`row_look`]), so the last row is
///   formatted when the last table's options say so, whatever the first table's do (case
///   03), and nothing formats the first row of a table after the first, whose options do
///   not move the bands either (case 04).
///
/// Word saves two tables without a `w:tblStyle` as one table
/// (`word-rules/E-table-header-repeat-off.docx`, case 03), as it does two of one style and
/// not two of different styles.
///
/// Hypotheses, which no reference shows yet (#1042):
///
/// - the first table's options, or those its first row sets for itself, say whether the
///   bands start below the first row: bands that start again in the second table would look
///   the same in case 04, whose first table has four rows;
/// - the style compared is the one in effect: a table without a `w:tblStyle` counts together
///   with one that names the default table style, or a style the document does not have;
/// - three tables or more count as two do, and tables of one style with one of another
///   between them do not count together;
/// - the header rows at the top (`w:tblHeader`) may go on in the next table;
/// - the groups of cells whose edges a format's borders follow go on from table to table, as
///   its rows do;
/// - rows that a tracked change deletes count, as they are drawn.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct CountedRows {
    /// How many rows the tables before it have.
    before: usize,
    /// How many rows all these tables have.
    all: usize,
    /// How many rows at the top take the first row's format, and lie above the bands.
    header: usize,
    /// Whether the last row takes the last row's format, and lies below the bands.
    last_apart: bool,
}

/// Word's options when a table has no `w:tblLook`: 0x04A0, the first row and the first
/// column, no vertical bands (MS-OI29500 §17.4.55(a)).
fn default_look() -> TableLook {
    TableLook {
        first_row: Some(true),
        last_row: Some(false),
        first_column: Some(true),
        last_column: Some(false),
        no_horizontal_bands: Some(false),
        no_vertical_bands: Some(true),
    }
}

/// The options in effect of a table whose `w:tblLook` is `written`.
fn look_in_effect(written: Option<TableLook>) -> TableLook {
    // Once one of the six options is written, Word ignores the mask of w:val (MS-OI29500
    // §17.4.55(c)) and takes each option not written as on:
    // word-rules/E-table-style-look.docx, cases 05 and 06, and the copy Word saved of it
    // (#300). A w:tblLook with neither is taken as all off, which no render shows yet.
    written.map_or_else(default_look, |look| {
        let written = [
            look.first_row,
            look.last_row,
            look.first_column,
            look.last_column,
            look.no_horizontal_bands,
            look.no_vertical_bands,
        ]
        .iter()
        .any(Option::is_some);
        let option = |option: Option<bool>| Some(option.unwrap_or(written));
        TableLook {
            first_row: option(look.first_row),
            last_row: option(look.last_row),
            first_column: option(look.first_column),
            last_column: option(look.last_column),
            no_horizontal_bands: option(look.no_horizontal_bands),
            no_vertical_bands: option(look.no_vertical_bands),
        }
    })
}

/// The options in effect of a row whose own exceptions (`w:tblPrEx`) write the `w:tblLook`
/// `written`, in a table whose options in effect are `table`: the row's, whole, when it
/// writes any. Word saves tables joined into one as one table whose rows carry their own
/// table's options so, and draws them by those (the copy it saved of
/// `word-rules/E-tables-joined-formats.docx`, cases 03 and 04).
fn row_look(written: Option<TableLook>, table: TableLook) -> TableLook {
    if written.is_some() {
        look_in_effect(written)
    } else {
        table
    }
}

/// Whether an option of a look in effect is on.
fn on(option: Option<bool>) -> bool {
    option.unwrap_or(false)
}

/// The band of `size` items, counted from 0, that holds the item at `at` among `count`,
/// and whether the item is the band's first and its last; with the first `skip_first`
/// items and, with `skip_last`, the last one out of the bands. None for an item outside
/// the bands or when the size is 0, which Word takes for no bands (MS-OI29500
/// §17.7.6.5(c), §17.7.6.7(b)). Word leaves the first row and the first column out of
/// the bands when they are formatted on their own (word-rules/E-table-style-look.docx,
/// cases 01 and 04), and every header row (E-table-style-header-rows-on.docx, #300).
/// Leaving the last row and column out too is our choice: in E-table-style-look their
/// own format covers the band's colour and fill, so no render shows it yet (#298).
fn band(
    at: usize,
    count: usize,
    size: i64,
    skip_first: usize,
    skip_last: bool,
) -> Option<(usize, bool, bool)> {
    let size = usize::try_from(size).ok().filter(|&size| size > 0)?;
    let first = skip_first;
    let end = count.checked_sub(usize::from(skip_last))?;
    if at < first || at >= end {
        return None;
    }
    let offset = at - first;
    let last = offset % size == size - 1 || at + 1 == end;
    Some((offset / size, offset % size == 0, last))
}

/// The odd band (the first, counted from 1) or the even one.
fn band_condition(
    band: usize,
    odd: TableStyleCondition,
    even: TableStyleCondition,
) -> TableStyleCondition {
    if band % 2 == 0 { odd } else { even }
}

/// The bits of the edges a cell lies on: top, bottom, start and end.
fn edge_bits(top: bool, bottom: bool, start: bool, end: bool) -> u64 {
    [(top, TOP), (bottom, BOTTOM), (start, START), (end, END)]
        .into_iter()
        .filter(|&(on_edge, _)| on_edge)
        .fold(0, |bits, (_, edge)| bits | edge)
}

impl<'a> Formats<'a> {
    /// The table properties in effect: those of the table's style (`w:tblStyle`, else
    /// the default table style) and the styles it is based on, then the table's own.
    /// Word ignores a style's whole-table conditional format (MS-OI29500 §17.18.89(a)).
    /// Word does not allow some properties in a style (the width, layout, look,
    /// position, overlap and direction, §17.7.6.4(a)); they come from the table only.
    /// The band sizes come from the style only (§17.4.59(a)). What a row sets in their
    /// place ([`TableRow::table_property_exceptions`]) is not among them, nor what the
    /// style's conditional formats give a part of the table.
    ///
    /// ```
    /// # fn main() -> officewright_doc::Result<()> {
    /// use officewright_doc::{Block, Document};
    ///
    /// // A table in the style "Grid", which gives its borders.
    /// let document = Document::open("tests/data/table-style.docx")?;
    /// let mut formats = document.formats();
    /// let Some(Block::Table(table)) = document.sections().flat_map(|s| s.blocks()).next() else {
    ///     panic!("the document starts with a table");
    /// };
    /// assert!(formats.table_properties(table).borders().is_some());
    /// // The table's w:tblLook turns on the style's format for the first row.
    /// assert_eq!(formats.table_look(table).first_row(), Some(true));
    /// # Ok(())
    /// # }
    /// ```
    pub fn table_properties(&mut self, table: Table<'a>) -> TableProperties {
        let (document, index) = table.place();
        if !std::ptr::eq(document, self.document) {
            return Formats::new(document).table_properties(table);
        }
        self.table_context(index)
            .map_or_else(|| table.properties(), |context| context.properties.clone())
    }

    /// The options of the table's `w:tblLook` in effect, each given: Word's 0x04A0 when
    /// the table has none (MS-OI29500 §17.4.55(a)), and on for an option a `w:tblLook`
    /// that writes another one leaves out, as Word takes it. A row may set others for
    /// itself ([`TableRow::table_property_exceptions`]), which
    /// [`cell_conditions`](Self::cell_conditions) takes.
    pub fn table_look(&mut self, table: Table<'a>) -> TableLook {
        let (document, index) = table.place();
        if !std::ptr::eq(document, self.document) {
            return Formats::new(document).table_look(table);
        }
        self.table_context(index)
            .map_or_else(default_look, |context| context.look)
    }

    /// The row properties in effect: the table style's, those of the conditional
    /// formats for the parts of the table the row is in (its bands, the first or the
    /// last row; see [`cell_conditions`](Self::cell_conditions) for tables that Word
    /// joins into one), then the row's own. A style gives no grid or widths before or
    /// after the cells, no height and no hidden mark (MS-OI29500 §17.7.6.10, §17.7.6.11).
    pub fn row_properties(&mut self, row: TableRow<'a>) -> TableRowProperties {
        let (document, index) = row.place();
        if !std::ptr::eq(document, self.document) {
            return Formats::new(document).row_properties(row);
        }
        let own = row.properties();
        let Some(context) = self.context_of(index) else {
            return own;
        };
        let Some(style) = &context.style else {
            return own;
        };
        let conditions = context.rows.get(&index).map_or(0, |place| place.conditions);
        let mut properties = style.whole.row.clone();
        for (place, part) in style.conditions.iter().enumerate() {
            if let Some(part) = part {
                if conditions & (1 << place) != 0 {
                    properties.overlay(&part.row);
                }
            }
        }
        properties.overlay(&own);
        properties
    }

    /// The cell properties in effect: the table style's, those of the conditional
    /// formats for the parts of the table the cell is in, in the order Word applies them
    /// (MS-OI29500 §17.7.6.6(a)), then the cell's own. The parts are those
    /// [`cell_conditions`](Self::cell_conditions) gives, counted through the tables that
    /// Word joins into one.
    ///
    /// - A conditional format's borders belong to its group of cells, such as the first
    ///   column: the cell takes the group's outer borders on the sides that lie on the
    ///   group's edges, and `w:insideH` or `w:insideV` on the others.
    /// - A conditional format's no wrapping, margins and vertical alignment apply to every
    ///   cell of a row one of whose cells it applies to (§17.7.6.8(a)).
    /// - A border the cell itself sets to `none` takes the style's (§17.4.66(a)). A top
    ///   margin it gives as `nil`, a percentage or `auto` takes the style's margin there,
    ///   as Word draws it, and so does a bottom margin of those types: our choice, which
    ///   no render shows.
    ///
    /// ```
    /// # fn main() -> officewright_doc::Result<()> {
    /// use officewright_doc::{Block, ColorValue, Document, TableStyleCondition};
    ///
    /// // The style "Grid" shades the first row of the table.
    /// let document = Document::open("tests/data/table-style.docx")?;
    /// let mut formats = document.formats();
    /// let Some(Block::Table(table)) = document.sections().flat_map(|s| s.blocks()).next() else {
    ///     panic!("the document starts with a table");
    /// };
    /// let mut fills = Vec::new();
    /// for row in table.rows() {
    ///     let cell = row.cells().next().expect("a cell");
    ///     let properties = formats.cell_properties(cell);
    ///     fills.push(properties.shading().and_then(|shading| shading.fill().value()));
    /// }
    /// assert_eq!(fills, [Some(ColorValue::Rgb(0x44, 0x72, 0xC4)), None]);
    /// let first = table.rows().next().and_then(|row| row.cells().next()).expect("a cell");
    /// assert_eq!(formats.cell_conditions(first), [TableStyleCondition::FirstRow]);
    /// # Ok(())
    /// # }
    /// ```
    pub fn cell_properties(&mut self, cell: TableCell<'a>) -> TableCellProperties {
        #[cfg(test)]
        {
            self.work.cells += 1;
        }
        let (document, index) = cell.place();
        if !std::ptr::eq(document, self.document) {
            return Formats::new(document).cell_properties(cell);
        }
        let own = cell.properties();
        let Some(context) = self.context_of(index) else {
            return own;
        };
        let Some(style) = &context.style else {
            return own;
        };
        let cell_place = context.cells.get(&index).copied().unwrap_or_default();
        let mut properties = style.whole.cell.clone();
        for (place, part) in style.conditions.iter().enumerate() {
            let Some(part) = part else {
                continue;
            };
            if cell_place.conditions & (1 << place) != 0 {
                properties.overlay(&part.cell.in_group(cell_place.edges(place)));
            } else if cell_place.row & (1 << place) != 0 {
                properties.overlay(&part.cell.of_whole_rows());
            }
        }
        properties.overlay(&own.over_style(&properties));
        properties
    }

    /// The parts of its table a cell is in, which select the table style's conditional
    /// formats, in the order Word applies them; the whole table is not listed.
    ///
    /// Tables that follow each other with nothing between them are laid out as one, unless
    /// one of them floats. Of those, the tables in a row that have one style count as one
    /// table for the first row, the last row and the row bands, as Word counts them: only
    /// the first of them has a first row and only the last a last row, and the bands run on
    /// from table to table. They start below the first row when the first table's options
    /// ([`TableLook`]) turn its format on, a rule no page of Word's shows yet. Each row
    /// takes the options of its own table, and columns are counted in each table on its own.
    ///
    /// A row that sets options for itself ([`TableRow::table_property_exceptions`]) takes
    /// those in place of its table's, all of them, as Word writes the rows of tables it has
    /// joined. The first row's are then the ones that say where the bands start.
    pub fn cell_conditions(&mut self, cell: TableCell<'a>) -> Vec<TableStyleCondition> {
        let (document, index) = cell.place();
        if !std::ptr::eq(document, self.document) {
            return Formats::new(document).cell_conditions(cell);
        }
        let conditions = self
            .context_of(index)
            .and_then(|context| context.cells.get(&index).map(|place| place.conditions))
            .unwrap_or(0);
        ORDER
            .iter()
            .enumerate()
            .filter(|(place, _)| conditions & (1 << place) != 0)
            .map(|(_, &condition)| condition)
            .collect()
    }

    /// The table properties that the conditional formats of the table's style give and the
    /// formatting in effect does not take, by their names in a report; their cell margins
    /// it does ([`conditional_cell_margins`](Self::conditional_cell_margins)).
    // reason: only the translation into the layout IR asks for it.
    #[cfg_attr(not(feature = "pdf"), allow(dead_code))]
    pub(crate) fn conditional_table_properties_left_out(
        &mut self,
        table: Table<'a>,
    ) -> Vec<&'static str> {
        let (_, index) = table.place();
        let context = self.table_context(index);
        let style = context.as_ref().and_then(|context| context.style.as_ref());
        let parts = || {
            style
                .into_iter()
                .flat_map(|style| style.conditions.iter().flatten())
                .map(|part| &part.table)
        };
        [
            ("alignment", parts().any(|t| t.justification.is_some())),
            ("indent", parts().any(|t| t.indentation.is_some())),
            ("borders", parts().any(|t| t.borders.is_some())),
            ("shading", parts().any(|t| t.shading.is_some())),
            ("cell spacing", parts().any(|t| t.cell_spacing.is_some())),
        ]
        .into_iter()
        .filter_map(|(name, given)| given.then_some(name))
        .collect()
    }

    /// The borders and the cell margins in effect for a row that sets `exceptions` for
    /// itself (`w:tblPrEx`): the sides those give, and its table's on the others.
    // reason: only the translation into the layout IR asks for it.
    #[cfg_attr(not(feature = "pdf"), allow(dead_code))]
    pub(crate) fn row_borders_and_margins(
        &mut self,
        row: TableRow<'a>,
        exceptions: &TableProperties,
    ) -> (Option<TableBorders>, Option<CellMargins>) {
        let (_, index) = row.place();
        let (mut borders, mut margins) = self
            .context_of(index)
            .map(|context| {
                let table = &context.properties;
                (table.borders.clone(), table.cell_margins)
            })
            .unwrap_or_default();
        if let Some(own) = &exceptions.borders {
            borders.get_or_insert_default().overlay(own);
        }
        if let Some(own) = &exceptions.cell_margins {
            margins.get_or_insert_default().overlay(own);
        }
        (borders, margins)
    }

    /// The table's cell margins in effect for a cell to which a conditional format of the
    /// table's style gives any (`w:tblCellMar` in the format's `w:tblPr`); none for another
    /// cell, whose are its row's.
    ///
    /// The style's own come first, then those of the formats of the parts of the table the
    /// cell is in, in Word's order ([`ORDER`]), then those the table writes and those its
    /// row sets for itself (`w:tblPrEx`), side by side. Hypotheses, as neither a reference
    /// nor Microsoft's notes on this `w:tblPr` (MS-OI29500 §17.7.6.3) say: that Word applies
    /// them, that the table's own win over a format's, as direct formatting does over a
    /// style (ECMA-376 Part 1, §17.7.2), and that they go to the cells of the format's part
    /// alone, where a `w:tcMar` of the format goes to whole rows (§17.7.6.8(a)).
    // reason: only the translation into the layout IR asks for it.
    #[cfg_attr(not(feature = "pdf"), allow(dead_code))]
    pub(crate) fn conditional_cell_margins(&mut self, cell: TableCell<'a>) -> Option<CellMargins> {
        let (_, index) = cell.place();
        let context = self.context_of(index)?;
        let style = context.style.as_ref()?;
        let place = context.cells.get(&index)?;
        let mut given = style
            .conditions
            .iter()
            .enumerate()
            .filter(|(at, _)| place.conditions & (1 << at) != 0)
            .filter_map(|(_, part)| part.as_ref()?.table.cell_margins)
            .peekable();
        given.peek()?;
        let mut margins = style.whole.table.cell_margins.unwrap_or_default();
        for format in given {
            margins.overlay(&format);
        }
        let row = context.rows.get(&place.row_index);
        let row = row.and_then(|row| row.margins.as_deref().copied());
        for own in [context.margins, row].into_iter().flatten() {
            margins.overlay(&own);
        }
        Some(margins)
    }

    /// What the style of the table around the paragraph `node` gives it and its runs: none
    /// for a paragraph in no cell, or in a table without a style. The innermost cell
    /// counts. Worked out once per style and set of conditions; looking it up costs a walk
    /// up to the cell and a few lookups.
    pub(super) fn table_text(&mut self, node: &Node) -> Option<Arc<TableText>> {
        let cell = cell_of(self.document, node)?;
        let context = self.context_of(cell)?;
        let style = context.style.as_ref()?;
        let index = context.style_index?;
        let conditions = context.cells.get(&cell).map_or(0, |place| place.conditions);
        if let Some(text) = self.table_texts.get(&(index, conditions)) {
            return Some(Arc::clone(text));
        }
        #[cfg(test)]
        {
            self.work.table_texts += 1;
        }
        let mut paragraph = style.whole.paragraph.clone();
        let mut character = style.whole.character.clone();
        for (place, part) in style.conditions.iter().enumerate() {
            if let Some(part) = part.as_deref().filter(|_| conditions & (1 << place) != 0) {
                paragraph.overlay(&part.paragraph);
                character.overlay(&part.character);
            }
        }
        if self.table_texts.len() >= MAX_TABLE_TEXTS {
            self.forget_table_texts();
        }
        self.next_table_text += 1;
        let text = Arc::new(TableText {
            id: self.next_table_text,
            paragraph,
            character,
        });
        self.table_texts
            .insert((index, conditions), Arc::clone(&text));
        Some(text)
    }

    /// The context of the table a row or cell belongs to.
    fn context_of(&mut self, node: u32) -> Option<Arc<TableContext>> {
        if let Some(&table) = self.table_of.get(&node) {
            return self.table_context(table);
        }
        // Up to the table, through the containers between; once per table, since the
        // table's context then knows all its rows and cells.
        let document = self.document;
        let mut current = document.node(node)?;
        for _ in 0..document.nodes.len() {
            let parent = current.parent;
            let next = document.node(parent)?;
            if matches!(next.kind, Kind::Table { .. }) {
                let context = self.table_context(parent);
                return context.filter(|context| {
                    context.rows.contains_key(&node) || context.cells.contains_key(&node)
                });
            }
            current = next;
        }
        None
    }

    /// The context of the table at `index`, worked out the first time.
    fn table_context(&mut self, index: u32) -> Option<Arc<TableContext>> {
        if let Some(context) = self.tables.get(&index) {
            return Some(Arc::clone(context));
        }
        let document = self.document;
        let table = Table::at(document, index)?;
        #[cfg(test)]
        {
            self.work.tables += 1;
        }
        let own = table.properties();
        let style_index = self.table_style_index(&own);
        let style = style_index.map(|style| {
            self.table_styles
                .level(document, style, &TableStyleLevel::default())
        });
        let mut properties = style
            .as_ref()
            .map(|style| style.whole.table.clone())
            .unwrap_or_default();
        let margins = own.cell_margins;
        properties.overlay(&own.without_band_sizes());
        let table_look = look_in_effect(properties.look);
        // MS-OI29500 §17.7.6.5(a) and §17.7.6.7(c) say Word keeps a band size within 0
        // to 3, but Word bands by a larger size as written, and keeps it when it saves:
        // word-rules/E-table-style-bands-5.docx bands rows by 5 (#300).
        let band_size = |no_bands: Option<bool>, size: Option<i64>| {
            if on(no_bands) { 0 } else { size.unwrap_or(0) }
        };
        let counted = self.counted_rows(index);
        let mut row_places = HashMap::new();
        let mut cell_places = HashMap::new();
        for (at, row) in table.rows().enumerate() {
            let exceptions = row.table_property_exceptions();
            let look = row_look(exceptions.look, table_look);
            let (first_row, last_row) = (on(look.first_row), on(look.last_row));
            let (first_column, last_column) = (on(look.first_column), on(look.last_column));
            let row_band = band_size(look.no_horizontal_bands, properties.row_band_size);
            let column_band = band_size(look.no_vertical_bands, properties.column_band_size);
            let at = counted.before + at;
            let top = at == 0;
            let bottom = at + 1 == counted.all;
            let header = first_row && at < counted.header;
            let row_band = band(
                at,
                counted.all,
                row_band,
                counted.header,
                counted.last_apart,
            );
            let mut conditions = 0;
            if header {
                conditions |= bit(TableStyleCondition::FirstRow);
            }
            if last_row && bottom {
                conditions |= bit(TableStyleCondition::LastRow);
            }
            if let Some((band, _, _)) = row_band {
                conditions |= bit(band_condition(
                    band,
                    TableStyleCondition::OddRowBand,
                    TableStyleCondition::EvenRowBand,
                ));
            }
            let (_, row_index) = row.place();
            let margins = exceptions.cell_margins.map(Box::new);
            let row_place = RowPlace {
                conditions,
                margins,
            };
            row_places.insert(row_index, row_place);
            self.table_of.insert(row_index, index);
            let cells: Vec<TableCell<'a>> = row.cells().collect();
            let mut in_row = Vec::with_capacity(cells.len());
            for (column, cell) in cells.iter().enumerate() {
                let left = column == 0;
                let right = column + 1 == cells.len();
                let mut place = CellPlace::default();
                // A band of rows spans its rows' cells, a band of columns its columns'
                // cells in every row; the first or last row or column is one row or column.
                if let Some((band, first, last)) = row_band {
                    let condition = band_condition(
                        band,
                        TableStyleCondition::OddRowBand,
                        TableStyleCondition::EvenRowBand,
                    );
                    place.meets(condition, edge_bits(first, last, left, right));
                }
                if let Some((band, first, last)) = band(
                    column,
                    cells.len(),
                    column_band,
                    usize::from(first_column),
                    last_column,
                ) {
                    let condition = band_condition(
                        band,
                        TableStyleCondition::OddColumnBand,
                        TableStyleCondition::EvenColumnBand,
                    );
                    place.meets(condition, edge_bits(top, bottom, first, last));
                }
                if first_column && left {
                    place.meets(
                        TableStyleCondition::FirstColumn,
                        edge_bits(top, bottom, true, true),
                    );
                }
                if last_column && right {
                    place.meets(
                        TableStyleCondition::LastColumn,
                        edge_bits(top, bottom, true, true),
                    );
                }
                if header {
                    place.meets(
                        TableStyleCondition::FirstRow,
                        edge_bits(top, at + 1 == counted.header, left, right),
                    );
                }
                if last_row && bottom {
                    place.meets(
                        TableStyleCondition::LastRow,
                        edge_bits(true, true, left, right),
                    );
                }
                // A corner cell is styled on its own when both its row and its column are
                // (MS-OI29500 §17.4.55(b)).
                for (corner, row_on, column_on) in [
                    (
                        TableStyleCondition::TopLeftCell,
                        header,
                        first_column && left,
                    ),
                    (
                        TableStyleCondition::TopRightCell,
                        header,
                        last_column && right,
                    ),
                    (
                        TableStyleCondition::BottomLeftCell,
                        last_row && bottom,
                        first_column && left,
                    ),
                    (
                        TableStyleCondition::BottomRightCell,
                        last_row && bottom,
                        last_column && right,
                    ),
                ] {
                    if row_on && column_on {
                        place.meets(corner, edge_bits(true, true, true, true));
                    }
                }
                let (_, cell_index) = cell.place();
                in_row.push((cell_index, place));
                self.table_of.insert(cell_index, index);
            }
            let union = in_row
                .iter()
                .fold(0, |union, (_, place)| union | place.conditions);
            for (cell_index, mut place) in in_row {
                place.row = union;
                place.row_index = row_index;
                cell_places.insert(cell_index, place);
            }
        }
        let context = Arc::new(TableContext {
            style,
            style_index,
            properties,
            margins,
            look: table_look,
            rows: row_places,
            cells: cell_places,
        });
        self.tables.insert(index, Arc::clone(&context));
        Some(context)
    }

    /// The place among the styles of the style of a table with these properties of its own:
    /// the one it names, else the default table style.
    fn table_style_index(&mut self, own: &TableProperties) -> Option<usize> {
        own.style()
            .and_then(|id| style_index(self.document, id, StyleKind::Table))
            .or_else(|| self.default_table_style())
    }

    /// Where the rows of the table at `index` are among those its conditional formats
    /// count. Worked out the first time for every table it is joined with, so that a
    /// table's rows are counted once however many tables follow each other.
    fn counted_rows(&mut self, index: u32) -> CountedRows {
        if let Some(&counted) = self.counted_rows.get(&index) {
            return counted;
        }
        let document = self.document;
        let alone = [index];
        let run = document.joined_tables.run(index).unwrap_or(&alone);
        // The tables of one style that follow each other, with their options and how many
        // rows they have.
        let mut together: Vec<(Table<'a>, TableLook, usize)> = Vec::new();
        let mut style = None;
        for table in run.iter().filter_map(|&table| Table::at(document, table)) {
            let rows = table.rows().count();
            #[cfg(test)]
            {
                self.work.counted_rows += rows;
            }
            // A table without rows is no part of the joined table.
            if rows == 0 {
                let (_, index) = table.place();
                self.counted_rows.insert(index, CountedRows::default());
                continue;
            }
            let own = table.properties();
            let own_style = self.table_style_index(&own);
            if style != Some(own_style) {
                self.count_together(&together);
                together.clear();
                style = Some(own_style);
            }
            together.push((table, look_in_effect(own.look), rows));
        }
        self.count_together(&together);
        self.counted_rows.get(&index).copied().unwrap_or_default()
    }

    /// Keeps where the rows of each of `tables`, which count as one, are among theirs.
    fn count_together(&mut self, tables: &[(Table<'a>, TableLook, usize)]) {
        let (Some((first_table, first, _)), Some((last_table, last, _))) =
            (tables.first(), tables.last())
        else {
            return;
        };
        // The first row's own options (w:tblPrEx) say whether it is formatted, and the last
        // row's whether that one is.
        let own_look = |row: Option<TableRow<'_>>, table: TableLook| {
            row_look(
                row.and_then(|row| row.table_property_exceptions().look),
                table,
            )
        };
        let first = own_look(first_table.rows().next(), *first);
        let last = own_look(last_table.rows().last(), *last);
        // With the first row's format on, every header row (w:tblHeader) at the top of
        // the table takes it, and the row bands start after the last of them:
        // word-rules/E-table-style-header-rows-on.docx, with differentiateMultirowTableHeaders
        // on (#300). With the setting off this is unverified: Word dropped the setting from
        // the copy it rendered E-table-style-header-rows-off.docx from, so that render shows
        // it absent, not off (#343). E-table-style-header-rows-3-off of #321 asks again, but
        // Word may drop the setting there too. The header rows make one group for the
        // format's borders, and each takes the corner formats; no render shows those yet
        // (#298).
        let header = if on(first.first_row) {
            tables
                .iter()
                .flat_map(|(table, _, _)| table.rows())
                .take_while(|row| row.properties().header() == Some(true))
                .count()
                .max(1)
        } else {
            0
        };
        let mut counted = CountedRows {
            before: 0,
            all: tables.iter().map(|(_, _, rows)| rows).sum(),
            header,
            last_apart: on(last.last_row),
        };
        for (table, _, rows) in tables {
            let (_, index) = table.place();
            self.counted_rows.insert(index, counted);
            counted.before += rows;
        }
    }

    /// The index of the default table style, once looked up: the last, as
    /// [`Styles::default_style`](crate::Styles::default_style) gives it.
    fn default_table_style(&mut self) -> Option<usize> {
        let document = self.document;
        *self.default_table_style.get_or_insert_with(|| {
            document
                .styles
                .styles
                .iter()
                .take(super::MAX_STYLES)
                .rposition(|style| style.kind == StyleKind::Table && style.is_default)
        })
    }
}
