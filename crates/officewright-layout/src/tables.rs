//! Tables in a column: the geometry of their grid, their cells laid out as stacks of
//! paragraphs and nested tables, their borders and their shading (design §8).
//!
//! Rows tied together by a vertically merged cell form a band, which a page takes whole.
//! A band of one row is cut between the lines of its cells where a page ends inside it,
//! and nested tables in them between their bands, as Word cuts them; header rows start
//! every page the table goes on to. A table of fixed layout takes the grid's column
//! widths, scaled to an explicit table width; one that fits its columns to their content
//! measures its cells and fits them (`autofit`). The cells of a table with spacing between them
//! stand apart, each with borders of its own (`spacing`).

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

use officewright_core::{Color, Pt};

use crate::autofit::{self, Column, Target};
use crate::borders::{self, Strokes};
use crate::display::{
    self, BorderDashes, DisplayItem, LeaderBudget, LeaderItem, LineItem, LineStyle, Painting, Point,
};
use crate::fonts::Fonts;
use crate::ir::{
    Block, Border, BorderSide, BorderStyle, Cell, CellMargins, CellVerticalAlign, ColorValue,
    CompatFlag, CompatMode, Document, MAX_TABLE_DEPTH, Narrower, Paragraph, PreferredWidth, Row,
    RowHeight, Table, TableAlignment, TableBorders, TableLayout, TextDirection, VerticalMerge,
};
use crate::itemize::{FieldValues, Item};
use crate::lists::Label;
use crate::pages;
use crate::paragraph::{self, BoxBorders, ParagraphLayout, border_measure};
use crate::report::{Location, ReportKind, Step};
use crate::shape::Shaper;

mod spacing;
#[cfg(test)]
mod spacing_tests;

use spacing::Shown;

/// How far a piece of a table may reach past the room it is given and still fit: what
/// sums of positions in points lose.
const EPSILON: f64 = 1e-6;

/// The most cells a row of Word's has ([MS-DOC] 2.9.321 TDefTableOperand: at most 63
/// columns). A row cut over pages draws all its cells again on every page it reaches, and
/// the grid lines above and below it, whose segments the rows beside it make, so a row of
/// more cells, or next to one, is not cut: its cost would grow with its cells times its
/// pages.
const WORD_MAX_CELLS: usize = 63;

#[cfg(test)]
thread_local! {
    /// How many ends [`Stacked::fit`] tried on this thread: for the tests of its cost.
    pub(crate) static FIT_TRIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How often the margins of a cell were looked up on this thread: likewise.
    static MARGIN_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How often the borders between repeated header rows and the row under them were
    /// worked out on this thread: likewise.
    pub(crate) static HEADER_LINES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The most that table rows draw again on later pages, on all pages together, as page
/// headers' budget counts it: the cells' shading and borders of the pieces of rows cut
/// over pages after their first, and the header rows repeated. A cut row draws its cells
/// again on every page it reaches, so a short row of many lines would otherwise draw that
/// many times over; past it a cut row's later pieces are drawn without their cells'
/// shading and borders, and header rows are not repeated, which is reported.
pub(crate) const MAX_TABLE_REDRAWN: usize = 1 << 20;

/// The widest a grid column is laid out: Word's widest page, 22 inches. A wider one is
/// laid out that wide, and reported.
const MAX_COLUMN: f64 = 1584.0;

/// The widest a table is laid out, as a percentage of its column or in points: as far as
/// a PDF places anything from a page's corner.
const MAX_TABLE: f64 = 32767.0;

/// What lays out the content of cells: the document, the fonts and the shaper, the
/// leader glyphs that may still be drawn, the values of the fields the layout computes,
/// for the page the table is laid out for, and the widths of the nested tables measured
/// with those values.
pub(crate) struct Context<'d, 'f, 'b> {
    pub(crate) document: &'d Document,
    pub(crate) fonts: &'f mut Fonts<'b>,
    pub(crate) shaper: &'f mut Shaper,
    pub(crate) leaders: &'f mut LeaderBudget,
    pub(crate) values: Option<&'f FieldValues>,
    pub(crate) measured: &'f mut Measured,
}

/// The narrowest and the widest each nested table measured so far is laid out
/// (`Prepared::widths`), by the table's address in the document: a table that fits its
/// columns to their content measures the tables nested in its cells, and each of those
/// is measured again when it is laid out, so that without it a table nested `n` deep would
/// be measured `n` times, and its content with it.
pub(crate) type Measured = HashMap<usize, (f64, f64)>;

/// What a stack of blocks, or a band of a table, draws: its height and its display
/// items, from its top left corner.
#[derive(Clone, Debug, Default)]
pub(crate) struct Drawn {
    pub(crate) height: Pt,
    pub(crate) items: Vec<DisplayItem>,
    /// The characters the cells' paragraphs hold laid out ([`pages::held`]), set where a
    /// table is laid out whole, as headers, footers and notes lay one out.
    pub(crate) held: usize,
}

/// Where a band of a table laid out whole ([`Prepared::whole`]) ends: after how many of
/// the table's display items, how far below its top, and the line that closes it where a
/// header or footer is cut below it, empty for the last band, which draws the border below
/// itself.
#[derive(Clone, Debug, Default)]
pub(crate) struct BandEnd {
    pub(crate) items: usize,
    pub(crate) bottom: f64,
    pub(crate) closing: Drawn,
}

/// How a cell takes part in vertical merging.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Merge {
    /// A cell of its own row.
    Single,
    /// The first cell of a merge, over this many rows from its own.
    Spans(usize),
    /// Below the first cell of a merge: drawn by that cell.
    Continues,
}

/// A cell in its row: its place among the row's cells, its grid columns and how it
/// merges. The columns of the cells of a row follow one another; a cell past the grid has
/// none, at its end.
#[derive(Clone, Debug)]
struct Placed {
    cell: usize,
    columns: Range<usize>,
    merge: Merge,
}

/// A border along the grid columns `columns` of a grid line.
#[derive(Clone, Debug, PartialEq)]
struct Segment {
    columns: Range<usize>,
    border: Border,
}

/// A grid line as a page shows it: the borders along it, and the room they take.
struct Across<'a> {
    segments: Cow<'a, [Segment]>,
    room: f64,
}

impl Across<'_> {
    /// The border over column `column`.
    fn border(&self, column: Option<usize>) -> Option<&Border> {
        let column = column?;
        let index = self
            .segments
            .partition_point(|segment| segment.columns.end <= column);
        self.segments
            .get(index)
            .filter(|segment| segment.columns.contains(&column))
            .map(|segment| &segment.border)
    }
}

/// A table prepared for a column: its grid, its cells' places, its bands and its
/// borders, laid out band by band.
pub(crate) struct Prepared<'d, 'l> {
    table: &'d Table,
    location: Location,
    /// The x of each grid line, from the column's start edge: one more than the columns.
    /// Borders are centred on them, and a cell's text runs from its start line plus its
    /// start margin to its end line less its end margin (Word's renders of
    /// `E-table-autofit-*`, in both modes), where the cells share their borders; they stand
    /// apart as `spacing` says.
    lines: Vec<f64>,
    /// The x of each grid line from the first, every column as wide as the grid says.
    given: Vec<f64>,
    /// Whether the table's outer borders lie inside its indent and its column, as in
    /// Word 2013's mode and for a table nested in a cell in every mode
    /// ([`Self::nested`]), or its first cell's text lines up with the paragraphs, as for
    /// the other tables in earlier modes.
    borders_inside: bool,
    /// Whether it is laid out at a position of its own, which its alignment and its
    /// indent have no part in.
    floats: bool,
    /// Whether it, or a table in its cells, has a position of its own ([`positioned`]).
    positioned: bool,
    /// What each grid column needs, for a table that fits its columns to its content.
    needs: Vec<Column>,
    /// Whether columns whose minima do not fit keep them (`growAutofit` in Word 2010's
    /// mode and earlier).
    grow: bool,
    rows: Vec<Vec<Placed>>,
    bands: Vec<Range<usize>>,
    /// The borders drawn along the grid line above each row, and last below the last
    /// row: in order, each over the columns it runs along. None in a table whose cells stand
    /// apart.
    horizontal: Vec<Vec<Segment>>,
    /// The room the borders along each of those grid lines take: the thickest of them, or
    /// the gap between cells that stand apart ([`Self::spaced_rooms`]).
    thickness: Vec<f64>,
    /// The borders drawn beside each row: in order, each with the grid line it is on. None in
    /// a table whose cells stand apart.
    vertical: Vec<Vec<(usize, Border)>>,
    /// The labels of the table's paragraphs in reading order, and where each row's start.
    labels: &'l [Option<Label>],
    row_labels: Vec<usize>,
}

/// Whether `table`, nested `depth` deep, or a table in its cells has a position of its own.
pub(crate) fn positioned(table: &Table, depth: usize) -> bool {
    table.props().position().is_some()
        || depth < MAX_TABLE_DEPTH
            && table
                .rows()
                .iter()
                .flat_map(|row| row.cells())
                .flat_map(|cell| cell.blocks())
                .any(|block| match block {
                    Block::Table(nested) => positioned(nested, depth + 1),
                    Block::Paragraph(_) => false,
                })
}

/// Reports, once, that a floating table is laid out in the text. A table of a note is not
/// one: Word ignores its position (MS-OI29500 §17.4.57(b)), so there is nothing to report.
pub(crate) fn report_in_text(location: &Location, fonts: &mut Fonts<'_>) {
    if location.in_note() {
        return;
    }
    fonts.report_once(
        ReportKind::FeatureUnsupported,
        location,
        "floating tables are laid out in the text where they are anchored".to_owned(),
    );
}

impl<'d, 'l> Prepared<'d, 'l> {
    /// Prepares `table` of the context's document for a column `width` wide; `labels` are
    /// the list labels of its paragraphs in reading order, `location` its place, for the
    /// report. A table that fits its columns to their content measures its cells' content
    /// with the context's fonts and field values.
    pub(crate) fn new(
        table: &'d Table,
        labels: &'l [Option<Label>],
        width: Pt,
        location: &Location,
        context: &mut Context<'d, '_, '_>,
    ) -> Self {
        if table.props().position().is_some() {
            report_in_text(location, context.fonts);
        }
        let borders_inside = context.document.settings().compat_mode() >= CompatMode::Word2013;
        let shape = (width, borders_inside, false);
        Self::prepare((table, labels), shape, location, context)
    }

    /// Prepares `table`, as [`new`](Self::new) does, to be laid out at its position
    /// ([`display::table_position`]) beside a column `width` wide, which a width of its own
    /// in percent, and one that fits its content, are measured by: Word's render of
    /// `contract-hhs-sow-usability-testing`, whose header has a table 139.44 % wide in a
    /// column of 432 pt, ends it at the page's edge or past it, 612 pt wide or more. Its
    /// `x` run from that position.
    pub(crate) fn floating(
        table: &'d Table,
        labels: &'l [Option<Label>],
        width: Pt,
        location: &Location,
        context: &mut Context<'d, '_, '_>,
    ) -> Self {
        let borders_inside = context.document.settings().compat_mode() >= CompatMode::Word2013;
        let shape = (width, borders_inside, true);
        Self::prepare((table, labels), shape, location, context)
    }

    /// Prepares `table`, nested in a cell whose content is `width` wide, as
    /// [`new`](Self::new) does a table that is not. Before Word 2013's mode Word does not
    /// pull it out by its first cell's start margin, as it does those: its render of
    /// `E-table-nested-empty-para-14.docx` puts the text of a table nested without an
    /// indent 5.65 pt from the text of the outer cell, its start margin of 5.4 pt and half
    /// its border of 0.5 pt, and that of `business/report-hhs-usability-test-report.docx`
    /// (page 3, Word 2007's mode) the text of tables with an indent of 39.6 pt, a start
    /// margin of 5.75 pt and no border at their start 45.35 pt from it. So it stands where
    /// Word 2013's mode puts any table, the outer edge of its start border at its indent.
    /// Hypotheses until a Word render: that it takes its room as in that mode too, and is
    /// centred or put at the end so, its outer borders counted ([`Self::room`],
    /// [`Self::outer`]).
    fn nested(
        table: &'d Table,
        labels: &'l [Option<Label>],
        width: Pt,
        location: &Location,
        context: &mut Context<'d, '_, '_>,
    ) -> Self {
        if table.props().position().is_some() {
            report_in_text(location, context.fonts);
        }
        Self::prepare((table, labels), (width, true, false), location, context)
    }

    /// Its place, for the report, where it or a table in its cells has a position, so that
    /// what is past an edge of its page is reported wherever it is laid out.
    pub(crate) fn positioned(&self) -> Option<&Location> {
        self.positioned.then_some(&self.location)
    }

    /// Moves the table `by` to the right.
    pub(crate) fn move_by(&mut self, by: f64) {
        for line in &mut self.lines {
            *line += by;
        }
    }

    /// Prepares `table` with its `labels` for a column `width` wide, its outer borders
    /// inside its indent and the column where `borders_inside`, placed at its position where
    /// `floats`.
    fn prepare(
        (table, labels): (&'d Table, &'l [Option<Label>]),
        (width, borders_inside, floats): (Pt, bool, bool),
        location: &Location,
        context: &mut Context<'d, '_, '_>,
    ) -> Self {
        let settings = context.document.settings();
        report_unsupported(table, location, context.fonts);
        let rows = placements(table, location, context.fonts);
        let columns = table.grid().len();
        let bands = bands(&rows);
        let mut prepared = Self {
            table,
            location: location.clone(),
            lines: Vec::new(),
            given: Vec::with_capacity(columns + 1),
            borders_inside,
            floats,
            positioned: positioned(table, 0),
            needs: Vec::new(),
            // `growAutofit` is one of Word 2010's options, which Word 2013's mode leaves
            // out.
            grow: settings.compat_mode() < CompatMode::Word2013
                && settings.has_compat_flag(&CompatFlag::GrowAutofit),
            horizontal: Vec::new(),
            thickness: Vec::new(),
            vertical: Vec::new(),
            row_labels: row_labels(table),
            rows,
            bands,
            labels,
        };
        prepared.resolve_borders();
        if table.props().layout() == TableLayout::Autofit {
            prepared.needs = prepared.needs(context);
        }
        prepared.lines = prepared.grid_lines(width.0, columns, context.fonts);
        let mut end = 0.0;
        prepared.given.push(end);
        for width in table.grid() {
            end += width.0;
            prepared.given.push(end);
        }
        prepared
    }

    /// What each grid column needs (design 8.2): the minimum and the maximum width of the
    /// content of the cells that lie in it alone, with their start and end margins, and
    /// their preferred widths, the largest of each (a hypothesis for preferred widths that
    /// differ from row to row); then what the cells that span several columns need beyond
    /// those ([`autofit::Needs::spread`]), and so the room a row leaves before or after
    /// its cells (`w:wBefore`, `w:wAfter`) when its width is in points. Hypotheses until a
    /// Word render: a cell merged into the one above, or one that hides its mark and has
    /// no content, needs nothing; a column no cell and no such room lies in keeps the
    /// grid's width.
    fn needs(&self, context: &mut Context<'d, '_, '_>) -> Vec<Column> {
        let grid = self.table.grid();
        let mut columns = vec![Column::default(); grid.len()];
        let mut spans = Vec::new();
        // Where the columns that rows cover start and end, for which columns none does.
        let mut covered = vec![0_i64; grid.len() + 1];
        let mut cover = |range: &Range<usize>| {
            if range.start < range.end && range.end <= grid.len() {
                if let Some(at) = covered.get_mut(range.start) {
                    *at += 1;
                }
                if let Some(at) = covered.get_mut(range.end) {
                    *at -= 1;
                }
            }
        };
        let mut labels = Labels {
            list: self.labels,
            next: 0,
        };
        for (row, placed_row) in self.rows.iter().enumerate() {
            if let Some(ir_row) = self.table.rows().get(row) {
                let before = usize::from(ir_row.grid_before()).min(grid.len());
                let end = placed_row
                    .last()
                    .map_or(before, |placed| placed.columns.end);
                let after = end
                    .saturating_add(usize::from(ir_row.grid_after()))
                    .min(grid.len());
                for (range, width) in [
                    (0..before, ir_row.width_before()),
                    (end..after, ir_row.width_after()),
                ] {
                    if let PreferredWidth::Points(points) = width {
                        cover(&range);
                        spans.push((
                            range,
                            Column {
                                preferred: Some(points.0.clamp(0.0, MAX_TABLE)),
                                ..Column::default()
                            },
                        ));
                    }
                }
            }
            for placed in placed_row {
                cover(&placed.columns);
                let Some(cell) = self.cell(row, placed.cell) else {
                    continue;
                };
                if placed.merge == Merge::Continues || hidden_mark(cell) {
                    skip_labels(cell.blocks(), &mut labels);
                    continue;
                }
                let mut location = self.location.clone();
                for step in [
                    Step::Field("rows"),
                    Step::Index(row),
                    Step::Field("cells"),
                    Step::Index(placed.cell),
                    Step::Field("blocks"),
                ] {
                    location.push(step);
                }
                let (margins, narrower) = self.content_margins(row, placed, cell);
                let (min, max) = block_widths(
                    (cell.blocks(), narrower),
                    &mut labels,
                    &mut location,
                    context,
                );
                // A cell's own width has its margins, but not the spacing beside it ([MS-DOC]
                // 2.9.313, `wWidth`), which its columns have too.
                let insets = self.insets(row, placed);
                let insets = insets.0 + insets.1;
                let sides = margins.start().0 + margins.end().0 + insets;
                // A cell that keeps its content on one line (`w:noWrap`) needs its widest
                // line where the table fits its columns, when its preferred width is auto or
                // in percent: one in points ignores it, as [MS-DOC] CellRangeNoWrap says
                // (ECMA-376 Part 1, §17.4.30, has such a cell at least as wide as its width
                // instead). A hypothesis for Word until a render.
                let keeps_one_line =
                    cell.no_wrap() && !matches!(cell.width(), PreferredWidth::Points(_));
                let min = if keeps_one_line { max } else { min };
                let need = Column {
                    min: min + sides,
                    max: max + sides,
                    preferred: match cell.width() {
                        PreferredWidth::Points(points) => {
                            Some((points.0 + insets).clamp(0.0, MAX_TABLE))
                        }
                        _ => None,
                    },
                    percent: match cell.width() {
                        PreferredWidth::Percent(percent) => Some(percent.clamp(0.0, 100.0)),
                        _ => None,
                    },
                };
                if placed.columns.len() == 1 {
                    if let Some(column) = columns.get_mut(placed.columns.start) {
                        *column = Column {
                            min: column.min.max(need.min),
                            max: column.max.max(need.max),
                            preferred: larger(column.preferred, need.preferred),
                            percent: larger(column.percent, need.percent),
                        };
                    }
                } else if !placed.columns.is_empty() {
                    spans.push((placed.columns.clone(), need));
                }
            }
        }
        let mut depth = 0;
        for ((column, width), change) in columns.iter_mut().zip(grid).zip(&covered) {
            depth += change;
            if depth == 0 {
                column.preferred = Some(width.0.clamp(0.0, MAX_COLUMN));
            }
        }
        let mut needs = autofit::Needs::new(columns);
        for (range, need) in spans {
            needs.spread(range, need);
        }
        needs.into_columns()
    }

    /// The narrowest and the widest the table, nested in a cell, is laid out, from the
    /// start of the cell's content to the outer edge of its end border: what the cell needs
    /// for it. Word's render of case 7 of `E-table-autofit-15`: the outer column is the
    /// inner grid, the inner borders and the outer cell's margins; that the borders count
    /// in earlier modes too is a hypothesis. The indent counts: in Word's render of
    /// `business/report-hhs-usability-test-report.docx` (page 3, Word 2007's mode) two
    /// columns that want 234 and 239.4 pt share 437.4 pt, each cell, with margins of 10.8
    /// pt, holding a table 143.6 pt wide at an indent of 39.6 pt, and the first is 217.15
    /// pt wide, where minima without the indents would make it 216.6 pt. Hypotheses until a Word
    /// render: it counts in Word 2013's mode too, one to the left of the cell's content
    /// takes as much off, and a table centred or at the end needs its width alone. A table
    /// that fits its columns to their content is measured as it is laid out: one with a
    /// width in points takes that width, whatever the room (as those of that report do),
    /// or its minima where `growAutofit` keeps them wider, and one with shares of a width
    /// in percent as wide as its shares need ([`autofit::natural`]); the last two are
    /// hypotheses, as no render nests one.
    fn widths(&self) -> (f64, f64) {
        let outer = self.outer();
        let (min, max) = if self.table.props().layout() == TableLayout::Autofit {
            match self.table.props().width() {
                PreferredWidth::Points(points) => {
                    // As `grid_lines` fits it, `growAutofit` included.
                    let target = Target::Exact(points.0.clamp(0.0, MAX_TABLE));
                    let width = autofit::widths(&self.needs, target, self.grow).iter().sum();
                    (width, width)
                }
                _ => autofit::natural(&self.needs, MAX_TABLE),
            }
        } else {
            let total = self.lines.last().copied().unwrap_or(0.0)
                - self.lines.first().copied().unwrap_or(0.0);
            (total, total)
        };
        let beside = outer + self.start_indent();
        (min + beside, max + beside)
    }

    /// The room the table's outer borders take beyond its grid where they lie inside its
    /// indent and its column, as in Word 2013's mode: half of each, at its start and at
    /// its end, in its first row.
    fn outer(&self) -> f64 {
        if !self.borders_inside {
            return 0.0;
        }
        let columns = self.table.grid().len();
        let edge = |line: usize| self.vertical_border(0, line).map_or(0.0, across);
        (edge(0) + edge(columns)) / 2.0
    }

    /// How many bands the table has.
    pub(crate) fn band_count(&self) -> usize {
        self.bands.len()
    }

    /// How many paragraphs the table has, nested tables' included: the labels it takes.
    pub(crate) fn paragraphs(&self) -> usize {
        self.row_labels.last().copied().unwrap_or(0)
    }

    /// How many bands at the top of the table hold header rows only: those Word repeats
    /// at the top of every page the table goes on to (`w:tblHeader`).
    pub(crate) fn header_bands(&self) -> usize {
        self.bands
            .iter()
            .take_while(|rows| {
                (rows.start..rows.end)
                    .all(|row| self.table.rows().get(row).is_some_and(Row::header))
            })
            .count()
    }

    /// Whether a row of band `band` stays on one page (`w:cantSplit`).
    pub(crate) fn cant_split(&self, band: usize) -> bool {
        self.bands.get(band).is_some_and(|rows| {
            rows.clone()
                .any(|row| self.table.rows().get(row).is_some_and(Row::cant_split))
        })
    }

    /// Whether band `band` is rows that a vertically merged cell ties together.
    pub(crate) fn ties_rows(&self, band: usize) -> bool {
        self.bands.get(band).is_some_and(|rows| rows.len() > 1)
    }

    /// Whether band `band` is a row that draws more on every page it is cut over than a
    /// row of Word's could ([`Self::within_word`]).
    pub(crate) fn wide(&self, band: usize) -> bool {
        self.bands
            .get(band)
            .is_some_and(|rows| rows.len() == 1 && !self.within_word(rows.start))
    }

    /// Whether row `row` draws on every page it is cut over no more than a row of Word's
    /// could: no more cells than Word holds ([`WORD_MAX_CELLS`]), and grid lines above
    /// and below it of no more segments than two such rows make.
    fn within_word(&self, row: usize) -> bool {
        let segments = |line: usize| self.horizontal.get(line).map_or(0, Vec::len);
        self.rows
            .get(row)
            .is_some_and(|cells| cells.len() <= WORD_MAX_CELLS)
            && segments(row) <= 2 * WORD_MAX_CELLS + 1
            && segments(row + 1) <= 2 * WORD_MAX_CELLS + 1
    }

    /// Whether a page may cut band `band` between lines: a row of its own, of no exact
    /// height, that draws no more on every page than a row of Word's could.
    fn cuts(&self, band: &Range<usize>) -> bool {
        let exact = matches!(
            self.table.rows().get(band.start).map(Row::height),
            Some(RowHeight::Exact(_))
        );
        band.len() == 1 && !exact && self.within_word(band.start)
    }

    /// Where the table is, for the report.
    pub(crate) fn location(&self) -> &Location {
        &self.location
    }

    /// The header rows: those of the header bands.
    pub(crate) fn header_rows(&self) -> &'d [Row] {
        let end = self
            .bands
            .get(self.header_bands().wrapping_sub(1))
            .map_or(0, |rows| rows.end);
        self.table.rows().get(..end).unwrap_or(&[])
    }

    /// The border below the header bands, which the band after them draws above itself
    /// where they are repeated.
    pub(crate) fn header_below(&self) -> f64 {
        self.bands
            .get(self.header_bands().wrapping_sub(1))
            .map_or(0.0, |rows| self.thickness(rows.end))
    }

    /// The cells of the last header row, which every page that repeats the header rows goes
    /// through for the line below them, and may draw a border for.
    pub(crate) fn header_line_cells(&self) -> usize {
        self.header_bands()
            .checked_sub(1)
            .and_then(|last| self.rows.get(self.last_row(last)?))
            .map_or(0, Vec::len)
    }

    /// Lays out the header bands whole, one under the other: each band, and the height
    /// they take with the border below the last.
    pub(crate) fn header(&self, context: &mut Context<'d, '_, '_>) -> (Vec<Drawn>, f64) {
        let count = self.header_bands();
        let bands: Vec<Drawn> = (0..count).map(|band| self.band(band, context)).collect();
        let below = self
            .bands
            .get(count.wrapping_sub(1))
            .map_or(0.0, |rows| self.thickness(rows.end));
        let height = bands.iter().map(|band| band.height.0).sum::<f64>() + below;
        (bands, height)
    }

    /// The most pieces the table may be cut into, besides its header rows repeated: one
    /// for each band, and one for each unit of the content of its cells, since every piece
    /// but a band's last takes at least one.
    #[cfg(feature = "fuzzing")]
    pub(crate) fn pieces_bound(&self, context: &mut Context<'d, '_, '_>) -> usize {
        (0..self.bands.len())
            .map(|band| {
                let laid = self.lay_out(band, context);
                let units: usize = laid
                    .cells
                    .iter()
                    .flatten()
                    .flatten()
                    .map(|cell| cell.content.units.len())
                    .sum();
                units + 1
            })
            .sum()
    }

    /// Lays out band `band` whole: its height, with the borders above its first row and,
    /// for the table's last band, below its last; and what it draws, from the band's top
    /// at the column's start edge.
    pub(crate) fn band(&self, band: usize, context: &mut Context<'d, '_, '_>) -> Drawn {
        let mut laid = self.lay_out(band, context);
        let held = laid.held();
        let above = band.checked_sub(1).and_then(|above| self.last_row(above));
        self.put_under(&mut laid, above);
        let mut redraw = usize::MAX;
        let mut drawn = self
            .piece(&mut laid, (None, &mut redraw), (true, false), context)
            .map_or_else(Drawn::default, |piece| piece.drawn);
        drawn.held = held;
        drawn
    }

    /// Lays out every band, one under the other, with where each of them ends.
    pub(crate) fn whole(&self, context: &mut Context<'d, '_, '_>) -> (Drawn, Vec<BandEnd>) {
        let mut drawn = Drawn::default();
        let mut ends = Vec::with_capacity(self.bands.len());
        for band in 0..self.bands.len() {
            let mut next = self.band(band, context);
            shift(&mut next.items, 0.0, drawn.height.0);
            drawn.height = Pt(drawn.height.0 + next.height.0);
            drawn.items.extend(next.items);
            drawn.held = drawn.held.saturating_add(next.held);
            let closing = if band + 1 < self.bands.len() {
                self.closing(band, context.fonts)
            } else {
                Drawn::default()
            };
            ends.push(BandEnd {
                items: drawn.items.len(),
                bottom: drawn.height.0,
                closing,
            });
        }
        (drawn, ends)
    }

    /// Lays out the content of the cells of band `band`, each at its width, for
    /// [`piece`](Self::piece) to put on pages.
    pub(crate) fn lay_out(&self, band: usize, context: &mut Context<'d, '_, '_>) -> LaidBand<'d> {
        #[cfg(test)]
        BANDS_LAID.with(|bands| bands.set(bands.get() + 1));
        let rows = self.bands.get(band).cloned().unwrap_or(0..0);
        let mut labels = Labels {
            list: self.labels,
            next: self.row_labels.get(rows.start).copied().unwrap_or(0),
        };
        let mut cells = Vec::new();
        let mut continued = Vec::new();
        let mut measured_only: usize = 0;
        for row in rows.clone() {
            let mut laid = Vec::new();
            let placed_cells = self.rows.get(row).into_iter().flatten();
            let own = placed_cells
                .clone()
                .any(|placed| placed.merge == Merge::Single);
            let top = Pt(self.largest_margin(row, CellMargins::top) + self.frame_above(row));
            let mut line: f64 = 0.0;
            for placed in placed_cells {
                let cell = self.cell(row, placed.cell);
                laid.push(match (cell, placed.merge) {
                    (Some(cell), Merge::Single | Merge::Spans(_)) => Some(self.lay_out_cell(
                        (row, placed, cell),
                        (top, true),
                        &mut labels,
                        context,
                    )),
                    (Some(cell), Merge::Continues) => {
                        // A cell merged into the one above draws nothing of its own, but
                        // its paragraphs keep their labels. Hypothesis until a Word render
                        // (`E-table-merged-content.docx`): what Word does with content in
                        // such a cell, which Word itself never writes; reported.
                        if !hidden_content(cell) {
                            context.fonts.report_once(
                                ReportKind::FeatureUnsupported,
                                &self.location,
                                "the content of a cell merged into the cell above it is not \
                                 drawn"
                                    .to_owned(),
                            );
                        }
                        if own {
                            skip_labels(cell.blocks(), &mut labels);
                        } else {
                            // In a row with no cell of its own it is measured all the
                            // same: its first line counts in the row's height.
                            let measured = self.lay_out_cell(
                                (row, placed, cell),
                                (top, false),
                                &mut labels,
                                context,
                            );
                            line = line.max(measured.first_line());
                            measured_only = measured_only.saturating_add(measured.held());
                        }
                        None
                    }
                    (None, _) => None,
                });
            }
            cells.push(laid);
            continued.push(line);
        }
        LaidBand {
            rows,
            cells,
            continued,
            measured_only,
            put: None,
            above: Above::default(),
        }
    }

    /// Lays out the content of `cell`, `placed` in row `row`, at its width, with its
    /// margins at the start, the end and the bottom, its own or the table's, and at the
    /// top `top`, the largest top margin of the row's cells; its text's automatic colour
    /// decided by its shading or the table's where `drawn`, and else as on white, for a
    /// cell measured only.
    ///
    /// Word's renders show a top margin moving the text of every cell of its row down:
    /// `E-table-row-exact-margins.docx`, cases 01 and 02, where only the first cell of a
    /// row has a top margin, 10 pt, and the other cells' text starts 10 pt down with it
    /// (cases 04 and 05, where every cell has it, alike), and
    /// `E-table-vmerge-heights.docx` and `-14`, case 07, where the top margin of a merge
    /// starting in a row moves the merge beside it down. Hypotheses until a Word render:
    /// the cells of the row merged into the cells above and those that hide their mark
    /// count with their own margins, as they do in the row's largest bottom margin; a
    /// merge takes the top margin of its first row; each piece of a row cut over pages
    /// takes it; the rows of a nested table take theirs from their own cells; a row of no
    /// exact height grows to hold the cells it moves down; and each cell keeps its own
    /// bottom margin in such a row (in row 2 of case 07, whose cells have bottom margins
    /// of 0, 4 and 0 pt, the cell with the margin is also the tallest).
    fn lay_out_cell(
        &self,
        (row, placed, cell): (usize, &Placed, &'d Cell),
        (top, drawn): (Pt, bool),
        labels: &mut Labels<'_>,
        context: &mut Context<'d, '_, '_>,
    ) -> LaidCell<'d> {
        let (margins, narrower) = self.content_margins(row, placed, cell);
        let narrower = Narrower {
            columns: Some(self.narrower_columns(placed)),
            ..narrower
        };
        let frame = self.own_frame_below(row, placed);
        let margins = margins
            .with_top(top)
            .with_bottom(Pt(margins.bottom().0 + frame));
        let width = self.content_width(row, placed, &margins);
        let mut location = self.location.clone();
        for step in [
            Step::Field("rows"),
            Step::Index(row),
            Step::Field("cells"),
            Step::Index(placed.cell),
            Step::Field("blocks"),
        ] {
            location.push(step);
        }
        let background = if drawn {
            cell.shading()
                .and_then(|shading| display::fill_color(&shading, context.fonts, &location))
                .or_else(|| {
                    // Between cells that stand apart, not behind them.
                    if self.spaced() {
                        None
                    } else {
                        self.table_background(context.fonts)
                    }
                })
        } else {
            None
        };
        let content = if hidden_mark(cell) {
            skip_labels(cell.blocks(), labels);
            Stacked::default()
        } else {
            stack(
                cell.blocks(),
                ((width, narrower), background),
                labels,
                &mut location,
                context,
            )
        };
        LaidCell {
            content,
            margins,
            frame,
            next: 0,
        }
    }

    /// Puts on a page what of `laid` fits in `room` below its top, the border below it
    /// included, which Word leaves room for (Word's renders of `E-table-header-repeat.docx`
    /// and `E-table-row-split.docx`): the rest of the band whole, or, where `split`
    /// allows it and the band is a row of its own of no exact height, the lines of each
    /// cell that fit, each cell cut on its own. `None` when nothing fits, unless `fresh`:
    /// on a page that holds nothing else, a band that does not fit is put all the same,
    /// whole or, where it may split, cut after at least one line of each cell. `room`
    /// `None` puts the band whole.
    ///
    /// A piece that ends its band has the border below it only where the band ends the
    /// table; one that does not is closed by the line its row's bottom border draws, and
    /// the rest goes on below that row's top border (`E-table-row-split.docx`, where every
    /// border is alike: hypotheses for which borders Word draws there). Hypotheses until
    /// a Word render: a cell's margins are kept above and below each piece of it, the
    /// pieces of a split row are aligned at their top whatever the cell's vertical
    /// alignment, its height rule's least height is filled by its last piece as far as
    /// its page leaves room, cells are cut each on its own, and a row of an exact height
    /// is never split. A row of more cells than Word holds, or next to one, is not cut
    /// either ([`WORD_MAX_CELLS`]).
    pub(crate) fn piece(
        &self,
        laid: &mut LaidBand<'d>,
        (room, redraw): (Option<f64>, &mut usize),
        (fresh, split): (bool, bool),
        context: &mut Context<'d, '_, '_>,
    ) -> Option<Piece> {
        let takes = match self.decide(laid, room, (fresh, split))? {
            Decision::Whole(heights) => {
                return Some(Piece {
                    drawn: self.paint_band(laid, &heights, context),
                    done: true,
                });
            }
            Decision::Cut(takes) => takes,
        };
        let rows = laid.rows.clone();
        let below = self.thickness(rows.end);
        let above = self.room_above(laid, laid.rows.start);
        let room = room.unwrap_or(f64::INFINITY);
        let done = self.cut_done(laid, &takes);
        let height = self.cut_content(laid, &takes, room)?;
        let cells = laid.cells.first_mut()?;
        let mut contents = Vec::with_capacity(takes.len());
        let continued = laid.put.is_some();
        for (cell, take) in cells.iter_mut().flatten().zip(&takes) {
            let units = cell.next..cell.next + take;
            cell.next = units.end;
            contents.push(cell.content.paint(units, continued, context));
        }
        let put = laid.put.unwrap_or(0.0);
        laid.put = Some(put + height);
        let closed = !done || rows.end == self.rows.len();
        let bottom = above + height + if closed { below } else { 0.0 };
        // The cells' shading behind their content, and their borders over it.
        let mut behind = Vec::new();
        let mut content = Vec::new();
        let mut lines = Vec::new();
        let tops = [0.0, above + height];
        self.paint_behind(
            (rows.clone(), &tops, bottom, closed, &laid.above),
            &mut behind,
            context.fonts,
        );
        let row = rows.start;
        let placed_cells = self.rows.get(row).into_iter().flatten();
        let laid_cells = laid.cells.first().into_iter().flatten();
        let mut contents = contents.into_iter();
        let upper = self.upper(row, &laid.above);
        for (placed, cell) in placed_cells.zip(laid_cells) {
            let Some(cell) = cell else {
                continue;
            };
            let Some(mut drawn) = contents.next() else {
                break;
            };
            let left = self.cell_edges(row, placed).0;
            self.paint_cell_shading(
                (row..row + 1, &upper),
                placed,
                &tops,
                &mut behind,
                context.fonts,
            );
            shift(
                &mut drawn.items,
                left + cell.margins.start().0,
                above + cell.margins.top().0,
            );
            content.extend(drawn.items);
        }
        self.paint_borders(
            (rows, &tops, bottom, closed, &laid.above),
            &mut lines,
            context.fonts,
        );
        // A later piece draws the cells' shading and borders again, within `redraw`.
        let cost = behind.len() + lines.len();
        let decorated = !continued || cost <= *redraw;
        if continued {
            *redraw = if decorated { *redraw - cost } else { 0 };
        }
        if !decorated {
            context.fonts.report_once(
                ReportKind::Overflow,
                &self.location,
                format!(
                    "the shading and borders of table rows cut over pages are not drawn again \
                     past {MAX_TABLE_REDRAWN} shapes and glyphs that table rows draw again on \
                     later pages"
                ),
            );
            behind.clear();
            lines.clear();
        }
        let mut items = behind;
        items.extend(content);
        items.extend(lines);
        Some(Piece {
            drawn: Drawn {
                height: Pt(bottom),
                items,
                held: 0,
            },
            done,
        })
    }

    /// What a piece of `laid` would take in `room` below its top, as [`piece`](Self::piece)
    /// puts it, without putting it: its height, the borders included, and the lines of
    /// paragraphs it takes, each as its paragraph, the paragraph's layout and the line's
    /// index there; `None` where [`piece`](Self::piece) puts nothing.
    pub(crate) fn trial<'b>(
        &self,
        laid: &'b LaidBand<'d>,
        room: Option<f64>,
        (fresh, split): (bool, bool),
    ) -> Option<Trial<'b, 'd>> {
        let rows = laid.rows.clone();
        match self.decide(laid, room, (fresh, split))? {
            Decision::Whole(heights) => {
                let mut lines = Vec::new();
                let mut last = Vec::new();
                let mut top = 0.0;
                let mut cell = 0;
                // A piece may end under a line only in a band a page may cut: of one row, of
                // no exact height, that Word could hold.
                let alone = self.cuts(&rows);
                for ((row, height), cells) in rows.clone().zip(&heights).zip(&laid.cells) {
                    top += self.room_above(laid, row);
                    for laid_cell in cells.iter().flatten() {
                        let units = laid_cell.next..laid_cell.content.units.len();
                        let frame = LineFrame {
                            cell,
                            top: top + laid_cell.margins.top().0,
                            close: alone
                                .then(|| laid_cell.margins.bottom().0 + self.thickness(rows.end)),
                        };
                        lines.extend(laid_cell.content.lines(units.clone(), frame));
                        last.push(laid_cell.content.last_part(units));
                        cell += 1;
                    }
                    top += height;
                }
                // As the band is drawn: the border below it only where it ends the table;
                // where it does not, the next band's top border or the line that closes
                // the page takes its room.
                let border = self.thickness(rows.end);
                let ends = rows.end == self.rows.len();
                Some(Trial {
                    height: top + if ends { border } else { 0.0 },
                    below: if ends { 0.0 } else { border },
                    lines,
                    last,
                })
            }
            Decision::Cut(takes) => {
                let room = room.unwrap_or(f64::INFINITY);
                let done = self.cut_done(laid, &takes);
                let closed = !done || rows.end == self.rows.len();
                let below = if closed {
                    self.thickness(rows.end)
                } else {
                    0.0
                };
                let above = self.room_above(laid, laid.rows.start);
                let height = above + self.cut_content(laid, &takes, room)? + below;
                let mut lines = Vec::new();
                let mut last = Vec::new();
                let cells = laid.cells.first()?.iter().flatten().zip(&takes);
                for (index, (cell, take)) in cells.enumerate() {
                    let units = cell.next..cell.next + take;
                    let frame = LineFrame {
                        cell: index,
                        top: above + cell.margins.top().0,
                        close: Some(cell.margins.bottom().0 + self.thickness(rows.end)),
                    };
                    lines.extend(cell.content.lines(units.clone(), frame));
                    last.push(cell.content.last_part(units));
                }
                Some(Trial {
                    height,
                    below: if closed {
                        0.0
                    } else {
                        self.thickness(rows.end)
                    },
                    lines,
                    last,
                })
            }
        }
    }

    /// What of `laid` a piece takes in `room` below its top: the rest of the band whole,
    /// or the units of each cell of a row cut; `None` where nothing fits and the page holds
    /// something else (see [`piece`](Self::piece)).
    fn decide(
        &self,
        laid: &LaidBand<'d>,
        room: Option<f64>,
        (fresh, split): (bool, bool),
    ) -> Option<Decision> {
        let rows = laid.rows.clone();
        let below = self.thickness(rows.end);
        if laid.put.is_none() {
            let heights = self.heights(laid);
            let whole: f64 = rows
                .clone()
                .zip(&heights)
                .map(|(row, height)| self.room_above(laid, row) + height)
                .sum();
            let fits = room.is_none_or(|room| whole + below <= room + EPSILON);
            let splits = split && self.cuts(&rows);
            if fits || !splits {
                if !fits && !fresh {
                    return None;
                }
                return Some(Decision::Whole(heights));
            }
        }
        // A row of its own, cut where the lines of its cells allow.
        let room = room.unwrap_or(f64::INFINITY);
        let above = self.room_above(laid, laid.rows.start);
        let cells = laid.cells.first()?;
        let space = |cell: &LaidCell<'_>| {
            room - above - below - cell.margins.top().0 - cell.margins.bottom().0
        };
        let mut takes: Vec<usize> = cells
            .iter()
            .flatten()
            .map(|cell| cell.content.fit(cell.next, space(cell)))
            .collect();
        // A cell that waits still takes its margins: nothing goes on where they do not fit.
        let roomy = cells.iter().flatten().all(|cell| space(cell) >= -EPSILON);
        let progress = roomy && takes.iter().any(|&take| take > 0);
        if !progress {
            if !fresh {
                return None;
            }
            // Nothing moves it further: what fits of each cell, at least one line.
            for (take, cell) in takes.iter_mut().zip(cells.iter().flatten()) {
                let any = cell.content.fit_any(cell.next, space(cell));
                *take = any.max(1).min(cell.left());
            }
        }
        if self.cut_done(laid, &takes) && laid.put.is_none() {
            // Only its least height keeps it from the room left: on a page that holds
            // nothing else, that is filled as far as the page leaves room.
            if !fresh {
                return None;
            }
            let content = cells
                .iter()
                .flatten()
                .map(LaidCell::height)
                .fold(0.0, f64::max);
            let mut heights = self.heights(laid);
            if let Some(height) = heights.first_mut() {
                *height = height.min((room - above - below).max(content));
            }
            return Some(Decision::Whole(heights));
        }
        Some(Decision::Cut(takes))
    }

    /// Whether `takes` of the cells of `laid`'s row take what is left of each.
    fn cut_done(&self, laid: &LaidBand<'d>, takes: &[usize]) -> bool {
        laid.cells.first().is_some_and(|cells| {
            cells
                .iter()
                .flatten()
                .zip(takes)
                .all(|(cell, take)| *take == cell.left())
        })
    }

    /// The height of the piece that cuts `laid`'s row after `takes` of its cells, in
    /// `room`, between its borders: its content with the cells' margins, filled to the
    /// row's least height ([`Self::least_height`]) by the last piece as far as `room` lets
    /// it. That the pieces, each with its margins, make that height together is a
    /// hypothesis: no Word render cuts such a row.
    fn cut_content(&self, laid: &LaidBand<'d>, takes: &[usize], room: f64) -> Option<f64> {
        let rows = laid.rows.clone();
        let (above, below) = (
            self.room_above(laid, laid.rows.start),
            self.thickness(rows.end),
        );
        let done = self.cut_done(laid, takes);
        let mut height: f64 = laid
            .cells
            .first()?
            .iter()
            .flatten()
            .zip(takes)
            .map(|(cell, take)| {
                let extent = cell.content.extent(cell.next, cell.next + take);
                cell.margins.top().0 + extent + cell.margins.bottom().0
            })
            .fold(0.0, f64::max);
        if done {
            if let Some(RowHeight::AtLeast(least)) =
                self.table.rows().get(rows.start).map(Row::height)
            {
                let put = laid.put.unwrap_or(0.0);
                let least = self.least_height(rows.start, least);
                height = height.max((least - put).min(room - above - below));
            }
        }
        Some(height)
    }

    /// The thickness of the border below band `band`.
    pub(crate) fn border_below(&self, band: usize) -> f64 {
        self.bands
            .get(band)
            .map_or(0.0, |rows| self.thickness(rows.end))
    }

    /// The last row of band `band`.
    pub(crate) fn last_row(&self, band: usize) -> Option<usize> {
        self.bands.get(band)?.end.checked_sub(1)
    }

    /// The line below band `band`, which closes it where a page ends under it: its
    /// height, the thickest border along it, and what it draws from its top, the vertical
    /// borders of the band's last row run through it.
    pub(crate) fn closing(&self, band: usize, fonts: &mut Fonts<'_>) -> Drawn {
        let Some(rows) = self.bands.get(band).cloned() else {
            return Drawn::default();
        };
        let height = self.thickness(rows.end);
        let mut items = Vec::new();
        if self.spaced() {
            // The band has shaded the gap below itself.
            let below = (
                rows.end..rows.end,
                &[0.0][..],
                height,
                true,
                &Above::default(),
            );
            self.paint_frames(below, &mut items);
            return Drawn {
                height: Pt(height),
                items,
                held: 0,
            };
        }
        self.paint_table_shading((0.0, height), true, &mut items, fonts);
        let row = rows.end.saturating_sub(1);
        let line = self.line(rows.end);
        for lower in [true, false] {
            self.paint_horizontal((&line, 0.0), (Some(row), None), lower, &mut items, fonts);
        }
        let ys = (None, 0.0, Some(height));
        self.paint_vertical(row, ys, (&line, &line), (None, None), &mut items, fonts);
        Drawn {
            height: Pt(height),
            items,
            held: 0,
        }
    }

    /// The height of `laid` laid out whole, the borders above and below it included.
    pub(crate) fn whole_height(&self, laid: &LaidBand<'d>) -> f64 {
        let rows = laid.rows.clone();
        let heights = self.heights(laid);
        let whole: f64 = rows
            .clone()
            .zip(&heights)
            .map(|(row, height)| self.room_above(laid, row) + height)
            .sum();
        whole + self.thickness(rows.end)
    }

    /// The least a piece of `laid` takes on a page that holds nothing else, the borders
    /// above and below it included: the band whole where a page may not cut it, else the
    /// first piece of a cell down to where a page may end, which such a page takes while
    /// the other cells wait with their margins, or else the first line of each cell, which
    /// it takes at least ([`Self::piece`]).
    pub(crate) fn least(&self, laid: &LaidBand<'d>) -> f64 {
        let rows = laid.rows.clone();
        let below = self.thickness(rows.end);
        if laid.put.is_none() && !self.cuts(&rows) {
            return self.whole_height(laid);
        }
        let cells = || laid.cells.first().into_iter().flatten().flatten();
        let margins = |cell: &LaidCell<'_>| cell.margins.top().0 + cell.margins.bottom().0;
        let count = |cell: &LaidCell<'_>| cell.content.units.len();
        // The first piece of a cell with lines left, down to where a page may end.
        let piece = cells()
            .filter(|cell| cell.next < count(cell))
            .map(|cell| {
                let end = cell
                    .content
                    .next_break
                    .get(cell.next)
                    .copied()
                    .unwrap_or(count(cell));
                margins(cell) + cell.content.extent(cell.next, end)
            })
            .fold(f64::INFINITY, f64::min)
            // The other cells wait, with their margins.
            .max(cells().map(margins).fold(0.0, f64::max));
        // The first line of each cell.
        let lines = cells()
            .map(|cell| {
                let end = (cell.next + 1).min(count(cell));
                margins(cell) + cell.content.extent(cell.next, end)
            })
            .fold(0.0, f64::max);
        self.room_above(laid, laid.rows.start) + piece.min(lines) + below
    }

    /// The height of each row of `laid` laid out whole, below its top border: its tallest
    /// cell of its own, or for a row with none the first line of each of its cells, as its
    /// height rule says, and a merged cell taller than its rows making the last of them
    /// taller.
    fn heights(&self, laid: &LaidBand<'d>) -> Vec<f64> {
        let rows = laid.rows.clone();
        let mut heights: Vec<f64> = Vec::new();
        for (offset, row) in rows.clone().enumerate() {
            let cells = || {
                self.rows
                    .get(row)
                    .into_iter()
                    .flatten()
                    .zip(laid.cells.get(offset).into_iter().flatten())
            };
            let tallest = |merge: fn(Merge) -> bool, height: fn(&LaidCell<'d>) -> f64| {
                cells()
                    .filter(|(placed, _)| merge(placed.merge))
                    .filter_map(|(_, laid)| laid.as_ref())
                    .map(height)
                    .fold(0.0, f64::max)
            };
            // A row with no cell of its own is as tall as the first line of the merged
            // cells that start in it, with their margins, and what is left of them makes
            // the last of their rows taller below. Word's renders of generated/invoice-ru
            // and `E-table-vmerge-heights.docx` show such a row a line high under merges
            // of one to three lines, cases 01 to 06, a line and the merge's top and bottom
            // margins high, case 07, and a line high when the merge's text has space before
            // it, which moves the text down but not the row's end, case 08. A row of only
            // cells that go on merges from above is a line high too, case 10: the first
            // line of those cells' own content, which is not drawn. Which line Word takes
            // there, that of their own paragraph or of the merges they go on, and that it
            // takes that line in a row where merges start too, are hypotheses: in case
            // 10 both lines are of one font, and they are in cases 01 to 08 too.
            let own = cells().any(|(placed, _)| placed.merge == Merge::Single);
            let content = if own {
                tallest(|merge| merge == Merge::Single, LaidCell::height)
            } else {
                tallest(
                    |merge| matches!(merge, Merge::Spans(_)),
                    LaidCell::first_line,
                )
                .max(laid.continued.get(offset).copied().unwrap_or(0.0))
            };
            let height = match self.table.rows().get(row).map(Row::height) {
                Some(RowHeight::AtLeast(least)) => content.max(self.least_height(row, least)),
                // The height runs from the top of the row's top border to the top of the
                // next row's (Word's render of `E-table-row-exact-height.docx`), and Word
                // adds the row's largest bottom margin (MS-OI29500 2.1.180 d).
                Some(RowHeight::Exact(exact)) => {
                    (exact.0 - self.room_above(laid, row)).max(0.0)
                        + self.largest_bottom_margin(row)
                }
                _ => content,
            };
            heights.push(height);
        }
        // A merged cell taller than its rows makes the last of them taller (design 8.3),
        // unless that row's height is exact: the row keeps it, and the merge's text is cut
        // off at the bottom of its span (Word's render of `E-table-vmerge-heights.docx`,
        // case 15, a merge of five lines over two rows of exactly 20 pt; in case 13, whose
        // first row is exact and its last not, the last grows). That no other row of the
        // span grows in its stead is a hypothesis: in case 15 every row of the span is
        // exact. The merge needs its top margin and its content: its bottom margin counts
        // in its first row only, and the content's last line ends on the border below the
        // merge (case 07, where row 4's border runs under the merge's last line).
        for (offset, row) in rows.clone().enumerate() {
            let row_cells = self.rows.get(row).into_iter().flatten();
            for (placed, laid) in row_cells.zip(laid.cells.get(offset).into_iter().flatten()) {
                let (Merge::Spans(count), Some(laid)) = (placed.merge, laid) else {
                    continue;
                };
                let needed = laid.height() - laid.margins.bottom().0 + laid.frame;
                let spanned = offset..(offset + count).min(heights.len());
                let exact = spanned
                    .clone()
                    .last()
                    .and_then(|last| self.table.rows().get(rows.start + last))
                    .is_some_and(|last| matches!(last.height(), RowHeight::Exact(_)));
                if exact {
                    continue;
                }
                let available: f64 = heights
                    .get(spanned.clone())
                    .unwrap_or(&[])
                    .iter()
                    .sum::<f64>()
                    + spanned
                        .clone()
                        .skip(1)
                        .map(|inner| self.thickness(rows.start + inner))
                        .sum::<f64>();
                if needed > available {
                    if let Some(height) = spanned.last().and_then(|last| heights.get_mut(last)) {
                        *height += needed - available;
                    }
                }
            }
        }
        heights
    }

    /// Paints `laid` whole, its rows `heights` high: the borders above its rows and, for
    /// the table's last band, below its last; each cell's content aligned in the room its
    /// rows leave it, and its text cut off where it is taller.
    fn paint_band(
        &self,
        laid: &mut LaidBand<'d>,
        heights: &[f64],
        context: &mut Context<'d, '_, '_>,
    ) -> Drawn {
        let rows = laid.rows.clone();
        let last = rows.end == self.rows.len();
        // The top of each row, from the band's top, and the band's bottom.
        let mut tops = Vec::new();
        let mut y = 0.0;
        for (offset, row) in rows.clone().enumerate() {
            tops.push(y);
            y += self.room_above(laid, row) + heights.get(offset).copied().unwrap_or(0.0);
        }
        let bottom = y + if last { self.thickness(rows.end) } else { 0.0 };
        tops.push(y);
        let mut items = Vec::new();
        self.paint_behind(
            (rows.clone(), &tops, bottom, last, &laid.above),
            &mut items,
            context.fonts,
        );
        let first = (
            self.upper(rows.start, &laid.above),
            self.room_above(laid, rows.start),
        );
        // Shading, then content, cell by cell.
        for (offset, row) in rows.clone().enumerate() {
            let row_cells = self.rows.get(row).into_iter().flatten();
            for (placed, cell) in row_cells.zip(laid.cells.get_mut(offset).into_iter().flatten()) {
                let Some(cell) = cell else {
                    continue;
                };
                let span = match placed.merge {
                    Merge::Spans(count) => count,
                    _ => 1,
                };
                let end = (offset + span).min(heights.len());
                let top = tops.get(offset).copied().unwrap_or(0.0);
                let below = tops.get(end).copied().unwrap_or(y);
                let (left, right) = self.cell_edges(row, placed);
                let own = self.line(row);
                let (upper, border) = if offset > 0 {
                    (&own, own.room)
                } else {
                    (&first.0, first.1)
                };
                self.paint_cell_shading(
                    (row..row + end - offset, upper),
                    placed,
                    tops.get(offset..=end).unwrap_or(&[]),
                    &mut items,
                    context.fonts,
                );
                let units = cell.next..cell.content.units.len();
                cell.next = units.end;
                let drawn = cell.content.paint(units, false, context);
                // The content below the row's top border and the cell's top margin,
                // aligned in the room the row leaves it.
                let margins = &cell.margins;
                let content_top = top + border + margins.top().0;
                let room = below - content_top - margins.bottom().0;
                // A merge's content reaches down to the border below it, over its bottom
                // margin (`E-table-vmerge-heights.docx`, case 07): only what goes past
                // that is cut off.
                let reach = if span > 1 {
                    room + margins.bottom().0 - cell.frame
                } else {
                    room
                };
                let align = self
                    .cell(row, placed.cell)
                    .map_or(CellVerticalAlign::Top, Cell::vertical_align);
                let free = (room - drawn.height.0).max(0.0);
                let down = match align {
                    CellVerticalAlign::Center => free / 2.0,
                    CellVerticalAlign::Bottom => free,
                    _ => 0.0,
                };
                let x = left + margins.start().0;
                let mut content = drawn.items;
                shift(&mut content, x, content_top + down);
                if drawn.height.0 > reach + EPSILON {
                    // Taller than its row of exact height: its text is cut off at the cell's
                    // box, from below the row's top border to the top of the cell's bottom
                    // margin, a merged cell's at the border below it, and its pictures are
                    // drawn whole, over what follows. Word's
                    // render of `E-table-row-exact-height.docx`, whose cells have no top or
                    // bottom margin, cuts the text at the top of the next row's border, as
                    // does `E-table-row-exact-margins.docx` with a top margin alone (case
                    // 02); with a bottom margin of 10 pt, the cell's own or the table's,
                    // that render (cases 03 and 04) and `E-table-row-exact-cut.docx` (case
                    // 01) cut it 10 pt higher, at the top of the margin: of a row of 40 pt,
                    // 50 pt tall with that margin, Word shows the lines that end within
                    // 40 pt of the row's top. Hypotheses until a Word render: a cell whose
                    // bottom margin is smaller than another's of its row is cut at the top
                    // of its own (in those renders the cut cell has the row's largest), a
                    // merge over rows of exact height is cut at the border below it, over
                    // its bottom margin, as far as its text reaches where it is not cut (in
                    // `E-table-vmerge-heights.docx`, case 15, it has no margins), the box is
                    // cut across at the cell's grid lines, and the pictures of a nested table
                    // are drawn whole too.
                    let clip_top = top + border;
                    let clip_bottom = content_top + reach;
                    let (pictures, rest): (Vec<_>, Vec<_>) = content
                        .into_iter()
                        .partition(|item| matches!(item, DisplayItem::Image(_)));
                    items.push(DisplayItem::PushClip {
                        at: Point {
                            x: Pt(left),
                            y: Pt(clip_top),
                        },
                        width: Pt(right - left),
                        height: Pt((clip_bottom - clip_top).max(0.0)),
                    });
                    // A link of what the row cuts off goes with it: of text, which is not
                    // drawn, and of a picture, which is drawn whole while its link, the box
                    // of its line, is cut to the row like the line's text. The painter
                    // leaves out a link the row leaves less of than a link may be; one
                    // smaller than that in itself, which it leaves out wherever it is, the
                    // row does not cut off.
                    let cut_off = rest.iter().any(|item| match item {
                        DisplayItem::Link {
                            at, width, height, ..
                        } => {
                            let across = (at.x.0 + width.0).min(right) - at.x.0.max(left);
                            let down = (at.y.0 + height.0).min(clip_bottom) - at.y.0.max(clip_top);
                            width.0.min(height.0) >= crate::links::MIN_LINK
                                && across.min(down) < crate::links::MIN_LINK
                        }
                        _ => false,
                    });
                    items.extend(rest);
                    items.push(DisplayItem::PopClip);
                    items.extend(pictures);
                    context.fonts.report_once(
                        ReportKind::Overflow,
                        &self.location,
                        "text taller than its table row of exact height is cut off at the top \
                         of its cell's bottom margin, or at the bottom of a merged cell, and \
                         pictures there are drawn whole"
                            .to_owned(),
                    );
                    if cut_off {
                        context.fonts.report_once(
                            ReportKind::Overflow,
                            &self.location,
                            "links of text and pictures that a table row of exact height cuts \
                             off are left out"
                                .to_owned(),
                        );
                    }
                } else {
                    items.extend(content);
                }
            }
        }
        self.paint_borders(
            (rows, &tops, bottom, last, &laid.above),
            &mut items,
            context.fonts,
        );
        Drawn {
            height: Pt(bottom),
            items,
            held: 0,
        }
    }

    /// The shading of the cell `placed` of rows `rows`, whose tops are `tops`, with the
    /// bottom of the last.
    ///
    /// The gaps of a border of several lines stay white: the shading starts at the near stroke,
    /// over the one above the cell ([`Self::paint_lower_strokes`]), and that only where the
    /// cell has such a border. Word's render shows it above a cell, for a double border; that
    /// it does so at the sides and for the other borders of several lines is a hypothesis.
    fn paint_cell_shading(
        &self,
        (rows, upper): (Range<usize>, &Across<'_>),
        placed: &Placed,
        tops: &[f64],
        items: &mut Vec<DisplayItem>,
        fonts: &mut Fonts<'_>,
    ) {
        let color = self
            .cell(rows.start, placed.cell)
            .and_then(Cell::shading)
            .and_then(|shading| display::fill_color(&shading, fonts, &self.location));
        let Some(color) = color else {
            return;
        };
        if self.spaced() {
            let top = tops.first().copied().unwrap_or(0.0) + upper.room;
            let down = (top, tops.last().copied().unwrap_or(top));
            self.paint_box_shading((rows.start, placed), down, color, items);
            return;
        }
        let mut fill = |(left, right): (f64, f64), (top, bottom): (f64, f64)| {
            if right > left && bottom > top {
                items.push(DisplayItem::Rect {
                    at: Point {
                        x: Pt(left),
                        y: Pt(top),
                    },
                    width: Pt(right - left),
                    height: Pt(bottom - top),
                    color,
                });
            }
        };
        let columns = &placed.columns;
        // The cell's sides beside row `row`, at the near strokes of borders of several lines.
        let sides = |row: usize| {
            let gap = |at, side| {
                frame(self.vertical_border(row, at), side).map_or(0.0, |frame| frame.inner())
            };
            let (left, right) = self.cell_edges(row, placed);
            (
                left + gap(columns.start, 1.0),
                right - gap(columns.end, -1.0),
            )
        };
        let top = tops.first().copied().unwrap_or(0.0);
        let room = upper.room;
        // The stretches of the cell's top with their borders: where each starts, the
        // columns without a border among them.
        let segments = &upper.segments;
        let first = segments.partition_point(|segment| segment.columns.end <= columns.start);
        let mut stretches: Vec<(usize, Option<Frame>)> = Vec::new();
        let mut add = |at: usize, frame: Option<Frame>| {
            if stretches.last().is_none_or(|(_, last)| *last != frame) {
                stretches.push((at, frame));
            }
        };
        let mut at = columns.start;
        for segment in segments.iter().skip(first) {
            if segment.columns.start >= columns.end {
                break;
            }
            if segment.columns.start > at {
                add(at, None);
            }
            add(
                segment.columns.start.max(at),
                frame(Some(&segment.border), 1.0),
            );
            at = segment.columns.end;
        }
        if at < columns.end {
            add(at, None);
        }
        // The rows from one change of the sides to the next, the first of them from the
        // near stroke above each stretch.
        let mut row = rows.start;
        while row < rows.end {
            let (left, right) = sides(row);
            let mut next = row + 1;
            while next < rows.end && sides(next) == (left, right) {
                next += 1;
            }
            let edge = |row: usize| tops.get(row - rows.start).copied().unwrap_or(0.0);
            let bottom = edge(next);
            if row > rows.start {
                fill((left, right), (edge(row), bottom));
            } else {
                for (index, (from, frame)) in stretches.iter().enumerate() {
                    // From one side of the cell to the other, whatever borders are there.
                    let start = if index == 0 {
                        left
                    } else {
                        self.line_x(*from).max(left)
                    };
                    let next = stretches.get(index + 1);
                    let end = next.map_or(right, |(to, _)| self.line_x(*to).min(right));
                    let x = (start, end);
                    match frame {
                        Some(frame) => {
                            // A border thinner than the thickest of its line leaves room
                            // above it.
                            let middle = top + room / 2.0;
                            let above = middle - frame.outer;
                            if above > top + EPSILON {
                                fill(x, (top, above));
                            }
                            fill(x, (middle + frame.inner(), bottom));
                        }
                        None => fill(x, (top, bottom)),
                    }
                }
            }
            row = next;
        }
    }

    /// The room of the borders above row `row` of `laid` on its page. Under header rows
    /// repeated at the top of the page Word draws the borders between them and the row
    /// ([`Self::upper`]), but from Word 2013 on leaves them the room of the row's own line in
    /// the table, over which they reach into the row: Word's renders of
    /// `E-table-style-header-rows-3-on` and `-off`, where the row under a line of 3 pt starts
    /// 13.92 pt below the header row on page 2 and 16.44 pt on page 1. In mode 14 (`-3-14`)
    /// it is 16.44 pt on both; modes 11 and 12 as mode 14, and lines wider than that one, are
    /// a hypothesis until a Word render.
    fn room_above(&self, laid: &LaidBand<'d>, row: usize) -> f64 {
        if row == laid.rows.start && !self.borders_inside {
            self.upper(row, &laid.above).room
        } else {
            self.thickness(row)
        }
    }

    /// The borders along grid line `line` as they are between the rows beside it in the table.
    fn line(&self, line: usize) -> Across<'_> {
        Across {
            segments: Cow::Borrowed(self.horizontal.get(line).map_or(&[][..], Vec::as_slice)),
            room: self.thickness(line),
        }
    }

    /// Puts `laid` on a page right under row `above`, or at the top of it or of the table.
    /// Below header rows repeated at the top of the page they are those of the last of these and
    /// of the row, by the rules for any two rows. On page 2 of Word's renders of
    /// `E-table-style-header-rows-3-on`, `-off` and `-14` that is the header row's line of
    /// 3 pt, where the row has one of 0.5 pt in the table. That a border of the row itself
    /// goes on over a header row that has none, and that one it does without (`nil`) takes
    /// away the header row's line, are hypotheses until a Word render.
    pub(crate) fn put_under(&self, laid: &mut LaidBand<'d>, above: Option<usize>) {
        if laid.above.row == above {
            return;
        }
        let row = laid.rows.start;
        let own = |above: &usize| above + 1 != row && !self.spaced();
        let line = above.filter(own).map(|above| {
            #[cfg(test)]
            HEADER_LINES.with(|lines| lines.set(lines.get() + 1));
            let (segments, room) = horizontal_line(
                &self.covering(above),
                &self.covering(row),
                &self.table.props().borders(),
            );
            let segments = Cow::Owned(segments);
            (row, Across { segments, room })
        });
        laid.above = Above { row: above, line };
    }

    /// The borders above row `row` of a band with `above` right above it on its page.
    fn upper<'a>(&'a self, row: usize, above: &'a Above) -> Across<'a> {
        match &above.line {
            Some((below, line)) if *below == row => Across {
                segments: Cow::Borrowed(&line.segments),
                room: line.room,
            },
            _ => self.line(row),
        }
    }

    /// The lines across that a band of `rows` draws, each with the rows above and below it
    /// that the page shows: the one above each row ([`Self::upper`]) and, where the band is
    /// `closed`, the one below the last; `above` as in [`Self::paint_borders`].
    fn lines_across<'a>(
        &'a self,
        rows: &Range<usize>,
        closed: bool,
        above: &'a Above,
    ) -> impl Iterator<Item = (Across<'a>, (Option<usize>, Option<usize>))> {
        let (start, end) = (rows.start, rows.end);
        (start..end + usize::from(closed)).map(move |line| {
            let before = if line > start {
                line.checked_sub(1)
            } else {
                above.row
            };
            (
                self.upper(line, above),
                (before, (line < end).then_some(line)),
            )
        })
    }

    /// The room the borders along grid line `line` take: above row `line`, or below the
    /// table after its last row.
    fn thickness(&self, line: usize) -> f64 {
        self.thickness.get(line).copied().unwrap_or(0.0)
    }

    /// Cell `index` of row `row`.
    fn cell(&self, row: usize, index: usize) -> Option<&'d Cell> {
        self.table.rows().get(row)?.cells().get(index)
    }

    /// The margins of `cell`: its own, else the table's.
    fn margins(&self, cell: &Cell) -> CellMargins {
        #[cfg(test)]
        MARGIN_LOOKUPS.with(|lookups| lookups.set(lookups.get() + 1));
        cell.margins()
            .unwrap_or_else(|| self.table.props().cell_margins())
    }

    /// The margins of the content of `cell`, which `placed` places in row `row`: its own, those
    /// at its start and its end at least as wide as the half of the border there that lies in
    /// the cell, so that its lines are beside the text; and how much less room that leaves the
    /// content than its own margins do.
    ///
    /// In Word 2013's mode text starts at the inner edge of a border that reaches further into
    /// the cell than its margin: in cells without a margin, beside borders of 0.5 pt whose
    /// middles are at 72.25 and 172.25 pt, at 72.50 and 172.58 (Word's render of
    /// `E-table-indent-15`, table C; that of `E-table-cell-margins-nil`, case 02, shows the
    /// same). In earlier modes it starts at the margin, over that half of a border of one line
    /// (`E-table-indent-14`, table C: at 72.02 and 171.98, in the middle of the borders).
    /// Hypotheses until a Word render: the same at the end of a cell; for borders of several
    /// lines, in earlier modes too, where their lines would else be drawn over the text; for
    /// the widest of the borders beside rows merged into one cell; in what a column needs for
    /// its content; and for a horizontal rule, which takes the room of the text, from one
    /// border's inner edge to the other's ([`InlineObject::placed`](crate::ir::InlineObject)).
    fn content_margins(&self, row: usize, placed: &Placed, cell: &Cell) -> (CellMargins, Narrower) {
        let margins = self.margins(cell);
        let rows = match placed.merge {
            Merge::Spans(count) => count,
            _ => 1,
        };
        let beside = |margin: Pt, line: usize| {
            let rows = row..row.saturating_add(rows).min(self.vertical.len());
            let borders = rows.filter_map(|row| self.vertical_border(row, line));
            let halves = borders
                .filter(|border| self.borders_inside || lines_of(border).several())
                .map(|border| across(border) / 2.0);
            Pt(halves.fold(margin.0, f64::max))
        };
        let start = beside(margins.start(), placed.columns.start);
        let end = beside(margins.end(), placed.columns.end);
        let narrower = Narrower {
            borders: Pt((start.0 - margins.start().0) + (end.0 - margins.end().0)),
            ..Narrower::default()
        };
        (margins.with_start(start).with_end(end), narrower)
    }

    /// How much narrower the columns of `placed` are laid out than the grid says, as those of a
    /// table fitted to its content are where the room it may take does not hold what they need:
    /// 0 where they are as wide or wider.
    fn narrower_columns(&self, placed: &Placed) -> Pt {
        let at = |line: usize| self.given.get(line).copied().unwrap_or(0.0);
        let given = at(placed.columns.end) - at(placed.columns.start);
        let laid = self.line_x(placed.columns.end) - self.line_x(placed.columns.start);
        let less = given - laid;
        // The same widths added up from two starts can differ in their last digits.
        Pt(if less > 1e-6 { less } else { 0.0 })
    }

    /// The least height of row `row`, whose height rule says at least `least`, below its
    /// top border: Word adds the cells' top and bottom margins to it, and the border, which
    /// [`thickness`](Self::thickness) gives. Its render of
    /// `business/form-gsa-dira-dias-template.docx` (page 2, Word 2013's mode, margins of
    /// 5 pt above and below, borders of 1 pt) puts the next row's text 47.0 pt below that
    /// of a row of at least 36 pt with one line, and 46.2 pt below that of one of at least
    /// 35.25 pt with two; that of `business/report-hhs-usability-test-report.docx` (page 3,
    /// Word 2007's mode, a top margin of 2.15 pt, borders of 0.5 pt) 14.7 pt below that of
    /// a row of at least 12.1 pt with one line. In both the cells of a row have the same
    /// margins. Hypotheses until a Word render: where they differ, the row's largest top and
    /// largest bottom margin count, as the largest bottom margin does for an exact height
    /// and as, in Word's render of `E-table-row-exact-margins.docx` (case 02), the largest
    /// top margin does for where the text of every cell of the row starts; and the cells
    /// merged into the cells above and those that hide their mark count with theirs.
    fn least_height(&self, row: usize, least: Pt) -> f64 {
        least.0
            + self.largest_margin(row, CellMargins::top)
            + self.largest_bottom_margin(row)
            + self.frame_above(row)
            + self.frame_below(row)
    }

    /// The largest bottom margin of the cells of row `row`.
    fn largest_bottom_margin(&self, row: usize) -> f64 {
        self.largest_margin(row, CellMargins::bottom)
    }

    /// The largest margin on the side `side` gives of the cells of row `row`.
    fn largest_margin(&self, row: usize, side: fn(&CellMargins) -> Pt) -> f64 {
        self.table
            .rows()
            .get(row)
            .into_iter()
            .flat_map(|row| row.cells())
            .map(|cell| side(&self.margins(cell)).0)
            .fold(0.0, f64::max)
    }

    /// The left and right edge of `placed`, a cell of row `row`: the grid lines of its
    /// columns, less the spacing between cells.
    fn cell_edges(&self, row: usize, placed: &Placed) -> (f64, f64) {
        let lines = (
            self.line_x(placed.columns.start),
            self.line_x(placed.columns.end),
        );
        self.box_edges(row, placed, lines)
    }

    /// The border drawn along grid line `line` beside row `row`.
    fn vertical_border(&self, row: usize, line: usize) -> Option<&Border> {
        let borders = self.vertical.get(row)?;
        let index = borders.binary_search_by_key(&line, |(at, _)| *at).ok()?;
        borders.get(index).map(|(_, border)| border)
    }

    /// The width of the content of `placed`, a cell of row `row`: its own less `margins`, those
    /// of its content ([`Self::content_margins`]).
    fn content_width(&self, row: usize, placed: &Placed, margins: &CellMargins) -> Pt {
        let (left, right) = self.cell_edges(row, placed);
        Pt((right - left - margins.start().0 - margins.end().0).max(0.0))
    }

    /// The x of each grid line in a column `width` wide, the table placed as its
    /// alignment and indent say. A table of fixed layout takes the grid's widths, scaled to
    /// an explicit width; one that fits its columns to their content fits them to the room
    /// it may take or to its explicit width ([`autofit::widths`]), keeping its columns at
    /// their minima past it with `growAutofit`.
    fn grid_lines(&self, width: f64, columns: usize, fonts: &mut Fonts<'_>) -> Vec<f64> {
        let props = self.table.props();
        let outer = self.outer();
        let room = self.room(width, outer);
        let mut widths: Vec<f64> = if props.layout() == TableLayout::Autofit {
            // An explicit width is fitted as case 2 fits 100 % of the room: what the columns
            // want, preferred widths included, scaled to it, or below their minima cut to
            // it. Hypotheses until a Word render, as the renders have only 100 % with auto
            // cells: an explicit width is kept past the room, and minima are cut to it, not
            // kept.
            let target = match props.width() {
                PreferredWidth::Points(points) => Target::Exact(points.0.clamp(0.0, MAX_TABLE)),
                PreferredWidth::Percent(percent) => {
                    Target::Exact((percent / 100.0 * room).clamp(0.0, MAX_TABLE))
                }
                PreferredWidth::Auto => Target::Auto(room.clamp(0.0, MAX_TABLE)),
            };
            autofit::widths(&self.needs, target, self.grow)
        } else {
            let mut widths: Vec<f64> = (0..columns)
                .map(|column| self.table.grid().get(column).map_or(0.0, |width| width.0))
                .collect();
            // An explicit width scales the grid to it. Hypotheses until a Word render
            // (`E-table-width-scale.docx`): no reference has a table of fixed layout whose
            // width differs from its grid, nor one with a width in percent, which takes the
            // room of a table that fits its content (Word's renders of case 2 of
            // `E-table-autofit-*`).
            let target = match props.width() {
                PreferredWidth::Points(points) => Some(points.0),
                PreferredWidth::Percent(percent) => Some(percent / 100.0 * room),
                PreferredWidth::Auto => None,
            };
            let total: f64 = widths.iter().map(|width| width.min(MAX_COLUMN)).sum();
            if let Some(target) = target.map(|target| target.clamp(0.0, MAX_TABLE)) {
                if total > 0.0 && (target - total).abs() > 1e-6 {
                    let scale = target / total;
                    for width in &mut widths {
                        *width = width.min(MAX_COLUMN) * scale;
                    }
                }
            }
            widths
        };
        if widths.iter().any(|&width| width > MAX_COLUMN) {
            fonts.report_once(
                ReportKind::ValueClamped,
                &self.location,
                format!("table columns wider than {MAX_COLUMN} pt are laid out that wide"),
            );
        }
        for width in &mut widths {
            *width = width.clamp(0.0, MAX_COLUMN);
        }
        let total: f64 = widths.iter().sum();
        // Word's renders of `E-table-indent-14` and `-15` (tables F and G) and of
        // `E-table-autofit-*`: a table aligned at the start sits at its indent, in Word
        // 2013's mode with the outer edge of its start border there, in earlier modes
        // pulled out by its first cell's start margin, so that its text lines up with the
        // paragraphs', and by the spacing before that cell (`spacing`), unless it is nested
        // in a cell (`Self::nested`); a centred table is centred, its borders included in
        // Word 2013's mode, whatever its indent. A table at the end is placed likewise, by
        // hypothesis.
        let edge = if self.borders_inside {
            self.vertical_border(0, 0)
                .map_or(0.0, |border| across(border) / 2.0)
        } else {
            0.0
        };
        let start = edge
            + match self.alignment() {
                TableAlignment::Center => (width - total - outer) / 2.0,
                TableAlignment::End => width - total - outer,
                _ => {
                    let pulled = if self.borders_inside {
                        0.0
                    } else {
                        self.first_start_margin() + self.outer_insets().0
                    };
                    self.indent() - pulled
                }
            };
        let mut lines = Vec::with_capacity(columns + 1);
        let mut x = start;
        lines.push(x);
        for width in widths {
            x += width;
            lines.push(x);
        }
        lines
    }

    /// Where the table is between the edges of its column.
    fn alignment(&self) -> TableAlignment {
        if self.floats {
            TableAlignment::Start
        } else {
            self.table.props().alignment()
        }
    }

    /// How far the table is from the start edge of its column.
    fn indent(&self) -> f64 {
        if self.floats {
            0.0
        } else {
            self.table.props().indent().0
        }
    }

    /// The left and right edges of the table: of its grid, and in Word 2013's mode of the
    /// borders at its first row's ends, where a table in the text is placed by them.
    pub(crate) fn edges(&self) -> (f64, f64) {
        let columns = self.table.grid().len();
        let reach = |line: usize| {
            self.vertical_border(0, line)
                .filter(|_| self.borders_inside)
                .map_or(0.0, |border| match border.style() {
                    // Half of one of its lines, less than the half of its room that lies
                    // outside the grid: it falls short of the edge by a line's width (#887).
                    BorderStyle::Double => border.width().0 / 2.0,
                    _ => across(border) / 2.0,
                })
        };
        let at = |line: Option<&f64>| line.copied().unwrap_or(0.0);
        (
            at(self.lines.first()) - reach(0),
            at(self.lines.last()) + reach(columns),
        )
    }

    /// The width the grid may take in a column `width` wide, the table's outer borders
    /// taking `outer` beyond it: Word's renders of `E-table-autofit-*` (100 %), in Word
    /// 2013's mode the column less the indent and the outer borders, in earlier modes the
    /// column less the indent and with the first cell's start margin and the last cell's
    /// end margin, by which the table reaches past it on either side, and the spacing beside
    /// those cells ([`spacing`]), unless it is nested in a cell ([`Self::nested`]). A centred
    /// table, or one at the end, ignores the indent, and in earlier modes is not pulled out:
    /// hypotheses.
    fn room(&self, width: f64, outer: f64) -> f64 {
        let margins = if self.borders_inside || !self.at_start() {
            0.0
        } else {
            let insets = self.outer_insets();
            self.first_start_margin() + self.last_end_margin() + insets.0 + insets.1
        };
        width - self.start_indent() - outer + margins
    }

    /// Whether the table is aligned at the start of its column, where its indent counts.
    fn at_start(&self) -> bool {
        !matches!(
            self.alignment(),
            TableAlignment::Center | TableAlignment::End
        )
    }

    /// The indent of a table aligned at the start of its column; nothing for another.
    fn start_indent(&self) -> f64 {
        if self.at_start() { self.indent() } else { 0.0 }
    }

    /// The end margin of the last cell of the first row.
    fn last_end_margin(&self) -> f64 {
        self.rows
            .first()
            .and_then(|row| row.last())
            .and_then(|placed| self.cell(0, placed.cell))
            .map_or(self.table.props().cell_margins().end().0, |cell| {
                self.margins(cell).end().0
            })
    }

    /// The start margin of the first cell of the first row.
    fn first_start_margin(&self) -> f64 {
        self.rows
            .first()
            .and_then(|row| row.first())
            .and_then(|placed| self.cell(0, placed.cell))
            .map_or(self.table.props().cell_margins().start().0, |cell| {
                self.margins(cell).start().0
            })
    }

    /// The colour the table's shading fills with.
    fn table_background(&self, fonts: &mut Fonts<'_>) -> Option<Color> {
        self.table
            .props()
            .shading()
            .and_then(|shading| display::fill_color(&shading, fonts, &self.location))
    }

    /// The table's shading under the cells of a band `height` high, down to `bottom`
    /// for the last band.
    fn paint_table_shading(
        &self,
        (height, bottom): (f64, f64),
        last: bool,
        items: &mut Vec<DisplayItem>,
        fonts: &mut Fonts<'_>,
    ) {
        let Some(color) = self.table_background(fonts) else {
            return;
        };
        let (left, right) = (
            self.lines.first().copied().unwrap_or(0.0),
            self.lines.last().copied().unwrap_or(0.0),
        );
        let height = if last { bottom } else { height };
        if right > left && height > 0.0 {
            items.push(DisplayItem::Rect {
                at: Point {
                    x: Pt(left),
                    y: Pt(0.0),
                },
                width: Pt(right - left),
                height: Pt(height),
                color,
            });
        }
    }

    /// The borders of `rows`, whose tops are `tops` from the band's top (one more for
    /// the bottom of the last), and, when `closed`, the line below the last row, through
    /// which the vertical borders of that row run to `bottom`: the table's bottom border
    /// where the band ends it, or the line that closes it at the end of a page. `above`
    /// is the row right above the first on the page ([`LaidBand::above`]): what the borders
    /// beside it have in the line below it is drawn here, since the shading of `rows`, which
    /// starts at the top of that line, would cover it. The last strokes of borders of several
    /// lines across are drawn before ([`Self::paint_lower_strokes`]).
    fn paint_borders(
        &self,
        (rows, tops, bottom, closed, above): Shown<'_>,
        items: &mut Vec<DisplayItem>,
        fonts: &mut Fonts<'_>,
    ) {
        if self.spaced() {
            self.paint_frames((rows, tops, bottom, closed, above), items);
            return;
        }
        for ((line, beside), top) in self.lines_across(&rows, closed, above).zip(tops) {
            self.paint_horizontal((&line, *top), beside, false, items, fonts);
        }
        for (offset, row) in rows.clone().enumerate() {
            let top = tops.get(offset).copied().unwrap_or(0.0);
            let line = tops.get(offset + 1).copied().unwrap_or(bottom);
            let ends = row + 1 == rows.end;
            let closes = closed && ends;
            let below = if closes {
                Some(bottom)
            } else {
                (!ends).then_some(line)
            };
            let before = if offset > 0 {
                row.checked_sub(1)
            } else {
                above.row
            };
            let lines = (&self.upper(row, above), &self.line(row + 1));
            if let Some(above) = above.row.filter(|_| offset == 0) {
                let (ys, beside) = ((None, top, Some(top)), (None, Some(row)));
                self.paint_vertical(above, ys, (lines.0, lines.0), beside, items, fonts);
            }
            let (ys, beside) = (
                (Some(top), line, below),
                (before, (!closes).then_some(row + 1)),
            );
            self.paint_vertical(row, ys, lines, beside, items, fonts);
        }
    }

    /// What is behind the cells of the rows `shown`, given as [`Self::paint_borders`] takes them:
    /// the table's shading and the strokes that the cells' shading covers.
    fn paint_behind(&self, shown: Shown<'_>, items: &mut Vec<DisplayItem>, fonts: &mut Fonts<'_>) {
        if self.spaced() {
            self.paint_gaps(shown, items, fonts);
            return;
        }
        let (rows, tops, bottom, closed, above) = shown;
        let height = tops.last().copied().unwrap_or(bottom);
        self.paint_table_shading((height, bottom), closed, items, fonts);
        self.paint_lower_strokes((rows, tops, closed, above), items, fonts);
    }

    /// The last strokes of the borders of several lines across that `rows` draw, the lines
    /// and the tops as [`Self::paint_borders`] takes them. They are drawn before the shading of
    /// the cells below them, which starts at their top and covers them, and leaves the gaps of
    /// the border white: so Word draws the shaded row of `E-table-style-header-rows-format`
    /// case 01, under a double border (#825). That it does so under the others is a hypothesis.
    fn paint_lower_strokes(
        &self,
        (rows, tops, closed, above): (Range<usize>, &[f64], bool, &Above),
        items: &mut Vec<DisplayItem>,
        fonts: &mut Fonts<'_>,
    ) {
        for ((line, beside), top) in self.lines_across(&rows, closed, above).zip(tops) {
            self.paint_horizontal((&line, *top), beside, true, items, fonts);
        }
    }

    /// The borders along `line`, its top at `top`, between the rows
    /// `beside` it that the page shows, above and below: the last strokes of those of several
    /// lines, where `lower` says so, or else all the others.
    ///
    /// The first and the last line of a border of several are the frames of the cells on its
    /// two sides, each a stroke, with a gap between them. Where borders meet, a stroke turns
    /// into that of the border of several lines beside its cell; else it goes on in such a
    /// border straight ahead; else it goes round into the outer stroke of the one on the other
    /// side. A border of one line that goes on past one of several crosses it; one that ends
    /// at it stops at its stroke. A line between the two strokes goes on like a border of one
    /// line, through the borders down that have such a line too, and ends in theirs where they
    /// close a corner. Word's render of `E-table-border-strokes` shows all this for borders of
    /// one style on every side, and that of `E-table-style-header-rows-format` case 01 the
    /// ends of a double border at single ones down the page, which are not drawn in its gap;
    /// how borders of different styles meet is else a hypothesis until a Word render.
    fn paint_horizontal(
        &self,
        (line, top): (&Across<'_>, f64),
        (above, below): (Option<usize>, Option<usize>),
        lower: bool,
        items: &mut Vec<DisplayItem>,
        fonts: &mut Fonts<'_>,
    ) {
        let segments = &line.segments;
        let middle = top + line.room / 2.0;
        // The side of the border whose stroke is drawn, the row that stroke frames, and the
        // one on the other side.
        let (side, near, far) = if lower {
            (1.0, below, above)
        } else {
            (-1.0, above, below)
        };
        for (index, segment) in segments.iter().enumerate() {
            let border = &segment.border;
            let (start, end) = (segment.columns.start, segment.columns.end);
            // The border straight ahead at each end.
            let ahead = |index: Option<usize>, at: usize| {
                index
                    .and_then(|index| segments.get(index))
                    .filter(|other| other.columns.start == at || other.columns.end == at)
                    .map(|other| &other.border)
            };
            let ahead = (
                ahead(index.checked_sub(1), start),
                ahead(index.checked_add(1), end),
            );
            if let Some(next) = ahead.1 {
                let down = |row: Option<usize>| row.and_then(|row| self.vertical_border(row, end));
                if let Some((from, to, border)) =
                    step((border, next), (down(near), down(far)), side)
                {
                    let x = self.line_x(end);
                    table_line(&border, (x, middle + from), (x, middle + to), items);
                }
            }
            let frame = frame(Some(border), side);
            if !lower {
                self.report_simplified(border, fonts);
                if let Some(width) = core(border) {
                    let from = self.reach(start, -1.0, (border, ahead.0), (above, below));
                    let to = self.reach(end, 1.0, (border, ahead.1), (above, below));
                    // Columns narrower than the strokes beside them leave a line between two
                    // strokes no length.
                    if frame.is_none() || to > from {
                        let border = border.with_width(Pt(width));
                        let mut from = from;
                        for at in self.restarts(&border, start..end, (above, below)) {
                            if at > from && at < to {
                                table_line(&border, (from, middle), (at, middle), items);
                                from = at;
                            }
                        }
                        table_line(&border, (from, middle), (to, middle), items);
                    }
                }
            }
            let Some(frame) = frame else {
                continue;
            };
            let y = middle + side * frame.middle();
            let border = border.with_width(Pt(frame.width));
            // Nor do they leave a stroke any there.
            let mut stroke = |from: f64, to: f64| {
                if to > from {
                    table_line(&border, (from, y), (to, y), items);
                }
            };
            let mut from = self.stroke_end(start, -1.0, ahead.0, (near, far));
            for (at, first, last) in self.frames_down(near, start + 1..end) {
                let x = self.line_x(at);
                stroke(from, x - first.inner());
                from = x + last.inner();
            }
            let to = self.stroke_end(end, 1.0, ahead.1, (near, far));
            stroke(from, to);
        }
    }

    /// Where a stroke of a border of several lines across that frames row `near` ends at grid
    /// line `at`, `far` the row on the border's other side, `ahead` the border straight on, and
    /// `toward` -1 for the stroke's start and 1 for its end: at the near stroke of a border of
    /// several lines down beside `near`; at the grid line where such a border goes on past it;
    /// or at the far edge of the border it meets there.
    fn stroke_end(
        &self,
        at: usize,
        toward: f64,
        ahead: Option<&Border>,
        (near, far): (Option<usize>, Option<usize>),
    ) -> f64 {
        let down = |row: Option<usize>| row.and_then(|row| self.vertical_border(row, at));
        let (near, far) = (down(near), down(far));
        if let Some(frame) = frame(near, -toward) {
            self.line_x(at) - toward * frame.inner()
        } else if frame(ahead, toward).is_some() {
            self.line_x(at)
        } else {
            self.line_x(at) + toward * half_of((near, far))
        }
    }

    /// Where the line in the middle of `border`, one across of one line or of three, ends at
    /// grid line `at`, `ahead` the border straight on and the other arguments those of
    /// [`Self::stroke_end`]: at the grid line, where it goes on in another line in the middle,
    /// where one of three lines meets one down or where a border of one line meets none of
    /// several; at the near stroke of a border of several lines that passes, or turns there
    /// into the one ahead; or at the far edge of one that ends there, which it closes, as the
    /// line of a border of three lines does with one down of one line, between its strokes.
    fn reach(
        &self,
        at: usize,
        toward: f64,
        (border, ahead): (&Border, Option<&Border>),
        (above, below): (Option<usize>, Option<usize>),
    ) -> f64 {
        let down = |row: Option<usize>| row.and_then(|row| self.vertical_border(row, at));
        let (above, below) = (down(above), down(below));
        let several = frame(Some(border), toward).is_some();
        let past = match (frame(above, -toward), frame(below, -toward)) {
            _ if ahead.and_then(core).is_some() => 0.0,
            _ if several && between((above, below)).is_some() => 0.0,
            (Some(above), Some(below)) => -above.inner().min(below.inner()),
            (Some(frame), None) | (None, Some(frame)) if ahead.is_some() => -frame.inner(),
            (Some(frame), None) | (None, Some(frame)) => frame.outer,
            (None, None) if several && ahead.is_none() => half_of((above, below)),
            (None, None) => 0.0,
        };
        self.line_x(at) + toward * past
    }

    /// The borders beside row `row`, from `top`, the top of the line above the row, or from
    /// `line` where only what is below that is drawn, down to `below`, or to `line` where
    /// only what is above that is drawn; `line` is the top of the line below the row. `upper`
    /// and `lower` are those lines as the page shows them, `above` is the row above it that
    /// the page shows, and `next` the row after it that goes on below the line. Where they
    /// meet the borders across, they end as [`end_down`] says.
    fn paint_vertical(
        &self,
        row: usize,
        (top, line, below): (Option<f64>, f64, Option<f64>),
        (upper, lower): (&Across<'_>, &Across<'_>),
        (above, next): (Option<usize>, Option<usize>),
        items: &mut Vec<DisplayItem>,
        fonts: &mut Fonts<'_>,
    ) {
        for (at, border) in self.vertical.get(row).into_iter().flatten() {
            let (left, right) = (at.checked_sub(1), Some(*at));
            let ahead = |row: Option<usize>| row.and_then(|row| self.vertical_border(row, *at));
            let several = frame(Some(border), 1.0).is_some();
            // Its lines: the stroke on each side of a border of several, and the one in the
            // middle, whose sides are both.
            for side in [Some(-1.0), None, Some(1.0)] {
                let stroke = match side {
                    Some(side) => {
                        frame(Some(border), side).map(|frame| (side * frame.middle(), frame.width))
                    }
                    None => core(border).map(|width| (0.0, width)),
                };
                let Some((aside, width)) = stroke else {
                    continue;
                };
                // The columns it frames and across the border.
                let (near, far) = if side == Some(1.0) {
                    (right, left)
                } else {
                    (left, right)
                };
                let end = |line: &Across<'_>, ahead: Option<&Border>, toward: f64| {
                    let borders = (line.border(near), line.border(far));
                    end_down((border, side), borders, (ahead, toward), line.room)
                };
                let from = match top {
                    None => line,
                    Some(top) => end(upper, ahead(above), -1.0)
                        .map_or(top, |past| top + upper.room / 2.0 - past),
                };
                let to = match below {
                    None => line,
                    Some(below) => end(lower, ahead(next), 1.0)
                        .map_or(below, |past| line + lower.room / 2.0 + past),
                };
                if to > from {
                    self.report_simplified(border, fonts);
                    let x = self.line_x(*at) + aside;
                    let border = border.with_width(Pt(width));
                    table_line(&border, (x, from), (x, to), items);
                }
                // The step to the border below, on each side of it.
                let Some(next) = ahead(next).filter(|_| below.is_some()) else {
                    continue;
                };
                for (near, far, step_side) in [(left, right, -1.0), (right, left, 1.0)] {
                    if several && side != Some(step_side) {
                        continue;
                    }
                    let borders = (lower.border(near), lower.border(far));
                    if let Some((from, over, border)) = step((border, next), borders, step_side) {
                        let x = self.line_x(*at);
                        table_line(&border, (x + from, to), (x + over, to), items);
                    }
                }
            }
        }
    }

    /// Reports, once, that `border` is drawn otherwise than Word draws it, where it is of a
    /// style whose lines, wave or relief are not known ([`borders::simplified`]).
    fn report_simplified(&self, border: &Border, fonts: &mut Fonts<'_>) {
        if borders::simplified(border.style()) {
            fonts.report_once(
                ReportKind::FeatureUnsupported,
                &self.location,
                "table borders are not drawn yet as Word draws them in styles with medium or \
                 large gaps, of waves, of stroked dashes or with a relief: such a border is \
                 drawn as one line of its width"
                    .to_owned(),
            );
        }
    }

    /// The x of grid line `at`.
    fn line_x(&self, at: usize) -> f64 {
        self.lines.get(at).copied().unwrap_or(0.0)
    }

    /// Where the dots of `border`, one across on the grid lines `lines` between rows `above` and
    /// `below`, start again: at the right edge of each border down but the one it ends at, as
    /// Word draws the border of each cell on its own (`E-table-style-header-rows-format`
    /// case 01). That they go on between cells with no border down is a hypothesis.
    fn restarts(
        &self,
        border: &Border,
        lines: Range<usize>,
        (above, below): (Option<usize>, Option<usize>),
    ) -> impl Iterator<Item = f64> {
        let lines = if border.style() == BorderStyle::Dotted {
            lines
        } else {
            0..0
        };
        lines.filter_map(move |at| {
            let down = |row: Option<usize>| row.and_then(|row| self.vertical_border(row, at));
            let half = half_of((down(above), down(below)));
            (half > 0.0).then(|| self.line_x(at) + half)
        })
    }

    /// The borders of several lines beside row `row` on the grid lines `lines`, each with its
    /// first and its last stroke.
    fn frames_down(
        &self,
        row: Option<usize>,
        lines: Range<usize>,
    ) -> impl Iterator<Item = (usize, Frame, Frame)> {
        let borders = row.and_then(|row| self.vertical.get(row));
        let borders = borders.map_or(&[][..], Vec::as_slice);
        let first = borders.partition_point(|(at, _)| *at < lines.start);
        borders
            .iter()
            .skip(first)
            .take_while(move |(at, _)| *at < lines.end)
            .filter_map(|(at, border)| {
                let border = Some(border);
                Some((*at, frame(border, -1.0)?, frame(border, 1.0)?))
            })
    }

    /// The cells of row `row` that have columns, in order, with their place.
    fn covering(&self, row: usize) -> Vec<(&Placed, &'d Cell)> {
        self.rows
            .get(row)
            .into_iter()
            .flatten()
            .filter(|placed| !placed.columns.is_empty())
            .filter_map(|placed| Some((placed, self.cell(row, placed.cell)?)))
            .collect()
    }

    /// Resolves the borders between and around the cells. Each row's cells are taken
    /// in order, so the work and the room are in proportion to the cells, whatever the
    /// grid's width.
    fn resolve_borders(&mut self) {
        if self.spaced() {
            // Cells that stand apart share no border.
            self.thickness = self.spaced_rooms();
            return;
        }
        let table = self.table.props().borders();
        let count = self.rows.len();
        let mut horizontal = Vec::with_capacity(count + 1);
        let mut thickness = Vec::with_capacity(count + 1);
        let mut previous = Vec::new();
        for line in 0..=count {
            let current = if line < count {
                self.covering(line)
            } else {
                Vec::new()
            };
            let (segments, room) = horizontal_line(&previous, &current, &table);
            horizontal.push(segments);
            thickness.push(room);
            previous = current;
        }
        let vertical = (0..count)
            .map(|row| vertical_lines(&self.covering(row), &table))
            .collect();
        self.thickness = thickness;
        self.horizontal = horizontal;
        self.vertical = vertical;
    }
}

/// The borders along the grid line between the cells `above` and the cells `below`,
/// each in order: one segment wherever the cells on either side change, sides of the
/// same border joined; and the room the line takes, that of its thickest border. A
/// border inside a merged cell is not drawn. It has room only above a row of nothing but
/// cells that go on merges from above (Word's render of `E-table-vmerge-heights.docx`,
/// case 10, where the two rows of three merges are each a border and a line high); that
/// it has none beside cells that start in the row is a hypothesis, as no render has it
/// thicker there than the borders drawn.
fn horizontal_line(
    above: &[(&Placed, &Cell)],
    below: &[(&Placed, &Cell)],
    table: &TableBorders,
) -> (Vec<Segment>, f64) {
    let mut cuts: Vec<usize> = above
        .iter()
        .chain(below)
        .flat_map(|(placed, _)| [placed.columns.start, placed.columns.end])
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    // The cell of `cells` over column `column`, the cells before it passed by.
    let over = |cells: &[(&Placed, &Cell)], next: &mut usize, column: usize| -> Option<usize> {
        while cells
            .get(*next)
            .is_some_and(|(placed, _)| placed.columns.end <= column)
        {
            *next += 1;
        }
        cells
            .get(*next)
            .filter(|(placed, _)| placed.columns.contains(&column))
            .map(|_| *next)
    };
    let (mut next_above, mut next_below) = (0, 0);
    let only_merged = below
        .iter()
        .all(|(placed, _)| placed.merge == Merge::Continues);
    let mut segments: Vec<Segment> = Vec::new();
    let mut room: f64 = 0.0;
    for pair in cuts.windows(2) {
        let [from, to] = [pair.first(), pair.last()].map(|cut| cut.copied().unwrap_or(0));
        let upper = over(above, &mut next_above, from).and_then(|index| above.get(index));
        let lower = over(below, &mut next_below, from).and_then(|index| below.get(index));
        let merged = lower.is_some_and(|(placed, _)| placed.merge == Merge::Continues);
        let upper_side = upper.map(|(_, cell)| {
            inherit(
                cell.borders().bottom(),
                lower.is_none(),
                table.bottom(),
                table.inside_horizontal(),
            )
        });
        let lower_side = lower.map(|(_, cell)| {
            inherit(
                cell.borders().top(),
                upper.is_none(),
                table.top(),
                table.inside_horizontal(),
            )
        });
        let Some(border) = conflict(upper_side, lower_side) else {
            continue;
        };
        if !merged || only_merged {
            room = room.max(across(&border));
        }
        // No line inside a merged cell.
        if merged {
            continue;
        }
        // Columns side by side with the same border are one line.
        match segments.last_mut() {
            Some(last) if last.columns.end == from && last.border == border => {
                last.columns.end = to;
            }
            _ => segments.push(Segment {
                columns: from..to,
                border,
            }),
        }
    }
    (segments, room)
}

/// The borders beside the cells of a row, in order: on the grid line where each cell
/// starts and where each ends, one where two cells meet.
fn vertical_lines(cells: &[(&Placed, &Cell)], table: &TableBorders) -> Vec<(usize, Border)> {
    // Each grid line with the cell that ends there and the cell that starts there.
    let mut lines: Vec<(usize, Option<&Cell>, Option<&Cell>)> = Vec::new();
    for (placed, cell) in cells {
        match lines.last_mut() {
            Some(last) if last.0 == placed.columns.start => last.2 = Some(*cell),
            _ => lines.push((placed.columns.start, None, Some(*cell))),
        }
        lines.push((placed.columns.end, Some(*cell), None));
    }
    lines
        .into_iter()
        .filter_map(|(line, before, after)| {
            let end = before.map(|cell| {
                inherit(
                    cell.borders().end(),
                    after.is_none(),
                    table.end(),
                    table.inside_vertical(),
                )
            });
            let start = after.map(|cell| {
                inherit(
                    cell.borders().start(),
                    before.is_none(),
                    table.start(),
                    table.inside_vertical(),
                )
            });
            conflict(end, start).map(|border| (line, border))
        })
        .collect()
}

#[cfg(test)]
thread_local! {
    /// The bands laid out on this thread, for tests.
    pub(crate) static BANDS_LAID: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The labels of a table's paragraphs, taken in reading order.
struct Labels<'l> {
    list: &'l [Option<Label>],
    next: usize,
}

impl Labels<'_> {
    /// The next paragraph's label.
    fn take(&mut self) -> Option<&Label> {
        let label = self.list.get(self.next).and_then(Option::as_ref);
        self.next += 1;
        label
    }
}

/// A band laid out: its cells' content, which a page takes whole or, a row that may
/// split, piece by piece ([`Prepared::piece`]).
pub(crate) struct LaidBand<'d> {
    rows: Range<usize>,
    /// Each cell's content, by row and place in the row: `None` for a cell merged into
    /// the one above, and for a place without a cell.
    cells: Vec<Vec<Option<LaidCell<'d>>>>,
    /// For each row with no cell of its own, the tallest first line of its cells merged
    /// into the cells above, of their own content with their margins, which is not
    /// drawn; 0 for other rows.
    continued: Vec<f64>,
    /// The characters those cells hold laid out ([`LaidCell::held`]), which cost as much to
    /// lay out as those drawn.
    measured_only: usize,
    /// The height of the pieces of its row already put on pages, below their top
    /// borders; `None` while none is.
    put: Option<f64>,
    /// What its page shows right above it ([`Prepared::put_under`]).
    above: Above,
}

/// What a page shows right above a band.
#[derive(Default)]
struct Above {
    /// The row above it, the borders of the two being one: that of the band before it, or
    /// the last of the header rows repeated; `None` at the top of a page or of the table.
    row: Option<usize>,
    /// Below repeated header rows, the band's first row and the borders above it on this
    /// page, kept since finding them goes through the cells of both rows.
    line: Option<(usize, Across<'static>)>,
}

/// A cell's content laid out, with its margins, and the first of its units no page has
/// taken yet.
struct LaidCell<'d> {
    content: Stacked<'d>,
    /// Its margins, the top and bottom borders of its box in them where cells stand apart.
    margins: CellMargins,
    /// How much of its bottom margin that border is.
    frame: f64,
    next: usize,
}

impl LaidBand<'_> {
    /// Whether a piece of it is on a page.
    pub(crate) fn started(&self) -> bool {
        self.put.is_some()
    }

    /// The characters its cells hold laid out ([`LaidCell::held`]), those of cells that are
    /// only measured included.
    fn held(&self) -> usize {
        self.cells
            .iter()
            .flatten()
            .flatten()
            .map(LaidCell::held)
            .fold(self.measured_only, usize::saturating_add)
    }
}

impl LaidCell<'_> {
    /// The characters its paragraphs hold laid out ([`pages::held`]), those of nested tables
    /// included.
    fn held(&self) -> usize {
        self.content
            .parts
            .iter()
            .map(|part| match part {
                Part::Paragraph { layout, .. } => pages::held(layout),
                Part::Table { bands, .. } => bands
                    .iter()
                    .map(|band| band.held)
                    .fold(0, usize::saturating_add),
            })
            .fold(0, usize::saturating_add)
    }

    /// The height the cell takes whole, with its margins.
    fn height(&self) -> f64 {
        self.margins.top().0 + self.content.height + self.margins.bottom().0
    }

    /// The number of its units no page has taken yet.
    fn left(&self) -> usize {
        self.content.units.len() - self.next.min(self.content.units.len())
    }

    /// The height of its first unit, with its margins but without the space above and
    /// below it: a paragraph's first line, or the first band of a table and the border
    /// below it. Word leaves out the space before the paragraph (`heights`, case 08);
    /// that it leaves out the space after it too, where the content is one line, is a
    /// hypothesis, since a merge of one line and one of more give their row the same
    /// height (cases 01 to 06, without such space).
    fn first_line(&self) -> f64 {
        let first = self.content.units.first().map_or(0.0, |unit| {
            unit.height + self.content.closing(unit).map_or(0.0, |line| line.height.0)
        });
        self.margins.top().0 + first + self.margins.bottom().0 - self.frame
    }
}

/// What a piece of a band takes: the rest of the band whole, with the heights of its
/// rows, or of a row cut, the number of units each of its cells takes.
enum Decision {
    Whole(Vec<f64>),
    Cut(Vec<usize>),
}

/// What a piece of a band would take ([`Prepared::trial`]): its height, the borders it
/// draws included, the border below it that it does not draw, which the next band or the
/// line closing its page takes, the lines of paragraphs among the units it takes, and of
/// each of its cells, counted through the piece's cells, the paragraph or nested table
/// (its index among the cell's) of the last unit it takes, `None` where it takes none.
pub(crate) struct Trial<'l, 'd> {
    pub(crate) height: f64,
    pub(crate) below: f64,
    pub(crate) lines: Vec<TrialLine<'l, 'd>>,
    pub(crate) last: Vec<Option<usize>>,
}

impl Trial<'_, '_> {
    /// The room the piece takes: its height and the border below it.
    pub(crate) fn room(&self) -> f64 {
        self.height + self.below
    }

    /// The least room that puts the same piece as `room`, which put this one. It is `room`
    /// itself for a piece taller than that, as the first on a page that holds nothing else
    /// may be: the height of what makes it so tall, such as a nested table, would put more
    /// lines of the other cells beside it.
    pub(crate) fn least_room(&self, room: f64) -> f64 {
        self.room().min(room)
    }
}

/// A line of a paragraph that a piece takes: its paragraph, the paragraph's layout, its
/// index there, the cell it is in, counted through the piece's cells, the paragraph's
/// index among the cell's paragraphs and nested tables, its top and bottom from the
/// piece's top, and the least room of a piece that ends right under it, its cell's
/// margin and the border below included (`None` in a band no page cuts,
/// `Prepared::cuts`: of several rows, a row of exact height, or a row Word could not
/// hold), and whether a page may end right under it in its paragraph.
#[derive(Clone, Copy)]
pub(crate) struct TrialLine<'l, 'd> {
    pub(crate) paragraph: &'d Paragraph,
    pub(crate) layout: &'l ParagraphLayout,
    pub(crate) line: usize,
    pub(crate) cell: usize,
    pub(crate) part: usize,
    pub(crate) top: f64,
    pub(crate) bottom: f64,
    pub(crate) room: Option<f64>,
    pub(crate) ends: bool,
}

/// Where the content of a cell of a piece sits ([`Stacked::lines`]): the cell, counted
/// through the piece's cells, where the units the piece takes start, from the piece's
/// top (the content's top, above the space before its first paragraph, for a piece that
/// starts at the cell's first unit, and else the top of its first unit), and what a
/// piece that ends under one of its units adds below it (its cell's bottom margin and
/// the border below), `None` where no piece may end there.
#[derive(Clone, Copy)]
struct LineFrame {
    cell: usize,
    top: f64,
    close: Option<f64>,
}

/// A piece of a band, put on a page.
pub(crate) struct Piece {
    /// What it draws from its top at the column's start edge, and its height: with the
    /// border above it, and the border below it when it ends the table or its band goes
    /// on on the next page.
    pub(crate) drawn: Drawn,
    /// Whether it ends its band.
    pub(crate) done: bool,
}

/// The content of a cell laid out: its paragraphs and nested tables one under the
/// other, painted whole or in pieces, a page taking whole units of it: a line of a
/// paragraph or a band of a nested table.
#[derive(Default)]
struct Stacked<'d> {
    /// Its height whole: the space above its first paragraph, between each two blocks
    /// and below its last paragraph included.
    height: f64,
    /// What is behind it, the cell's shading or the table's, which decides the automatic
    /// text colour.
    background: Option<Color>,
    parts: Vec<Part<'d>>,
    units: Vec<Unit>,
    /// For each unit, the next unit a page may end above, or the number of units: where
    /// [`Stacked::fit`] looks for the piece's end, past units a page may not end among.
    next_break: Vec<usize>,
}

/// A block of a cell's content laid out.
enum Part<'d> {
    /// A paragraph, painted when a page takes its lines; with whether it has a `PAGE`
    /// field.
    Paragraph {
        paragraph: &'d Paragraph,
        layout: Box<ParagraphLayout>,
        location: Location,
        page_field: bool,
        /// Its top border where it starts its box, its bottom border or the border between
        /// it and the next paragraph of its box, and the space above it through which its
        /// side borders reach where the paragraph above shares its box (#597).
        borders: Box<(BoxBorders, f64)>,
    },
    /// A nested table: what each of its bands draws, the line below each, which closes it
    /// where a page ends under it, and the shading above each that the band before draws, for
    /// where a page starts with it; with whether it has a `PAGE` field.
    Table {
        bands: Vec<Drawn>,
        closings: Vec<Drawn>,
        openings: Vec<Option<DisplayItem>>,
        /// Whether it has header rows, which a page it goes on to does not repeat.
        header: bool,
        location: Location,
        page_field: bool,
    },
}

/// A line of a paragraph or a band of a nested table, which a page takes whole.
#[derive(Clone, Copy, Debug)]
struct Unit {
    /// The part it is of, and its line or band there.
    part: usize,
    index: usize,
    /// Its top from the top of the content, and its height, with the room of the borders
    /// of its paragraph above its first line and below its last (#597).
    top: f64,
    height: f64,
    /// Where its line is within it, from its top, and the line's own height.
    text: (f64, f64),
    /// Whether a page may end above it: not inside a nested table's band, and not where
    /// the widow control of its paragraph keeps lines together.
    breaks: bool,
}

impl<'d> Stacked<'d> {
    /// Where the piece that starts with unit `from` starts: the content's top for its
    /// first unit, so that the space above its first paragraph comes with it, and
    /// otherwise the unit's top, leaving out the space above it.
    fn start(&self, from: usize) -> f64 {
        if from == 0 {
            0.0
        } else {
            self.units.get(from).map_or(self.height, |unit| unit.top)
        }
    }

    /// Where the piece that ends before unit `to` ends: the content's bottom after its
    /// last unit, so that the space below its last paragraph comes with it, and
    /// otherwise the bottom of unit `to - 1` and of the line that closes a nested table
    /// cut after it.
    fn end(&self, to: usize) -> f64 {
        if to >= self.units.len() {
            return self.height;
        }
        let Some(unit) = to.checked_sub(1).and_then(|last| self.units.get(last)) else {
            return 0.0;
        };
        unit.top + unit.height + self.closing(unit).map_or(0.0, |closing| closing.height.0)
    }

    /// The line that closes the nested table of `unit` when a page ends below it: none
    /// after the table's last band, whose height has the table's bottom border.
    fn closing(&self, unit: &Unit) -> Option<&Drawn> {
        match self.parts.get(unit.part)? {
            Part::Table {
                bands, closings, ..
            } if unit.index + 1 < bands.len() => closings.get(unit.index),
            _ => None,
        }
    }

    /// The height of the piece of units `from..to`.
    fn extent(&self, from: usize, to: usize) -> f64 {
        if to <= from {
            return 0.0;
        }
        self.end(to) - self.start(from)
    }

    /// How many units from `from` on fit in `room`, a page ending after them where it
    /// may. The ends are tried from one place a page may end to the next, so that the
    /// lines of a paragraph kept together, which a page takes all or none of, are not
    /// walked again on every page that takes none of them.
    fn fit(&self, from: usize, room: f64) -> usize {
        let count = self.units.len();
        let start = self.start(from);
        let mut allowed = from;
        let mut to = self.next_break.get(from).copied().unwrap_or(count);
        while to > from {
            #[cfg(test)]
            FIT_TRIES.with(|tries| tries.set(tries.get() + 1));
            let Some(unit) = to.checked_sub(1).and_then(|last| self.units.get(last)) else {
                break;
            };
            if unit.top + unit.height - start > room + EPSILON {
                break;
            }
            if self.extent(from, to) <= room + EPSILON {
                allowed = to;
            }
            if to >= count {
                break;
            }
            to = self.next_break.get(to).copied().unwrap_or(count);
        }
        allowed - from
    }

    /// How many units from `from` on fit in `room`, wherever a page may end: what a page
    /// that holds nothing else takes when [`Stacked::fit`] finds no end.
    fn fit_any(&self, from: usize, room: f64) -> usize {
        let start = self.start(from);
        let mut any = from;
        for to in from + 1..=self.units.len() {
            let Some(unit) = self.units.get(to - 1) else {
                break;
            };
            if unit.top + unit.height - start > room + EPSILON {
                break;
            }
            if self.extent(from, to) <= room + EPSILON {
                any = to;
            }
        }
        any - from
    }

    /// The lines of paragraphs among units `units`, the content of a cell of a piece
    /// where `frame` puts it; a nested table's bands are not among them.
    fn lines(
        &self,
        units: Range<usize>,
        frame: LineFrame,
    ) -> impl Iterator<Item = TrialLine<'_, 'd>> + '_ {
        let from = units.start;
        let start = self.start(from);
        self.units
            .get(units)
            .unwrap_or(&[])
            .iter()
            .zip(from..)
            .filter_map(move |(unit, index)| match self.parts.get(unit.part)? {
                Part::Paragraph {
                    paragraph, layout, ..
                } => {
                    let top = frame.top + unit.top + unit.text.0 - start;
                    Some(TrialLine {
                        paragraph,
                        layout,
                        line: unit.index,
                        cell: frame.cell,
                        part: unit.part,
                        top,
                        bottom: top + unit.text.1,
                        room: frame
                            .close
                            .map(|close| frame.top + self.extent(from, index + 1) + close),
                        ends: self.units.get(index + 1).is_none_or(|next| next.breaks),
                    })
                }
                Part::Table { .. } => None,
            })
    }

    /// The paragraph or nested table, by its index among the content's, of the last of
    /// units `units`; `None` where there are none.
    fn last_part(&self, units: Range<usize>) -> Option<usize> {
        let last = units
            .end
            .checked_sub(1)
            .filter(|last| *last >= units.start)?;
        self.units.get(last).map(|unit| unit.part)
    }

    /// Paints units `units`: the paragraphs' lines and the nested tables' bands among
    /// them, from the piece's top, and the line that closes a nested table cut after its
    /// last. The content is laid out with the field values of the page its row starts on,
    /// so that a `PAGE` field in a piece `continued` on a later page shows that page's
    /// number; reported.
    fn paint(
        &mut self,
        units: Range<usize>,
        continued: bool,
        context: &mut Context<'d, '_, '_>,
    ) -> Drawn {
        let start = self.start(units.start);
        let height = self.extent(units.start, units.end);
        let mut items = Vec::new();
        let mut at = units.start;
        while at < units.end {
            let Some(first) = self.units.get(at).copied() else {
                break;
            };
            let mut end = at + 1;
            while end < units.end
                && self
                    .units
                    .get(end)
                    .is_some_and(|unit| unit.part == first.part)
            {
                end += 1;
            }
            let last = self.units.get(end - 1).copied().unwrap_or(first);
            let closing = (end == units.end)
                .then(|| self.closing(&last))
                .flatten()
                .map(|closing| closing.items.clone());
            if continued {
                if let Some(
                    Part::Paragraph {
                        location,
                        page_field: true,
                        ..
                    }
                    | Part::Table {
                        location,
                        page_field: true,
                        ..
                    },
                ) = self.parts.get(first.part)
                {
                    context.fonts.report_once(
                        ReportKind::FeatureUnsupported,
                        location,
                        "a PAGE field in a table row cut over pages shows the number of the \
                         page the row starts on"
                            .to_owned(),
                    );
                }
            }
            let above = first.part.checked_sub(1).and_then(|at| self.parts.get(at));
            let above = above.and_then(|part| match part {
                Part::Paragraph { paragraph, .. } => Some(paragraph.props()),
                Part::Table { .. } => None,
            });
            match self.parts.get_mut(first.part) {
                Some(Part::Paragraph {
                    paragraph,
                    layout,
                    location,
                    borders,
                    ..
                }) => {
                    let (mut borders, joined) = **borders;
                    let lines = first.index..last.index + 1;
                    // The borders of the lines this piece of the row holds: the top border
                    // with its first line, the bottom one with its last.
                    borders.top = borders.top.filter(|_| first.index == 0);
                    borders.bottom = borders
                        .bottom
                        .filter(|_| last.index + 1 >= layout.lines.len());
                    borders.ends_page = end == units.end && end < self.units.len();
                    // The side borders reach up through the space above only to a paragraph
                    // of the same box that this piece holds too.
                    let joined = if first.index == 0 && at > units.start {
                        joined
                    } else {
                        0.0
                    };
                    let origin = Point {
                        x: Pt(0.0),
                        y: Pt(first.top + first.text.0 - start),
                    };
                    let mut painting = Painting {
                        document: context.document,
                        paragraph,
                        layout: &*layout,
                        fonts: context.fonts,
                        location: &*location,
                        background: self.background,
                        leaders: context.leaders,
                        // A cell does not place floating objects yet: reported by `stack`.
                        page: None,
                        floats: Vec::new(),
                        exclusions: None,
                        // Hypothesis: in a cell, as no reference shows it, a bar tab reaches
                        // only through the lines.
                        bar_reach: (0.0, 0.0),
                    };
                    let before = items.len();
                    let gap = painting.paint_shading(
                        lines.clone(),
                        origin,
                        (borders.top, borders.bottom),
                        above.map(|above| (above, joined)),
                        &mut items,
                    );
                    if let Some(gap) = gap {
                        gap.lay(&mut items, 0..before);
                    }
                    painting.paint_borders(lines.clone(), origin, (&borders, joined), &mut items);
                    painting.paint(lines, origin, &mut items);
                }
                Some(Part::Table {
                    bands,
                    openings,
                    header,
                    location,
                    ..
                }) => {
                    // Only where this piece starts with a later band of the table: the first
                    // has none above it.
                    items.extend(openings.get(first.index).cloned().flatten());
                    for unit in self.units.get(at..end).unwrap_or(&[]) {
                        if let Some(band) = bands.get_mut(unit.index) {
                            let mut drawn = std::mem::take(&mut band.items);
                            shift(&mut drawn, 0.0, unit.top - start);
                            items.extend(drawn);
                        }
                    }
                    if let Some(mut closing) = closing {
                        shift(&mut closing, 0.0, last.top + last.height - start);
                        items.extend(closing);
                        if *header {
                            context.fonts.report_once(
                                ReportKind::FeatureUnsupported,
                                location,
                                "header rows of a table in a table cell are not repeated on \
                                 the page it goes on to"
                                    .to_owned(),
                            );
                        }
                    }
                }
                None => {}
            }
            at = end;
        }
        Drawn {
            height: Pt(height),
            items,
            held: 0,
        }
    }
}

/// Lays out `blocks`, a cell's content, one under the other, `width` wide, `narrower` less
/// than the cell's margins leave them in the grid's columns, on `background`, as a header
/// stacks its paragraphs: the space above the first and below the
/// last, but no automatic one ([`paragraph::first_space_before`],
/// [`paragraph::last_space_after`]), and between each two, all in its height; each nested
/// table band by band.
/// The empty paragraph that ends a cell after a nested table takes no room (Word's
/// renders of `E-table-autofit-15.docx` and `E-table-row-split-nested.docx`, in Word
/// 2013's mode; a hypothesis for earlier modes).
fn stack<'d>(
    blocks: &'d [Block],
    ((width, narrower), background): ((Pt, Narrower), Option<Color>),
    labels: &mut Labels<'_>,
    location: &mut Location,
    context: &mut Context<'d, '_, '_>,
) -> Stacked<'d> {
    let document = context.document;
    let mut stacked = Stacked {
        background,
        ..Stacked::default()
    };
    let mut height = 0.0;
    let mut above: Option<&Paragraph> = None;
    for (index, block) in blocks.iter().enumerate() {
        location.push(Step::Index(index));
        match block {
            Block::Paragraph(paragraph) => {
                let label = labels.take();
                let after_table = index
                    .checked_sub(1)
                    .is_some_and(|before| matches!(blocks.get(before), Some(Block::Table(_))));
                if after_table
                    && index + 1 == blocks.len()
                    && label.is_none()
                    && paragraph.inlines().is_empty()
                {
                    location.pop();
                    continue;
                }
                let props = paragraph.props();
                let space = match above {
                    Some(above) => paragraph::space_between(document, above.props(), props).0,
                    None if index == 0 => paragraph::first_space_before(document, props).0,
                    None => paragraph::space_before(document, props).0,
                };
                height += space;
                // Its borders, as in the body (`Pager::place` and `Pager::put`): the room of
                // its top border above its first line, unless the paragraph above in the cell
                // shares its box, and of its bottom border, or the one between it and the
                // next paragraph of its box, below its last (#597). Unlike the body, which
                // takes the paragraph above on the page, the cell takes the one above in the
                // cell: a box that goes on at the top of a page in a row cut there draws no
                // top border on that page. A hypothesis until a Word render, as the body's
                // rule is.
                let below = match blocks.get(index + 1) {
                    Some(Block::Paragraph(below)) => Some(below.props()),
                    _ => None,
                };
                let borders = paragraph::box_borders(above.map(Paragraph::props), props, below);
                let joined = if borders.shares_above { space } else { 0.0 };
                let rooms = borders.rooms();
                let layout = paragraph::lay_out_in_cell(
                    document,
                    (paragraph, label),
                    (width, narrower),
                    (&mut *context.fonts, &mut *context.shaper),
                    location,
                    context.values,
                );
                report_bar(paragraph, location, context.fonts);
                let floating = layout
                    .itemized
                    .items
                    .iter()
                    .any(|item| matches!(item, Item::Anchored(_)));
                if floating {
                    context.fonts.report_once(
                        ReportKind::FeatureUnsupported,
                        location,
                        "floating objects in table cells are not drawn yet".to_owned(),
                    );
                }
                // Widow control keeps two lines on each side of a page's end, as in the
                // body, in Word 2013's mode: Word moves a row of two lines whole there (its
                // render of `E-table-autofit-15.docx`, case 11). In earlier modes Word
                // ignores it in a cell (MS-OI29500 2.1.66 a) and cuts a paragraph of two
                // lines after its first (its render of
                // `business/contract-hhs-teaming-agreement`, mode 14; that modes 11 and 12
                // do too is a hypothesis), but not one that references a footnote: a
                // paragraph of three lines whose note finds no room under its third, or under
                // its second, goes to the next page whole (the Word sweep's family 5, mode 14,
                // cases S5-1067 and S5-1069, rows of that paragraph alone; #727). That such a
                // paragraph follows it too where its note fits, and that what is above it in
                // its row stays, are hypotheses. Keeping a paragraph's lines together
                // (`w:keepLines`) keeps them on one page as in the body in every mode: a
                // hypothesis until a Word render, since MS-OI29500 2.1.46 a says that Word
                // ignores it in a cell too.
                let widow = props.widow_control()
                    && (document.settings().compat_mode() >= CompatMode::Word2013
                        || crate::pages::references_footnote(document, paragraph.inlines(), true));
                let together = props.keep_lines();
                let count = layout.lines.len();
                // The room of its borders goes with its first and last lines, so that a page
                // that takes a line takes the room it needs above or below it.
                if count == 0 {
                    height += rooms.0 + rooms.1;
                }
                for (line, laid) in layout.lines.iter().enumerate() {
                    let breaks =
                        line == 0 || (!together && (!widow || (line >= 2 && count - line >= 2)));
                    let above = if line == 0 { rooms.0 } else { 0.0 };
                    let below = if line + 1 == count { rooms.1 } else { 0.0 };
                    stacked.units.push(Unit {
                        part: stacked.parts.len(),
                        index: line,
                        top: height,
                        height: above + laid.advance() + below,
                        text: (above, laid.advance()),
                        breaks,
                    });
                    height += above + laid.advance() + below;
                }
                stacked.parts.push(Part::Paragraph {
                    paragraph,
                    layout: Box::new(layout),
                    location: location.clone(),
                    page_field: has_page_field(blocks.get(index..=index).unwrap_or(&[])),
                    borders: Box::new((borders, joined)),
                });
                above = Some(paragraph);
            }
            Block::Table(table) => {
                if let Some(above) = above.take() {
                    height += paragraph::space_after(document, above.props()).0;
                }
                let rest = labels.list.get(labels.next..).unwrap_or(&[]);
                let nested = Prepared::nested(table, rest, width, location, context);
                let mut bands = Vec::new();
                let mut closings = Vec::new();
                let mut openings = Vec::new();
                for band in 0..nested.band_count() {
                    let drawn = nested.band(band, context);
                    closings.push(nested.closing(band, context.fonts));
                    openings.push(nested.opening(band, context.fonts));
                    stacked.units.push(Unit {
                        part: stacked.parts.len(),
                        index: band,
                        top: height,
                        height: drawn.height.0,
                        text: (0.0, drawn.height.0),
                        breaks: true,
                    });
                    height += drawn.height.0;
                    bands.push(drawn);
                }
                labels.next += nested.paragraphs();
                stacked.parts.push(Part::Table {
                    bands,
                    closings,
                    openings,
                    header: has_header_rows(table),
                    location: location.clone(),
                    page_field: has_page_field(blocks.get(index..=index).unwrap_or(&[])),
                });
            }
        }
        location.pop();
    }
    if let Some(last) = above {
        height += paragraph::last_space_after(document, last.props()).0;
    }
    stacked.height = height;
    // Where a page may end next, from each unit on.
    let count = stacked.units.len();
    let mut next = count;
    stacked.next_break = vec![count; count];
    for index in (0..count).rev() {
        if let Some(slot) = stacked.next_break.get_mut(index) {
            *slot = next;
        }
        if stacked.units.get(index).is_some_and(|unit| unit.breaks) {
            next = index;
        }
    }
    stacked
}

/// The narrowest and the widest `blocks`, the content of a cell, are laid out: those of
/// their widest paragraph or nested table (Word's renders of `E-table-autofit-*`). The
/// borders of the cell leave them `narrower` less room than its margins do. Each paragraph
/// takes its label from `labels`; `location` is the cell's, for the report.
fn block_widths<'d>(
    (blocks, narrower): (&'d [Block], Narrower),
    labels: &mut Labels<'_>,
    location: &mut Location,
    context: &mut Context<'d, '_, '_>,
) -> (f64, f64) {
    let mut widths: (f64, f64) = (0.0, 0.0);
    for (index, block) in blocks.iter().enumerate() {
        location.push(Step::Index(index));
        let (min, max) = match block {
            Block::Paragraph(paragraph) => {
                let label = labels.take();
                let (min, max) = paragraph::content_widths(
                    context.document,
                    (paragraph, label),
                    (&mut *context.fonts, &mut *context.shaper),
                    location,
                    (context.values, narrower),
                );
                (min.0, max.0)
            }
            Block::Table(table) => {
                let key = std::ptr::from_ref(table) as usize;
                let widths = match context.measured.get(&key) {
                    Some(&widths) => widths,
                    None => {
                        let rest = labels.list.get(labels.next..).unwrap_or(&[]);
                        let widths =
                            Prepared::nested(table, rest, Pt(0.0), location, context).widths();
                        context.measured.insert(key, widths);
                        widths
                    }
                };
                labels.next += row_labels(table).last().copied().unwrap_or(0);
                widths
            }
        };
        widths = (widths.0.max(min), widths.1.max(max));
        location.pop();
    }
    widths
}

/// Whether `blocks` have a `PAGE` field, nested tables' included.
fn has_page_field(blocks: &[Block]) -> bool {
    crate::pages::field_kinds(blocks, 0).0
}

/// The larger of `a` and `b`, or whichever there is.
fn larger(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// Passes over the labels of the paragraphs of `blocks`, nested tables' included.
fn skip_labels(blocks: &[Block], labels: &mut Labels<'_>) {
    labels.next += paragraphs_in(blocks);
}

/// How many paragraphs `blocks` hold, nested tables' included.
fn paragraphs_in(blocks: &[Block]) -> usize {
    blocks
        .iter()
        .map(|block| match block {
            Block::Paragraph(_) => 1,
            Block::Table(table) => table
                .rows()
                .iter()
                .flat_map(|row| row.cells())
                .map(|cell| paragraphs_in(cell.blocks()))
                .sum(),
        })
        .sum()
}

/// Where the labels of each row of `table` start among those of its paragraphs, and,
/// last, how many it has.
fn row_labels(table: &Table) -> Vec<usize> {
    let mut starts = Vec::with_capacity(table.rows().len() + 1);
    let mut count = 0;
    starts.push(count);
    for row in table.rows() {
        count += row
            .cells()
            .iter()
            .map(|cell| paragraphs_in(cell.blocks()))
            .sum::<usize>();
        starts.push(count);
    }
    starts
}

/// Whether `cell` hides its end mark and has no content: it takes no height
/// (`w:hideMark`, design 8.3).
fn hidden_mark(cell: &Cell) -> bool {
    cell.hide_mark() && hidden_content(cell)
}

/// Whether `cell` has no content: only paragraphs without inlines.
fn hidden_content(cell: &Cell) -> bool {
    cell.blocks().iter().all(|block| match block {
        Block::Paragraph(paragraph) => paragraph.inlines().is_empty(),
        Block::Table(_) => false,
    })
}

/// The cells of each row of `table` in their grid columns, with how they merge
/// vertically: a cell that continues a merge joins the cell above it whose columns are
/// the same, and one that has none above starts a merge of its own. Columns past the
/// grid are laid out with no width, so a cell's columns end at the grid's end: however
/// many columns cells span, a table takes room for its grid and its cells only. A cell
/// with no columns (past the grid, or in a table without one) merges with nothing: the
/// columns of the other cells of a row do not overlap, so each continuing cell joins one
/// merge, and finding them takes work in proportion to the cells.
fn placements(table: &Table, location: &Location, fonts: &mut Fonts<'_>) -> Vec<Vec<Placed>> {
    let grid = table.grid().len();
    let mut past = false;
    let mut rows: Vec<Vec<Placed>> = Vec::with_capacity(table.rows().len());
    for row in table.rows() {
        let mut column = usize::from(row.grid_before());
        let mut placed = Vec::with_capacity(row.cells().len());
        for (index, cell) in row.cells().iter().enumerate() {
            let span = usize::from(cell.grid_span().max(1));
            let merge = match cell.vertical_merge() {
                VerticalMerge::Continue => Merge::Continues,
                _ => Merge::Single,
            };
            past |= column.saturating_add(span) > grid;
            placed.push(Placed {
                cell: index,
                columns: column.min(grid)..column.saturating_add(span).min(grid),
                merge,
            });
            column = column.saturating_add(span);
        }
        rows.push(placed);
    }
    // The cell of `cells` whose columns are `columns`, if any: the cells of a row are in
    // the order of their columns.
    let same = |cells: &[Placed], columns: &Range<usize>| -> Option<usize> {
        let index = cells.partition_point(|placed| placed.columns.start < columns.start);
        cells
            .get(index..)
            .unwrap_or(&[])
            .iter()
            .take_while(|placed| placed.columns.start == columns.start)
            .position(|placed| placed.columns == *columns)
            .map(|offset| index + offset)
    };
    // A continuing cell without a cell above of the same columns starts a merge.
    for row in 1..rows.len() {
        let Some((before, after)) = rows.split_at_mut_checked(row) else {
            continue;
        };
        let (Some(above), Some(cells)) = (before.last(), after.first_mut()) else {
            continue;
        };
        for placed in cells.iter_mut() {
            if placed.merge == Merge::Continues
                && (placed.columns.is_empty() || same(above, &placed.columns).is_none())
            {
                placed.merge = Merge::Single;
            }
        }
    }
    if let Some(cells) = rows.first_mut() {
        for placed in cells.iter_mut() {
            if placed.merge == Merge::Continues {
                placed.merge = Merge::Single;
            }
        }
    }
    // Count each merge's rows from its first cell.
    for row in (0..rows.len()).rev() {
        let Some(cells) = rows.get(row) else {
            continue;
        };
        let firsts: Vec<(usize, Range<usize>)> = cells
            .iter()
            .enumerate()
            .filter(|(_, placed)| placed.merge != Merge::Continues)
            .map(|(index, placed)| (index, placed.columns.clone()))
            .collect();
        for (index, columns) in firsts {
            let mut span = 1;
            while rows.get(row + span).is_some_and(|below| {
                same(below, &columns)
                    .and_then(|found| below.get(found))
                    .is_some_and(|placed| placed.merge == Merge::Continues)
            }) {
                span += 1;
            }
            if span > 1 {
                if let Some(placed) = rows.get_mut(row).and_then(|cells| cells.get_mut(index)) {
                    placed.merge = Merge::Spans(span);
                }
            }
        }
    }
    if past {
        fonts.report_once(
            ReportKind::ValueClamped,
            location,
            "cells past the columns of their table's grid are laid out with no width".to_owned(),
        );
    }
    rows
}

/// Whether `table` starts with header rows, which Word repeats at the top of every page
/// the table continues on (`w:tblHeader`).
pub(crate) fn has_header_rows(table: &Table) -> bool {
    table.rows().first().is_some_and(|row| row.header())
}

/// The work laying out `blocks` again takes: one for each paragraph, and for each table
/// its rows, cells and grid columns too, nested tables' included. A header or footer
/// with a field is laid out again on every page, so this is what bounds it.
pub(crate) fn work(blocks: &[Block]) -> usize {
    blocks
        .iter()
        .map(|block| match block {
            Block::Paragraph(_) => 1,
            Block::Table(table) => table_work(table),
        })
        .fold(0, usize::saturating_add)
}

/// [`work`] of `table`.
pub(crate) fn table_work(table: &Table) -> usize {
    let cells = table
        .rows()
        .iter()
        .flat_map(|row| row.cells())
        .map(|cell| work(cell.blocks()).saturating_add(1))
        .fold(0, usize::saturating_add);
    cells
        .saturating_add(table.rows().len())
        .saturating_add(table.grid().len())
}

/// The bands of `rows`: rows that a merged cell ties together.
fn bands(rows: &[Vec<Placed>]) -> Vec<Range<usize>> {
    let mut bands = Vec::new();
    let mut start = 0;
    let mut end = 0;
    for (row, cells) in rows.iter().enumerate() {
        for placed in cells {
            if let Merge::Spans(count) = placed.merge {
                end = end.max(row + count);
            }
        }
        end = end.max(row + 1);
        if end == row + 1 {
            bands.push(start..end);
            start = end;
        }
    }
    bands
}

/// Reports what of `table` is laid out otherwise than Word does.
fn report_unsupported(table: &Table, location: &Location, fonts: &mut Fonts<'_>) {
    let props = table.props();
    let mut notes = Vec::new();
    if props.bidi_visual() {
        notes.push("right-to-left tables are laid out left to right");
    }
    let vertical = table
        .rows()
        .iter()
        .flat_map(|row| row.cells())
        .any(|cell| cell.text_direction() != TextDirection::LeftToRightTopToBottom);
    if vertical {
        notes.push("vertical text in table cells is laid out horizontally");
    }
    // Word draws them in three dimensions there, and as single lines in other tables
    // (MS-OI29500 2.1.528 b).
    let sunk_or_raised = |style| matches!(style, BorderStyle::Inset | BorderStyle::Outset);
    if props.cell_spacing().0 > 0.0 && draws_border_apart(table, sunk_or_raised) {
        notes.push(
            "inset and outset borders of a table with spacing between its cells are drawn as \
             single lines",
        );
    }
    if props.cell_spacing().0 > 0.0
        && draws_border_apart(table, |style| {
            !sunk_or_raised(style) && (borders::simplified(style) || spacing::one_line(style))
        })
    {
        notes.push(
            "table borders are not drawn yet as Word draws them in a table with spacing between \
             its cells: borders of several lines other than double ones, of waves, of stroked \
             dashes or with a relief are drawn as one line of their width",
        );
    }
    for note in notes {
        fonts.report_once(ReportKind::FeatureUnsupported, location, note.to_owned());
    }
}

/// Whether a border of `table`, whose cells stand apart, is of a style that `style` accepts and
/// drawn: an outer one of the table, or a side of a cell, the table's border between cells where
/// the cell has none, that has a width.
fn draws_border_apart(table: &Table, style: impl Fn(BorderStyle) -> bool) -> bool {
    let borders = table.props().borders();
    let outline = [
        borders.top(),
        borders.start(),
        borders.bottom(),
        borders.end(),
    ];
    let across = |side| inherit(side, false, BorderSide::None, borders.inside_horizontal());
    let down = |side| inherit(side, false, BorderSide::None, borders.inside_vertical());
    let cells = table.rows().iter().flat_map(|row| row.cells());
    let frames = cells.flat_map(|cell| {
        let own = cell.borders();
        [
            across(own.top()),
            down(own.start()),
            across(own.bottom()),
            down(own.end()),
        ]
    });
    outline.into_iter().chain(frames).any(|side| {
        matches!(side, BorderSide::Line(border) if border.width().0 > 0.0
            && style(border.style()))
    })
}

/// Reports, once, that `paragraph`'s border beside it (`w:bar`) is not drawn, wherever it
/// stands.
pub(crate) fn report_bar(paragraph: &Paragraph, location: &Location, fonts: &mut Fonts<'_>) {
    if paragraph.props().borders().bar().is_some() {
        fonts.report_once(
            ReportKind::FeatureUnsupported,
            location,
            "paragraph borders are not drawn yet beside the paragraph (w:bar)".to_owned(),
        );
    }
}

/// A cell's side, its table's border where it inherits: `outer` at an edge of the
/// table, else `inside` (MS-OI29500 2.1.169 a: the producer merged the table style and
/// the exceptions into the cell's sides).
fn inherit(side: BorderSide, outer: bool, edge: BorderSide, inside: BorderSide) -> BorderSide {
    match side {
        BorderSide::Inherit if outer => edge,
        BorderSide::Inherit => inside,
        other => other,
    }
}

/// The border drawn where two cells' sides meet, or one side at an edge: `nil` on
/// either draws none, `none` gives way to the other, else the heavier, the earlier in
/// Word's precedence list, then the darker colour (MS-OI29500 2.1.169 a, Part 1
/// §17.4.66).
fn conflict(a: Option<BorderSide>, b: Option<BorderSide>) -> Option<Border> {
    let line = |side: Option<BorderSide>| match side {
        Some(BorderSide::Line(border)) if border.width().0 > 0.0 => Some(border),
        _ => None,
    };
    if matches!(a, Some(BorderSide::Nil)) || matches!(b, Some(BorderSide::Nil)) {
        return None;
    }
    match (line(a), line(b)) {
        (Some(a), Some(b)) => Some(if wins(&b, &a) { b } else { a }),
        (one, other) => one.or(other),
    }
}

/// Whether border `a` is drawn over border `b` where they meet.
fn wins(a: &Border, b: &Border) -> bool {
    let (weight_a, weight_b) = (weight(a), weight(b));
    if weight_a != weight_b {
        return weight_a > weight_b;
    }
    let (rank_a, rank_b) = (rank(a.style()), rank(b.style()));
    if rank_a != rank_b {
        return rank_a < rank_b;
    }
    let shade = |border: &Border| -> [u32; 3] {
        let color = match border.color() {
            ColorValue::Rgb(color) => color,
            ColorValue::Auto => Color::BLACK,
        };
        let (r, g, b) = (
            u32::from(color.red()),
            u32::from(color.green()),
            u32::from(color.blue()),
        );
        [r + b + 2 * g, b + 2 * g, g]
    };
    // The darker; the first in reading order, `b`, when they are the same.
    shade(a) < shade(b)
}

/// A border style's place in Word's precedence list, the earlier drawn over the later
/// where two borders of the same weight meet (MS-OI29500 2.1.169 a).
fn rank(style: BorderStyle) -> u8 {
    match style {
        BorderStyle::Single => 0,
        BorderStyle::Thick => 1,
        BorderStyle::Double => 2,
        BorderStyle::Dotted => 3,
        BorderStyle::Dashed => 4,
        BorderStyle::DotDash => 5,
        BorderStyle::DotDotDash => 6,
        BorderStyle::Triple => 7,
        BorderStyle::ThinThickSmallGap => 8,
        BorderStyle::ThickThinSmallGap => 9,
        BorderStyle::ThinThickThinSmallGap => 10,
        BorderStyle::ThinThickMediumGap => 11,
        BorderStyle::ThickThinMediumGap => 12,
        BorderStyle::ThinThickThinMediumGap => 13,
        BorderStyle::ThinThickLargeGap => 14,
        BorderStyle::ThickThinLargeGap => 15,
        BorderStyle::ThinThickThinLargeGap => 16,
        BorderStyle::Wave => 17,
        BorderStyle::DoubleWave => 18,
        BorderStyle::DashSmallGap => 19,
        BorderStyle::DashDotStroked => 20,
        BorderStyle::ThreeDEmboss => 21,
        BorderStyle::ThreeDEngrave => 22,
        BorderStyle::Outset => 23,
        BorderStyle::Inset => 24,
    }
}

/// A border's weight: its width in eighths of a point times its style's number; dotted
/// and dashed lines weigh 1 (MS-OI29500 2.1.169 a).
fn weight(border: &Border) -> f64 {
    let number = match border.style() {
        BorderStyle::Dotted | BorderStyle::Dashed => return 1.0,
        BorderStyle::Single => 1.0,
        BorderStyle::Thick => 2.0,
        BorderStyle::Double => 3.0,
        BorderStyle::DotDash => 8.0,
        BorderStyle::DotDotDash => 9.0,
        BorderStyle::Triple => 10.0,
        BorderStyle::ThinThickSmallGap => 11.0,
        BorderStyle::ThickThinSmallGap => 12.0,
        BorderStyle::ThinThickThinSmallGap => 13.0,
        BorderStyle::ThinThickMediumGap => 14.0,
        BorderStyle::ThickThinMediumGap => 15.0,
        BorderStyle::ThinThickThinMediumGap => 16.0,
        BorderStyle::ThinThickLargeGap => 17.0,
        BorderStyle::ThickThinLargeGap => 18.0,
        BorderStyle::ThinThickThinLargeGap => 19.0,
        BorderStyle::Wave => 20.0,
        BorderStyle::DoubleWave => 21.0,
        BorderStyle::DashSmallGap => 22.0,
        BorderStyle::DashDotStroked => 23.0,
        BorderStyle::ThreeDEmboss => 24.0,
        BorderStyle::ThreeDEngrave => 25.0,
        BorderStyle::Outset => 26.0,
        BorderStyle::Inset => 27.0,
    };
    border.width().0 * 8.0 * number
}

/// What joins a border and the `next` one straight ahead on their line on the side `side` of
/// it, -1 or 1, where no border `near` turns off to that side: from where to where, from the
/// middle of the line, and the border it is drawn as, as wide as the narrower of the two lines
/// it joins. A stroke of a border of several lines and a border of one, or the stroke of
/// another border of several, may not touch, and would leave the cell on that side open between
/// them: so do those of two double borders of which one is more than three times as wide. Where
/// a border `far` turns off to the other side, it joins a border of one line and one of several
/// itself.
fn step(
    (border, next): (&Border, &Border),
    (near, far): (Option<&Border>, Option<&Border>),
    side: f64,
) -> Option<(f64, f64, Border)> {
    let frames = (frame(Some(border), side), frame(Some(next), side));
    if near.is_some() || (far.is_some() && (frames.0.is_none() || frames.1.is_none())) {
        return None;
    }
    // Where the line on that side is, and how wide.
    let line = |border: &Border, frame: Option<Frame>| {
        frame.map_or((0.0, border.width().0), |frame| {
            (side * frame.middle(), frame.width)
        })
    };
    let ((from, width), (to, other)) = (line(border, frames.0), line(next, frames.1));
    let narrow = if width <= other {
        border.with_width(Pt(width))
    } else {
        next.with_width(Pt(other))
    };
    let apart = (from - to).abs() > (width + other) / 2.0 + EPSILON;
    apart.then_some((from.min(to), from.max(to), narrow))
}

/// How far past the middle of a line across, whose thickest border takes `room`, a line of
/// `border` down ends, going up where `toward` is -1 and down where it is 1; `None` where it
/// goes on. The line is the stroke on the side `side` of a border of several lines, or without
/// a side the one in the middle; `near` is the border across on the side of the cell it frames,
/// `far` the one on the other side, and `ahead` the border straight on.
///
/// The strokes end as those across do ([`Prepared::paint_horizontal`]). So does the line in the
/// middle, but one of a border of one line also stops at the strokes of borders of several on
/// both sides, or of one that ends at it.
fn end_down(
    (border, side): (&Border, Option<f64>),
    (near, far): (Option<&Border>, Option<&Border>),
    (ahead, toward): (Option<&Border>, f64),
    room: f64,
) -> Option<f64> {
    let frames = (frame(near, -toward), frame(far, -toward));
    let several = |border: Option<&Border>| frame(border, toward).is_some();
    if frames == (None, None) {
        // Borders thinner than the thickest of their line are in the middle of the room it
        // takes: one that ends there closes the corner with them.
        let widths = [near, far].into_iter().flatten();
        let widths = widths.map(|border| border.width().0);
        let (thin, thick) = widths.fold((f64::MAX, 0.0), |(thin, thick), width| {
            (width.min(thin), width.max(thick))
        });
        return (room > thin + EPSILON).then_some(thick / 2.0);
    }
    if side.is_some() {
        return match frames {
            (Some(near), _) => Some(-near.inner()),
            (None, Some(far)) if !several(ahead) => Some(far.outer),
            // Also where the border of several lines goes on in one of another width.
            _ => near.map(|near| near.width().0 / 2.0),
        };
    }
    let goes_on = ahead.and_then(core).is_some();
    if let Some(width) = between((near, far)).filter(|_| several(Some(border))) {
        // In the line in the middle of the border across, or on through it.
        let stops = !goes_on || (!several(ahead) && frames.0.is_some() && frames.1.is_some());
        return stops.then_some(width / 2.0);
    }
    match frames {
        (Some(near), Some(far)) => Some(-near.inner().min(far.inner())),
        _ if goes_on => None,
        (Some(frame), None) | (None, Some(frame)) => {
            // On the other side of the border of several lines, that ends here; and between
            // the strokes of one of three, to the outer stroke.
            let closes = (near.is_some() && far.is_some()) || several(Some(border));
            Some(if closes && ahead.is_none() {
                frame.outer
            } else {
                -frame.inner()
            })
        }
        (None, None) => None,
    }
}

/// The stroke of a border of several lines on one of its sides: the frame of the cell there.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Frame {
    /// How far its edge on that side is from the middle of the border: half of the border's
    /// room.
    outer: f64,
    /// How wide it is.
    width: f64,
}

impl Frame {
    /// How far its edge towards the gap is from the middle of the border: less than nothing
    /// where it reaches over the middle, as the wide line of a border of a wide and a thin one.
    fn inner(self) -> f64 {
        self.outer - self.width
    }

    /// How far its middle is from the middle of the border.
    fn middle(self) -> f64 {
        self.outer - self.width / 2.0
    }
}

/// The lines of `border` in a table, as wide as written: Word's PDF of
/// `E-table-border-strokes` shows them cut down to its grid of 1/600 in.
fn lines_of(border: &Border) -> Strokes {
    borders::strokes(border, |points| points)
}

/// The stroke of `border` on its side `side`, -1 for the first one and 1 for the last, if it is
/// a border of several lines.
fn frame(border: Option<&Border>, side: f64) -> Option<Frame> {
    let lines = lines_of(border?);
    let last = lines.last?;
    let stroke = if side < 0.0 { lines.first } else { last };
    Some(Frame {
        outer: lines.room() / 2.0,
        width: stroke.width,
    })
}

/// The width of the line in the middle of `border`: its own for a border of one line, that of
/// the line between the two others for one of three.
fn core(border: &Border) -> Option<f64> {
    let lines = lines_of(border);
    let line = if lines.several() {
        lines.middle?
    } else {
        lines.first
    };
    Some(line.width)
}

/// The width of the line in the middle of the borders of three lines among two that meet: the
/// wider.
fn between((one, other): (Option<&Border>, Option<&Border>)) -> Option<f64> {
    [one, other]
        .into_iter()
        .flatten()
        .filter_map(|border| lines_of(border).middle)
        .map(|line| line.width)
        .reduce(f64::max)
}

/// Half of what the thicker of two borders that meet reaches across.
fn half_of((one, other): (Option<&Border>, Option<&Border>)) -> f64 {
    [one, other]
        .into_iter()
        .flatten()
        .map(|border| across(border) / 2.0)
        .fold(0.0, f64::max)
}

/// How far `border` reaches across its line: its lines and the gaps between them. Word's render
/// of `E-table-border-strokes` moves the rows below a border of several lines down by as much,
/// and the text beside one at a table's side by half of it; that of
/// `E-table-style-header-rows-format` case 01 puts all text below a double top border of 0.5 pt
/// 0.96 pt lower than one line would (#825).
fn across(border: &Border) -> f64 {
    lines_of(border).room()
}

/// Adds the line of `border` from `from` to `to`, centred on them: one line as thick as the
/// border. The outline of a text box, whose width is that of all its strokes, is drawn so in
/// every style, and a table's border in the styles of one line and those whose lines are not
/// known ([`borders::simplified`]); the strokes of its other borders of several lines are drawn
/// one by one ([`Prepared::paint_horizontal`]).
pub(crate) fn border_line(
    border: &Border,
    from: (f64, f64),
    to: (f64, f64),
    items: &mut Vec<DisplayItem>,
) {
    dashed_line(border, None, from, to, items);
}

/// [`border_line`] for a border of a table, whose dots are those of a paragraph's
/// ([`borders::dashes`]). No render shows the dashes of a table's border: they are in shares of
/// its width.
fn table_line(border: &Border, from: (f64, f64), to: (f64, f64), items: &mut Vec<DisplayItem>) {
    let dots = (border.style() == BorderStyle::Dotted)
        .then(|| borders::dashes(border.style(), border_measure(border.width().0)))
        .flatten();
    dashed_line(border, dots, from, to, items);
}

/// [`border_line`] with `dashes`, else, where there are none, with those of the border's kind.
pub(crate) fn dashed_line(
    border: &Border,
    dashes: Option<BorderDashes>,
    from: (f64, f64),
    to: (f64, f64),
    items: &mut Vec<DisplayItem>,
) {
    let style = match border.style() {
        BorderStyle::Dotted => LineStyle::Dotted,
        BorderStyle::Dashed | BorderStyle::DashSmallGap => LineStyle::Dashed,
        BorderStyle::DotDash | BorderStyle::DashDotStroked => LineStyle::DotDash,
        BorderStyle::DotDotDash => LineStyle::DotDotDash,
        BorderStyle::Wave | BorderStyle::DoubleWave => LineStyle::Wave,
        _ => LineStyle::Solid,
    };
    let color = match border.color() {
        ColorValue::Rgb(color) => color,
        ColorValue::Auto => Color::BLACK,
    };
    if from == to {
        return;
    }
    let style = dashes.map_or(style, LineStyle::Border);
    items.push(DisplayItem::Line(LineItem {
        from: Point {
            x: Pt(from.0),
            y: Pt(from.1),
        },
        to: Point {
            x: Pt(to.0),
            y: Pt(to.1),
        },
        width: border.width(),
        style,
        color,
        of_text: false,
    }));
}

/// Moves `items` by `dx` across and `dy` down.
pub(crate) fn shift(items: &mut [DisplayItem], dx: f64, dy: f64) {
    for item in items {
        move_item(item, dx, dy);
    }
}

/// Moves `item` by `dx` across and `dy` down.
pub(crate) fn move_item(item: &mut DisplayItem, dx: f64, dy: f64) {
    let moved = |point: &mut Point| {
        point.x = Pt(point.x.0 + dx);
        point.y = Pt(point.y.0 + dy);
    };
    match item {
        DisplayItem::Glyphs(run) | DisplayItem::Leader(LeaderItem { run, .. }) => {
            moved(&mut run.origin);
        }
        DisplayItem::Rect { at, .. } => moved(at),
        DisplayItem::Line(line) => {
            moved(&mut line.from);
            moved(&mut line.to);
        }
        DisplayItem::Image(image) => moved(&mut image.at),
        DisplayItem::PushClip { at, .. }
        | DisplayItem::Link { at, .. }
        | DisplayItem::Destination { at, .. } => moved(at),
        DisplayItem::PopClip => {}
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::ir::{
        Alignment, BreakClear, CellBorders, DocumentSettings, Inline, LevelAlignment, LineSpacing,
        ParagraphProps, Row, RunFonts, RunStyle, RunStyleId, Shading, Spacing, Suffix,
        TableBorders, TableProps,
    };
    use crate::testing::{book, minimal};

    /// A document in Word 2013's mode, or Word 2010's, with a run style of the test font
    /// at 10 pt.
    pub(super) fn document(mode: CompatMode) -> (Document, RunStyleId) {
        let mut document = Document::new(DocumentSettings::default().with_compat_mode(mode));
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        (document, style)
    }

    /// A paragraph of `count` exact lines of 20 pt of `text`.
    pub(super) fn lines(style: RunStyleId, count: usize, text: &str) -> Block {
        let mut inlines = Vec::new();
        for line in 0..count {
            if line > 0 {
                inlines.push(Inline::line_break(BreakClear::None, style));
            }
            inlines.push(Inline::text(text, style));
        }
        Paragraph::new(style)
            .with_props(
                ParagraphProps::default()
                    .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(20.0)))),
            )
            .with_inlines(inlines)
            .into()
    }

    /// The properties of a table of fixed layout, which takes its grid's widths.
    pub(super) fn fixed_props() -> TableProps {
        TableProps::default().with_layout(TableLayout::Fixed)
    }

    pub(super) fn cell(blocks: Vec<Block>) -> Cell {
        Cell::default().with_blocks(blocks)
    }

    pub(super) fn row(cells: Vec<Cell>) -> Row {
        Row::default().with_cells(cells)
    }

    /// Single borders `width` thick on every side and between every cell.
    pub(super) fn borders(width: f64) -> TableBorders {
        let line = BorderSide::Line(Border::default().with_width(Pt(width)));
        TableBorders::default()
            .with_top(line)
            .with_start(line)
            .with_bottom(line)
            .with_end(line)
            .with_inside_horizontal(line)
            .with_inside_vertical(line)
    }

    /// `table` of `document` prepared for a column `width` wide, with `labels`, and each of
    /// its bands laid out.
    pub(super) fn laid(
        document: &Document,
        table: &Table,
        (width, labels): (f64, &[Option<Label>]),
    ) -> (Vec<f64>, Vec<Drawn>) {
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let mut leaders = LeaderBudget::default();
        let mut measured = Measured::new();
        let mut context = Context {
            document,
            fonts: &mut fonts,
            shaper: &mut shaper,
            leaders: &mut leaders,
            values: None,
            measured: &mut measured,
        };
        let prepared = Prepared::new(table, labels, Pt(width), &Location::default(), &mut context);
        let bands = (0..prepared.band_count())
            .map(|band| prepared.band(band, &mut context))
            .collect();
        (prepared.lines.clone(), bands)
    }

    /// Band `band` of `table`, in a column 400 pt wide, cut in turn in each of `rooms`, on pages
    /// that hold something else.
    pub(super) fn pieces(
        document: &Document,
        table: &Table,
        band: usize,
        rooms: &[f64],
    ) -> Vec<Drawn> {
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let mut leaders = LeaderBudget::default();
        let mut measured = Measured::new();
        let mut context = Context {
            document,
            fonts: &mut fonts,
            shaper: &mut shaper,
            leaders: &mut leaders,
            values: None,
            measured: &mut measured,
        };
        let prepared = Prepared::new(table, &[], Pt(400.0), &Location::default(), &mut context);
        let mut laid = prepared.lay_out(band, &mut context);
        let mut budget = usize::MAX;
        rooms
            .iter()
            .map(|&room| {
                let take = (Some(room), &mut budget);
                prepared
                    .piece(&mut laid, take, (false, true), &mut context)
                    .expect("a piece")
                    .drawn
            })
            .collect()
    }

    #[test]
    fn a_trial_takes_what_its_piece_puts() {
        // A row of two cells, of ten and four exact 20 pt lines, with borders 1 pt thick,
        // and a row of one line under it, put in pieces: whole, cut, its rest (without
        // the border below, which the next row draws), and on a page that holds nothing
        // else filled to its least height; each trial's height and lines are those of the
        // piece put with the same room.
        let (document, style) = document(CompatMode::Word2013);
        let table = |height: RowHeight| {
            Table::default()
                .with_grid([Pt(100.0), Pt(100.0)])
                .with_props(fixed_props().with_borders(borders(1.0)))
                .with_rows([
                    row(vec![
                        cell(vec![lines(style, 10, "A")]),
                        cell(vec![lines(style, 4, "B")]),
                    ])
                    .with_height(height),
                    row(vec![
                        cell(vec![lines(style, 1, "C")]),
                        cell(vec![lines(style, 1, "D")]),
                    ]),
                ])
        };
        // Each case: the row's height rule, and the room and flags of each piece in turn.
        type Step = (Option<f64>, (bool, bool));
        let cases: [(RowHeight, &[Step]); 3] = [
            (RowHeight::Auto, &[(None, (false, true))]),
            (
                RowHeight::Auto,
                &[(Some(75.0), (false, true)), (Some(1000.0), (false, true))],
            ),
            (
                RowHeight::AtLeast(Pt(300.0)),
                &[(Some(250.0), (true, true))],
            ),
        ];
        let tables = cases.map(|(height, steps)| (table(height), steps));
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let mut leaders = LeaderBudget::default();
        let mut measured = Measured::new();
        let mut context = Context {
            document: &document,
            fonts: &mut fonts,
            shaper: &mut shaper,
            leaders: &mut leaders,
            values: None,
            measured: &mut measured,
        };
        let mut budget = usize::MAX;
        let mut pieces = Vec::new();
        for (table, steps) in &tables {
            let prepared = Prepared::new(table, &[], Pt(200.0), &Location::default(), &mut context);
            let mut laid = prepared.lay_out(0, &mut context);
            for &(room, flags) in *steps {
                let trial = prepared.trial(&laid, room, flags).expect("a trial");
                let lines = trial.lines.len();
                let height = trial.height;
                let piece = prepared
                    .piece(&mut laid, (room, &mut budget), flags, &mut context)
                    .expect("a piece");
                assert!(
                    (piece.drawn.height.0 - height).abs() < 1e-9,
                    "{height} {:?}",
                    piece.drawn.height
                );
                pieces.push((lines, glyphs(&piece.drawn).len(), piece.done));
            }
            // Nothing fits in no room on a page that holds something else.
            assert!(prepared.trial(&laid, Some(0.0), (false, true)).is_none() || laid.started());
            // The last band, whole, with the border below it that ends the table.
            let mut last = prepared.lay_out(1, &mut context);
            let trial = prepared.trial(&last, None, (false, true)).expect("a trial");
            let (lines, height) = (trial.lines.len(), trial.height);
            let piece = prepared
                .piece(&mut last, (None, &mut budget), (false, true), &mut context)
                .expect("a piece");
            assert!(
                (piece.drawn.height.0 - height).abs() < 1e-9,
                "{height} {:?}",
                piece.drawn.height
            );
            // Its line between the borders above and below it, 1 pt each.
            assert_eq!((lines, height), (2, 22.0));
        }
        // Whole: 14 lines; cut in 75 pt: 3 lines of the first cell and 2 of the second,
        // whose widow control keeps its last two together; the rest: 7 and 2; filled to
        // its least height: whole.
        assert_eq!(
            pieces,
            [(14, 14, true), (5, 5, false), (9, 9, true), (14, 14, true)]
        );
    }

    #[test]
    fn a_row_under_repeated_header_rows_takes_one_room_in_all_that_measures_it() {
        // A header row with a double border of 3 pt below it, 9 pt high, repeated above a row
        // of ten 20 pt lines whose own borders are 1 pt: the line has the room of 9 pt before
        // Word 2013 and of 1 pt from then on (`Prepared::room_above`), whether the row goes
        // whole or cut, in its trial as in its piece, and in the least a page must hold. Only
        // from Word 2013 on does widow control keep two lines together in a cell.
        for (mode, above, widow) in [
            (CompatMode::Word2010, 9.0, false),
            (CompatMode::Word2013, 1.0, true),
        ] {
            let (document, style) = document(mode);
            let below = CellBorders::default().with_bottom(side(BorderStyle::Double, 3.0));
            let one = || row(vec![cell(vec![lines(style, 1, "A")])]);
            let header = cell(vec![lines(style, 1, "H")]).with_borders(below);
            let table = Table::default()
                .with_grid([Pt(100.0)])
                .with_props(fixed_props().with_borders(borders(1.0)))
                .with_rows([
                    row(vec![header]).with_header(true),
                    one(),
                    row(vec![cell(vec![lines(style, 10, "A")])]),
                    one().with_height(RowHeight::AtLeast(Pt(300.0))),
                    one(),
                ]);
            let book = book(vec![minimal()]);
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            let mut leaders = LeaderBudget::default();
            let mut measured = Measured::new();
            let mut context = Context {
                document: &document,
                fonts: &mut fonts,
                shaper: &mut shaper,
                leaders: &mut leaders,
                values: None,
                measured: &mut measured,
            };
            let prepared =
                Prepared::new(&table, &[], Pt(200.0), &Location::default(), &mut context);
            // The lines the row's first piece takes in `room`, and its height.
            let mut put = |room: Option<f64>| {
                let mut laid = prepared.lay_out(2, &mut context);
                let mut budget = usize::MAX;
                prepared.put_under(&mut laid, Some(0));
                let flags = (false, true);
                let trial = prepared.trial(&laid, room, flags).map(|trial| trial.height);
                let (whole, least) = (prepared.whole_height(&laid), prepared.least(&laid));
                let piece = prepared.piece(&mut laid, (room, &mut budget), flags, &mut context);
                assert_eq!(trial, piece.as_ref().map(|piece| piece.drawn.height.0));
                let texts = piece.as_ref().map(|piece| glyphs(&piece.drawn));
                let first = texts.as_ref().and_then(|texts| texts.first());
                assert!(
                    first.is_none_or(|(_, y, _)| *y == above + 16.0),
                    "{first:?}"
                );
                let taken = piece
                    .zip(texts)
                    .map(|(piece, texts)| (texts.len(), piece.drawn.height.0));
                (taken, whole, least)
            };
            // Whole, where the border below it, 1 pt, fits too; the next row draws that.
            let (taken, whole, least) = put(None);
            assert_eq!((taken, whole), (Some((10, above + 200.0)), above + 201.0));
            assert_eq!(put(Some(whole)).0, taken);
            // Cut: nine lines where whole it lacks half a point, or eight where widow control
            // keeps the last two together, and three or two at 60 pt between the borders.
            let cut = if widow {
                (8, above + 161.0)
            } else {
                (9, above + 181.0)
            };
            assert_eq!(put(Some(whole - 0.5)).0, Some(cut));
            assert_eq!(put(Some(above + 61.0)).0, Some((3, above + 61.0)));
            assert_eq!(put(Some(above + 60.5)).0, Some((2, above + 41.0)));
            let one = (!widow).then_some((1, above + 21.0));
            assert_eq!(put(Some(above + 40.5)).0, one);
            // The least, on a page that holds nothing else: a line.
            assert_eq!(least, above + 21.0);
            // A row of 300 pt at least that such a page cuts fills it, down to the border
            // below it, which the next row draws.
            let mut laid = prepared.lay_out(3, &mut context);
            prepared.put_under(&mut laid, Some(0));
            let mut budget = usize::MAX;
            let room = (Some(250.0), &mut budget);
            let piece = prepared.piece(&mut laid, room, (true, true), &mut context);
            assert_eq!(piece.map(|piece| piece.drawn.height.0), Some(249.0));
        }
    }

    /// The origins of the glyph runs of `drawn`, with their text, in drawing order.
    pub(super) fn glyphs(drawn: &Drawn) -> Vec<(f64, f64, String)> {
        drawn
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Glyphs(run) => Some((
                    run.origin.x.0,
                    run.origin.y.0,
                    run.clusters.iter().map(|c| c.text.as_str()).collect(),
                )),
                _ => None,
            })
            .collect()
    }

    /// How many grid lines, and how many border entries, `table` takes once prepared.
    fn prepared_size(document: &Document, table: &Table) -> (usize, usize) {
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let mut leaders = LeaderBudget::default();
        let mut measured = Measured::new();
        let mut context = Context {
            document,
            fonts: &mut fonts,
            shaper: &mut shaper,
            leaders: &mut leaders,
            values: None,
            measured: &mut measured,
        };
        let prepared = Prepared::new(table, &[], Pt(500.0), &Location::default(), &mut context);
        let borders = prepared.horizontal.iter().map(Vec::len).sum::<usize>()
            + prepared.vertical.iter().map(Vec::len).sum::<usize>();
        (prepared.lines.len(), borders)
    }

    #[test]
    fn a_table_takes_room_by_its_cells_not_by_their_spans_or_its_grid() {
        // Cells past the grid, however many columns they span, take none of their own:
        // 1,000 cells of 65,535 columns each are not 65 million columns.
        let (document, style) = document(CompatMode::Word2013);
        let wide = Cell::default()
            .with_grid_span(u16::MAX)
            .with_blocks([Paragraph::new(style).into()]);
        let table = Table::default()
            .with_grid([Pt(100.0)])
            .with_props(TableProps::default().with_borders(borders(0.5)))
            .with_rows([row(vec![wide; 1000])]);
        let (lines, entries) = prepared_size(&document, &table);
        assert_eq!(lines, 2);
        assert!(entries <= 4, "{entries}");
        // A grid of 2,000 columns under 2,000 rows of one cell spanning them all: the
        // borders are drawn along each row's cells, not each grid column.
        let all = Cell::default()
            .with_grid_span(2000)
            .with_blocks([Paragraph::new(style).into()]);
        let table = Table::default()
            .with_grid(vec![Pt(0.25); 2000])
            .with_props(TableProps::default().with_borders(borders(0.5)))
            .with_rows(vec![row(vec![all]); 2000]);
        let (lines, entries) = prepared_size(&document, &table);
        assert_eq!(lines, 2001);
        assert!(entries <= 3 * 2001, "{entries}");
    }

    #[test]
    fn the_grid_sits_where_the_mode_and_the_alignment_put_it() {
        // Word's renders of E-table-indent-14 and -15, and of E-table-autofit-*: at the
        // start, a table sits at its indent, in Word 2013's mode with the outer edge of its
        // 0.5 pt border there, so its grid lines are 0.25 pt in, and pulled out by its first
        // cell's start margin in Word 2010's mode; centred, its borders count in Word 2013's
        // mode; an explicit width scales the grid, a width in percent that of the column
        // less the indent and, in Word 2013's mode, the outer borders.
        let table = |props: TableProps, style| {
            Table::default()
                .with_grid([Pt(50.0), Pt(100.0)])
                .with_props(props.with_borders(borders(0.5)))
                .with_rows(vec![row(vec![
                    cell(vec![lines(style, 1, "A")]),
                    cell(vec![lines(style, 1, "A")]),
                ])])
        };
        let fixed = |width: PreferredWidth| {
            TableProps::default()
                .with_layout(TableLayout::Fixed)
                .with_width(width)
                .with_indent(Pt(36.0))
        };
        let cases = [
            (
                CompatMode::Word2013,
                fixed(PreferredWidth::Auto),
                vec![36.25, 86.25, 186.25],
            ),
            (
                CompatMode::Word2010,
                fixed(PreferredWidth::Auto),
                vec![30.6, 80.6, 180.6],
            ),
            (
                CompatMode::Word2013,
                fixed(PreferredWidth::Points(Pt(300.0))),
                vec![36.25, 136.25, 336.25],
            ),
            // Half of the column less the indent and the outer borders: 181.75 pt.
            (
                CompatMode::Word2013,
                fixed(PreferredWidth::Percent(50.0)),
                vec![36.25, 36.25 + 50.0 * 181.75 / 150.0, 218.0],
            ),
            (
                CompatMode::Word2013,
                fixed(PreferredWidth::Auto).with_alignment(TableAlignment::Center),
                vec![125.0, 175.0, 275.0],
            ),
            (
                CompatMode::Word2010,
                fixed(PreferredWidth::Auto).with_alignment(TableAlignment::Center),
                vec![125.0, 175.0, 275.0],
            ),
            (
                CompatMode::Word2010,
                fixed(PreferredWidth::Auto).with_alignment(TableAlignment::End),
                vec![250.0, 300.0, 400.0],
            ),
        ];
        for (mode, props, expected) in cases {
            let (document, style) = document(mode);
            let (lines, bands) = laid(&document, &table(props, style), (400.0, &[]));
            let close = lines.len() == expected.len()
                && lines
                    .iter()
                    .zip(&expected)
                    .all(|(a, b)| (a - b).abs() < 1e-9);
            assert!(close, "{mode:?}: {lines:?} for {expected:?}");
            // The text of the first cell: at its margin from the grid line, in both modes.
            let first = glyphs(&bands[0])[0].0;
            assert!(
                (first - (expected[0] + 5.4)).abs() < 1e-9,
                "{mode:?}: {first}"
            );
        }
    }

    #[test]
    fn borders_meet_as_word_resolves_them() {
        let line = |style: BorderStyle, width: f64, color: Color| {
            BorderSide::Line(
                Border::default()
                    .with_style(style)
                    .with_width(Pt(width))
                    .with_color(ColorValue::Rgb(color)),
            )
        };
        let black = Color::BLACK;
        let single = line(BorderStyle::Single, 1.0, black);
        let winner = |a: BorderSide, b: BorderSide| conflict(Some(a), Some(b));
        // Nil draws nothing; none gives way.
        assert_eq!(winner(single, BorderSide::Nil), None);
        assert_eq!(winner(BorderSide::Nil, single), None);
        let BorderSide::Line(one) = single else {
            panic!("a line")
        };
        assert_eq!(winner(BorderSide::None, single), Some(one));
        assert_eq!(conflict(None, Some(single)), Some(one));
        // The heavier: double 0.5 pt weighs 4 × 3, single 1 pt 8 × 1.
        let double = line(BorderStyle::Double, 0.5, black);
        assert_eq!(
            winner(single, double).map(|b| b.style()),
            Some(BorderStyle::Double)
        );
        // Dotted weighs 1 whatever its width.
        let dotted = line(BorderStyle::Dotted, 6.0, black);
        assert_eq!(
            winner(dotted, single).map(|b| b.style()),
            Some(BorderStyle::Single)
        );
        // Equal weights: the earlier in the precedence list (single 0.5 pt and thick
        // 0.25 pt both weigh 4).
        let thin = line(BorderStyle::Single, 0.5, black);
        let thick = line(BorderStyle::Thick, 0.25, black);
        assert_eq!(
            winner(thick, thin).map(|b| b.style()),
            Some(BorderStyle::Single)
        );
        // The same style: the darker, by R + B + 2G.
        let red = line(BorderStyle::Single, 1.0, Color::rgb(255, 0, 0));
        let green = line(BorderStyle::Single, 1.0, Color::rgb(0, 200, 0));
        let color = |side: Option<Border>| side.map(|b| b.color());
        assert_eq!(
            color(winner(green, red)),
            Some(ColorValue::Rgb(Color::rgb(255, 0, 0)))
        );
        // As bright by R + B + 2G: the darker by B + 2G.
        let blue = line(BorderStyle::Single, 1.0, Color::rgb(0, 0, 10));
        let red = line(BorderStyle::Single, 1.0, Color::rgb(10, 0, 0));
        assert_eq!(
            color(winner(blue, red)),
            Some(ColorValue::Rgb(Color::rgb(10, 0, 0)))
        );
        // The same colour: the first in reading order.
        let shadowed = BorderSide::Line(
            Border::default()
                .with_width(Pt(1.0))
                .with_color(ColorValue::Rgb(black))
                .with_shadow(true),
        );
        let plain = line(BorderStyle::Single, 1.0, black);
        assert_eq!(winner(shadowed, plain).map(|b| b.shadow()), Some(true));
        assert_eq!(winner(plain, shadowed).map(|b| b.shadow()), Some(false));
    }

    #[test]
    fn borders_take_room_above_rows_and_below_the_table_and_cells_inherit_them() {
        // Word's renders of E-space-before-top and E-table-indent: the top border's
        // width is above the cell's text, the bottom border's below the last row.
        let (document, style) = document(CompatMode::Word2013);
        let table = Table::default()
            .with_grid([Pt(100.0), Pt(100.0)])
            .with_props(fixed_props().with_borders(borders(2.0)))
            .with_rows(vec![
                row(vec![
                    cell(vec![lines(style, 1, "A")]),
                    // A cell's own side wins over the table's where it is heavier.
                    cell(vec![lines(style, 1, "A")]).with_borders(
                        CellBorders::default()
                            .with_start(BorderSide::Line(Border::default().with_width(Pt(3.0)))),
                    ),
                ]),
                row(vec![
                    cell(vec![lines(style, 1, "A")]),
                    cell(vec![lines(style, 1, "A")]),
                ]),
            ]);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        let heights: Vec<f64> = bands.iter().map(|band| band.height.0).collect();
        assert_eq!(heights, [22.0, 24.0]);
        let drawn_lines: Vec<(f64, f64, f64, f64, f64)> = bands[0]
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Line(line) => Some((
                    line.from.x.0,
                    line.from.y.0,
                    line.to.x.0,
                    line.to.y.0,
                    line.width.0,
                )),
                _ => None,
            })
            .collect();
        // Above the row across both columns; beside it at the three grid lines, the
        // middle one 3 pt. In Word 2013's mode the start border's outer edge is at the
        // column's start, so the grid lines are 1 pt in (Word's renders of
        // E-table-autofit-*).
        assert_eq!(
            drawn_lines,
            [
                (1.0, 1.0, 201.0, 1.0, 2.0),
                (1.0, 0.0, 1.0, 22.0, 2.0),
                (101.0, 0.0, 101.0, 22.0, 3.0),
                (201.0, 0.0, 201.0, 22.0, 2.0),
            ]
        );
        // The text below the top border: 2 pt lower than without borders.
        let plain = Table::default()
            .with_grid([Pt(100.0)])
            .with_props(fixed_props())
            .with_rows(vec![row(vec![cell(vec![lines(style, 1, "A")])])]);
        let (_, without) = laid(&document, &plain, (400.0, &[]));
        let (_, with_border, _) = glyphs(&bands[0])[0];
        let (_, no_border, _) = glyphs(&without[0])[0];
        assert!((with_border - no_border - 2.0).abs() < 1e-9);
    }

    #[test]
    fn a_double_border_takes_three_widths_and_draws_two_lines() {
        // #825, `E-table-style-header-rows-format` case 01: under a double top border the text
        // is two of its widths lower than under a single one, and the border is two lines,
        // the first at the row's top, with a gap of a width between them; the lower is drawn
        // first, under the shading that Word draws over it. A double border at
        // a side is two lines beside each other, the first with its outer edge at the
        // column's start in Word 2013's mode.
        let (document, style) = document(CompatMode::Word2013);
        let double = |width: f64| {
            BorderSide::Line(
                Border::default()
                    .with_style(BorderStyle::Double)
                    .with_width(Pt(width)),
            )
        };
        let laid_in = |props: TableProps, borders: CellBorders| {
            let table = Table::default()
                .with_grid([Pt(100.0)])
                .with_props(props)
                .with_rows(vec![row(vec![
                    cell(vec![lines(style, 1, "A")]).with_borders(borders),
                ])]);
            laid(&document, &table, (400.0, &[]))
        };
        let bands = |borders: CellBorders| laid_in(fixed_props(), borders).1;
        let plain = bands(CellBorders::default());
        let top = bands(CellBorders::default().with_top(double(2.0)));
        let below = |bands: &[Drawn]| glyphs(&bands[0])[0].1;
        assert!((below(&top) - below(&plain) - 6.0).abs() < 1e-9);
        assert_eq!(top[0].height.0 - plain[0].height.0, 6.0);
        assert_eq!(
            drawn_lines(&top[0]),
            [(0.0, 5.0, 100.0, 5.0, 2.0), (0.0, 1.0, 100.0, 1.0, 2.0)]
        );
        let side = bands(CellBorders::default().with_start(double(2.0)));
        let height = side[0].height.0;
        assert_eq!(height, plain[0].height.0);
        assert_eq!(
            drawn_lines(&side[0]),
            [(1.0, 0.0, 1.0, height, 2.0), (5.0, 0.0, 5.0, height, 2.0)]
        );
        // A centred table is centred with the 3 pt of the border beyond its grid.
        let centred = fixed_props().with_alignment(TableAlignment::Center);
        let (columns, _) = laid_in(centred, CellBorders::default().with_start(double(2.0)));
        assert!((columns[0] - 151.5).abs() < 1e-9, "{columns:?}");
    }

    #[test]
    fn double_borders_that_meet_close_their_corners_and_keep_their_gap_free() {
        let (document, style) = document(CompatMode::Word2013);
        let line = |style: BorderStyle| {
            BorderSide::Line(Border::default().with_style(style).with_width(Pt(1.0)))
        };
        let (single, double) = (line(BorderStyle::Single), line(BorderStyle::Double));
        let frame = |around: BorderSide, inside: BorderSide| {
            TableBorders::default()
                .with_top(around)
                .with_start(around)
                .with_bottom(around)
                .with_end(around)
                .with_inside_horizontal(inside)
                .with_inside_vertical(inside)
        };
        // Two rows of two cells, the cells of the first shaded where `shaded`.
        let table = |borders: TableBorders, shaded: bool| {
            let make = |shaded: bool| {
                let shading = shaded
                    .then(|| Shading::default().with_fill(ColorValue::Rgb(Color::rgb(9, 9, 9))));
                let one = || cell(vec![lines(style, 1, "A")]).with_shading(shading);
                row(vec![one(), one()]).with_height(RowHeight::Exact(Pt(5.0)))
            };
            Table::default()
                .with_grid([Pt(6.0), Pt(6.0)])
                .with_props(fixed_props().with_borders(borders))
                .with_rows(vec![make(shaded), make(false)])
        };
        let shown = |table: &Table| {
            let (_, bands) = laid(&document, table, (400.0, &[]));
            picture(&bands.iter().collect::<Vec<_>>())
        };
        // The frame of each cell and that around the table, with the gap between them.
        assert_eq!(
            shown(&table(frame(double, double), false)),
            [
                "###############",
                "#.............#",
                "#.#####.#####.#",
                "#.#...#.#...#.#",
                "#.#...#.#...#.#",
                "#.#####.#####.#",
                "#.............#",
                "#.#####.#####.#",
                "#.#...#.#...#.#",
                "#.#...#.#...#.#",
                "#.#####.#####.#",
                "#.............#",
                "###############",
            ]
        );
        // Single borders between the cells end at the inner stroke, and the shading of the
        // first row covers that stroke above it and leaves the gap white, as in Word's
        // render.
        assert_eq!(
            shown(&table(frame(double, single), true)),
            [
                "###############",
                "#.............#",
                "#.#::::#::::#.#",
                "#.#::::#::::#.#",
                "#.#::::#::::#.#",
                "#.###########.#",
                "#.#....#....#.#",
                "#.#....#....#.#",
                "#.#....#....#.#",
                "#.#....#....#.#",
                "#.###########.#",
                "#.............#",
                "###############",
            ]
        );
        // Double borders between the cells of a single frame.
        assert_eq!(
            shown(&table(frame(single, double), false)),
            [
                "#############",
                "#....#.#....#",
                "#....#.#....#",
                "#....#.#....#",
                "#....#.#....#",
                "######.######",
                "#...........#",
                "######.######",
                "#....#.#....#",
                "#....#.#....#",
                "#############",
            ]
        );
        // A second row that is a cell shorter turns the outer stroke in and down.
        let whole = table(frame(double, double), true);
        let last = row(vec![cell(vec![lines(style, 1, "A")])])
            .with_grid_after(1)
            .with_height(RowHeight::Exact(Pt(5.0)));
        let rows = vec![whole.rows()[0].clone(), last];
        assert_eq!(
            shown(&whole.with_rows(rows)),
            [
                "###############",
                "#.............#",
                "#.#:::#.#:::#.#",
                "#.#:::#.#:::#.#",
                "#.#:::#.#:::#.#",
                "#.#####.#####.#",
                "#.............#",
                "#.#####.#######",
                "#.#...#.#",
                "#.#...#.#",
                "#.#####.#",
                "#.......#",
                "#########",
            ]
        );
        // Single borders above and below double ones reach over the gap to the outer stroke.
        let sides = TableBorders::default()
            .with_top(single)
            .with_start(double)
            .with_bottom(single)
            .with_end(double);
        let one_row = table(sides, false);
        let rows = vec![one_row.rows()[1].clone()];
        assert_eq!(
            shown(&one_row.with_rows(rows)),
            [
                "###############",
                "#.#.........#.#",
                "#.#.........#.#",
                "#.#.........#.#",
                "#.#.........#.#",
                "###############",
            ]
        );
        // Two double borders side by side in different colours meet at the grid line, whatever
        // stands below them there.
        let red = BorderSide::Line(
            Border::default()
                .with_style(BorderStyle::Double)
                .with_width(Pt(1.0))
                .with_color(ColorValue::Rgb(Color::rgb(200, 0, 0))),
        );
        let tops = |side: BorderSide| {
            let borders = CellBorders::default().with_top(side).with_end(single);
            cell(vec![lines(style, 1, "A")]).with_borders(borders)
        };
        let meeting = Table::default()
            .with_grid([Pt(6.0), Pt(6.0)])
            .with_props(fixed_props())
            .with_rows(vec![row(vec![tops(double), tops(red)])]);
        let (_, bands) = laid(&document, &meeting, (400.0, &[]));
        let across: Vec<_> = drawn_lines(&bands[0])
            .into_iter()
            .filter(|line| line.1 == line.3)
            .map(|line| (line.0, line.2, line.1))
            .collect();
        assert_eq!(
            across,
            [
                (0.0, 6.0, 2.5),
                (6.0, 12.5, 2.5),
                (0.0, 6.0, 0.5),
                (6.0, 12.5, 0.5)
            ]
        );
        // A page that ends between the rows: the line that closes it and the one above the
        // row on the next page close the frame of their page.
        let whole = table(frame(double, double), false);
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let mut leaders = LeaderBudget::default();
        let mut measured = Measured::new();
        let mut context = Context {
            document: &document,
            fonts: &mut fonts,
            shaper: &mut shaper,
            leaders: &mut leaders,
            values: None,
            measured: &mut measured,
        };
        let location = Location::default();
        let prepared = Prepared::new(&whole, &[], Pt(400.0), &location, &mut context);
        let first = prepared.band(0, &mut context);
        let closing = prepared.closing(0, context.fonts);
        let mut second = prepared.lay_out(1, &mut context);
        let flags = (true, false);
        let second = prepared
            .piece(&mut second, (None, &mut 100), flags, &mut context)
            .expect("a piece");
        let closed = [
            "###############",
            "#.............#",
            "#.#####.#####.#",
            "#.#...#.#...#.#",
            "#.#...#.#...#.#",
            "#.#####.#####.#",
            "#.............#",
            "###############",
        ];
        assert_eq!(picture(&[&first, &closing]), closed);
        assert_eq!(picture(&[&second.drawn]), closed);
    }

    /// A border side of `style`, `width` pt wide.
    pub(super) fn side(style: BorderStyle, width: f64) -> BorderSide {
        BorderSide::Line(Border::default().with_style(style).with_width(Pt(width)))
    }

    /// Borders all round a cell.
    pub(super) fn boxed(side: BorderSide) -> CellBorders {
        CellBorders::default()
            .with_top(side)
            .with_start(side)
            .with_bottom(side)
            .with_end(side)
    }

    /// The picture of a table of `rows` of cells 6 pt wide and 5 pt high, each `None` or its
    /// borders and the columns it takes.
    fn boxes(rows: &[&[(CellBorders, u16)]], shaded: bool) -> Vec<String> {
        let (document, style) = document(CompatMode::Word2013);
        let shading =
            shaded.then(|| Shading::default().with_fill(ColorValue::Rgb(Color::rgb(9, 9, 9))));
        let rows = rows.iter().map(|cells| {
            let cells = cells.iter().map(|&(borders, span)| {
                cell(vec![lines(style, 1, "A")])
                    .with_borders(borders)
                    .with_grid_span(span)
                    .with_shading(shading)
            });
            row(cells.collect()).with_height(RowHeight::Exact(Pt(5.0)))
        });
        let table = Table::default()
            .with_grid([Pt(6.0); 3])
            .with_props(fixed_props())
            .with_rows(rows.collect::<Vec<_>>());
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        picture(&bands.iter().collect::<Vec<_>>())
    }

    /// The width of the thin lines and gaps of borders with small gaps: the square of the
    /// pictures of [`small_boxes`].
    const SQUARE: f64 = 0.75;

    /// The picture, in squares of 0.75 pt, of a table with the borders `around` it and
    /// `inside`, of `rows` of cells 9 squares wide and 10 high, each with its own borders.
    fn small_boxes(
        (around, inside): (BorderSide, BorderSide),
        rows: &[&[CellBorders]],
        shaded: bool,
    ) -> Vec<String> {
        let (document, style) = document(CompatMode::Word2013);
        let shading =
            shaded.then(|| Shading::default().with_fill(ColorValue::Rgb(Color::rgb(9, 9, 9))));
        let columns = rows.iter().map(|cells| cells.len()).max().unwrap_or(0);
        let rows = rows.iter().map(|cells| {
            let cells = cells.iter().map(|&borders| {
                cell(vec![lines(style, 1, "A")])
                    .with_borders(borders)
                    .with_shading(shading)
            });
            row(cells.collect()).with_height(RowHeight::Exact(Pt(10.0 * SQUARE)))
        });
        let table = Table::default()
            .with_grid(vec![Pt(9.0 * SQUARE); columns])
            .with_props(fixed_props().with_borders(framed(around, inside)))
            .with_rows(rows.collect::<Vec<_>>());
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        small_picture(&bands.iter().collect::<Vec<_>>())
    }

    /// What `drawn` draws, in squares of 0.75 pt.
    fn small_picture(drawn: &[&Drawn]) -> Vec<String> {
        squares(drawn, 1.0 / SQUARE)
            .into_iter()
            .map(String::from_iter)
            .collect()
    }

    /// The borders of a table: `around` it and `inside`.
    fn framed(around: BorderSide, inside: BorderSide) -> TableBorders {
        TableBorders::default()
            .with_top(around)
            .with_start(around)
            .with_bottom(around)
            .with_end(around)
            .with_inside_horizontal(inside)
            .with_inside_vertical(inside)
    }

    #[test]
    fn borders_of_several_lines_draw_them_where_word_does() {
        // Word's render of `E-table-border-strokes`: a table of two rows of two cells 144 pt
        // wide with one border on all six sides. Each line from the first edge of its border,
        // in the same order on every side: 0.75 pt wide are the thin line and the gaps of the
        // borders with small gaps. The rows stand lower by the room of the border above them,
        // and the text at the side by half of that of the start border.
        type Lines = &'static [(f64, f64)];
        let cases: [(BorderStyle, f64, Lines); 9] = [
            (
                BorderStyle::Triple,
                0.5,
                &[(0.0, 0.5), (1.0, 0.5), (2.0, 0.5)],
            ),
            (
                BorderStyle::Triple,
                1.5,
                &[(0.0, 1.5), (3.0, 1.5), (6.0, 1.5)],
            ),
            (
                BorderStyle::ThinThickSmallGap,
                0.5,
                &[(0.0, 0.5), (1.25, 0.75)],
            ),
            (
                BorderStyle::ThinThickSmallGap,
                1.5,
                &[(0.0, 1.5), (2.25, 0.75)],
            ),
            (
                BorderStyle::ThickThinSmallGap,
                0.5,
                &[(0.0, 0.75), (1.5, 0.5)],
            ),
            (
                BorderStyle::ThickThinSmallGap,
                1.5,
                &[(0.0, 0.75), (1.5, 1.5)],
            ),
            (
                BorderStyle::ThinThickThinSmallGap,
                0.5,
                &[(0.0, 0.75), (1.5, 0.5), (2.75, 0.75)],
            ),
            (
                BorderStyle::ThinThickThinSmallGap,
                1.5,
                &[(0.0, 0.75), (1.5, 1.5), (3.75, 0.75)],
            ),
            (BorderStyle::Single, 1.5, &[(0.0, 1.5)]),
        ];
        let (document, style) = document(CompatMode::Word2013);
        let table = |border: BorderSide| {
            let one = || cell(vec![lines(style, 1, "A")]);
            let table = Table::default()
                .with_grid([Pt(144.0); 2])
                .with_props(fixed_props().with_borders(framed(border, border)))
                .with_rows([row(vec![one(), one()]), row(vec![one(), one()])]);
            laid(&document, &table, (400.0, &[])).1
        };
        // The text of each cell, from the table's top.
        let texts = |bands: &[Drawn]| -> Vec<(f64, f64)> {
            let second = glyphs(&bands[1]).into_iter();
            let second = second.map(|(x, y, _)| (x, bands[0].height.0 + y));
            let first = glyphs(&bands[0]).into_iter().map(|(x, y, _)| (x, y));
            first.chain(second).collect()
        };
        let plain = texts(&table(BorderSide::None));
        for (style, width, strokes) in cases {
            let bands = table(side(style, width));
            let (last, wide) = strokes[strokes.len() - 1];
            let room = last + wide;
            let mut across = HashSet::new();
            let mut down = HashSet::new();
            let mut top = 0.0;
            // In thousandths of a point.
            let whole = |at: f64| (at * 1000.0).round() as i64;
            for band in &bands {
                for (x, y, to_x, to_y, width) in drawn_lines(band) {
                    if y == to_y {
                        assert!(to_x - x > 100.0, "{style:?} {width}: {x} to {to_x}");
                        across.insert((whole(top + y - width / 2.0), whole(width)));
                    } else {
                        assert_eq!(x, to_x);
                        down.insert((whole(x - width / 2.0), whole(width)));
                    }
                }
                top += band.height.0;
            }
            // The first edges of the three borders each way: the rows are 20 pt high.
            let expected = |borders: [f64; 3]| -> HashSet<(i64, i64)> {
                let lines = borders.iter().flat_map(|border| {
                    strokes.iter().map(move |(at, width)| (border + at, *width))
                });
                lines.map(|(at, width)| (whole(at), whole(width))).collect()
            };
            assert_eq!(
                across,
                expected([0.0, room + 20.0, 2.0 * (room + 20.0)]),
                "{style:?} {width}"
            );
            assert_eq!(down, expected([0.0, 144.0, 288.0]), "{style:?} {width}");
            assert_eq!(whole(top), whole(3.0 * room + 40.0), "{style:?} {width}");
            let moved = plain.iter().enumerate().map(|(index, (x, y))| {
                let above = if index < 2 { room } else { 2.0 * room };
                (whole(x + room / 2.0), whole(y + above))
            });
            let texts = texts(&bands).into_iter().map(|(x, y)| (whole(x), whole(y)));
            assert_eq!(
                texts.collect::<Vec<_>>(),
                moved.collect::<Vec<_>>(),
                "{style:?} {width}"
            );
        }
    }

    #[test]
    fn borders_of_several_lines_close_their_corners_as_word_draws_them() {
        // The corners of Word's render of `E-table-border-strokes`: the first and the last
        // line of a border frame the cells beside it, and the table, each as wide as it is on
        // its side; the line between two goes on through the borders it meets and ends in the
        // middle of those it ends at.
        let none = CellBorders::default();
        let two: &[_] = &[none; 2];
        let all = |style, width| {
            let border = side(style, width);
            small_boxes((border, border), &[two, two], false)
        };
        let wide = 3.0 * SQUARE;
        assert_eq!(
            all(BorderStyle::Triple, SQUARE),
            [
                "#######################",
                "#.....................#",
                "#.###################.#",
                "#.#........#........#.#",
                "#.#.######.#.######.#.#",
                "#.#.#....#.#.#....#.#.#",
                "#.#.#....#.#.#....#.#.#",
                "#.#.#....#.#.#....#.#.#",
                "#.#.#....#.#.#....#.#.#",
                "#.#.#....#.#.#....#.#.#",
                "#.#.######.#.######.#.#",
                "#.#........#........#.#",
                "#.###################.#",
                "#.#........#........#.#",
                "#.#.######.#.######.#.#",
                "#.#.#....#.#.#....#.#.#",
                "#.#.#....#.#.#....#.#.#",
                "#.#.#....#.#.#....#.#.#",
                "#.#.#....#.#.#....#.#.#",
                "#.#.#....#.#.#....#.#.#",
                "#.#.######.#.######.#.#",
                "#.#........#........#.#",
                "#.###################.#",
                "#.....................#",
                "#######################",
            ]
        );
        assert_eq!(
            all(BorderStyle::ThinThickSmallGap, wide),
            [
                "#######################",
                "#######################",
                "#######################",
                "###...................#",
                "###.########.########.#",
                "###.#....###.#....###.#",
                "###.#....###.#....###.#",
                "###.#....###.#....###.#",
                "###.#....###.#....###.#",
                "###.#....###.#....###.#",
                "###.########.########.#",
                "###.########.########.#",
                "###.########.########.#",
                "###...................#",
                "###.########.########.#",
                "###.#....###.#....###.#",
                "###.#....###.#....###.#",
                "###.#....###.#....###.#",
                "###.#....###.#....###.#",
                "###.#....###.#....###.#",
                "###.########.########.#",
                "###.########.########.#",
                "###.########.########.#",
                "###...................#",
                "#######################",
            ]
        );
        assert_eq!(
            all(BorderStyle::ThickThinSmallGap, wide),
            [
                "#######################",
                "#...................###",
                "#.########.########.###",
                "#.########.########.###",
                "#.########.########.###",
                "#.###....#.###....#.###",
                "#.###....#.###....#.###",
                "#.###....#.###....#.###",
                "#.###....#.###....#.###",
                "#.###....#.###....#.###",
                "#.########.########.###",
                "#...................###",
                "#.########.########.###",
                "#.########.########.###",
                "#.########.########.###",
                "#.###....#.###....#.###",
                "#.###....#.###....#.###",
                "#.###....#.###....#.###",
                "#.###....#.###....#.###",
                "#.###....#.###....#.###",
                "#.########.########.###",
                "#...................###",
                "#######################",
                "#######################",
                "#######################",
            ]
        );
        assert_eq!(
            all(BorderStyle::ThinThickThinSmallGap, wide),
            [
                "#########################",
                "#.......................#",
                "#.#####################.#",
                "#.#####################.#",
                "#.#####################.#",
                "#.###......###......###.#",
                "#.###.####.###.####.###.#",
                "#.###.#..#.###.#..#.###.#",
                "#.###.#..#.###.#..#.###.#",
                "#.###.#..#.###.#..#.###.#",
                "#.###.####.###.####.###.#",
                "#.###......###......###.#",
                "#.#####################.#",
                "#.#####################.#",
                "#.#####################.#",
                "#.###......###......###.#",
                "#.###.####.###.####.###.#",
                "#.###.#..#.###.#..#.###.#",
                "#.###.#..#.###.#..#.###.#",
                "#.###.#..#.###.#..#.###.#",
                "#.###.####.###.####.###.#",
                "#.###......###......###.#",
                "#.#####################.#",
                "#.#####################.#",
                "#.#####################.#",
                "#.......................#",
                "#########################",
            ]
        );
    }

    #[test]
    fn borders_of_three_lines_meet_others_and_leave_no_cell_open() {
        // Hypotheses, as no render of Word has borders of these styles together. The strokes
        // turn, go on and end as those of double borders do; the line between them goes on in
        // that of another border of three lines or in a border of one line, and reaches the
        // outer stroke of any other it ends at.
        let none = CellBorders::default();
        let two: &[_] = &[none; 2];
        let triple = side(BorderStyle::Triple, SQUARE);
        let double = side(BorderStyle::Double, SQUARE);
        let single = side(BorderStyle::Single, SQUARE);
        let own = (BorderSide::None, BorderSide::None);
        // Around single borders, which end at the inner stroke.
        assert_eq!(
            small_boxes((triple, single), &[two, two], false),
            [
                "#######################",
                "#.....................#",
                "#.###################.#",
                "#.#.................#.#",
                "#.#.###############.#.#",
                "#.#.#......#......#.#.#",
                "#.#.#......#......#.#.#",
                "#.#.#......#......#.#.#",
                "#.#.#......#......#.#.#",
                "#.#.#......#......#.#.#",
                "#.#.###############.#.#",
                "#.#.#......#......#.#.#",
                "#.#.#......#......#.#.#",
                "#.#.#......#......#.#.#",
                "#.#.#......#......#.#.#",
                "#.#.#......#......#.#.#",
                "#.#.#......#......#.#.#",
                "#.#.#......#......#.#.#",
                "#.#.#......#......#.#.#",
                "#.#.#......#......#.#.#",
                "#.#.###############.#.#",
                "#.#.................#.#",
                "#.###################.#",
                "#.....................#",
                "#######################",
            ]
        );
        // Inside a double one, whose gap they do not reach.
        assert_eq!(
            small_boxes((double, triple), &[two, two], false),
            [
                "#####################",
                "#...................#",
                "#.#######.#.#######.#",
                "#.#.....#.#.#.....#.#",
                "#.#.....#.#.#.....#.#",
                "#.#.....#.#.#.....#.#",
                "#.#.....#.#.#.....#.#",
                "#.#.....#.#.#.....#.#",
                "#.#.....#.#.#.....#.#",
                "#.#.....#.#.#.....#.#",
                "#.#######.#.#######.#",
                "#.........#.........#",
                "#.#################.#",
                "#.........#.........#",
                "#.#######.#.#######.#",
                "#.#.....#.#.#.....#.#",
                "#.#.....#.#.#.....#.#",
                "#.#.....#.#.#.....#.#",
                "#.#.....#.#.#.....#.#",
                "#.#.....#.#.#.....#.#",
                "#.#######.#.#######.#",
                "#...................#",
                "#####################",
            ]
        );
        // One cell among others in single borders, which go on into the line between.
        let (one, three) = (boxed(single), boxed(triple));
        let row: &[_] = &[one; 3];
        assert_eq!(
            small_boxes(own, &[row, &[one, three, one], row], false),
            [
                "############################",
                "#........#........#........#",
                "#........#........#........#",
                "#........#........#........#",
                "#........#........#........#",
                "#........#........#........#",
                "#........#........#........#",
                "#........#........#........#",
                "#........#........#........#",
                "#........#........#........#",
                "#......##############......#",
                "#......#.#........#.#......#",
                "############################",
                "#......#.#........#.#......#",
                "#......#.#.######.#.#......#",
                "#......#.#.#....#.#.#......#",
                "#......#.#.#....#.#.#......#",
                "#......#.#.#....#.#.#......#",
                "#......#.#.#....#.#.#......#",
                "#......#.#.#....#.#.#......#",
                "#......#.#.######.#.#......#",
                "#......#.#........#.#......#",
                "############################",
                "#......#.#........#.#......#",
                "#......##############......#",
                "#........#........#........#",
                "#........#........#........#",
                "#........#........#........#",
                "#........#........#........#",
                "#........#........#........#",
                "############################",
            ]
        );
        // Above a row in double borders, in whose line it ends.
        let below = boxed(double);
        assert_eq!(
            small_boxes(own, &[&[three, three], &[below, below]], false),
            [
                "#######################",
                "#.....................#",
                "#.###################.#",
                "#.#........#........#.#",
                "#.#.######.#.######.#.#",
                "#.#.#....#.#.#....#.#.#",
                "#.#.#....#.#.#....#.#.#",
                "#.#.#....#.#.#....#.#.#",
                "#.#.#....#.#.#....#.#.#",
                "#.#.#....#.#.#....#.#.#",
                ".##.######.#.######.##",
                ".##........#........##",
                ".#####################",
                ".#...................#",
                ".#.########.########.#",
                ".#.#......#.#......#.#",
                ".#.#......#.#......#.#",
                ".#.#......#.#......#.#",
                ".#.#......#.#......#.#",
                ".#.#......#.#......#.#",
                ".#.########.########.#",
                ".#...................#",
                ".#####################",
            ]
        );
        // Down the sides of a cell with a single border above it and a double one below it,
        // and above and below one with a single border at its start and a double one at its end.
        assert_eq!(
            small_boxes(own, &[&[three.with_top(single).with_bottom(double)]], false),
            [
                "##############",
                "#.#.#....#.#.#",
                "#.#.#....#.#.#",
                "#.#.#....#.#.#",
                "#.#.#....#.#.#",
                "#.#.#....#.#.#",
                "#.#.#....#.#.#",
                "#.#.#....#.#.#",
                "#.#.#....#.#.#",
                "#.#.#....#.#.#",
                "#.#.######.#.#",
                "#.#........#.#",
                "##############",
            ]
        );
        assert_eq!(
            small_boxes(own, &[&[three.with_start(single).with_end(double)]], false),
            [
                "###########",
                "..........#",
                "###########",
                "..........#",
                "#########.#",
                "#.......#.#",
                "#.......#.#",
                "#.......#.#",
                "#.......#.#",
                "#.......#.#",
                "#########.#",
                "..........#",
                "###########",
                "..........#",
                "###########",
            ]
        );
    }

    #[test]
    fn a_page_that_ends_between_rows_closes_borders_of_several_lines() {
        // Two rows of two cells, a page ending between them: the line that closes the first
        // page and the one above the row on the next close the frames of their page, as the
        // borders of a table of one row do.
        let (document, style) = document(CompatMode::Word2013);
        let none = CellBorders::default();
        for (kind, width) in [
            (BorderStyle::Triple, SQUARE),
            (BorderStyle::ThinThickSmallGap, 3.0 * SQUARE),
            (BorderStyle::ThickThinSmallGap, 3.0 * SQUARE),
            (BorderStyle::ThinThickThinSmallGap, 3.0 * SQUARE),
        ] {
            let border = side(kind, width);
            let closed = small_boxes((border, border), &[&[none; 2]], false);
            let rows = [0, 1].map(|_| {
                let one = || cell(vec![lines(style, 1, "A")]);
                row(vec![one(), one()]).with_height(RowHeight::Exact(Pt(10.0 * SQUARE)))
            });
            let table = Table::default()
                .with_grid([Pt(9.0 * SQUARE); 2])
                .with_props(fixed_props().with_borders(framed(border, border)))
                .with_rows(rows);
            let book = book(vec![minimal()]);
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            let mut leaders = LeaderBudget::default();
            let mut measured = Measured::new();
            let mut context = Context {
                document: &document,
                fonts: &mut fonts,
                shaper: &mut shaper,
                leaders: &mut leaders,
                values: None,
                measured: &mut measured,
            };
            let location = Location::default();
            let prepared = Prepared::new(&table, &[], Pt(400.0), &location, &mut context);
            let first = prepared.band(0, &mut context);
            let closing = prepared.closing(0, context.fonts);
            assert_eq!(closing.height.0, prepared.thickness(1), "{kind:?}");
            assert_eq!(small_picture(&[&first, &closing]), closed, "{kind:?}");
            let mut second = prepared.lay_out(1, &mut context);
            let flags = (true, false);
            let second = prepared
                .piece(&mut second, (None, &mut 100), flags, &mut context)
                .expect("a piece");
            assert_eq!(small_picture(&[&second.drawn]), closed, "{kind:?}");
        }
    }

    #[test]
    fn shading_leaves_the_gaps_of_borders_of_several_lines_white() {
        // It starts at the edge towards the gap of the stroke beside the cell, whose width is
        // another at the start and above than at the end where the lines of the border are of
        // two widths.
        let (document, style) = document(CompatMode::Word2013);
        let fill = Shading::default().with_fill(ColorValue::Rgb(Color::rgb(9, 9, 9)));
        for (kind, start, end) in [
            (BorderStyle::Triple, 12.0, 3.0),
            (BorderStyle::ThinThickSmallGap, 3.75, 3.0),
            (BorderStyle::ThickThinSmallGap, 1.5, 0.75),
            (BorderStyle::ThinThickThinSmallGap, 5.25, 0.75),
        ] {
            let border = side(kind, 3.0);
            let table = Table::default()
                .with_grid([Pt(50.0)])
                .with_props(fixed_props())
                .with_rows([row(vec![
                    cell(vec![lines(style, 1, "A")])
                        .with_borders(boxed(border))
                        .with_shading(Some(fill)),
                ])]);
            let (_, bands) = laid(&document, &table, (400.0, &[]));
            let filled: Vec<(f64, f64, f64)> = bands[0]
                .items
                .iter()
                .filter_map(|item| match item {
                    DisplayItem::Rect { at, width, .. } => Some((at.x.0, at.x.0 + width.0, at.y.0)),
                    _ => None,
                })
                .collect();
            // The end border's first edge is 50 pt from the start one's.
            assert_eq!(filled, [(start, 50.0 + end, start)], "{kind:?}");
        }
    }

    #[test]
    fn a_line_between_two_strokes_has_no_length_in_a_column_narrower_than_its_borders() {
        // A column 5 pt wide between two double borders of 6 pt, whose near strokes reach 3 pt
        // from the grid line and more, and a triple border between its rows.
        let (document, style) = document(CompatMode::Word2013);
        let double = side(BorderStyle::Double, 6.0);
        let sides = TableBorders::default()
            .with_start(double)
            .with_end(double)
            .with_inside_horizontal(side(BorderStyle::Triple, 1.0));
        let one = || row(vec![cell(vec![lines(style, 1, "A")])]);
        let across = |width: f64| {
            let table = Table::default()
                .with_grid([Pt(width)])
                .with_props(fixed_props().with_borders(sides))
                .with_rows([one(), one()]);
            let (_, bands) = laid(&document, &table, (400.0, &[]));
            let lines = bands.iter().flat_map(drawn_lines);
            let across = lines.filter(|line| line.1 == line.3);
            across.map(|line| line.2 - line.0).collect::<Vec<_>>()
        };
        assert_eq!(across(5.0), Vec::<f64>::new());
        assert_eq!(across(10.0), [4.0; 3]);
    }

    #[test]
    fn a_table_s_edges_are_those_of_the_lines_of_its_borders() {
        // By them a floating table is placed and text goes around it.
        let (document, style) = document(CompatMode::Word2013);
        let book = book(vec![minimal()]);
        for (kind, room) in [
            (BorderStyle::Single, 2.0),
            (BorderStyle::Triple, 10.0),
            (BorderStyle::ThinThickSmallGap, 3.5),
            (BorderStyle::ThickThinSmallGap, 3.5),
            (BorderStyle::ThinThickThinSmallGap, 5.0),
        ] {
            let table = Table::default()
                .with_grid([Pt(50.0)])
                .with_props(fixed_props())
                .with_rows([row(vec![
                    cell(vec![lines(style, 1, "A")]).with_borders(boxed(side(kind, 2.0))),
                ])]);
            let mut context = Context {
                document: &document,
                fonts: &mut Fonts::new(&book),
                shaper: &mut Shaper::new(),
                leaders: &mut LeaderBudget::default(),
                values: None,
                measured: &mut Measured::new(),
            };
            let location = Location::default();
            let prepared = Prepared::new(&table, &[], Pt(400.0), &location, &mut context);
            assert_eq!(prepared.edges(), (0.0, 50.0 + room), "{kind:?}");
        }
    }

    /// The entries of the report of a table of one cell with borders of its own, `cell`, in a
    /// table with the borders `table`, that name table borders.
    fn border_entries(own: CellBorders, borders: TableBorders) -> Vec<String> {
        let (document, style) = document(CompatMode::Word2013);
        let table = Table::default()
            .with_grid([Pt(100.0)])
            .with_props(fixed_props().with_borders(borders))
            .with_rows([row(vec![
                cell(vec![lines(style, 1, "A")]).with_borders(own),
            ])]);
        let entries = reported(&document, &table, 400.0).into_iter();
        entries
            .filter(|message| message.contains("table borders"))
            .collect()
    }

    /// The styles of borders that are drawn as one line though Word draws more.
    pub(super) const SIMPLIFIED: [BorderStyle; 13] = [
        BorderStyle::ThinThickMediumGap,
        BorderStyle::ThickThinMediumGap,
        BorderStyle::ThinThickThinMediumGap,
        BorderStyle::ThinThickLargeGap,
        BorderStyle::ThickThinLargeGap,
        BorderStyle::ThinThickThinLargeGap,
        BorderStyle::Wave,
        BorderStyle::DoubleWave,
        BorderStyle::DashDotStroked,
        BorderStyle::ThreeDEmboss,
        BorderStyle::ThreeDEngrave,
        BorderStyle::Outset,
        BorderStyle::Inset,
    ];

    #[test]
    fn a_border_drawn_simpler_than_word_draws_it_is_reported_once() {
        let message = "table borders are not drawn yet as Word draws them in styles with medium \
                       or large gaps, of waves, of stroked dashes or with a relief: such a \
                       border is drawn as one line of its width";
        let none = CellBorders::default();
        let (document, style) = document(CompatMode::Word2013);
        for kind in SIMPLIFIED {
            // On all sides, across alone and down alone.
            let border = side(kind, 1.5);
            for own in [boxed(border), none.with_top(border), none.with_end(border)] {
                let entries = border_entries(own, TableBorders::default());
                assert_eq!(entries, [message], "{kind:?}");
            }
            // One line as wide as the border, which takes no more room.
            let table = Table::default()
                .with_grid([Pt(100.0)])
                .with_props(fixed_props())
                .with_rows([row(vec![
                    cell(vec![lines(style, 1, "A")]).with_borders(none.with_top(border)),
                ])]);
            let (_, bands) = laid(&document, &table, (400.0, &[]));
            assert_eq!(
                drawn_lines(&bands[0]),
                [(0.0, 0.75, 100.0, 0.75, 1.5)],
                "{kind:?}"
            );
            assert_eq!(bands[0].height.0, 21.5, "{kind:?}");
        }
        for kind in [
            BorderStyle::Single,
            BorderStyle::Thick,
            BorderStyle::Double,
            BorderStyle::Dotted,
            BorderStyle::Dashed,
            BorderStyle::DotDash,
            BorderStyle::DotDotDash,
            BorderStyle::DashSmallGap,
            BorderStyle::Triple,
            BorderStyle::ThinThickSmallGap,
            BorderStyle::ThickThinSmallGap,
            BorderStyle::ThinThickThinSmallGap,
        ] {
            let entries = border_entries(boxed(side(kind, 1.5)), TableBorders::default());
            assert_eq!(entries, Vec::<String>::new(), "{kind:?}");
        }
    }

    #[test]
    fn a_table_s_dotted_border_starts_again_in_each_cell() {
        // `E-table-style-header-rows-format` case 01, a dotted border of 1 pt across three cells
        // with borders of 0.5 pt beside them: Word's raster has dots and gaps of 0.96 pt, and a
        // dot at the right edge of each border down. Columns of 50, 50 and 100 pt.
        let (document, style) = document(CompatMode::Word2013);
        let none = CellBorders::default();
        let dotted = side(BorderStyle::Dotted, 1.0);
        let single = side(BorderStyle::Single, 0.5);
        let dashes = LineStyle::Border(BorderDashes {
            dash: Pt(0.96),
            gap: Pt(0.96),
            phase: Pt(0.0),
        });
        let across = |upper: [CellBorders; 3], lower: [CellBorders; 3]| {
            let cells = |borders: [CellBorders; 3]| {
                let one = |borders| cell(vec![lines(style, 1, "A")]).with_borders(borders);
                row(borders.map(one).to_vec())
            };
            let table = Table::default()
                .with_grid([Pt(50.0), Pt(50.0), Pt(100.0)])
                .with_props(fixed_props())
                .with_rows([cells(upper), cells(lower)]);
            let (at, bands) = laid(&document, &table, (400.0, &[]));
            let items = bands.iter().flat_map(|band| &band.items);
            let lines = items.filter_map(|item| match item {
                DisplayItem::Line(line) if line.from.y == line.to.y => {
                    assert_eq!((line.style, line.width), (dashes, Pt(1.0)));
                    Some((line.from.x.0 - at[0], line.to.x.0 - at[0]))
                }
                _ => None,
            });
            let mut lines: Vec<_> = lines.collect();
            lines.sort_by(|a, b| a.0.total_cmp(&b.0));
            lines
        };
        let framed = none.with_start(single).with_end(single);
        let under = framed.with_bottom(dotted);
        assert_eq!(
            across([under; 3], [framed; 3]),
            [(0.0, 0.25), (0.25, 50.25), (50.25, 100.25), (100.25, 200.0)]
        );
        // The borders down of one of the two rows are enough.
        let under = none.with_bottom(dotted);
        let lower = [none, none.with_end(single), none];
        assert_eq!(across([under; 3], lower), [(0.0, 100.25), (100.25, 200.0)]);
        // With none the dots go on.
        assert_eq!(across([under; 3], [none; 3]), [(0.0, 200.0)]);
    }

    #[test]
    fn a_table_s_dashed_borders_are_in_shares_of_their_width() {
        // No Word render shows them; dots down the page are as those across.
        let (document, style) = document(CompatMode::Word2013);
        let dots = LineStyle::Border(BorderDashes {
            dash: Pt(0.48),
            gap: Pt(0.48),
            phase: Pt(0.0),
        });
        for (kind, wanted) in [
            (BorderStyle::Dashed, LineStyle::Dashed),
            (BorderStyle::DashSmallGap, LineStyle::Dashed),
            (BorderStyle::DotDash, LineStyle::DotDash),
            (BorderStyle::Dotted, dots),
        ] {
            let table = Table::default()
                .with_grid([Pt(100.0)])
                .with_props(fixed_props())
                .with_rows([row(vec![
                    cell(vec![lines(style, 1, "A")]).with_borders(boxed(side(kind, 0.5))),
                ])]);
            let (_, bands) = laid(&document, &table, (400.0, &[]));
            let items = bands.iter().flat_map(|band| &band.items);
            let styles = items.filter_map(|item| match item {
                DisplayItem::Line(line) => Some(line.style),
                _ => None,
            });
            let styles: Vec<_> = styles.collect();
            assert!(styles.len() >= 4, "{kind:?}: {styles:?}");
            assert!(styles.iter().all(|style| *style == wanted), "{styles:?}");
        }
    }

    #[test]
    fn a_border_that_is_not_drawn_is_not_reported() {
        // The table in the headers of `business/contract-hhs-sow-usability-testing` and of
        // `business/report-hhs-usability-test-plan` and `-report` has borders with large gaps,
        // and its cell draws none of them (`nil`).
        let kind = BorderStyle::ThinThickLargeGap;
        let borders = framed(side(kind, 3.0), side(kind, 3.0));
        assert_eq!(border_entries(CellBorders::default(), borders).len(), 1);
        let bare = Vec::<String>::new();
        assert_eq!(border_entries(boxed(BorderSide::Nil), borders), bare);
        // Nor is one that a heavier border of the cell beside it is drawn over.
        let (document, style) = document(CompatMode::Word2013);
        let beside = |other: BorderSide| {
            let none = CellBorders::default();
            let one = |borders| cell(vec![lines(style, 1, "A")]).with_borders(borders);
            let table = Table::default()
                .with_grid([Pt(50.0); 2])
                .with_props(fixed_props())
                .with_rows([row(vec![
                    one(none.with_end(side(BorderStyle::Wave, 0.25))),
                    one(none.with_start(other)),
                ])]);
            let entries = reported(&document, &table, 400.0).into_iter();
            entries
                .filter(|message| message.contains("table borders"))
                .count()
        };
        assert_eq!(beside(side(BorderStyle::Single, 6.0)), 0);
        assert_eq!(beside(side(BorderStyle::Single, 0.5)), 1);
    }

    /// Where the cells of a table put their text from the table's first grid line, and how wide
    /// its columns are: two rows of two cells with `border` on every side and the margins
    /// `margins` at their start and end, each with a paragraph at the start that wraps, one at
    /// the end and a table as wide as the cell; the cells of the first column are one where
    /// `merged`.
    fn beside_borders(
        (mode, layout): (CompatMode, TableLayout),
        border: BorderSide,
        margins: (f64, f64),
        merged: bool,
    ) -> (Vec<(f64, f64, String)>, Vec<f64>) {
        let (document, style) = document(mode);
        let at_end = |text| -> Block {
            Paragraph::new(style)
                .with_props(
                    ParagraphProps::default()
                        .with_alignment(Alignment::End)
                        .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(20.0)))),
                )
                .with_inlines([Inline::text(text, style)])
                .into()
        };
        let one = |merge| {
            let inner = Table::default()
                .with_grid([Pt(20.0)])
                .with_props(TableProps::default().with_width(PreferredWidth::Percent(100.0)))
                .with_rows([row(vec![cell(vec![at_end("A")])])]);
            let blocks = vec![
                lines(style, 1, "A A A A A A A A"),
                at_end("A"),
                inner.into(),
                lines(style, 1, "A"),
            ];
            cell(blocks)
                .with_borders(boxed(border))
                .with_vertical_merge(merge)
        };
        let (first, rest) = if merged {
            (VerticalMerge::Restart, VerticalMerge::Continue)
        } else {
            (VerticalMerge::None, VerticalMerge::None)
        };
        let margins = CellMargins::default()
            .with_start(Pt(margins.0))
            .with_end(Pt(margins.1));
        let table = Table::default()
            .with_grid([Pt(60.0), Pt(80.0)])
            .with_props(
                TableProps::default()
                    .with_layout(layout)
                    .with_cell_margins(margins),
            )
            .with_rows([
                row(vec![one(first), one(VerticalMerge::None)]),
                row(vec![one(rest), one(VerticalMerge::None)]),
            ]);
        let (at, bands) = laid(&document, &table, (400.0, &[]));
        let round = |at: f64| (at * 1000.0).round() / 1000.0;
        let text = bands.iter().flat_map(glyphs);
        let text = text.map(|(x, y, text)| (round(x - at[0]), round(y), text));
        let columns = at.windows(2).map(|pair| round(pair[1] - pair[0]));
        (text.collect(), columns.collect())
    }

    #[test]
    fn the_text_of_a_cell_is_beside_its_borders() {
        // As if the cell had a margin as wide as the half of the border that lies in it, where
        // that is wider: its text at the start and at the end, the lines it is broken into, a
        // table in it and the width of a column fitted to it. In modes before Word 2013's a
        // border of one line leaves the text at the margin.
        let (old, new) = (CompatMode::Word2010, CompatMode::Word2013);
        for (kind, width, margin, wanted) in [
            // `E-table-indent-15` and `-14`, table C.
            (BorderStyle::Single, 0.5, 0.0, (0.0, 0.25)),
            (BorderStyle::Single, 0.5, 5.4, (5.4, 5.4)),
            (BorderStyle::Single, 12.0, 5.4, (5.4, 6.0)),
            (BorderStyle::Dashed, 3.0, 1.0, (1.0, 1.5)),
            // One line where Word draws several: as wide as that.
            (BorderStyle::ThinThickLargeGap, 3.0, 1.0, (1.0, 1.5)),
            (BorderStyle::Double, 6.0, 5.4, (9.0, 9.0)),
            (BorderStyle::Double, 3.0, 5.4, (5.4, 5.4)),
            (BorderStyle::Triple, 1.5, 2.9, (3.75, 3.75)),
            (BorderStyle::Triple, 3.0, 5.4, (7.5, 7.5)),
            (BorderStyle::ThinThickSmallGap, 6.0, 0.0, (3.75, 3.75)),
            (BorderStyle::ThickThinSmallGap, 6.0, 0.0, (3.75, 3.75)),
        ] {
            let border = side(kind, width);
            for (mode, wanted) in [(old, wanted.0), (new, wanted.1)] {
                for layout in [TableLayout::Fixed, TableLayout::Autofit] {
                    for merged in [false, true] {
                        let laid = |margin| {
                            beside_borders((mode, layout), border, (margin, margin), merged)
                        };
                        let own = laid(margin);
                        let case = format!("{kind:?} {width} {mode:?} {layout:?} {merged}");
                        assert_eq!(own, laid(wanted), "{case}");
                        // The first line starts there.
                        assert_eq!(own.0[0].0, wanted, "{case}");
                    }
                }
            }
        }
        // Each side by itself.
        let triple = side(BorderStyle::Triple, 3.0);
        for (margins, wanted) in [((5.4, 9.0), (7.5, 9.0)), ((9.0, 5.4), (9.0, 7.5))] {
            let laid = |margins| beside_borders((new, TableLayout::Fixed), triple, margins, false);
            assert_eq!(laid(margins), laid(wanted));
        }
    }

    #[test]
    fn a_horizontal_rule_in_a_cell_is_between_its_borders() {
        use crate::ir::{
            AnchorHorizontalAlign as At, InlineObject, Insets, LineRoom, LineRoomWidth,
            ObjectContent, Shape, ShapeGeometry, Size,
        };
        // A rule in a cell of 120 pt, given for the room inside its margins, aligned `at` in it:
        // as wide as `share` of that room, or 200 pt wide without one, as from Word 2013 on.
        // Where the rule starts from the first grid line and how wide it is, the columns, and
        // whether the report says that an object is wider than its line.
        let red = Color::rgb(255, 0, 0);
        let laid_out = |(mode, layout): (CompatMode, TableLayout),
                        border: BorderSide,
                        margin: f64,
                        (at, share): (At, Option<f64>),
                        follows: bool| {
            let (document, style) = document(mode);
            let room = 120.0 - 2.0 * margin;
            let width = share.map_or(200.0, |share| room * share);
            let left = match at {
                At::Center => (room - width) / 2.0,
                At::Right => room - width,
                _ => 0.0,
            };
            let effects = Insets::default()
                .with_left(Pt(left))
                .with_right(Pt(room - width - left));
            let line_room = LineRoom::default()
                .with_alignment(at)
                .with_width(share.map_or(LineRoomWidth::Section, |_| LineRoomWidth::Room));
            let shape = Shape::new(ShapeGeometry::Rectangle).with_fill(Some(red));
            let rule =
                InlineObject::new(ObjectContent::Shape(shape), Size::new(Pt(width), Pt(2.0)))
                    .with_effect_extent(effects)
                    .with_line_room(follows.then_some(line_room));
            let rule = Paragraph::new(style).with_inlines([Inline::Object(rule)]);
            let margins = CellMargins::default()
                .with_start(Pt(margin))
                .with_end(Pt(margin));
            let table = Table::default()
                .with_grid([Pt(120.0); 2])
                .with_props(
                    TableProps::default()
                        .with_layout(layout)
                        .with_cell_margins(margins),
                )
                .with_rows([row(vec![
                    cell(vec![rule.into()]).with_borders(boxed(border)),
                    cell(vec![lines(style, 1, "A")]).with_borders(boxed(border)),
                ])]);
            let (at, bands) = laid(&document, &table, (400.0, &[]));
            let drawn = bands.iter().flat_map(|band| &band.items);
            let mut rules = drawn.filter_map(|item| match item {
                DisplayItem::Rect {
                    at, width, color, ..
                } if *color == red => Some((at.x.0, width.0)),
                _ => None,
            });
            let (x, width) = rules.next().expect("a rule");
            let round = |at: f64| (at * 1000.0).round() / 1000.0;
            let columns: Vec<f64> = at.windows(2).map(|pair| round(pair[1] - pair[0])).collect();
            let past = reported(&document, &table, 400.0)
                .iter()
                .any(|message| message.contains("an inline object is wider than its line"));
            ((round(x - at[0]), round(width)), columns, past)
        };
        let (old, new) = (CompatMode::Word2010, CompatMode::Word2013);
        let half = Some(0.5);
        for (mode, kind, border, margin, inner) in [
            (old, BorderStyle::Triple, 3.0, 5.4, 7.5),
            (new, BorderStyle::Triple, 3.0, 5.4, 7.5),
            (old, BorderStyle::Double, 6.0, 5.4, 9.0),
            (new, BorderStyle::Single, 0.5, 0.0, 0.25),
            // Borders inside the margins, and one the text of earlier modes starts under.
            (old, BorderStyle::Triple, 1.5, 5.4, 5.4),
            (new, BorderStyle::Single, 6.0, 5.4, 5.4),
            (old, BorderStyle::Single, 12.0, 5.4, 5.4),
        ] {
            let border = side(kind, border);
            let room = 120.0 - 2.0 * inner;
            for (at, share, start, width) in [
                (At::Left, Some(1.0), 0.0, room),
                (At::Center, Some(1.0), 0.0, room),
                (At::Left, half, 0.0, room / 2.0),
                (At::Center, half, room / 4.0, room / 2.0),
                (At::Right, half, room / 2.0, room / 2.0),
                // Out past the end, on both sides alike, and past the start.
                (At::Left, None, 0.0, 200.0),
                (At::Center, None, room / 2.0 - 100.0, 200.0),
                (At::Right, None, room - 200.0, 200.0),
            ] {
                let case = format!("{kind:?} {mode:?} {margin} {at:?} {share:?}");
                let laid =
                    |layout, margin| laid_out((mode, layout), border, margin, (at, share), true);
                let (found, columns, past) = laid(TableLayout::Fixed, margin);
                assert!((found.0 - inner - start).abs() < 0.002, "{case}: {found:?}");
                assert!((found.1 - width).abs() < 0.002, "{case}: {found:?}");
                assert_eq!((columns, past), (vec![120.0; 2], false), "{case}");
                // A column fitted to its content is as wide as with margins of that width.
                let fitted = laid(TableLayout::Autofit, margin);
                assert_eq!(fitted, laid(TableLayout::Autofit, inner), "{case}");
                assert_eq!((fitted.1[0], fitted.2), (120.0, false), "{case}");
            }
        }
        // Any other object as wide as the room inside the margins runs over the border.
        let triple = side(BorderStyle::Triple, 3.0);
        let fixed = (old, TableLayout::Fixed);
        let other = laid_out(fixed, triple, 5.4, (At::Left, Some(1.0)), false);
        assert_eq!((other.0, other.2), ((7.5, 109.2), true));
        // Borders that leave no room at all, which reach 75 pt into the cell: the rule is as
        // wide and where in its line as beside borders inside the margins, and reported.
        let wide = side(BorderStyle::Triple, 30.0);
        for (at, share, start, width) in [
            (At::Left, Some(1.0), 0.0, 109.2),
            (At::Right, half, 54.6, 54.6),
            (At::Right, None, 109.2 - 200.0, 200.0),
        ] {
            let (found, _, past) = laid_out(fixed, wide, 5.4, (at, share), true);
            assert!((found.0 - 75.0 - start).abs() < 0.002, "{at:?} {found:?}");
            assert!((found.1 - width).abs() < 0.002, "{at:?} {found:?}");
            assert!(past, "{at:?} {share:?}");
            // A column fitted to its content has the borders' room, and none for the rule.
            let fitted = (old, TableLayout::Autofit);
            let (_, columns, _) = laid_out(fitted, wide, 5.4, (at, share), true);
            assert_eq!(columns[0], 150.0, "{at:?} {share:?}");
        }
    }

    /// A horizontal rule of `color`, given for a line with `room`: aligned `at` in it, `width`
    /// wide, which follows `follows`.
    pub(super) fn rule_in(
        style: RunStyleId,
        room: f64,
        (at, follows, width): (
            crate::ir::AnchorHorizontalAlign,
            crate::ir::LineRoomWidth,
            f64,
        ),
        color: Color,
    ) -> Block {
        use crate::ir::{
            AnchorHorizontalAlign as At, InlineObject, Insets, LineRoom, ObjectContent, Shape,
            ShapeGeometry, Size,
        };
        let left = match at {
            At::Center => (room - width) / 2.0,
            At::Right => room - width,
            _ => 0.0,
        };
        let shape = Shape::new(ShapeGeometry::Rectangle).with_fill(Some(color));
        let object = InlineObject::new(ObjectContent::Shape(shape), Size::new(Pt(width), Pt(2.0)))
            .with_effect_extent(
                Insets::default()
                    .with_left(Pt(left))
                    .with_right(Pt(room - width - left)),
            )
            .with_line_room(Some(
                LineRoom::default().with_alignment(at).with_width(follows),
            ));
        Paragraph::new(style)
            .with_inlines([Inline::Object(object)])
            .into()
    }

    /// Where the rectangle of `color` starts in `table`, laid out 400 pt wide, from its first
    /// grid line, and how wide it is; its columns; and whether the report says that an object is
    /// wider than its line.
    pub(super) fn rule_of(
        document: &Document,
        table: &Table,
        color: Color,
    ) -> ((f64, f64), Vec<f64>, bool) {
        let (at, bands) = laid(document, table, (400.0, &[]));
        let mut rules = bands
            .iter()
            .flat_map(|band| &band.items)
            .filter_map(|item| match item {
                DisplayItem::Rect {
                    at,
                    width,
                    color: it,
                    ..
                } if *it == color => Some((at.x.0, width.0)),
                _ => None,
            });
        let (x, width) = rules.next().expect("a rule");
        let columns = at.windows(2).map(|pair| pair[1] - pair[0]).collect();
        let past = reported(document, table, 400.0)
            .iter()
            .any(|message| message.contains("an inline object is wider than its line"));
        ((x - at[0], width), columns, past)
    }

    #[test]
    fn a_horizontal_rule_keeps_to_columns_narrower_than_the_grid_says() {
        use crate::ir::AnchorHorizontalAlign::{Center, Left, Right};
        use crate::ir::LineRoomWidth::{Own, Room, Section};
        // A hypothesis: no page of Word shows a rule in such a column (#1009). A table fitted to
        // its content, a rule in the first cell, whose columns the grid gives 200 pt, and a word
        // of 420 pt in the second: each gets its share of the 400 pt there are, the first about
        // 130. The rule is given for the 189.2 pt inside the margins of 5.4 pt of 200 pt, of
        // which triple borders of 3 pt, 7.5 pt deep, take another 4.2 pt.
        let blue = Color::rgb(0, 0, 255);
        let margins = CellMargins::default().with_start(Pt(5.4)).with_end(Pt(5.4));
        for (mode, border, inner, span) in [
            (CompatMode::Word2010, BorderSide::Inherit, 5.4, 1),
            (CompatMode::Word2013, BorderSide::Inherit, 5.4, 2),
            (CompatMode::Word2010, side(BorderStyle::Triple, 3.0), 7.5, 2),
            (CompatMode::Word2013, side(BorderStyle::Triple, 3.0), 7.5, 1),
        ] {
            let (document, style) = document(mode);
            let columns = usize::from(span);
            let laid_out = |rule: (_, _, f64), word: usize, preferred: f64| {
                let word = Paragraph::new(style)
                    .with_inlines([Inline::text("A".repeat(word), style)])
                    .into();
                let mut grid = vec![Pt(200.0 / f64::from(span)); columns];
                grid.push(Pt(200.0));
                let table = Table::default()
                    .with_grid(grid)
                    .with_props(
                        TableProps::default()
                            .with_layout(TableLayout::Autofit)
                            .with_cell_margins(margins),
                    )
                    .with_rows([row(vec![
                        cell(vec![rule_in(style, 189.2, rule, blue)])
                            .with_grid_span(span)
                            .with_width(PreferredWidth::Points(Pt(preferred)))
                            .with_borders(boxed(border)),
                        cell(vec![word]),
                    ])]);
                let (found, widths, past) = rule_of(&document, &table, blue);
                (found, widths[..columns].iter().sum::<f64>(), past)
            };
            let given = 200.0 - 2.0 * inner;
            let room = laid_out((Left, Room, 189.2), 70, 200.0).1 - 2.0 * inner;
            assert!((105.0..120.0).contains(&room), "{mode:?} {inner} {room}");
            let in_room = |width: f64| [0.0, (room - width) / 2.0, room - width];
            for (follows, width, starts, wanted, past) in [
                // As wide as the line, and a share of it that the line does not hold.
                (Room, 189.2, [0.0; 3], room, false),
                (Room, 0.7 * 189.2, [0.0; 3], room, false),
                // Narrower: it stays where it ends inside the line, else it is aligned in it.
                (Room, 0.3 * 189.2, in_room(0.3 * given), 0.3 * given, false),
                (
                    Room,
                    0.1 * 189.2,
                    [0.0, 0.45 * given, room - 0.1 * given],
                    0.1 * given,
                    false,
                ),
                // A width of its own does not change; more than the line has is reported.
                (
                    Own,
                    20.0,
                    [0.0, (given - 20.0) / 2.0, room - 20.0],
                    20.0,
                    false,
                ),
                (Own, 60.0, in_room(60.0), 60.0, false),
                (Own, 150.0, in_room(150.0), 150.0, true),
                (Own, 188.0, in_room(188.0), 188.0, true),
                // Nor does the width of the section's text, which goes past any cell.
                (Section, 400.0, in_room(400.0), 400.0, false),
            ] {
                for (at, start) in [Left, Center, Right].into_iter().zip(starts) {
                    let case = format!("{mode:?} {inner} {at:?} {follows:?} {width}");
                    let (found, columns, reported) = laid_out((at, follows, width), 70, 200.0);
                    // The columns do not depend on the rule.
                    assert!(
                        (columns - 2.0 * inner - room).abs() < 0.002,
                        "{case}: {columns}"
                    );
                    assert!((found.0 - inner - start).abs() < 0.002, "{case}: {found:?}");
                    assert!((found.1 - wanted).abs() < 0.002, "{case}: {found:?}");
                    assert_eq!(reported, past, "{case}");
                    // In columns wider than the grid it is as in those of the grid.
                    let [grid, wider] =
                        [200.0, 300.0].map(|wide| laid_out((at, follows, width), 1, wide));
                    assert!((grid.1 - 200.0).abs() < 0.002, "{case}: {}", grid.1);
                    assert!((wider.1 - 300.0).abs() < 0.002, "{case}: {}", wider.1);
                    // There 188 pt fit beside triple borders too, 185 pt apart in the grid.
                    assert_eq!((wider.0, wider.2), (grid.0, false), "{case}");
                    assert_eq!(grid.2, follows == Own && width > given, "{case}");
                    let share = if follows == Room { given / 189.2 } else { 1.0 };
                    let wide = width * share;
                    assert!((wider.0.1 - wide).abs() < 0.002, "{case}: {:?}", wider.0);
                }
            }
            // A width of its own against columns a little wider than the grid's: what counts is
            // the line they leave, not the room the rule is given for.
            for (column, width) in [(202.0, 186.0), (210.0, 196.0), (210.0, 194.0)] {
                let (_, columns, past) = laid_out((Left, Own, width), 1, column);
                assert!((columns - column).abs() < 0.002, "{column}: {columns}");
                let narrow = inner > 5.4 && width > column - 2.0 * inner;
                assert_eq!(past, narrow, "{mode:?} {inner} {column} {width}");
            }
        }
    }

    #[test]
    fn a_horizontal_rule_in_a_nested_table_is_between_the_borders_of_its_cell() {
        use crate::ir::AnchorHorizontalAlign::{Center, Left, Right};
        use crate::ir::LineRoomWidth::{Room, Section};
        // Review of #1046: a cell of 200 pt whose borders reach further into it than its margins,
        // and in it a table of one column fitted to its content, whose grid is as wide as the
        // room inside those margins, or a table in a table so. Each nested table takes the room
        // the borders leave, and the rule in the innermost that of its cell, without an entry.
        let blue = Color::rgb(0, 0, 255);
        let margins = CellMargins::default().with_start(Pt(5.4)).with_end(Pt(5.4));
        for mode in [
            CompatMode::Word2007,
            CompatMode::Word2010,
            CompatMode::Word2013,
        ] {
            for (outer, inner) in [
                (side(BorderStyle::Double, 6.0), 9.0),
                (side(BorderStyle::Triple, 3.0), 7.5),
            ] {
                for depth in [1, 2] {
                    for at in [Left, Center, Right] {
                        for follows in [Room, Section] {
                            let (document, style) = document(mode);
                            let grid = |depth: usize| 200.0 - 12.0 * depth as f64;
                            let room = grid(depth) - 10.8;
                            let width = if follows == Room { room } else { 400.0 };
                            let mut content =
                                vec![rule_in(style, room, (at, follows, width), blue)];
                            for depth in (1..=depth).rev() {
                                let line = boxed(side(BorderStyle::Single, 0.5));
                                let props = TableProps::default()
                                    .with_layout(TableLayout::Autofit)
                                    .with_cell_margins(margins);
                                let table = Table::default()
                                    .with_grid([Pt(grid(depth))])
                                    .with_props(props)
                                    .with_rows([row(vec![cell(content).with_borders(line)])]);
                                content = vec![table.into(), Paragraph::new(style).into()];
                            }
                            let table = Table::default()
                                .with_grid([Pt(200.0)])
                                .with_props(fixed_props().with_cell_margins(margins))
                                .with_rows([row(vec![cell(content).with_borders(boxed(outer))])]);
                            let (found, _, past) = rule_of(&document, &table, blue);
                            let case = format!("{mode:?} {inner} {depth} {at:?} {follows:?}");
                            // Half a border of 0.5 pt and a margin on each side of each table.
                            let start = inner + 5.65 * depth as f64;
                            let left = 200.0 - 2.0 * start;
                            let (from, width) = match (follows, at) {
                                (Room, _) => (0.0, left),
                                (_, Center) => ((left - 400.0) / 2.0, 400.0),
                                (_, Right) => (left - 400.0, 400.0),
                                _ => (0.0, 400.0),
                            };
                            assert!((found.0 - start - from).abs() < 0.002, "{case}: {found:?}");
                            assert!((found.1 - width).abs() < 0.002, "{case}: {found:?}");
                            assert!(!past, "{case}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_text_of_a_cell_is_beside_the_border_of_each_of_its_sides() {
        // A border at the end of a cell that differs from the one at its start: each side of
        // the text is beside its own, where `A` is 6 pt wide.
        let thin = side(BorderStyle::Single, 0.5);
        let wide = side(BorderStyle::Triple, 3.0);
        for mode in [CompatMode::Word2010, CompatMode::Word2013] {
            for (start, end, wanted) in [(wide, thin, (7.5, 5.4)), (thin, wide, (5.4, 7.5))] {
                let (document, style) = document(mode);
                let at_end = Paragraph::new(style)
                    .with_props(ParagraphProps::default().with_alignment(Alignment::End))
                    .with_inlines([Inline::text("A", style)]);
                let borders = CellBorders::default().with_start(start).with_end(end);
                let one = cell(vec![lines(style, 1, "A"), at_end.into()]).with_borders(borders);
                let margins = CellMargins::default().with_start(Pt(5.4)).with_end(Pt(5.4));
                let table = Table::default()
                    .with_grid([Pt(60.0)])
                    .with_props(fixed_props().with_cell_margins(margins))
                    .with_rows([row(vec![one])]);
                let (at, bands) = laid(&document, &table, (400.0, &[]));
                let text: Vec<f64> = bands.iter().flat_map(glyphs).map(|run| run.0).collect();
                let [first, last] = text[..] else {
                    panic!("{text:?}");
                };
                let found = (first - at[0], at[1] - last - 6.0);
                assert!((found.0 - wanted.0).abs() < 1e-9, "{mode:?} {found:?}");
                assert!((found.1 - wanted.1).abs() < 1e-9, "{mode:?} {found:?}");
            }
        }
    }

    #[test]
    fn a_merged_cell_s_text_is_beside_the_widest_border_of_its_rows() {
        let (document, style) = document(CompatMode::Word2013);
        let none = CellBorders::default();
        let (thin, wide) = (
            side(BorderStyle::Single, 0.5),
            side(BorderStyle::Triple, 3.0),
        );
        // Three rows, the first two of the first column one cell: a triple border beside the
        // second or the third, and one between the columns.
        for (rows, text) in [([thin, wide, thin], 7.5), ([thin, thin, wide], 5.4)] {
            let merges = [
                VerticalMerge::Restart,
                VerticalMerge::Continue,
                VerticalMerge::None,
            ];
            let rows = rows.iter().zip(merges).map(|(border, merge)| {
                let one = cell(vec![lines(style, 1, "A")])
                    .with_borders(none.with_start(*border))
                    .with_vertical_merge(merge);
                row(vec![one, cell(vec![lines(style, 1, "N")])])
            });
            let margins = CellMargins::default().with_start(Pt(5.4)).with_end(Pt(5.4));
            let table = Table::default()
                .with_grid([Pt(60.0); 2])
                .with_props(fixed_props().with_cell_margins(margins))
                .with_rows(rows.collect::<Vec<_>>());
            let (at, bands) = laid(&document, &table, (400.0, &[]));
            let first = bands.iter().flat_map(glyphs).next().expect("text");
            assert!((first.0 - at[0] - text).abs() < 1e-9, "{first:?} {at:?}");
        }
    }

    #[test]
    fn borders_of_three_lines_close_the_ends_of_other_borders() {
        // Hypotheses, as in the test above.
        let none = CellBorders::default();
        let own = (BorderSide::None, BorderSide::None);
        let triple = |squares: f64| side(BorderStyle::Triple, squares * SQUARE);
        let single = |squares: f64| side(BorderStyle::Single, squares * SQUARE);
        // The lines across reach the outer edges of the single borders they end at.
        let wide = none
            .with_top(triple(1.0))
            .with_start(single(4.0))
            .with_end(single(4.0));
        assert_eq!(
            small_boxes(own, &[&[wide]], false),
            [
                "#############",
                "",
                "#############",
                "",
                "#############",
                "####.....####",
                "####.....####",
                "####.....####",
                "####.....####",
                "####.....####",
            ]
        );
        // The line in the middle of a border down ends in that of the border across, though a
        // single border goes on below it.
        let above = none.with_bottom(triple(1.0));
        let rows: [&[_]; 2] = [
            &[above.with_end(triple(1.0)), above],
            &[none.with_end(single(1.0)), none],
        ];
        assert_eq!(
            small_boxes(own, &rows, false),
            [
                "......#.#.#",
                "......#.#.#",
                "......#.#.#",
                "......#.#.#",
                "......#.#.#",
                "......#.#.#",
                "......#.#.#",
                "......#.#.#",
                "......#.#.#",
                "......#.#.#",
                "#######.#.########",
                "........#",
                "##################",
                "",
                "##################",
                "........#",
                "........#",
                "........#",
                "........#",
                "........#",
            ]
        );
        // Of two borders across of unlike widths it ends at the far edge of the wider one's
        // line in the middle.
        let unlike = [
            none.with_bottom(triple(1.0)).with_end(triple(1.0)),
            none.with_bottom(triple(3.0)),
        ];
        assert_eq!(
            small_boxes(own, &[&unlike], false),
            [
                "......#.#.#",
                "......#.#.#",
                "......#.#.#",
                "......#.#.#",
                "......#.#.#",
                "......#.#.#",
                "......#.#.#",
                "......#.#.#",
                "......#.#.#",
                "......#.#.#",
                "......#.#.########",
                "......#.#.########",
                "......#.#.########",
                "......#.#",
                "......#.#",
                "#######.#",
                "........##########",
                "##################",
                "........##########",
                "#########",
                "........#",
                "........#",
                "........##########",
                ".........#########",
                ".........#########",
            ]
        );
    }

    #[test]
    fn a_double_box_beside_single_borders_is_closed() {
        let single = (boxed(side(BorderStyle::Single, 1.0)), 1);
        let double = (boxed(side(BorderStyle::Double, 1.0)), 1);
        // A heading row in double boxes above a row of single ones.
        assert_eq!(
            boxes(&[&[double, double], &[single, single]], false),
            [
                "###############",
                "#.............#",
                "#.#####.#####.#",
                "#.#...#.#...#.#",
                "#.#...#.#...#.#",
                "#.#####.#####.#",
                "#.............#",
                "###############",
                ".#.....#.....#",
                ".#.....#.....#",
                ".#############",
            ]
        );
        // One cell in a double box among single ones: the borders of one line end at it.
        let row: &[_] = &[single; 3];
        assert_eq!(
            boxes(&[row, &[single, double, single], row], false),
            [
                "###################",
                "#.....#.....#.....#",
                "#.....#.....#.....#",
                "#.....#.....#.....#",
                "#.....#.....#.....#",
                "#....#########....#",
                "######.......######",
                "#....#.#####.#....#",
                "#....#.#...#.#....#",
                "#....#.#...#.#....#",
                "#....#.#####.#....#",
                "######.......######",
                "#....#########....#",
                "#.....#.....#.....#",
                "#.....#.....#.....#",
                "###################",
            ]
        );
    }

    /// The styles of borders whose lines are known, but for dashes.
    const LINES: [BorderStyle; 6] = [
        BorderStyle::Single,
        BorderStyle::Double,
        BorderStyle::Triple,
        BorderStyle::ThinThickSmallGap,
        BorderStyle::ThickThinSmallGap,
        BorderStyle::ThinThickThinSmallGap,
    ];

    #[test]
    fn a_cell_with_borders_all_round_is_closed_whatever_borders_meet_there() {
        cells_are_closed(&[BorderStyle::Single, BorderStyle::Double], 2.0);
        cells_are_closed(&LINES, 4.0);
    }

    /// Checks tables of three rows of three columns whose cells have a border on every side,
    /// of one of `styles`, 1, 2 or 4 pt wide, the first two columns of some rows one cell, and
    /// the third of some two rows: nothing leads from the middle of a cell out of it but over
    /// its borders, looked at in squares of which a point holds `scale`. In every other table
    /// some cells have no borders of their own, or only two, and are not looked at. In half of
    /// the tables the cells are shaded: no border down is under the shading of a row after it.
    fn cells_are_closed(styles: &[BorderStyle], scale: f64) {
        let widest = styles.iter().map(|&style| {
            let border = Border::default().with_style(style).with_width(Pt(4.0));
            across(&border)
        });
        let widest = widest.fold(0.0, f64::max);
        let (document, style) = document(CompatMode::Word2013);
        let mut seed = 0x2545_F491_4F6C_DD1D_u64;
        let mut pick = |count: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % count
        };
        let grey = Shading::default().with_fill(ColorValue::Rgb(Color::rgb(9, 9, 9)));
        for case in 0..300 {
            let shading = (case % 4 > 1).then_some(grey);
            let mut middles = Vec::new();
            let mut rows = Vec::new();
            // The borders of the cell that goes down over the first two rows, if one does.
            let down = pick(3) == 0;
            let mut tall = None;
            for row_index in 0..3 {
                let spans: &[(u16, usize)] = if pick(3) == 0 {
                    &[(2, 0), (1, 2)]
                } else {
                    &[(1, 0), (1, 1), (1, 2)]
                };
                let mut cells = Vec::new();
                for &(span, column) in spans {
                    let mut one = || {
                        let style = styles[pick(styles.len() as u64) as usize];
                        side(style, [1.0, 2.0, 4.0][pick(3) as usize])
                    };
                    let mut borders = CellBorders::default()
                        .with_top(one())
                        .with_start(one())
                        .with_bottom(one())
                        .with_end(one());
                    let mut one = cell(vec![lines(style, 1, "A")])
                        .with_grid_span(span)
                        .with_shading(shading);
                    if down && column == 2 && row_index < 2 {
                        one = one.with_vertical_merge(if row_index == 0 {
                            VerticalMerge::Restart
                        } else {
                            VerticalMerge::Continue
                        });
                        if row_index == 0 {
                            middles.push((0, column, 1, 2));
                        }
                        cells.push(one.with_borders(*tall.get_or_insert(borders)));
                        continue;
                    }
                    let none = CellBorders::default();
                    match if case % 2 == 1 { pick(6) } else { 5 } {
                        0 => borders = none,
                        1 => {
                            borders = none.with_top(borders.top()).with_bottom(borders.bottom());
                        }
                        2 => borders = none.with_start(borders.start()).with_end(borders.end()),
                        _ => middles.push((row_index, column, usize::from(span), 1)),
                    }
                    cells.push(one.with_borders(borders));
                }
                rows.push(row(cells).with_height(RowHeight::Exact(Pt(30.0))));
            }
            let table = Table::default()
                .with_grid([Pt(30.0); 3])
                .with_props(fixed_props())
                .with_rows(rows);
            let (columns, bands) = laid(&document, &table, (400.0, &[]));
            if shading.is_some() {
                let mut down: Vec<[f64; 4]> = Vec::new();
                let mut top = 0.0;
                for band in &bands {
                    let mut own = Vec::new();
                    for item in &band.items {
                        match item {
                            DisplayItem::Line(line) if line.from.x == line.to.x => {
                                let (x, half) = (line.from.x.0, line.width.0 / 2.0);
                                let ends = (top + line.from.y.0, top + line.to.y.0);
                                own.push([x - half, ends.0, x + half, ends.1]);
                            }
                            DisplayItem::Rect {
                                at, width, height, ..
                            } => {
                                let (x, y) = (at.x.0, top + at.y.0);
                                let covered = down.iter().find(|[left, from, right, to]| {
                                    right.min(x + width.0) - left.max(x) > EPSILON
                                        && to.min(y + height.0) - from.max(y) > EPSILON
                                });
                                assert_eq!(covered, None, "table {case}: {item:?} from {top}");
                            }
                            _ => {}
                        }
                    }
                    down.append(&mut own);
                    top += band.height.0;
                }
                continue;
            }
            let squares = squares(&bands.iter().collect::<Vec<_>>(), scale);
            let free = |x: usize, y: usize| {
                squares
                    .get(y)
                    .and_then(|row| row.get(x))
                    .is_none_or(|&mark| mark != '#')
            };
            for &(row, column, span, count) in &middles {
                // The middle of the cell's first column in its first row, each 30 pt high with
                // the line above it.
                let above = 30.0 * row as f64;
                let start = (
                    ((columns[column] + 15.0) * scale) as usize,
                    ((above + 21.0) * scale) as usize,
                );
                assert!(free(start.0, start.1), "{case} {row} {column}");
                // Its own box, with the borders around it.
                let beyond = widest / 2.0 + 1.0;
                let sides = (columns[column] - beyond, columns[column + span] + beyond);
                let ends = (above - beyond, above + 30.0 * count as f64 + widest + 1.0);
                let within = |at: usize, (from, to): (f64, f64)| {
                    at > 0 && (from * scale..to * scale).contains(&(at as f64))
                };
                let mut seen = HashSet::from([start]);
                let mut next = vec![start];
                let mut open = false;
                while let Some((x, y)) = next.pop() {
                    if !within(x, sides) || !within(y, ends) {
                        open = true;
                        continue;
                    }
                    for at in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] {
                        if free(at.0, at.1) && seen.insert(at) {
                            next.push(at);
                        }
                    }
                }
                let shown = || {
                    let mark = |x, y, mark| if seen.contains(&(x, y)) { '+' } else { mark };
                    let lines = squares.iter().enumerate().step_by(2).map(|(y, row)| {
                        let row = row.iter().enumerate().step_by(2);
                        row.map(|(x, &at)| mark(x, y, at)).collect::<String>()
                    });
                    lines.collect::<Vec<_>>().join("\n")
                };
                assert!(
                    !open,
                    "table {case}, row {row}, column {column}:\n{}",
                    shown()
                );
            }
        }
    }

    #[test]
    fn borders_at_a_page_s_edge_are_those_of_a_table_that_ends_there() {
        page_edges_are_closed(&[BorderStyle::Double]);
        page_edges_are_closed(&LINES[1..]);
    }

    /// Checks tables of three rows of three cells with random borders, those of several lines
    /// of one of `several`. What closes the first row where a page ends under it, and what
    /// stands above the second at the top of a page, does not depend on the borders down of the
    /// row on the other page; and a row of two lines cut after the first is drawn as one of one
    /// line is that the page ends under.
    fn page_edges_are_closed(several: &[BorderStyle]) {
        let (document, style) = document(CompatMode::Word2013);
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut pick = |count: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % count
        };
        let mut one = || match pick(5) {
            0 => BorderSide::None,
            1 | 2 => side(BorderStyle::Single, 1.0 + pick(2) as f64),
            _ => {
                let style = match several {
                    [style] => *style,
                    _ => several[pick(several.len() as u64) as usize],
                };
                side(style, 1.0 + pick(2) as f64)
            }
        };
        let bare = |borders: CellBorders| {
            borders
                .with_start(BorderSide::None)
                .with_end(BorderSide::None)
        };
        // In order, the pieces of a stroke down that meet joined.
        let sorted = |mut lines: Vec<(f64, f64, f64, f64, f64)>| {
            lines.sort_by(|a, b| a.partial_cmp(b).expect("numbers"));
            let mut joined: Vec<(f64, f64, f64, f64, f64)> = Vec::new();
            for line in lines {
                let meets = |last: &&mut (f64, f64, f64, f64, f64)| {
                    line.0 == line.2
                        && (last.0, last.2, last.4) == (line.0, line.2, line.4)
                        && line.1 <= last.3
                };
                match joined.iter_mut().find(meets) {
                    Some(last) => last.3 = last.3.max(line.3),
                    None => joined.push(line),
                }
            }
            joined
        };
        let tables: Vec<[Table; 4]> = (0..60)
            .map(|_| {
                let borders: Vec<Vec<CellBorders>> = (0..3)
                    .map(|_| {
                        let one = |_| {
                            CellBorders::default()
                                .with_top(one())
                                .with_start(one())
                                .with_bottom(one())
                                .with_end(one())
                        };
                        (0..3).map(one).collect()
                    })
                    .collect();
                // The table with `count` lines in its first row, and without the borders down of
                // row `without`.
                let table = |count: usize, without: Option<usize>| {
                    let rows = borders.iter().enumerate().map(|(index, cells)| {
                        let count = if index == 0 { count } else { 1 };
                        let cells = cells.iter().map(|&borders| {
                            let borders = if without == Some(index) {
                                bare(borders)
                            } else {
                                borders
                            };
                            cell(vec![lines(style, count, "A")]).with_borders(borders)
                        });
                        row(cells.collect())
                    });
                    Table::default()
                        .with_grid([Pt(30.0); 3])
                        .with_props(fixed_props())
                        .with_rows(rows.collect::<Vec<_>>())
                };
                [
                    table(1, None),
                    table(1, Some(1)),
                    table(1, Some(0)),
                    table(2, None),
                ]
            })
            .collect();
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let mut leaders = LeaderBudget::default();
        let mut measured = Measured::new();
        let mut context = Context {
            document: &document,
            fonts: &mut fonts,
            shaper: &mut shaper,
            leaders: &mut leaders,
            values: None,
            measured: &mut measured,
        };
        for (case, tables) in tables.iter().enumerate() {
            let [whole, bare_below, bare_above, tall] = tables.each_ref().map(|table| {
                Prepared::new(table, &[], Pt(400.0), &Location::default(), &mut context)
            });
            let closing = drawn_lines(&whole.closing(0, context.fonts));
            assert_eq!(
                closing,
                drawn_lines(&bare_below.closing(0, context.fonts)),
                "closing {case}"
            );
            let tops = [&whole, &bare_above].map(|prepared| {
                let mut laid = prepared.lay_out(1, &mut context);
                let all = (None, &mut usize::MAX.clone());
                let piece = prepared.piece(&mut laid, all, (true, false), &mut context);
                // From the table's start edge, which the first row's borders move.
                let mut drawn = piece.expect("a piece").drawn;
                shift(&mut drawn.items, -prepared.lines[0], 0.0);
                drawn_lines(&drawn)
            });
            assert_eq!(tops[0], tops[1], "top {case}");
            // The row of one line and the line that closes it.
            let first = whole.band(0, &mut context);
            let mut expected = drawn_lines(&first);
            let down = first.height.0;
            let moved = closing.iter().map(|line| {
                let mut line = *line;
                line.1 += down;
                line.3 += down;
                line
            });
            expected.extend(moved);
            let mut laid = tall.lay_out(0, &mut context);
            let room = down + whole.closing(0, context.fonts).height.0 + 1.0;
            let piece = tall
                .piece(
                    &mut laid,
                    (Some(room), &mut usize::MAX.clone()),
                    (true, true),
                    &mut context,
                )
                .expect("a piece");
            assert!(!piece.done, "{case}");
            assert_eq!(
                sorted(drawn_lines(&piece.drawn)),
                sorted(expected),
                "cut {case}"
            );
        }
    }

    #[test]
    fn a_double_border_takes_no_notice_of_one_across_farther_on() {
        // Between the first two of three columns a double border down the first row; below
        // it only the third column has a border across. Both strokes end with the row, as
        // they do without that border.
        let double = side(BorderStyle::Double, 1.0);
        let none = CellBorders::default();
        let (document, style) = document(CompatMode::Word2013);
        let make = |borders| cell(vec![lines(style, 1, "A")]).with_borders(borders);
        let ends = |third: CellBorders| {
            let rows = [
                vec![make(none.with_end(double)), make(none), make(third)],
                vec![make(none), make(none), make(none)],
            ];
            let rows = rows.map(|cells| row(cells).with_height(RowHeight::Exact(Pt(20.0))));
            let table = Table::default()
                .with_grid([Pt(30.0); 3])
                .with_props(fixed_props())
                .with_rows(rows);
            let (_, bands) = laid(&document, &table, (400.0, &[]));
            let lines = drawn_lines(&bands[0]).into_iter();
            let down = lines.filter(|line| line.0 == line.2);
            down.map(|line| line.3).collect::<Vec<_>>()
        };
        assert_eq!(ends(none), [20.0, 20.0]);
        assert_eq!(ends(none.with_bottom(double)), [20.0, 20.0]);
    }

    #[test]
    fn a_step_joins_double_borders_whose_strokes_are_apart() {
        // A double border of 1 pt that goes on as one of 4 pt, 12 pt with its gap, between
        // rows and between columns: on each side their strokes, 1 and 4 pt from the middle,
        // are joined once, by a line as wide as the narrower.
        let (document, style) = document(CompatMode::Word2013);
        let make = |borders| cell(vec![lines(style, 1, "A")]).with_borders(borders);
        let none = CellBorders::default();
        let double = |width| side(BorderStyle::Double, width);
        let steps = |rows: [Vec<Cell>; 2]| {
            let rows = rows.map(|cells| row(cells).with_height(RowHeight::Exact(Pt(40.0))));
            let table = Table::default()
                .with_grid([Pt(50.0); 2])
                .with_props(fixed_props())
                .with_rows(rows);
            let (columns, bands) = laid(&document, &table, (400.0, &[]));
            let mut top = 0.0;
            let mut steps = Vec::new();
            for band in &bands {
                for (x, y, to_x, to_y, width) in drawn_lines(band) {
                    if (to_x - x) + (to_y - y) < 5.0 {
                        steps.push((
                            x - columns[1],
                            top + y,
                            to_x - columns[1],
                            top + to_y,
                            width,
                        ));
                    }
                }
                top += band.height.0;
            }
            steps
        };
        let across = [
            vec![
                make(none.with_bottom(double(1.0))),
                make(none.with_bottom(double(4.0))),
            ],
            vec![make(none), make(none)],
        ];
        // In the room of the line, 40 to 52.
        assert_eq!(
            steps(across),
            [(0.0, 47.0, 0.0, 50.0, 1.0), (0.0, 42.0, 0.0, 45.0, 1.0)]
        );
        let down = [
            vec![make(none.with_end(double(1.0))), make(none)],
            vec![make(none.with_end(double(4.0))), make(none)],
        ];
        assert_eq!(
            steps(down),
            [(-4.0, 40.0, -1.0, 40.0, 1.0), (1.0, 40.0, 4.0, 40.0, 1.0)]
        );
    }

    #[test]
    fn a_border_that_ends_at_one_thinner_than_its_line_squares_the_corner() {
        // Below a boxed cell of the first row the line has the room of the border beside it,
        // 6 pt: the box ends at its own border of 2 pt, in the middle of that room.
        let (document, style) = document(CompatMode::Word2013);
        let make = |borders| cell(vec![lines(style, 1, "A")]).with_borders(borders);
        let none = CellBorders::default();
        let top = none.with_top(side(BorderStyle::Single, 6.0));
        let rows = [
            vec![make(boxed(side(BorderStyle::Single, 2.0))), make(none)],
            vec![make(none), make(top)],
        ];
        let rows = rows.map(|cells| row(cells).with_height(RowHeight::Exact(Pt(20.0))));
        let table = Table::default()
            .with_grid([Pt(50.0); 2])
            .with_props(fixed_props())
            .with_rows(rows);
        let (columns, bands) = laid(&document, &table, (400.0, &[]));
        // The row ends at 20, and the one below it draws the ends in its line.
        assert_eq!(
            lines_down(&bands[0]),
            [(columns[0], 0.0, 20.0), (columns[1], 0.0, 20.0)]
        );
        assert_eq!(
            lines_down(&bands[1]),
            [(columns[0], 0.0, 4.0), (columns[1], 0.0, 6.0)]
        );
    }

    #[test]
    fn a_single_border_ends_at_the_thinner_of_two_double_borders() {
        // Between two columns with double borders of 1 and 4 pt above them, and between two
        // rows with the same at their ends: the border between ends where the thinner has
        // its near stroke, half a point from the middle, and so meets both.
        let (document, style) = document(CompatMode::Word2013);
        let make = |borders| cell(vec![lines(style, 1, "A")]).with_borders(borders);
        let none = CellBorders::default();
        let double = |width| side(BorderStyle::Double, width);
        let single = side(BorderStyle::Single, 1.0);
        let rows = [
            vec![
                make(none.with_top(double(1.0)).with_end(single)),
                make(
                    none.with_top(double(4.0))
                        .with_end(double(1.0))
                        .with_bottom(single),
                ),
            ],
            vec![make(none), make(none.with_end(double(4.0)))],
        ];
        let rows = rows.map(|cells| row(cells).with_height(RowHeight::Exact(Pt(40.0))));
        let table = Table::default()
            .with_grid([Pt(50.0); 2])
            .with_props(fixed_props())
            .with_rows(rows);
        let (columns, bands) = laid(&document, &table, (400.0, &[]));
        // The line above the table is 12 pt high.
        assert!(
            drawn_lines(&bands[0]).contains(&(columns[1], 6.5, columns[1], 40.0, 1.0)),
            "{:?}",
            drawn_lines(&bands[0])
        );
        assert!(
            drawn_lines(&bands[1]).contains(&(columns[1], 0.5, columns[2] - 0.5, 0.5, 1.0)),
            "{:?}",
            drawn_lines(&bands[1])
        );
    }

    #[test]
    fn a_stroke_meets_the_single_border_of_its_cell_where_the_double_one_changes_its_width() {
        // Between two columns a double border of 1 pt goes on below as one of 4 pt; the line
        // between the rows, 3 pt high, is single on the left, where the left stroke ends at
        // its lower edge, and double on the right, where the right stroke ends at the near
        // one.
        let (document, style) = document(CompatMode::Word2013);
        let make = |borders| cell(vec![lines(style, 1, "A")]).with_borders(borders);
        let none = CellBorders::default();
        let double = |width| side(BorderStyle::Double, width);
        let single = side(BorderStyle::Single, 1.0);
        let rows = [
            vec![
                make(none.with_end(double(1.0)).with_bottom(single)),
                make(none.with_bottom(double(1.0))),
            ],
            vec![make(none.with_end(double(4.0))), make(none)],
        ];
        let rows = rows.map(|cells| row(cells).with_height(RowHeight::Exact(Pt(40.0))));
        let table = Table::default()
            .with_grid([Pt(50.0); 2])
            .with_props(fixed_props())
            .with_rows(rows);
        let (columns, bands) = laid(&document, &table, (400.0, &[]));
        // The row ends at 40, and the one below it draws the ends in its line.
        let x = columns[1];
        assert_eq!(
            lines_down(&bands[0]),
            [(x - 1.0, 0.0, 40.0), (x + 1.0, 0.0, 40.0)]
        );
        assert_eq!(
            lines_down(&bands[1])[..2],
            [(x - 1.0, 0.0, 2.0), (x + 1.0, 0.0, 1.0)]
        );
    }

    #[test]
    fn the_shading_of_a_cell_leaves_only_the_gaps_of_its_own_double_borders_white() {
        let none = CellBorders::default();
        let double = side(BorderStyle::Double, 1.0);
        // Only one of the columns of the cell below has a double border above it: the
        // shading of the other goes on up to the row above.
        let below = |double: BorderSide| none.with_bottom(double);
        let wide: &[_] = &[(none, 2)];
        assert_eq!(
            boxes(&[&[(below(double), 1), (none, 1)], wide], true),
            [
                "::::::::::::",
                "::::::::::::",
                "::::::::::::",
                "::::::::::::",
                "::::::::::::",
                "######::::::",
                "......::::::",
                "::::::::::::",
                "::::::::::::",
                "::::::::::::",
            ]
        );
        assert_eq!(
            boxes(&[&[(none, 1), (below(double), 1)], wide], true),
            [
                "::::::::::::",
                "::::::::::::",
                "::::::::::::",
                "::::::::::::",
                "::::::::::::",
                "::::::######",
                "::::::",
                "::::::::::::",
                "::::::::::::",
                "::::::::::::",
            ]
        );
        // A border thinner than the thickest of its line has the shading above it.
        let thick = side(BorderStyle::Single, 5.0);
        let picture = boxes(&[&[(below(double), 1), (below(thick), 1)], wide], true);
        let column = |at: usize| -> String {
            let marks = picture.iter().filter_map(|row| row.chars().nth(at));
            marks.collect()
        };
        assert_eq!(column(3), "::::::#.::");
        assert_eq!(column(9), ":::::#####");
        // At its sides the shading starts at the near stroke of a double border, beside each
        // row by itself: a cell of two rows with one at its end in the first row only, and
        // one with one at its start in the second.
        let (document, style) = document(CompatMode::Word2013);
        let fill = Shading::default().with_fill(ColorValue::Rgb(Color::rgb(9, 9, 9)));
        let shaded = |merge, borders: CellBorders| {
            cell(vec![lines(style, 1, "A")])
                .with_vertical_merge(merge)
                .with_borders(borders)
                .with_shading(Some(fill))
        };
        let double = side(BorderStyle::Double, 2.0);
        let rows = [
            vec![
                shaded(VerticalMerge::Restart, none),
                shaded(VerticalMerge::None, none.with_start(double)),
                shaded(VerticalMerge::Restart, none),
            ],
            vec![
                shaded(VerticalMerge::Continue, none),
                shaded(VerticalMerge::None, none.with_end(double)),
                shaded(VerticalMerge::Continue, none),
            ],
        ];
        let rows = rows.map(|cells| row(cells).with_height(RowHeight::Exact(Pt(5.0))));
        let table = Table::default()
            .with_grid([Pt(20.0); 3])
            .with_props(fixed_props())
            .with_rows(rows);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        let mut top = 0.0;
        let mut filled = Vec::new();
        for band in &bands {
            filled.extend(band.items.iter().filter_map(|item| match item {
                DisplayItem::Rect {
                    at, width, height, ..
                } => Some((at.x.0, at.x.0 + width.0, top + at.y.0, height.0)),
                _ => None,
            }));
            top += band.height.0;
        }
        assert_eq!(
            filled,
            [
                (0.0, 19.0, 0.0, 5.0),
                (0.0, 20.0, 5.0, 5.0),
                (21.0, 40.0, 0.0, 5.0),
                (40.0, 60.0, 0.0, 5.0),
                (41.0, 60.0, 5.0, 5.0),
                (20.0, 39.0, 5.0, 5.0),
            ]
        );
    }

    /// What the pieces `drawn` show, one below the other, in squares of a point: `#` where
    /// a border is, `:` where shading is, whichever is drawn last, and `.` elsewhere.
    fn picture(drawn: &[&Drawn]) -> Vec<String> {
        squares(drawn, 1.0)
            .into_iter()
            .map(String::from_iter)
            .collect()
    }

    /// What `drawn` draws one below the other, in squares of which a point holds `scale`:
    /// `#` where a border is, `:` a shading, `.` nothing.
    pub(super) fn squares(drawn: &[&Drawn], scale: f64) -> Vec<Vec<char>> {
        let mut squares: Vec<Vec<char>> = Vec::new();
        let mut top = 0.0;
        for piece in drawn {
            for item in &piece.items {
                let (mark, x, y) = match item {
                    DisplayItem::Line(line) => {
                        let half = line.width.0 / 2.0;
                        let (across, down) = if line.from.y == line.to.y {
                            (0.0, half)
                        } else {
                            (half, 0.0)
                        };
                        let x = (line.from.x.0 - across, line.to.x.0 + across);
                        ('#', x, (line.from.y.0 - down, line.to.y.0 + down))
                    }
                    DisplayItem::Rect {
                        at, width, height, ..
                    } => {
                        let (x, y) = (at.x.0, at.y.0);
                        (':', (x, x + width.0), (y, y + height.0))
                    }
                    _ => continue,
                };
                // A square is what holds its middle.
                let squares_of = |(from, to): (f64, f64)| {
                    let square = |at: f64| (at * scale - 0.5).ceil().max(0.0) as usize;
                    square(from)..square(to)
                };
                for y in squares_of((top + y.0, top + y.1)) {
                    if squares.len() <= y {
                        squares.resize(y + 1, Vec::new());
                    }
                    for x in squares_of(x) {
                        if squares[y].len() <= x {
                            squares[y].resize(x + 1, '.');
                        }
                        squares[y][x] = mark;
                    }
                }
            }
            top += piece.height.0;
        }
        squares
    }

    /// The lines down that `drawn` draws: where, from and to.
    fn lines_down(drawn: &Drawn) -> Vec<(f64, f64, f64)> {
        drawn_lines(drawn)
            .into_iter()
            .filter(|line| line.0 == line.2)
            .map(|line| (line.0, line.1, line.3))
            .collect()
    }

    /// The lines `drawn` draws: from, to and width.
    pub(super) fn drawn_lines(drawn: &Drawn) -> Vec<(f64, f64, f64, f64, f64)> {
        drawn
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Line(line) => Some((
                    line.from.x.0,
                    line.from.y.0,
                    line.to.x.0,
                    line.to.y.0,
                    line.width.0,
                )),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn cells_take_the_table_s_edges_outside_and_its_inside_lines_between_them() {
        // Each of the table's six borders has a width of its own.
        let (document, style) = document(CompatMode::Word2010);
        let line = |width| BorderSide::Line(Border::default().with_width(Pt(width)));
        let borders = TableBorders::default()
            .with_top(line(1.0))
            .with_bottom(line(2.0))
            .with_start(line(3.0))
            .with_end(line(4.0))
            .with_inside_horizontal(line(0.5))
            .with_inside_vertical(line(0.75));
        let two = || {
            row(vec![
                cell(vec![lines(style, 1, "A")]),
                cell(vec![lines(style, 1, "A")]),
            ])
        };
        let table = Table::default()
            .with_grid([Pt(100.0), Pt(100.0)])
            .with_props(TableProps::default().with_borders(borders))
            .with_rows(vec![two(), two()]);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        // Row 1: the top edge above it; the start edge, the inside line and the end edge
        // beside it.
        let widths = |band: usize| -> Vec<(bool, f64)> {
            drawn_lines(&bands[band])
                .into_iter()
                .map(|(x0, _, x1, _, width)| ((x0 - x1).abs() > 1e-9, width))
                .collect()
        };
        assert_eq!(
            widths(0),
            [(true, 1.0), (false, 3.0), (false, 0.75), (false, 4.0)]
        );
        // Row 2: the inside line above it and the bottom edge below it.
        assert_eq!(
            widths(1),
            [
                (true, 0.5),
                (true, 2.0),
                (false, 3.0),
                (false, 0.75),
                (false, 4.0)
            ]
        );
    }

    #[test]
    fn no_line_is_drawn_inside_a_merged_cell() {
        let (document, style) = document(CompatMode::Word2010);
        let merged = |merge| cell(vec![lines(style, 1, "A")]).with_vertical_merge(merge);
        let table = Table::default()
            .with_grid([Pt(100.0), Pt(100.0)])
            .with_props(TableProps::default().with_borders(borders(0.5)))
            .with_rows(vec![
                row(vec![
                    merged(VerticalMerge::Restart),
                    cell(vec![lines(style, 1, "A")]),
                ]),
                row(vec![
                    merged(VerticalMerge::Continue),
                    cell(vec![lines(style, 1, "A")]),
                ]),
            ]);
        let (grid, bands) = laid(&document, &table, (400.0, &[]));
        assert_eq!(bands.len(), 1);
        // The line between the rows runs along the second column only.
        let between: Vec<(f64, f64)> = drawn_lines(&bands[0])
            .into_iter()
            .filter(|(_, y0, _, y1, _)| (y0 - y1).abs() < 1e-9 && *y0 > 1.0 && *y0 < 40.0)
            .map(|(x0, _, x1, _, _)| (x0, x1))
            .collect();
        assert_eq!(between, [(grid[1], grid[2])]);
    }

    #[test]
    fn a_row_of_merged_cells_only_is_as_tall_as_the_first_line_of_the_merges_starting_in_it() {
        // generated/invoice-ru: the second row holds the rest of a merge from the first
        // row and the start of a merge over the next. Word gives it a line of that
        // merge's text, and the next row only its own line.
        let (document, style) = document(CompatMode::Word2013);
        let merged = |merge, text| cell(vec![lines(style, 1, text)]).with_vertical_merge(merge);
        let table = Table::default()
            .with_grid([Pt(100.0), Pt(100.0)])
            .with_rows(vec![
                row(vec![
                    merged(VerticalMerge::Restart, "A"),
                    cell(vec![lines(style, 1, "B")]),
                ]),
                row(vec![
                    merged(VerticalMerge::Continue, ""),
                    merged(VerticalMerge::Restart, "C"),
                ]),
                row(vec![
                    cell(vec![lines(style, 1, "D")]),
                    merged(VerticalMerge::Continue, ""),
                ]),
            ]);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        // One band of three rows of 20 pt, the third row's text under the second's.
        let heights: Vec<f64> = bands.iter().map(|band| band.height.0).collect();
        assert_eq!(heights, [60.0]);
        let y = |text: &str| {
            glyphs(&bands[0])
                .into_iter()
                .find(|(_, _, drawn)| drawn == text)
                .map(|(_, y, _)| y)
        };
        let (Some(second), Some(third)) = (y("C"), y("D")) else {
            panic!("{:?}", glyphs(&bands[0]));
        };
        assert_eq!(third - second, 20.0);
        // A merge of two lines over such a row and a row of two lines of its own: the
        // row takes the merge's first line, and its second line fits beside the next
        // row's.
        let two = |merge| cell(vec![lines(style, 2, "C")]).with_vertical_merge(merge);
        let table = Table::default()
            .with_grid([Pt(100.0), Pt(100.0)])
            .with_rows(vec![
                row(vec![
                    merged(VerticalMerge::Restart, "A"),
                    cell(vec![lines(style, 1, "B")]),
                ]),
                row(vec![
                    merged(VerticalMerge::Continue, ""),
                    two(VerticalMerge::Restart),
                ]),
                row(vec![
                    cell(vec![lines(style, 2, "D")]),
                    two(VerticalMerge::Continue),
                ]),
            ]);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        let heights: Vec<f64> = bands.iter().map(|band| band.height.0).collect();
        assert_eq!(heights, [80.0]);
        // With margins of 5 pt above and below the merge, the row takes them with its
        // first line.
        let margins = CellMargins::default()
            .with_top(Pt(5.0))
            .with_bottom(Pt(5.0));
        let spaced = |merge| two(merge).with_margins(Some(margins));
        let table = Table::default()
            .with_grid([Pt(100.0), Pt(100.0)])
            .with_rows(vec![
                row(vec![
                    merged(VerticalMerge::Restart, "A"),
                    cell(vec![lines(style, 1, "B")]),
                ]),
                row(vec![
                    merged(VerticalMerge::Continue, ""),
                    spaced(VerticalMerge::Restart),
                ]),
                row(vec![
                    cell(vec![lines(style, 2, "D")]),
                    spaced(VerticalMerge::Continue),
                ]),
            ]);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        let heights: Vec<f64> = bands.iter().map(|band| band.height.0).collect();
        // The cell going on the merge in the third row has the margins as its own, and
        // its top margin moves that row's own text down as any cell's top margin moves
        // its row's (a hypothesis for such a cell until a Word render: in Word's
        // `E-table-vmerge-heights.docx` only the merge's first cell has margins): rows of
        // 20, 30 and 45 pt.
        assert_eq!(heights, [95.0]);
    }

    #[test]
    fn a_merge_s_bottom_margin_counts_in_its_first_row_but_not_at_its_end() {
        // `E-table-vmerge-heights.docx`, case 07: a merge of four lines with margins of
        // 5 pt above and below starts in a row of only merged cells, which takes its first
        // line with both margins (30 pt); the next row has a line of its own (20 pt).
        // The merge needs its top margin and its lines, 85 pt, so the last row grows by
        // 35 pt, not by the 40 pt that its bottom margin would add, and its last line is
        // drawn whole, reaching down over that margin.
        let (document, style) = document(CompatMode::Word2013);
        let merged = |merge, text| cell(vec![lines(style, 1, text)]).with_vertical_merge(merge);
        let margins = CellMargins::default()
            .with_top(Pt(5.0))
            .with_bottom(Pt(5.0));
        let spaced = |merge| {
            cell(vec![lines(style, 4, "C")])
                .with_vertical_merge(merge)
                .with_margins(Some(margins))
        };
        let table = Table::default()
            .with_grid([Pt(100.0), Pt(100.0)])
            .with_rows(vec![
                row(vec![
                    merged(VerticalMerge::Restart, "A"),
                    cell(vec![lines(style, 1, "B")]),
                ]),
                row(vec![
                    merged(VerticalMerge::Continue, ""),
                    spaced(VerticalMerge::Restart),
                ]),
                row(vec![
                    cell(vec![lines(style, 1, "D")]),
                    spaced(VerticalMerge::Continue),
                ]),
            ]);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        let heights: Vec<f64> = bands.iter().map(|band| band.height.0).collect();
        assert_eq!(heights, [105.0]);
        let clipped = bands[0]
            .items
            .iter()
            .any(|item| matches!(item, DisplayItem::PushClip { .. }));
        assert!(!clipped, "{:?}", bands[0].items);
        assert_eq!(
            glyphs(&bands[0])
                .iter()
                .filter(|(_, _, text)| text == "C")
                .count(),
            4
        );
        let notes = reported(&document, &table, 400.0);
        assert!(
            !notes.iter().any(|note| note.contains("cut off")),
            "{notes:?}"
        );
    }

    #[test]
    fn space_before_a_merge_moves_its_text_down_but_does_not_make_its_first_row_taller() {
        // `E-table-vmerge-heights.docx`, case 08: a merge of two lines whose paragraph has
        // 6 pt of space before it starts in a row of only merged cells. Word gives that
        // row the merge's first line, 20 pt, without the space; the merge's text starts
        // 6 pt down, and the 46 pt it needs make the next row, of one line of its own,
        // 6 pt taller.
        let (document, style) = document(CompatMode::Word2013);
        let merged = |merge, text| cell(vec![lines(style, 1, text)]).with_vertical_merge(merge);
        let spaced = |merge| {
            let spacing = Spacing::default()
                .with_before(Pt(6.0))
                .with_line(LineSpacing::Exact(Pt(20.0)));
            let paragraph = Paragraph::new(style)
                .with_props(ParagraphProps::default().with_spacing(spacing))
                .with_inlines(vec![
                    Inline::text("C", style),
                    Inline::line_break(BreakClear::None, style),
                    Inline::text("C", style),
                ]);
            cell(vec![paragraph.into()]).with_vertical_merge(merge)
        };
        let table = Table::default()
            .with_grid([Pt(100.0), Pt(100.0)])
            .with_rows(vec![
                row(vec![
                    merged(VerticalMerge::Restart, "A"),
                    cell(vec![lines(style, 1, "B")]),
                ]),
                row(vec![
                    merged(VerticalMerge::Continue, ""),
                    spaced(VerticalMerge::Restart),
                ]),
                row(vec![
                    cell(vec![lines(style, 1, "D")]),
                    spaced(VerticalMerge::Continue),
                ]),
            ]);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        let heights: Vec<f64> = bands.iter().map(|band| band.height.0).collect();
        assert_eq!(heights, [66.0]);
        let ys = |text: &str| -> Vec<f64> {
            glyphs(&bands[0])
                .into_iter()
                .filter(|(_, _, drawn)| drawn == text)
                .map(|(_, y, _)| y)
                .collect()
        };
        let (b, c, d) = (ys("B"), ys("C"), ys("D"));
        assert_eq!(
            (b.len(), c.len(), d.len()),
            (1, 2, 1),
            "{:?}",
            glyphs(&bands[0])
        );
        // The third row starts 20 pt under the second, whose merge starts 6 pt down.
        assert!((d[0] - b[0] - 40.0).abs() < 1e-9, "{b:?} {d:?}");
        assert!((c[0] - b[0] - 26.0).abs() < 1e-9, "{b:?} {c:?}");
    }

    #[test]
    fn a_row_of_only_cells_going_on_merges_from_above_is_a_line_high() {
        // `E-table-vmerge-heights.docx`, case 10: the first row starts two merges of one
        // line, and the second holds only their rest, cells of an empty paragraph whose
        // line is 20 pt. Word gives the second row that line, so the third row starts
        // 40 pt under the first.
        let (document, style) = document(CompatMode::Word2013);
        let merged = |merge, text| cell(vec![lines(style, 1, text)]).with_vertical_merge(merge);
        let empty = || {
            let spacing = Spacing::default().with_line(LineSpacing::Exact(Pt(20.0)));
            let paragraph =
                Paragraph::new(style).with_props(ParagraphProps::default().with_spacing(spacing));
            cell(vec![paragraph.into()]).with_vertical_merge(VerticalMerge::Continue)
        };
        let table = Table::default()
            .with_grid([Pt(100.0), Pt(100.0)])
            .with_rows(vec![
                row(vec![
                    merged(VerticalMerge::Restart, "A"),
                    merged(VerticalMerge::Restart, "B"),
                ]),
                row(vec![empty(), empty()]),
                row(vec![
                    cell(vec![lines(style, 1, "D")]),
                    cell(vec![lines(style, 1, "E")]),
                ]),
            ]);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        let heights: Vec<f64> = bands.iter().map(|band| band.height.0).collect();
        assert_eq!(heights, [40.0, 20.0]);
        // The cells going on the merges draw nothing of their own.
        assert_eq!(glyphs(&bands[0]).len(), 2);
        // Two rows of only such cells are a line high each.
        let table = Table::default()
            .with_grid([Pt(100.0), Pt(100.0)])
            .with_rows(vec![
                row(vec![
                    merged(VerticalMerge::Restart, "A"),
                    merged(VerticalMerge::Restart, "B"),
                ]),
                row(vec![empty(), empty()]),
                row(vec![empty(), empty()]),
            ]);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        let heights: Vec<f64> = bands.iter().map(|band| band.height.0).collect();
        assert_eq!(heights, [60.0]);
        // With borders of 1 pt, the row of only such cells keeps the room of its top
        // border, which is not drawn: the two rows are each a border and a line high, as
        // in Word's render of case 10. The second band has its border above and the
        // table's below.
        let bordered = Table::default()
            .with_grid([Pt(100.0), Pt(100.0)])
            .with_props(TableProps::default().with_borders(borders(1.0)))
            .with_rows(vec![
                row(vec![
                    merged(VerticalMerge::Restart, "A"),
                    merged(VerticalMerge::Restart, "B"),
                ]),
                row(vec![empty(), empty()]),
                row(vec![
                    cell(vec![lines(style, 1, "D")]),
                    cell(vec![lines(style, 1, "E")]),
                ]),
            ]);
        let (grid, bands) = laid(&document, &bordered, (400.0, &[]));
        let heights: Vec<f64> = bands.iter().map(|band| band.height.0).collect();
        assert_eq!(heights, [42.0, 22.0]);
        // No line is drawn across the merges between the first two rows.
        let across: Vec<f64> = drawn_lines(&bands[0])
            .into_iter()
            .filter(|(x0, y0, x1, y1, _)| (y0 - y1).abs() < 1e-9 && (x1 - x0).abs() > 1e-9)
            .map(|(_, y0, _, _, _)| y0)
            .collect();
        assert!(across.iter().all(|y| *y < 1.0), "{across:?} {grid:?}");
    }

    #[test]
    fn a_row_s_margins_are_looked_up_a_few_times_for_each_of_its_cells() {
        // The largest top margin of a row is that of all its cells: it is found once for
        // the row, not again for each cell, or a row of 80,000 cells takes minutes.
        let (document, style) = document(CompatMode::Word2013);
        let lookups = |cells: usize| {
            let table =
                Table::default().with_rows(vec![row(vec![
                    cell(vec![Paragraph::new(style).into()]);
                    cells
                ])]);
            MARGIN_LOOKUPS.with(|lookups| lookups.set(0));
            laid(&document, &table, (400.0, &[]));
            MARGIN_LOOKUPS.with(std::cell::Cell::get)
        };
        let (few, many) = (lookups(50), lookups(500));
        assert!(few >= 50 && many <= 11 * few, "{few} {many}");
    }

    #[test]
    fn a_border_inside_a_merge_takes_no_room_beside_a_cell_of_the_row() {
        // The first column is a merge over three rows whose cells each have a box of 4 pt,
        // the second has a cell of 20 pt in each row and no borders: the rows follow each
        // other 20 pt apart, and only the merge's top and bottom borders take room.
        let (document, style) = document(CompatMode::Word2013);
        let line = BorderSide::Line(Border::default().with_width(Pt(4.0)));
        let boxed = |merge| {
            cell(vec![lines(style, 1, "A")])
                .with_vertical_merge(merge)
                .with_borders(
                    CellBorders::default()
                        .with_top(line)
                        .with_start(line)
                        .with_bottom(line)
                        .with_end(line),
                )
        };
        let own = |text| cell(vec![lines(style, 1, text)]);
        let table = Table::default()
            .with_grid([Pt(100.0), Pt(100.0)])
            .with_rows(vec![
                row(vec![boxed(VerticalMerge::Restart), own("B")]),
                row(vec![boxed(VerticalMerge::Continue), own("C")]),
                row(vec![boxed(VerticalMerge::Continue), own("D")]),
            ]);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        let heights: Vec<f64> = bands.iter().map(|band| band.height.0).collect();
        assert_eq!(heights, [68.0]);
        let y = |text: &str| {
            glyphs(&bands[0])
                .into_iter()
                .find(|(_, _, drawn)| drawn == text)
                .map(|(_, y, _)| y)
                .expect("the text")
        };
        assert_eq!((y("C") - y("B"), y("D") - y("C")), (20.0, 20.0));
        // Nor beside the first cell of another merge.
        let merged = |merge| own("C").with_vertical_merge(merge);
        let table = Table::default()
            .with_grid([Pt(100.0), Pt(100.0)])
            .with_rows(vec![
                row(vec![boxed(VerticalMerge::Restart), own("B")]),
                row(vec![
                    boxed(VerticalMerge::Continue),
                    merged(VerticalMerge::Restart),
                ]),
                row(vec![own("D"), merged(VerticalMerge::Continue)]),
            ]);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        let baselines = glyphs(&bands[0]);
        let y = |text: &str| baselines.iter().find(|(_, _, drawn)| drawn == text);
        let (Some(b), Some(c)) = (y("B"), y("C")) else {
            panic!("{baselines:?}");
        };
        assert_eq!(c.1 - b.1, 20.0);
    }

    #[test]
    fn a_row_of_merged_cells_only_takes_their_first_line_without_the_space_around_it() {
        // The second row has no cell of its own: it goes on a merge from the first row and
        // starts one, "C", or goes on another. Each of its cells counts with its first
        // line and its margins, the cells going on a merge with those of their own
        // paragraph, and none with the space before or after its paragraph, whether that
        // is one line or two (hypotheses but for the space before).
        let (document, style) = document(CompatMode::Word2013);
        let paragraph = |count: usize, height: f64, around: f64| {
            let mut inlines = Vec::new();
            for line in 0..count {
                if line > 0 {
                    inlines.push(Inline::line_break(BreakClear::None, style));
                }
                inlines.push(Inline::text("C", style));
            }
            let spacing = Spacing::default()
                .with_before(Pt(around))
                .with_after(Pt(around))
                .with_line(LineSpacing::Exact(Pt(height)));
            Paragraph::new(style)
                .with_props(ParagraphProps::default().with_spacing(spacing))
                .with_inlines(inlines)
        };
        let merged =
            |merge, paragraph: Paragraph| cell(vec![paragraph.into()]).with_vertical_merge(merge);
        let below = |second: Vec<Cell>| {
            let table = Table::default()
                .with_grid([Pt(100.0), Pt(100.0)])
                .with_rows(vec![
                    row(vec![
                        merged(VerticalMerge::Restart, paragraph(1, 20.0, 0.0)),
                        merged(VerticalMerge::Restart, paragraph(1, 20.0, 0.0)),
                    ]),
                    row(second),
                    row(vec![
                        cell(vec![lines(style, 5, "D")]),
                        merged(VerticalMerge::Continue, paragraph(0, 20.0, 0.0)),
                    ]),
                ]);
            let (_, bands) = laid(&document, &table, (400.0, &[]));
            let y = glyphs(&bands[0]).into_iter().chain(
                bands
                    .get(1)
                    .into_iter()
                    .flat_map(glyphs)
                    .map(|(x, y, text)| (x, y + bands[0].height.0, text)),
            );
            let y: Vec<_> = y.filter(|(_, _, text)| text == "D").collect();
            // The first baseline of the third row, less that of the first.
            y.first().expect("the third row").1 - glyphs(&bands[0])[0].1 - 20.0
        };
        let go_on = |height, around| merged(VerticalMerge::Continue, paragraph(0, height, around));
        let start = |count, height, around| {
            merged(VerticalMerge::Restart, paragraph(count, height, around))
        };
        assert_eq!(below(vec![go_on(20.0, 0.0), go_on(20.0, 0.0)]), 20.0);
        assert_eq!(below(vec![go_on(20.0, 8.0), go_on(20.0, 8.0)]), 20.0);
        assert_eq!(below(vec![go_on(20.0, 0.0), start(1, 20.0, 8.0)]), 20.0);
        assert_eq!(below(vec![go_on(20.0, 0.0), start(2, 20.0, 8.0)]), 20.0);
        // The taller line of the cell that goes on, and its bottom margin.
        assert_eq!(below(vec![go_on(30.0, 0.0), start(1, 20.0, 0.0)]), 30.0);
        let margins = CellMargins::default().with_bottom(Pt(7.0));
        assert_eq!(
            below(vec![
                go_on(20.0, 0.0).with_margins(Some(margins)),
                start(1, 20.0, 0.0),
            ]),
            27.0
        );
        // The row's largest top margin above that taller line, whichever cell has it.
        let margins = CellMargins::default().with_top(Pt(7.0));
        let spaced = |cell: Cell| cell.with_margins(Some(margins));
        let taller = vec![spaced(go_on(30.0, 0.0)), start(1, 20.0, 0.0)];
        assert_eq!(below(taller), 37.0);
        let taller = vec![go_on(30.0, 0.0), spaced(start(1, 20.0, 0.0))];
        assert_eq!(below(taller), 37.0);
        // A merge that starts with a table counts with the table's first row and the line
        // below it, whether the table ends there or goes on.
        for rows in [1, 2] {
            let nested = Table::default()
                .with_grid([Pt(50.0)])
                .with_props(fixed_props().with_borders(borders(2.0)))
                .with_rows(vec![row(vec![cell(vec![lines(style, 1, "C")])]); rows]);
            let nested = cell(vec![nested.into()]).with_vertical_merge(VerticalMerge::Restart);
            assert_eq!(below(vec![go_on(20.0, 0.0), nested]), 24.0, "{rows}");
        }
    }

    #[test]
    fn the_labels_of_a_row_of_merged_cells_only_are_passed_over() {
        // The second row's cells only go on merges, and are measured for the row's height:
        // their paragraphs take the labels "AA" and "AAA", which are not drawn, and the
        // third row's paragraph has its own.
        let (document, style) = document(CompatMode::Word2013);
        let label = |text: &str| {
            Some(Label {
                text: text.into(),
                style,
                suffix: Suffix::Nothing,
                alignment: LevelAlignment::Start,
            })
        };
        let merged = |merge| cell(vec![lines(style, 1, "B")]).with_vertical_merge(merge);
        let table = Table::default()
            .with_grid([Pt(100.0), Pt(100.0)])
            .with_rows(vec![
                row(vec![
                    merged(VerticalMerge::Restart),
                    merged(VerticalMerge::Restart),
                ]),
                row(vec![
                    merged(VerticalMerge::Continue),
                    merged(VerticalMerge::Continue),
                ]),
                row(vec![
                    merged(VerticalMerge::Continue),
                    cell(vec![lines(style, 1, "B")]),
                ]),
            ]);
        let labels = [
            None,
            None,
            label("AA"),
            label("AAA"),
            label("AAAA"),
            label("A"),
        ];
        let (_, bands) = laid(&document, &table, (400.0, &labels));
        let text: String = bands
            .iter()
            .flat_map(glyphs)
            .map(|(_, _, text)| text)
            .collect();
        assert_eq!(text, "BBAB");
    }

    #[test]
    fn rows_of_exact_height_keep_it_under_a_taller_merge_which_is_cut_off() {
        // `E-table-vmerge-heights.docx`, case 15: a merge of five lines over two rows of
        // exactly 30 pt, each with a line of its own beside it. Word keeps the rows at
        // their height and cuts the merge's text off at the bottom of the second.
        let (document, style) = document(CompatMode::Word2013);
        let merged = |merge, count| cell(vec![lines(style, count, "C")]).with_vertical_merge(merge);
        let table = |last: RowHeight| {
            Table::default()
                .with_grid([Pt(100.0), Pt(100.0)])
                .with_rows(vec![
                    row(vec![
                        merged(VerticalMerge::Restart, 5),
                        cell(vec![lines(style, 1, "D")]),
                    ])
                    .with_height(RowHeight::Exact(Pt(30.0))),
                    row(vec![
                        merged(VerticalMerge::Continue, 1),
                        cell(vec![lines(style, 1, "E")]),
                    ])
                    .with_height(last),
                ])
        };
        let cut = table(RowHeight::Exact(Pt(30.0)));
        let (_, bands) = laid(&document, &cut, (400.0, &[]));
        let heights: Vec<f64> = bands.iter().map(|band| band.height.0).collect();
        assert_eq!(heights, [60.0]);
        let clips = |band: &Drawn| -> Vec<(f64, f64)> {
            band.items
                .iter()
                .filter_map(|item| match item {
                    DisplayItem::PushClip { at, height, .. } => Some((at.y.0, height.0)),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(clips(&bands[0]), [(0.0, 60.0)]);
        let notes = reported(&document, &cut, 400.0);
        assert!(
            notes.iter().any(|note| note.contains("cut off")),
            "{notes:?}"
        );
        // A merge's bottom margin is no edge of its text, which reaches down to the border
        // below it where it is not cut (case 07), so it is cut there too: with a bottom
        // margin of 8 pt, which the first row adds to its height, at 68 pt, not at 60.
        let margins = CellMargins::default().with_bottom(Pt(8.0));
        let exact = RowHeight::Exact(Pt(30.0));
        let spaced = Table::default()
            .with_grid([Pt(100.0), Pt(100.0)])
            .with_rows(vec![
                row(vec![
                    merged(VerticalMerge::Restart, 5).with_margins(Some(margins)),
                    cell(vec![lines(style, 1, "D")]),
                ])
                .with_height(exact),
                row(vec![
                    merged(VerticalMerge::Continue, 1),
                    cell(vec![lines(style, 1, "E")]),
                ])
                .with_height(exact),
            ]);
        let (_, bands) = laid(&document, &spaced, (400.0, &[]));
        let heights: Vec<f64> = bands.iter().map(|band| band.height.0).collect();
        assert_eq!(heights, [68.0]);
        assert_eq!(clips(&bands[0]), [(0.0, 68.0)]);
        // Under a last row of no exact height the merge makes that row taller, as in
        // case 13, and nothing is cut off.
        let grown = table(RowHeight::Auto);
        let (_, bands) = laid(&document, &grown, (400.0, &[]));
        let heights: Vec<f64> = bands.iter().map(|band| band.height.0).collect();
        assert_eq!(heights, [100.0]);
        let clipped = bands[0]
            .items
            .iter()
            .any(|item| matches!(item, DisplayItem::PushClip { .. }));
        assert!(!clipped);
    }

    #[test]
    fn a_merged_cell_ties_its_rows_into_a_band_and_makes_the_last_taller() {
        let (document, style) = document(CompatMode::Word2013);
        let merged = |merge, count| cell(vec![lines(style, count, "A")]).with_vertical_merge(merge);
        let table = Table::default()
            .with_grid([Pt(100.0), Pt(100.0)])
            .with_rows(vec![
                row(vec![
                    merged(VerticalMerge::Restart, 3),
                    cell(vec![lines(style, 1, "A")]),
                ]),
                row(vec![
                    merged(VerticalMerge::Continue, 1),
                    cell(vec![lines(style, 1, "A")]),
                ]),
                row(vec![
                    cell(vec![lines(style, 1, "A")]),
                    cell(vec![lines(style, 1, "A")]),
                ]),
            ]);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        // Rows of 20 pt hold a merged cell of 60 pt: the second row is 40 pt.
        let heights: Vec<f64> = bands.iter().map(|band| band.height.0).collect();
        assert_eq!(heights, [60.0, 20.0]);
        // The continuing cell draws nothing: three lines of the merged cell and one of
        // each other cell of the band.
        assert_eq!(glyphs(&bands[0]).len(), 5);
        // A continuing cell with no cell above it of its columns is a cell of its own.
        let lone = Table::default()
            .with_grid([Pt(100.0)])
            .with_rows(vec![row(vec![merged(VerticalMerge::Continue, 1)])]);
        let (_, bands) = laid(&document, &lone, (400.0, &[]));
        assert_eq!(glyphs(&bands[0]).len(), 1);
    }

    #[test]
    fn rows_are_as_high_as_their_rule_says_and_cells_align_in_them() {
        let (document, style) = document(CompatMode::Word2013);
        let margins = CellMargins::default().with_bottom(Pt(3.0));
        let shading = Shading::default().with_fill(ColorValue::Rgb(Color::rgb(0, 0, 200)));
        let table = Table::default()
            .with_grid([Pt(100.0), Pt(100.0)])
            .with_props(fixed_props())
            .with_rows(vec![
                row(vec![
                    cell(vec![lines(style, 1, "A")])
                        .with_vertical_align(CellVerticalAlign::Center)
                        .with_shading(Some(shading)),
                    cell(vec![lines(style, 1, "A")]).with_vertical_align(CellVerticalAlign::Bottom),
                ])
                .with_height(RowHeight::AtLeast(Pt(60.0))),
                // Exact: the height and the row's largest bottom margin (MS-OI29500
                // 2.1.180 d), whatever the content.
                row(vec![
                    cell(vec![lines(style, 3, "A")]).with_margins(Some(margins)),
                ])
                .with_height(RowHeight::Exact(Pt(10.0))),
                row(vec![cell(vec![lines(style, 2, "A")])]),
            ]);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        let heights: Vec<f64> = bands.iter().map(|band| band.height.0).collect();
        assert_eq!(heights, [60.0, 13.0, 40.0]);
        let tops: Vec<f64> = glyphs(&bands[0]).iter().map(|(_, y, _)| *y).collect();
        // Centred 20 pt down, at the bottom 40 pt down: the baselines differ by as much.
        assert!((tops[1] - tops[0] - 20.0).abs() < 1e-9, "{tops:?}");
        let fill = bands[0].items.iter().find_map(|item| match item {
            DisplayItem::Rect {
                at, width, height, ..
            } => Some((at.x.0, at.y.0, width.0, height.0)),
            _ => None,
        });
        assert_eq!(fill, Some((0.0, 0.0, 100.0, 60.0)));
        // Word's render of `E-table-row-exact-height.docx`: an exact height runs from the
        // top of the row's top border to the top of the next row's.
        let bordered = Table::default()
            .with_grid([Pt(100.0)])
            .with_props(fixed_props().with_borders(borders(1.5)))
            .with_rows(vec![
                row(vec![cell(vec![lines(style, 1, "A")])]),
                row(vec![cell(vec![lines(style, 3, "A")])]).with_height(RowHeight::Exact(Pt(30.0))),
                row(vec![cell(vec![lines(style, 1, "A")])]),
            ]);
        let (_, bands) = laid(&document, &bordered, (400.0, &[]));
        let heights: Vec<f64> = bands.iter().map(|band| band.height.0).collect();
        assert_eq!(heights, [21.5, 30.0, 23.0]);
    }

    #[test]
    fn a_cell_s_top_margin_moves_the_text_of_every_cell_of_its_row_down() {
        let (document, style) = document(CompatMode::Word2013);
        let top = |points: f64| Some(CellMargins::default().with_top(Pt(points)));
        // Where the first line of each cell is drawn, by its text, from the table's top.
        let tops = |table: &Table| -> Vec<(String, f64)> {
            let (_, bands) = laid(&document, table, (400.0, &[]));
            let mut y = 0.0;
            let mut tops = Vec::new();
            for band in &bands {
                for (_, at, text) in glyphs(band) {
                    if !tops.iter().any(|(seen, _)| *seen == text) {
                        tops.push((text, y + at));
                    }
                }
                y += band.height.0;
            }
            tops
        };
        let text = |text: &str, y: f64| (text.to_owned(), y);
        // Word's render of `E-table-row-exact-margins.docx`, case 02: only the first cell of
        // a row of exact height has a top margin, of 10 pt, and the text of every cell of
        // the row starts 10 pt down with it. The row keeps its height.
        let exact = |margin| {
            Table::default()
                .with_grid([Pt(100.0), Pt(100.0), Pt(100.0)])
                .with_props(fixed_props())
                .with_rows(vec![
                    row(vec![
                        cell(vec![lines(style, 1, "A")]),
                        cell(vec![lines(style, 1, "A")]),
                        cell(vec![lines(style, 1, "A")]),
                    ]),
                    row(vec![
                        cell(vec![lines(style, 1, "B")]).with_margins(top(margin)),
                        cell(vec![lines(style, 1, "C")]),
                        cell(vec![lines(style, 1, "D")]),
                    ])
                    .with_height(RowHeight::Exact(Pt(40.0))),
                    row(vec![cell(vec![lines(style, 1, "E")])]),
                ])
        };
        let flush = tops(&exact(0.0));
        let line = flush
            .iter()
            .find(|(drawn, _)| drawn == "B")
            .map_or(f64::NAN, |(_, y)| *y);
        assert_eq!(
            tops(&exact(10.0)),
            [
                text("A", line - 20.0),
                text("B", line + 10.0),
                text("C", line + 10.0),
                text("D", line + 10.0),
                text("E", line + 40.0),
            ]
        );
        // In a row of no exact height a cell without the margin is moved down by it too,
        // and the row grows to hold its lines: 10 pt and three lines of 20 pt (that it
        // grows is a hypothesis until a Word render has such a cell taller than the one
        // with the margin).
        let grown = Table::default()
            .with_grid([Pt(100.0), Pt(100.0)])
            .with_props(fixed_props())
            .with_rows(vec![
                row(vec![
                    cell(vec![lines(style, 1, "B")]).with_margins(top(10.0)),
                    cell(vec![lines(style, 3, "C")]),
                ]),
                row(vec![cell(vec![lines(style, 1, "E")])]),
            ]);
        let first = line - 20.0;
        assert_eq!(
            tops(&grown),
            [
                text("B", first + 10.0),
                text("C", first + 10.0),
                text("E", first + 70.0),
            ]
        );
        // `E-table-vmerge-heights.docx`, case 07: the top margin of a merge starting in a
        // row of only merged cells moves down the merge of one line starting beside it,
        // and not the next row, whose cells have no margins of their own.
        let merged = |merge, text| cell(vec![lines(style, 1, text)]).with_vertical_merge(merge);
        let spaced = cell(vec![lines(style, 2, "C")])
            .with_vertical_merge(VerticalMerge::Restart)
            .with_margins(top(4.0));
        let table = Table::default()
            .with_grid([Pt(100.0), Pt(100.0), Pt(100.0)])
            .with_props(fixed_props())
            .with_rows(vec![
                row(vec![
                    merged(VerticalMerge::Restart, "A"),
                    cell(vec![lines(style, 1, "A")]),
                    cell(vec![lines(style, 1, "A")]),
                ]),
                row(vec![
                    merged(VerticalMerge::Continue, ""),
                    spaced,
                    merged(VerticalMerge::Restart, "M"),
                ]),
                row(vec![
                    cell(vec![lines(style, 1, "D")]),
                    merged(VerticalMerge::Continue, ""),
                    merged(VerticalMerge::Continue, ""),
                ]),
            ]);
        assert_eq!(
            tops(&table),
            [
                text("A", first),
                text("C", first + 24.0),
                text("M", first + 24.0),
                text("D", first + 44.0),
            ]
        );
    }

    #[test]
    fn a_row_s_least_height_leaves_room_for_its_cells_margins_and_its_border() {
        // Word's renders of business/form-gsa-dira-dias-template (page 2, Word 2013's mode):
        // a row of at least 36 pt with one line, margins of 5 pt above and below and a
        // border of 1 pt is 47 pt high; and of business/report-hhs-usability-test-report
        // (page 3, Word 2007's mode): one of at least 12.1 pt with a top margin of 2.15 pt
        // and a border of 0.5 pt, 14.75 pt.
        let margins = |top: f64, bottom: f64| {
            Some(
                CellMargins::default()
                    .with_top(Pt(top))
                    .with_bottom(Pt(bottom)),
            )
        };
        // Each cell: its lines, how high each is, and its margins.
        type Held = (usize, f64, Option<CellMargins>);
        let height = |mode: CompatMode, (least, border): (f64, f64), cells: &[Held]| {
            let (document, style) = document(mode);
            let cells: Vec<Cell> = cells
                .iter()
                .map(|&(count, high, margins)| {
                    let line = Paragraph::new(style)
                        .with_props(ParagraphProps::default().with_spacing(
                            Spacing::default().with_line(LineSpacing::Exact(Pt(high))),
                        ))
                        .with_inlines([Inline::text("A", style)]);
                    cell(vec![line.into(); count]).with_margins(margins)
                })
                .collect();
            // A row below, so that the band has its top border only.
            let below = row(cells.iter().map(|_| cell(Vec::new())).collect());
            let table = Table::default()
                .with_grid(vec![Pt(100.0); cells.len()])
                .with_props(fixed_props().with_borders(borders(border)))
                .with_rows(vec![
                    row(cells).with_height(RowHeight::AtLeast(Pt(least))),
                    below,
                ]);
            let (_, bands) = laid(&document, &table, (400.0, &[]));
            bands[0].height.0
        };
        let form = margins(5.0, 5.0);
        let cases = [
            // The form's row, and the report's, whose line is 11.5 pt high.
            (
                CompatMode::Word2013,
                (36.0, 1.0),
                vec![(1, 13.0, form)],
                47.0,
            ),
            (
                CompatMode::Word2007,
                (12.1, 0.5),
                vec![(1, 11.5, margins(2.15, 0.0))],
                14.75,
            ),
            // Text higher than the least height, both with the margins, and text that is
            // higher only with them.
            (
                CompatMode::Word2013,
                (36.0, 1.0),
                vec![(2, 20.0, form)],
                51.0,
            ),
            (
                CompatMode::Word2013,
                (45.0, 1.0),
                vec![(2, 20.0, form)],
                56.0,
            ),
            // Hypothesis: of cells with different margins, the largest on each side.
            (
                CompatMode::Word2013,
                (36.0, 1.0),
                vec![(1, 13.0, margins(10.0, 1.0)), (1, 13.0, margins(2.0, 4.0))],
                51.0,
            ),
        ];
        for (mode, rule, cells, expected) in cases {
            let height = height(mode, rule, &cells);
            assert!(
                (height - expected).abs() < 1e-9,
                "{mode:?}, {rule:?}: {height} for {expected}"
            );
        }
    }

    #[test]
    fn the_pieces_of_a_cut_row_fill_its_least_height_with_its_cells_margins() {
        // Hypothesis, as no Word render cuts a row that its least height makes taller: the
        // pieces of a row of at least 200 pt, with margins of 5 pt above and 3 pt below,
        // make 208 pt together, as the row does whole.
        let (document, style) = document(CompatMode::Word2013);
        let table = Table::default()
            .with_grid([Pt(100.0)])
            .with_props(fixed_props())
            .with_rows([row(vec![
                cell(vec![lines(style, 6, "A")]).with_margins(Some(
                    CellMargins::default()
                        .with_top(Pt(5.0))
                        .with_bottom(Pt(3.0)),
                )),
            ])
            .with_height(RowHeight::AtLeast(Pt(200.0)))]);
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let mut leaders = LeaderBudget::default();
        let mut measured = Measured::new();
        let mut context = Context {
            document: &document,
            fonts: &mut fonts,
            shaper: &mut shaper,
            leaders: &mut leaders,
            values: None,
            measured: &mut measured,
        };
        let prepared = Prepared::new(&table, &[], Pt(200.0), &Location::default(), &mut context);
        // The room of each piece in turn, and the heights: whole; three lines with the
        // margins, and what is left of 208 pt; and that as far as the page leaves room.
        let cases: [(&[Option<f64>], &[f64]); 3] = [
            (&[None], &[208.0]),
            (&[Some(70.0), Some(1000.0)], &[68.0, 140.0]),
            (&[Some(70.0), Some(100.0)], &[68.0, 100.0]),
        ];
        let mut budget = usize::MAX;
        for (rooms, expected) in cases {
            let mut laid = prepared.lay_out(0, &mut context);
            let mut heights = Vec::new();
            for &room in rooms {
                let flags = (false, true);
                let trial = prepared.trial(&laid, room, flags).expect("a trial").height;
                let piece = prepared
                    .piece(&mut laid, (room, &mut budget), flags, &mut context)
                    .expect("a piece");
                assert!((piece.drawn.height.0 - trial).abs() < 1e-9, "{trial}");
                heights.push(piece.drawn.height.0);
            }
            assert_eq!(heights, expected, "{rooms:?}");
        }
    }

    #[test]
    fn text_taller_than_its_row_of_exact_height_is_cut_off_and_pictures_are_not() {
        use crate::ir::{ImageData, ImageFormat, InlineObject, ObjectContent, Picture, Size};

        // Word's render of `E-table-row-exact-height.docx`: the text of a cell is cut off at
        // the bottom of its row, a picture is drawn whole, over what follows.
        let (mut document, style) = document(CompatMode::Word2013);
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let picture = Inline::Object(InlineObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(30.0), Pt(60.0)),
        ));
        let tall: Block = Paragraph::new(style).with_inlines([picture]).into();
        let table = |height: f64| {
            Table::default()
                .with_grid([Pt(100.0), Pt(100.0)])
                .with_props(fixed_props().with_borders(borders(1.5)))
                .with_rows(vec![
                    row(vec![
                        cell(vec![lines(style, 1, "A")]),
                        cell(vec![lines(style, 1, "B")]),
                    ]),
                    row(vec![
                        cell(vec![lines(style, 3, "C"), tall.clone()]),
                        cell(vec![lines(style, 1, "D")]),
                    ])
                    .with_height(RowHeight::Exact(Pt(height))),
                ])
        };
        // What each item of the row's band draws, and the clip it is drawn in.
        let clipped = |height: f64| {
            let (_, bands) = laid(&document, &table(height), (400.0, &[]));
            let mut clip = None;
            let mut drawn = Vec::new();
            for item in &bands[1].items {
                match item {
                    DisplayItem::PushClip { at, width, height } => {
                        clip = Some((at.x.0, at.y.0, width.0, height.0));
                    }
                    DisplayItem::PopClip => clip = None,
                    DisplayItem::Glyphs(run) => drawn.push((
                        run.clusters
                            .iter()
                            .map(|c| c.text.as_str())
                            .collect::<String>(),
                        clip,
                    )),
                    DisplayItem::Image(_) => drawn.push(("picture".to_owned(), clip)),
                    _ => {}
                }
            }
            drawn
        };
        // The cell's box, between its grid lines and below the row's top border: 30 pt
        // from its top, less the border.
        let cut = Some((0.75, 1.5, 100.0, 28.5));
        let text = |text: &str, clip| (text.to_owned(), clip);
        assert_eq!(
            clipped(30.0),
            [
                text("C", cut),
                text("C", cut),
                text("C", cut),
                text("picture", None),
                text("D", None),
            ]
        );
        // Where the content fits, nothing is clipped.
        assert!(clipped(200.0).iter().all(|(_, clip)| clip.is_none()));
    }

    #[test]
    fn text_taller_than_its_row_of_exact_height_is_cut_off_at_the_top_of_its_bottom_margin() {
        // Word's renders of `E-table-row-exact-margins.docx` (cases 02 to 04) and
        // `E-table-row-exact-cut.docx` (case 01): a row of an exact 40 pt whose first cell
        // holds six lines is 50 pt tall with a bottom margin of 10 pt, the cell's own or
        // the table's, and the cell's text is cut off 40 pt below the row's top, at the
        // top of that margin; with a top margin alone, the row is 40 pt tall and its text
        // is cut off at its bottom.
        let (document, style) = document(CompatMode::Word2013);
        let ten = Pt(10.0);
        let table = |own: Option<CellMargins>, of_table: CellMargins| {
            Table::default()
                .with_grid([Pt(100.0), Pt(100.0)])
                .with_props(
                    fixed_props()
                        .with_borders(borders(1.5))
                        .with_cell_margins(of_table),
                )
                .with_rows(vec![
                    row(vec![
                        cell(vec![lines(style, 1, "A")]),
                        cell(vec![lines(style, 1, "B")]),
                    ]),
                    row(vec![
                        cell(vec![lines(style, 6, "C")]).with_margins(own),
                        cell(vec![lines(style, 1, "D")]),
                    ])
                    .with_height(RowHeight::Exact(Pt(40.0))),
                ])
        };
        // The height of the row's band, its bottom border included, and the clip of each
        // cell that is cut.
        let cut = |table: &Table| {
            let (_, bands) = laid(&document, table, (400.0, &[]));
            let clips: Vec<_> = bands[1]
                .items
                .iter()
                .filter_map(|item| match item {
                    DisplayItem::PushClip { at, width, height } => {
                        Some((at.x.0, at.y.0, width.0, height.0))
                    }
                    _ => None,
                })
                .collect();
            (bands[1].height.0, clips)
        };
        let none = CellMargins::default();
        // Below the row's top border, 1.5 pt, to 40 pt from the row's top.
        let forty = vec![(0.75, 1.5, 100.0, 38.5)];
        // The cell's own bottom margin (case 03), with its top margin (case 01 of
        // `E-table-row-exact-cut`), and the table's (case 04, where the other cells'
        // single lines fit below their top margins).
        let bottom = none.with_bottom(ten);
        assert_eq!(cut(&table(Some(bottom), none)), (51.5, forty.clone()));
        let both = bottom.with_top(ten);
        assert_eq!(cut(&table(Some(both), none)), (51.5, forty.clone()));
        assert_eq!(cut(&table(None, both)), (51.5, forty.clone()));
        // A top margin alone (case 02): the row's bottom is 40 pt from its top.
        assert_eq!(cut(&table(Some(none.with_top(ten)), none)), (41.5, forty));
    }

    #[test]
    fn a_paragraph_in_a_cell_draws_its_borders_and_keeps_their_room() {
        use crate::ir::ParagraphBorders;
        // #597: a paragraph of one exact line of 20 pt in a cell, with a top and a bottom
        // border of 0.5 pt 1 pt from its text: the row is 2 * (0.48 + 0.96) pt taller than
        // without them, and the borders are drawn as two filled rectangles 0.48 pt high, the
        // bottom one 0.96 pt below the line; nothing is reported.
        let (document, style) = document(CompatMode::Word2013);
        let red = Color::rgb(255, 0, 0);
        let border = Border::default()
            .with_width(Pt(0.5))
            .with_space(Pt(1.0))
            .with_color(ColorValue::Rgb(red));
        let bordered = |with: bool| -> Block {
            let Block::Paragraph(paragraph) = lines(style, 1, "A") else {
                unreachable!("lines makes a paragraph");
            };
            let borders = ParagraphBorders::default()
                .with_top(Some(border))
                .with_bottom(Some(border));
            let props = paragraph.props().clone();
            Paragraph::new(style)
                .with_props(if with {
                    props.with_borders(borders)
                } else {
                    props
                })
                .with_inlines(paragraph.inlines().to_vec())
                .into()
        };
        let table = |with: bool| {
            Table::default()
                .with_grid([Pt(100.0)])
                .with_props(fixed_props())
                .with_rows(vec![row(vec![cell(vec![bordered(with)])])])
        };
        let (_, plain) = laid(&document, &table(false), (400.0, &[]));
        let (_, with) = laid(&document, &table(true), (400.0, &[]));
        let height = |bands: &[Drawn]| -> f64 { bands.iter().map(|band| band.height.0).sum() };
        assert!((height(&with) - height(&plain) - 2.0 * 1.44).abs() < 1e-9);
        let rects: Vec<(f64, f64)> = with
            .iter()
            .flat_map(|band| &band.items)
            .filter_map(|item| match item {
                DisplayItem::Rect {
                    at, height, color, ..
                } if *color == red => Some((at.y.0, height.0)),
                _ => None,
            })
            .collect();
        assert_eq!(rects.len(), 2, "{rects:?}");
        assert!(
            (rects[1].0 - rects[0].0 - (1.44 + 20.0 + 0.96)).abs() < 1e-9,
            "{rects:?}"
        );
        assert!(
            rects.iter().all(|(_, h)| (h - 0.48).abs() < 1e-9),
            "{rects:?}"
        );
        assert!(reported(&document, &table(true), 400.0).is_empty());
    }

    #[test]
    fn no_automatic_space_stands_above_the_first_or_below_the_last_paragraph_of_a_cell() {
        // #879. Word's renders of `business/form-ec-state-aid-notification-de`, `-el` and
        // `-bg` (mode 14): in 17 rows the first paragraph of a cell, 5 pt and automatic
        // spacing before and after, starts right below the row's top border, neither 14 nor
        // 5 pt lower, and the next paragraph 14 pt below it. Lines of exactly 20 pt here.
        let spaced = |style, (before_auto, after_auto): (bool, bool)| -> Block {
            let spacing = Spacing::default()
                .with_before(Pt(5.0))
                .with_before_auto(before_auto)
                .with_after(Pt(if after_auto { 5.0 } else { 0.0 }))
                .with_after_auto(after_auto)
                .with_line(LineSpacing::Exact(Pt(20.0)));
            Paragraph::new(style)
                .with_props(ParagraphProps::default().with_spacing(spacing))
                .with_inlines([Inline::text("A", style)])
                .into()
        };
        for (mode, html) in [
            (CompatMode::Word2007, true),
            (CompatMode::Word2010, true),
            (CompatMode::Word2013, true),
            (CompatMode::Word2010, false),
        ] {
            let flags = (!html).then_some(crate::ir::CompatFlag::DoNotUseHTMLParagraphAutoSpacing);
            let settings = DocumentSettings::default()
                .with_compat_mode(mode)
                .with_compat_flags(flags);
            let mut document = Document::new(settings);
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0)),
            );
            let plain = || lines(style, 1, "A");
            let table = |blocks: Vec<Block>| {
                Table::default()
                    .with_grid([Pt(100.0)])
                    .with_props(fixed_props())
                    .with_rows(vec![row(vec![cell(blocks)])])
            };
            // Where the line of each paragraph of a cell of `blocks` starts, and the height
            // of its row.
            let drawn = |blocks: Vec<Block>| -> (Vec<f64>, f64) {
                let (_, plain) = laid(&document, &table(vec![plain()]), (400.0, &[]));
                let flush = glyphs(&plain[0])[0].1;
                let (_, bands) = laid(&document, &table(blocks), (400.0, &[]));
                let lines = glyphs(&bands[0]);
                let top = |y: f64| ((y - flush) * 1e6).round() / 1e6;
                let tops = lines.iter().map(|(_, y, _)| top(*y)).collect();
                (tops, bands[0].height.0)
            };
            // What automatic spacing puts above the first paragraph and elsewhere: the
            // explicit 5 pt where the document turns it off.
            let (first, other) = if html { (0.0, 14.0) } else { (5.0, 5.0) };
            let auto = |after| spaced(style, (true, after));
            assert_eq!(
                drawn(vec![auto(true), plain()]),
                (
                    vec![first, first + 20.0 + other],
                    first + 20.0 + other + 20.0
                ),
                "{mode:?} {html}: before the first paragraph, and after it"
            );
            assert_eq!(
                drawn(vec![auto(false)]),
                (vec![first], first + 20.0),
                "{mode:?} {html}: a paragraph alone"
            );
            assert_eq!(
                drawn(vec![plain(), auto(false)]),
                (vec![0.0, 20.0 + other], 40.0 + other),
                "{mode:?} {html}: before the second paragraph"
            );
            // Explicit space stays above the first paragraph.
            assert_eq!(
                drawn(vec![spaced(style, (false, false))]),
                (vec![5.0], 25.0),
                "{mode:?} {html}: explicit space"
            );
            // None below the last paragraph either: `E-autospacing-first`, cases 16 (alone),
            // 18 (both paragraphs with automatic space) and 14 (the last of two).
            assert_eq!(
                drawn(vec![auto(true)]),
                (vec![first], first + 20.0 + first),
                "{mode:?} {html}: a paragraph alone, after it"
            );
            assert_eq!(
                drawn(vec![auto(true), auto(true)]),
                (
                    vec![first, first + 20.0 + other],
                    first + 20.0 + other + 20.0 + first
                ),
                "{mode:?} {html}: two paragraphs"
            );
            assert_eq!(
                drawn(vec![plain(), auto(true)]),
                (vec![0.0, 20.0 + other], 40.0 + other + first),
                "{mode:?} {html}: after the last paragraph"
            );
            // A hypothesis: automatic space stays below a paragraph before a nested table and
            // above the first one after it.
            assert_eq!(
                drawn(vec![auto(true), table(vec![plain()]).into()]),
                (vec![first, first + 20.0 + other], first + 40.0 + other),
                "{mode:?} {html}: before a nested table"
            );
            assert_eq!(
                drawn(vec![table(vec![plain()]).into(), auto(false)]),
                (vec![0.0, 20.0 + other], 40.0 + other),
                "{mode:?} {html}: after a nested table"
            );
            // The cells of the footers of `business/contract-hhs-sow-usability-testing` and
            // `business/report-hhs-usability-test-plan` and `-report` (mode 12) are centred in
            // a row of exact height, and the text of one that starts with automatic space
            // stands level with that of one without it: the space is not in the height that
            // is centred.
            let centred = |blocks| cell(blocks).with_vertical_align(CellVerticalAlign::Center);
            let footer = Table::default()
                .with_grid([Pt(100.0), Pt(100.0)])
                .with_props(fixed_props())
                .with_rows(vec![
                    row(vec![centred(vec![plain()]), centred(vec![auto(false)])])
                        .with_height(RowHeight::Exact(Pt(60.0))),
                ]);
            let (_, bands) = laid(&document, &footer, (400.0, &[]));
            let level = glyphs(&bands[0]);
            assert!(
                (level[1].1 - level[0].1 - first / 2.0).abs() < 1e-9,
                "{mode:?} {html}: {level:?}"
            );
        }
    }

    #[test]
    fn the_empty_paragraph_that_ends_a_cell_after_a_nested_table_takes_no_room() {
        // Word's renders of `E-table-autofit-15.docx` (case 7) and
        // `E-table-row-split-nested.docx`: the cell is as high as its nested table. A
        // paragraph with text there, or one before the table, takes its line.
        let (document, style) = document(CompatMode::Word2013);
        let nested = || -> Block {
            Table::default()
                .with_grid([Pt(50.0)])
                .with_props(fixed_props())
                .with_rows(vec![row(vec![cell(vec![lines(style, 2, "A")])])])
                .into()
        };
        let height = |blocks: Vec<Block>| -> f64 {
            let table = Table::default()
                .with_grid([Pt(100.0)])
                .with_props(fixed_props())
                .with_rows(vec![row(vec![cell(blocks)])]);
            let (_, bands) = laid(&document, &table, (400.0, &[]));
            bands.iter().map(|band| band.height.0).sum()
        };
        let empty = || -> Block { Paragraph::new(style).into() };
        let line = height(vec![empty()]);
        assert!(line > 0.0);
        assert_eq!(height(vec![nested(), empty()]), 40.0);
        assert_eq!(height(vec![nested(), lines(style, 1, "A")]), 60.0);
        assert_eq!(height(vec![empty(), nested()]), 40.0 + line);
        assert_eq!(height(vec![nested(), empty(), empty()]), 40.0 + 2.0 * line);
    }

    #[test]
    fn labels_are_taken_in_reading_order_through_merged_and_nested_cells() {
        let (document, style) = document(CompatMode::Word2013);
        let label = |text: &str| {
            Some(Label {
                text: text.into(),
                style,
                suffix: Suffix::Nothing,
                alignment: LevelAlignment::Start,
            })
        };
        let nested = Table::default()
            .with_grid([Pt(80.0)])
            .with_rows(vec![row(vec![cell(vec![lines(style, 1, "B")])])]);
        let table = Table::default()
            .with_grid([Pt(100.0), Pt(100.0)])
            .with_rows(vec![
                row(vec![
                    cell(vec![lines(style, 1, "B")]).with_vertical_merge(VerticalMerge::Restart),
                    cell(vec![nested.into(), lines(style, 1, "B")]),
                ]),
                row(vec![
                    cell(vec![lines(style, 1, "B")]).with_vertical_merge(VerticalMerge::Continue),
                    cell(vec![lines(style, 1, "B")]),
                ]),
            ]);
        let labels = [label("AA"), label("AAA"), None, label("AAAA"), label("A")];
        let (_, bands) = laid(&document, &table, (400.0, &labels));
        let text: String = glyphs(&bands[0])
            .into_iter()
            .map(|(_, _, text)| text)
            .collect();
        // The merged cell, the nested table and the paragraph after it, then the last
        // cell; the continuing cell's label is passed over.
        assert_eq!(text, "AABAAABBAB");
        assert_eq!(row_labels(&table), [0, 3, 5]);
    }

    #[test]
    fn an_empty_cell_hiding_its_mark_takes_no_height() {
        let (document, style) = document(CompatMode::Word2013);
        let empty = Cell::default()
            .with_hide_mark(true)
            .with_blocks([Paragraph::new(style).into()]);
        let table = Table::default().with_grid([Pt(100.0)]).with_rows(vec![
            row(vec![empty.clone()]),
            row(vec![empty.with_hide_mark(false)]),
        ]);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        let heights: Vec<f64> = bands.iter().map(|band| band.height.0).collect();
        assert_eq!(heights[0], 0.0);
        assert!(heights[1] > 0.0);
    }

    #[test]
    fn a_large_mark_or_break_makes_no_row_of_text_taller() {
        // In a cell, as out of one, a line of text keeps its text's height: a 20 pt mark
        // under 10 pt text, and 20 pt breaks between its lines, make no row taller than
        // 10 pt ones do, in modes 14 and 15 alike, as Word's references of
        // E-cell-mark-height and -14 show. An empty paragraph keeps its mark's height.
        for mode in [CompatMode::Word2010, CompatMode::Word2013] {
            let (mut document, small) = document(mode);
            let big = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(20.0)),
            );
            let row_of = |paragraph: Paragraph| row(vec![cell(vec![paragraph.into()])]);
            let lines = |mark: RunStyleId, breaks: RunStyleId| {
                Paragraph::new(mark).with_inlines([
                    Inline::text("A", small),
                    Inline::line_break(BreakClear::None, breaks),
                    Inline::text("A", small),
                ])
            };
            let table = Table::default().with_grid([Pt(100.0)]).with_rows(vec![
                row_of(lines(small, small)),
                row_of(lines(big, small)),
                row_of(lines(small, big)),
                row_of(lines(big, big)),
                row_of(Paragraph::new(small)),
                row_of(Paragraph::new(big)),
            ]);
            let (_, bands) = laid(&document, &table, (400.0, &[]));
            let heights: Vec<f64> = bands.iter().map(|band| band.height.0).collect();
            let [text, mark, breaks, both, empty, empty_big] = heights.as_slice() else {
                panic!("{mode:?}: {heights:?}");
            };
            for other in [mark, breaks, both] {
                assert!((other - text).abs() < 1e-9, "{mode:?}: {heights:?}");
            }
            assert!(empty_big > &(empty + 5.0), "{mode:?}: {heights:?}");
        }
    }

    /// What laying out every band of `table` of `document` in a column `width` wide
    /// reports, by message.
    pub(super) fn reported(document: &Document, table: &Table, width: f64) -> Vec<String> {
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let mut leaders = LeaderBudget::default();
        let mut measured = Measured::new();
        let mut context = Context {
            document,
            fonts: &mut fonts,
            shaper: &mut shaper,
            leaders: &mut leaders,
            values: None,
            measured: &mut measured,
        };
        let prepared = Prepared::new(table, &[], Pt(width), &Location::default(), &mut context);
        for band in 0..prepared.band_count() {
            prepared.band(band, &mut context);
        }
        fonts
            .into_report()
            .entries()
            .iter()
            .map(|entry| entry.message().to_owned())
            .collect()
    }

    /// How many bands `table` of `document` has.
    fn band_count(document: &Document, table: &Table) -> usize {
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let mut leaders = LeaderBudget::default();
        let mut measured = Measured::new();
        let mut context = Context {
            document,
            fonts: &mut fonts,
            shaper: &mut shaper,
            leaders: &mut leaders,
            values: None,
            measured: &mut measured,
        };
        Prepared::new(table, &[], Pt(500.0), &Location::default(), &mut context).band_count()
    }

    #[test]
    fn cells_without_columns_merge_with_nothing() {
        // Each continuing cell joins at most one merge, so the work is in proportion to the
        // cells. A row of 2,001 cells over a grid of one column, then 2,000 rows whose
        // second cell, past the grid, continues a merge: every row is a band of its own.
        let (document, _) = document(CompatMode::Word2013);
        let continuing = || {
            row(vec![
                Cell::default(),
                Cell::default().with_vertical_merge(VerticalMerge::Continue),
            ])
        };
        let mut rows = vec![row(vec![Cell::default(); 2001])];
        rows.extend((0..2000).map(|_| continuing()));
        let table = Table::default().with_grid([Pt(100.0)]).with_rows(rows);
        assert_eq!(band_count(&document, &table), 2001);
        // Without a grid no cell has columns: 2,000 rows of one continuing cell under a
        // row of 2,000 cells.
        let mut rows = vec![row(vec![Cell::default(); 2000])];
        rows.extend((0..2000).map(|_| {
            row(vec![
                Cell::default().with_vertical_merge(VerticalMerge::Continue),
            ])
        }));
        assert_eq!(
            band_count(&document, &Table::default().with_rows(rows)),
            2001
        );
        // Cells with columns still merge.
        let table = Table::default().with_grid([Pt(100.0)]).with_rows(vec![
            row(vec![
                Cell::default().with_vertical_merge(VerticalMerge::Restart),
            ]),
            row(vec![
                Cell::default().with_vertical_merge(VerticalMerge::Continue),
            ]),
        ]);
        assert_eq!(band_count(&document, &table), 1);
    }

    #[test]
    fn a_row_s_top_border_takes_the_room_of_its_thickest_segment() {
        // One row of 20,000 cells without content, whose top borders are 0.5 and 1 pt in
        // turn, over a grid of 20,000 columns, is 1 pt high. The room is found once for the
        // grid line, not once for each cell: this case took seconds when it was found for
        // each cell, which no assertion here can tell from milliseconds.
        let (document, _) = document(CompatMode::Word2013);
        let top = |width: f64| {
            CellBorders::default()
                .with_top(BorderSide::Line(Border::default().with_width(Pt(width))))
        };
        let cells: Vec<Cell> = (0..20_000)
            .map(|n| Cell::default().with_borders(top(if n % 2 == 0 { 0.5 } else { 1.0 })))
            .collect();
        let table = Table::default()
            .with_grid(vec![Pt(0.01); 20_000])
            .with_rows(vec![row(cells)]);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        assert_eq!(bands.len(), 1);
        assert!(
            (bands[0].height.0 - 1.0).abs() < 1e-9,
            "{}",
            bands[0].height.0
        );
    }

    #[test]
    fn a_merged_cell_s_room_takes_in_the_borders_between_its_rows() {
        // Borders of 6 pt everywhere: a merged cell of three lines (60 pt) over two rows
        // of one line has 20 + 6 + 20 pt; the last row grows by 14 pt, not by 20.
        let (document, style) = document(CompatMode::Word2013);
        let table = Table::default()
            .with_grid([Pt(100.0), Pt(100.0)])
            .with_props(TableProps::default().with_borders(borders(6.0)))
            .with_rows(vec![
                row(vec![
                    cell(vec![lines(style, 3, "A")]).with_vertical_merge(VerticalMerge::Restart),
                    cell(vec![lines(style, 1, "A")]),
                ]),
                row(vec![
                    cell(vec![]).with_vertical_merge(VerticalMerge::Continue),
                    cell(vec![lines(style, 1, "A")]),
                ]),
            ]);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        let heights: Vec<f64> = bands.iter().map(|band| band.height.0).collect();
        assert_eq!(heights, [6.0 + 20.0 + 6.0 + 34.0 + 6.0]);
    }

    #[test]
    fn what_tables_lay_out_otherwise_than_word_is_reported() {
        let (document, style) = document(CompatMode::Word2013);
        let has = |messages: &[String], start: &str| {
            messages.iter().any(|message| message.starts_with(start))
        };
        // A column wider than 22 inches is laid out that wide.
        let wide = Table::default()
            .with_grid([Pt(2000.0)])
            .with_props(fixed_props())
            .with_rows(vec![row(vec![cell(vec![lines(style, 1, "A")])])]);
        let (lines_x, _) = laid(&document, &wide, (400.0, &[]));
        assert_eq!(lines_x, [0.0, MAX_COLUMN]);
        assert!(has(
            &reported(&document, &wide, 400.0),
            "table columns wider than"
        ));
        // A table that fits its columns to its content is laid out as Word lays it out,
        // with nothing to report.
        let fitting = Table::default()
            .with_grid([Pt(100.0)])
            .with_rows(vec![row(vec![cell(vec![lines(style, 1, "A")])])]);
        assert!(reported(&document, &fitting, 400.0).is_empty());
        // Cells past the grid.
        let past = Table::default()
            .with_grid([Pt(100.0)])
            .with_rows(vec![row(vec![
                cell(vec![lines(style, 1, "A")]),
                cell(vec![lines(style, 1, "B")]),
            ])]);
        assert!(has(
            &reported(&document, &past, 400.0),
            "cells past the columns of their table's grid"
        ));
        // Spacing between cells is laid out, with nothing to report.
        let spaced = Table::default()
            .with_grid([Pt(100.0)])
            .with_props(TableProps::default().with_cell_spacing(Pt(2.0)))
            .with_rows(vec![row(vec![cell(vec![lines(style, 1, "A")])])]);
        assert!(reported(&document, &spaced, 400.0).is_empty());
        // An exact row height: reported only where the content is taller.
        let exact = |height: f64| {
            Table::default().with_grid([Pt(100.0)]).with_rows(vec![
                row(vec![cell(vec![lines(style, 2, "A")])])
                    .with_height(RowHeight::Exact(Pt(height))),
            ])
        };
        let note = "text taller than its table row of exact height is cut off";
        assert!(has(&reported(&document, &exact(30.0), 400.0), note));
        assert!(!has(&reported(&document, &exact(40.0), 400.0), note));
        // A continuing cell with content draws none of it.
        let merged = |text: bool| {
            let blocks = if text {
                vec![lines(style, 1, "B")]
            } else {
                vec![Paragraph::new(style).into()]
            };
            Table::default().with_grid([Pt(100.0)]).with_rows(vec![
                row(vec![
                    cell(vec![lines(style, 1, "A")]).with_vertical_merge(VerticalMerge::Restart),
                ]),
                row(vec![
                    cell(blocks).with_vertical_merge(VerticalMerge::Continue),
                ]),
            ])
        };
        let note = "the content of a cell merged into the cell above";
        assert!(has(&reported(&document, &merged(true), 400.0), note));
        assert!(!has(&reported(&document, &merged(false), 400.0), note));
    }

    #[test]
    fn floating_pictures_in_cells_are_reported() {
        use crate::ir::{
            AnchoredObject, HorizontalAnchor, ImageData, ImageFormat, ObjectContent, Picture, Size,
            VerticalAnchor,
        };

        // A cell does not place floating objects yet: a picture anchored in one is not
        // drawn, and that is reported.
        let (mut document, style) = document(CompatMode::Word2013);
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let picture = Inline::anchored(AnchoredObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(30.0), Pt(10.0)),
            HorizontalAnchor::default(),
            VerticalAnchor::default(),
        ));
        let paragraph = Paragraph::new(style).with_inlines([picture, Inline::text("A", style)]);
        let table = Table::default()
            .with_grid([Pt(100.0)])
            .with_rows(vec![row(vec![cell(vec![paragraph.into()])])]);
        let messages = reported(&document, &table, 400.0);
        assert!(
            messages
                .iter()
                .any(|message| message.starts_with("floating objects in table cells")),
            "{messages:?}"
        );
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        assert!(
            !bands[0]
                .items
                .iter()
                .any(|item| matches!(item, DisplayItem::Image(_)))
        );
    }

    #[test]
    fn a_hidden_mark_hides_only_a_cell_without_content() {
        // A cell hiding its mark whose content is a nested table still draws the table.
        let (document, style) = document(CompatMode::Word2013);
        let nested = Table::default()
            .with_grid([Pt(80.0)])
            .with_rows(vec![row(vec![cell(vec![lines(style, 1, "N")])])]);
        let table = Table::default()
            .with_grid([Pt(100.0)])
            .with_rows(vec![row(vec![
                cell(vec![nested.into()]).with_hide_mark(true),
            ])]);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        let texts: Vec<String> = glyphs(&bands[0]).into_iter().map(|(_, _, t)| t).collect();
        assert_eq!(texts, ["N"]);
        assert!((bands[0].height.0 - 20.0).abs() < 1e-9);
    }

    #[test]
    fn the_last_row_s_lines_reach_through_the_bottom_border() {
        // Borders of 2 pt: one row of one line is 24 pt high with its top and bottom
        // borders, and its vertical lines run all of it.
        let (document, style) = document(CompatMode::Word2013);
        let table = Table::default()
            .with_grid([Pt(100.0)])
            .with_props(TableProps::default().with_borders(borders(2.0)))
            .with_rows(vec![row(vec![cell(vec![lines(style, 1, "A")])])]);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        let verticals: Vec<(f64, f64)> = drawn_lines(&bands[0])
            .into_iter()
            .filter(|(x0, _, x1, _, _)| (x0 - x1).abs() < 1e-9)
            .map(|(_, y0, _, y1, _)| (y0, y1))
            .collect();
        assert_eq!(verticals, [(0.0, 24.0), (0.0, 24.0)]);
    }

    #[test]
    fn a_cell_s_text_ends_at_its_end_margin() {
        // Text at the end of a cell 100 pt wide ends 50 pt before its right edge with an
        // end margin of 50 pt, where it ends at the edge with none.
        use crate::ir::Alignment;
        let (document, style) = document(CompatMode::Word2010);
        let end = |margin: f64| {
            let paragraph = Paragraph::new(style)
                .with_props(ParagraphProps::default().with_alignment(Alignment::End))
                .with_inlines([Inline::text("A", style)]);
            let table = Table::default()
                .with_grid([Pt(100.0)])
                .with_props(fixed_props())
                .with_rows(vec![row(vec![
                    Cell::default()
                        .with_margins(Some(CellMargins::default().with_end(Pt(margin))))
                        .with_blocks([paragraph.into()]),
                ])]);
            let (_, bands) = laid(&document, &table, (400.0, &[]));
            glyphs(&bands[0])[0].0
        };
        assert!((end(0.0) - end(50.0) - 50.0).abs() < 1e-9);
    }

    #[test]
    fn table_shading_fills_the_table_and_is_the_background_of_its_text() {
        // Borders of 2 pt, black shading: the fill runs from the top border through the
        // bottom one, 24 pt, and automatic text on it is white.
        let (document, style) = document(CompatMode::Word2013);
        let black = Shading::default().with_fill(ColorValue::Rgb(Color::BLACK));
        let table = Table::default()
            .with_grid([Pt(100.0)])
            .with_props(
                TableProps::default()
                    .with_borders(borders(2.0))
                    .with_shading(Some(black)),
            )
            .with_rows(vec![row(vec![cell(vec![lines(style, 1, "A")])])]);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        let fills: Vec<(f64, f64, Color)> = bands[0]
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Rect {
                    at, height, color, ..
                } => Some((at.y.0, height.0, *color)),
                _ => None,
            })
            .collect();
        assert_eq!(fills, [(0.0, 24.0, Color::BLACK)]);
        let colors: Vec<Color> = bands[0]
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Glyphs(run) => Some(run.color),
                _ => None,
            })
            .collect();
        assert_eq!(colors, [Color::WHITE]);
    }

    #[test]
    fn word_2010_pulls_a_table_out_by_its_first_cell_s_own_margin() {
        // Word's render of E-table-indent-14 (table H): the first cell's own start margin,
        // not the table's, pulls the table out.
        let (document, style) = document(CompatMode::Word2010);
        let table = Table::default()
            .with_grid([Pt(100.0)])
            .with_props(fixed_props().with_indent(Pt(36.0)))
            .with_rows(vec![row(vec![
                cell(vec![lines(style, 1, "A")])
                    .with_margins(Some(CellMargins::default().with_start(Pt(10.0)))),
            ])]);
        let (lines_x, _) = laid(&document, &table, (400.0, &[]));
        assert_eq!(lines_x, [26.0, 126.0]);
    }

    #[test]
    fn a_nested_table_is_not_pulled_out_by_its_cell_margin_in_any_mode() {
        // Where the text of the cells of a table nested in a cell starts, from where the
        // text of the outer cell does, which is 200 pt wide; the outer table is pulled out
        // before Word 2013's mode.
        let side = |points: f64| BorderSide::Line(Border::default().with_width(Pt(points)));
        let ruled = borders(0.5);
        // Lines above and below the rows only, as in the report below.
        let open = TableBorders::default()
            .with_top(side(0.5))
            .with_bottom(side(0.5))
            .with_inside_horizontal(side(0.5));
        let start = |points: f64| {
            CellMargins::default()
                .with_start(Pt(points))
                .with_end(Pt(points))
        };
        let full = PreferredWidth::Percent(100.0);
        let cases = [
            // Word's render of E-table-nested-empty-para-14: columns of 75 pt, no indent.
            (fixed_props().with_borders(ruled), [5.65, 5.65 + 75.0]),
            // Word's render of business/report-hhs-usability-test-report (page 3, Word 2007's
            // mode): an indent of 39.6 pt, margins of 5.75 pt and no border at the start.
            (
                fixed_props()
                    .with_borders(open)
                    .with_cell_margins(start(5.75))
                    .with_indent(Pt(39.6)),
                [45.35, 45.35 + 75.0],
            ),
            // Hypotheses: centred, at the end, and as wide as the cell, the borders of the
            // table inside the 200 pt.
            (
                fixed_props()
                    .with_borders(ruled)
                    .with_alignment(TableAlignment::Center),
                [30.4, 105.4],
            ),
            (
                fixed_props()
                    .with_borders(ruled)
                    .with_alignment(TableAlignment::End),
                [55.15, 130.15],
            ),
            (
                fixed_props()
                    .with_borders(ruled)
                    .with_indent(Pt(10.0))
                    .with_width(full),
                [15.65, 15.65 + 189.5 / 2.0],
            ),
        ];
        for mode in [
            CompatMode::Word2007,
            CompatMode::Word2010,
            CompatMode::Word2013,
        ] {
            let (document, style) = document(mode);
            for (props, expected) in &cases {
                let inner = Table::default()
                    .with_grid([Pt(75.0), Pt(75.0)])
                    .with_props(props.clone())
                    .with_rows(vec![row(vec![
                        cell(vec![lines(style, 1, "A")]),
                        cell(vec![lines(style, 1, "A")]),
                    ])]);
                let outer = Table::default()
                    .with_grid([Pt(210.8)])
                    .with_props(fixed_props())
                    .with_rows(vec![row(vec![cell(vec![
                        lines(style, 1, "A"),
                        inner.into(),
                        Paragraph::new(style).into(),
                    ])])]);
                let (_, bands) = laid(&document, &outer, (400.0, &[]));
                let x: Vec<f64> = glyphs(&bands[0]).iter().map(|(x, _, _)| *x).collect();
                let inner: Vec<f64> = x.iter().skip(1).map(|at| at - x[0]).collect();
                assert!(at(&inner, expected), "{mode:?}: {inner:?} for {expected:?}");
            }
        }
    }

    #[test]
    fn a_nested_table_s_indent_and_borders_count_in_what_its_cell_needs() {
        let nested = |style: RunStyleId, width: f64, props: TableProps| {
            let inner = Table::default()
                .with_grid([Pt(width)])
                .with_props(props.with_width(PreferredWidth::Points(Pt(width))))
                .with_rows(vec![row(vec![cell(vec![lines(style, 1, "A")])])]);
            cell(vec![inner.into(), Paragraph::new(style).into()])
        };
        // Word's render of business/report-hhs-usability-test-report (page 3, Word 2007's
        // mode): columns that want 234 and 239.4 pt in a room of 437.4 pt, each holding a
        // table 143.6 pt wide at an indent of 39.6 pt, are 4343 and 4405 twips wide in the
        // copy Word saved: each gives up of what it wants beyond 194 pt.
        let (report, style) = document(CompatMode::Word2007);
        let indented = |width: f64| {
            nested(style, 143.6, TableProps::default().with_indent(Pt(39.6)))
                .with_width(PreferredWidth::Points(Pt(width)))
        };
        let outer = Table::default()
            .with_grid([Pt(217.15), Pt(220.25)])
            .with_props(TableProps::default().with_indent(Pt(5.4)))
            .with_rows(vec![row(vec![indented(234.0), indented(239.4)])]);
        let (lines_x, _) = laid(&report, &outer, (432.0, &[]));
        assert!(
            at(&lines_x, &[0.0, 234.0 - 36.0 * 40.0 / 85.4, 437.4]),
            "{lines_x:?}"
        );
        assert!((lines_x[1] - 217.15).abs() < 0.05, "{lines_x:?}");
        // Hypotheses: the indent and the borders count in every mode, a table that starts
        // left of its cell's content needs as much less, and the indent of one centred
        // or at the end does not count.
        for mode in [CompatMode::Word2010, CompatMode::Word2013] {
            let (document, style) = document(mode);
            let props = || TableProps::default().with_borders(borders(1.0));
            let cases = [
                (props(), 100.0 + 1.0),
                (props().with_indent(Pt(30.0)), 100.0 + 1.0 + 30.0),
                (props().with_indent(Pt(-30.0)), 100.0 + 1.0 - 30.0),
                (
                    props()
                        .with_indent(Pt(30.0))
                        .with_alignment(TableAlignment::Center),
                    100.0 + 1.0,
                ),
                (
                    props()
                        .with_indent(Pt(30.0))
                        .with_alignment(TableAlignment::End),
                    100.0 + 1.0,
                ),
                // All of it left of the content: nothing but the outer cell's margins.
                (props().with_indent(Pt(-200.0)), 0.0),
            ];
            for (props, needed) in cases {
                let outer = Table::default()
                    .with_grid([Pt(50.0)])
                    .with_rows(vec![row(vec![nested(style, 100.0, props)])]);
                let (lines_x, _) = laid(&document, &outer, (400.0, &[]));
                let width = lines_x[1] - lines_x[0];
                let expected = needed + 10.8;
                assert!(
                    (width - expected).abs() < 1e-9,
                    "{mode:?}: {width} for {expected}"
                );
            }
        }
    }

    #[test]
    fn a_nested_table_is_measured_once_however_deep_it_lies() {
        // A table that fits its columns measures the tables in its cells, and each of
        // those is measured again when it is laid out: without the widths kept in the
        // context, a paragraph 50 tables deep would be measured 50 times. Its time, laid
        // out, is a few times that of the paragraph in a single table, not 50.
        let (document, style) = document(CompatMode::Word2013);
        let text = "A ".repeat(10_000);
        let chain = |depth: usize| {
            let mut table = Table::default()
                .with_grid([Pt(100.0)])
                .with_rows(vec![row(vec![cell(vec![
                    Paragraph::new(style)
                        .with_inlines([Inline::text(text.as_str(), style)])
                        .into(),
                ])])]);
            for _ in 1..depth {
                table = Table::default()
                    .with_grid([Pt(100.0)])
                    .with_rows(vec![row(vec![cell(vec![
                        table.into(),
                        Paragraph::new(style).into(),
                    ])])]);
            }
            table
        };
        let time = |table: &Table| {
            (0..3)
                .map(|_| {
                    let start = std::time::Instant::now();
                    laid(&document, table, (400.0, &[]));
                    start.elapsed().as_secs_f64()
                })
                .fold(f64::INFINITY, f64::min)
        };
        let (one, deep) = (time(&chain(1)), time(&chain(50)));
        assert!(deep < 8.0 * one + 0.05, "50 deep: {deep} s, alone: {one} s");
    }

    /// Whether `lines` are `expected`, to a thousandth of a point.
    fn at(lines: &[f64], expected: &[f64]) -> bool {
        lines.len() == expected.len()
            && lines
                .iter()
                .zip(expected)
                .all(|(a, b)| (a - b).abs() < 1e-3)
    }

    #[test]
    fn a_table_that_fits_its_content_takes_the_widths_of_its_cells() {
        // The test font at 10 pt (`A` 6 pt, a space 2.5 pt), cell margins of 5.4 pt; the
        // grid of 100 pt columns is the document's, which such a table does not use.
        let (old, style_old) = document(CompatMode::Word2010);
        let (document, style) = document(CompatMode::Word2013);
        let one_row = |props: TableProps, cells: Vec<Cell>| {
            Table::default()
                .with_grid(vec![Pt(100.0); cells.len()])
                .with_props(props)
                .with_rows(vec![row(cells)])
        };
        let two = || {
            vec![
                cell(vec![lines(style, 1, "A")]),
                cell(vec![lines(style, 1, "A A A")]),
            ]
        };
        // Its widest lines with the margins, when they fit: 16.8 and 33.8 pt.
        let (lines_x, _) = laid(
            &document,
            &one_row(TableProps::default(), two()),
            (400.0, &[]),
        );
        assert!(at(&lines_x, &[0.0, 16.8, 50.6]), "{lines_x:?}");
        // Between its minima and maxima: the second column takes the room over the
        // minima, as the only one whose maximum is above its minimum.
        let (lines_x, _) = laid(
            &document,
            &one_row(TableProps::default(), two()),
            (40.0, &[]),
        );
        assert!(at(&lines_x, &[0.0, 16.8, 40.0]), "{lines_x:?}");
        // 100 % of the column less its outer borders, in Word 2013's mode, where the outer
        // edge of the start border is at the column's start.
        let full = TableProps::default()
            .with_width(PreferredWidth::Percent(100.0))
            .with_borders(borders(2.0));
        let (lines_x, _) = laid(&document, &one_row(full.clone(), two()), (400.0, &[]));
        assert_eq!((lines_x[0], lines_x[2]), (1.0, 399.0));
        // In Word 2010's mode the table reaches the cell margins past the column on
        // either side, so that its text lines up with the paragraphs'.
        let cells = vec![
            cell(vec![lines(style_old, 1, "A")]),
            cell(vec![lines(style_old, 1, "A A A")]),
        ];
        let (lines_x, _) = laid(&old, &one_row(full, cells), (400.0, &[]));
        assert!(at(&[lines_x[0], lines_x[2]], &[-5.4, 405.4]), "{lines_x:?}");
        // A cell's preferred width in points.
        let preferred =
            vec![cell(vec![lines(style, 1, "A")]).with_width(PreferredWidth::Points(Pt(72.0)))];
        let (lines_x, _) = laid(
            &document,
            &one_row(TableProps::default(), preferred),
            (400.0, &[]),
        );
        assert!(at(&lines_x, &[0.0, 72.0]), "{lines_x:?}");
        // Shares in percent, the table as wide as the widest share needs: twice 33.8 pt.
        let halves = vec![
            cell(vec![lines(style, 1, "A")]).with_width(PreferredWidth::Percent(50.0)),
            cell(vec![lines(style, 1, "A A A")]).with_width(PreferredWidth::Percent(50.0)),
        ];
        let (lines_x, _) = laid(
            &document,
            &one_row(TableProps::default(), halves),
            (400.0, &[]),
        );
        assert!(at(&lines_x, &[0.0, 33.8, 67.6]), "{lines_x:?}");
    }

    #[test]
    fn spans_merged_cells_nested_tables_and_labels_count_as_word_counts_them() {
        let (document, style) = document(CompatMode::Word2013);
        let grid = |columns: usize| vec![Pt(100.0); columns];
        // A span's long word goes to its last column.
        let spanned = Table::default().with_grid(grid(2)).with_rows(vec![
            row(vec![
                cell(vec![lines(style, 1, "AAAAAAAAAA")]).with_grid_span(2),
            ]),
            row(vec![
                cell(vec![lines(style, 1, "A")]),
                cell(vec![lines(style, 1, "A")]),
            ]),
        ]);
        let (lines_x, _) = laid(&document, &spanned, (400.0, &[]));
        assert!(at(&lines_x, &[0.0, 16.8, 70.8]), "{lines_x:?}");
        // A cell merged into the one above needs nothing.
        let merged = Table::default().with_grid(grid(1)).with_rows(vec![
            row(vec![
                cell(vec![lines(style, 1, "A")]).with_vertical_merge(VerticalMerge::Restart),
            ]),
            row(vec![
                cell(vec![lines(style, 1, "AAAAAAAAAA")])
                    .with_vertical_merge(VerticalMerge::Continue),
            ]),
        ]);
        let (lines_x, _) = laid(&document, &merged, (400.0, &[]));
        assert!(at(&lines_x, &[0.0, 16.8]), "{lines_x:?}");
        // Word's render of case 7 of E-table-autofit-15: a nested table counts with its
        // outer borders, here of 0.5 pt, and the outer cell's margins: 33.8 + 0.5 + 10.8.
        let inner = Table::default()
            .with_grid(grid(1))
            .with_props(TableProps::default().with_borders(borders(0.5)))
            .with_rows(vec![row(vec![cell(vec![lines(style, 1, "A A A")])])]);
        let outer = Table::default()
            .with_grid(grid(1))
            .with_rows(vec![row(vec![cell(vec![
                inner.into(),
                Paragraph::new(style).into(),
            ])])]);
        let (lines_x, _) = laid(&document, &outer, (400.0, &[]));
        assert!(at(&lines_x, &[0.0, 45.1]), "{lines_x:?}");
        // A list label is part of its paragraph's line: `AA` and `A`.
        let label = Label {
            text: "AA".into(),
            style,
            suffix: Suffix::Nothing,
            alignment: LevelAlignment::Start,
        };
        let listed = Table::default()
            .with_grid(grid(1))
            .with_rows(vec![row(vec![cell(vec![lines(style, 1, "A")])])]);
        let (lines_x, _) = laid(&document, &listed, (400.0, &[Some(label)]));
        assert!(at(&lines_x, &[0.0, 28.8]), "{lines_x:?}");
    }

    #[test]
    fn minima_that_do_not_fit_are_cut_unless_word_2010_grows_the_table() {
        let table = |style| {
            Table::default()
                .with_grid(vec![Pt(100.0); 2])
                .with_rows(vec![row(vec![
                    cell(vec![lines(style, 1, "AAAAA")]),
                    cell(vec![lines(style, 1, "AAAAA")]),
                ])])
        };
        let grown = |mode: CompatMode| {
            Document::new(
                DocumentSettings::default()
                    .with_compat_mode(mode)
                    .with_compat_flags([CompatFlag::GrowAutofit]),
            )
        };
        let run_style = || {
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0))
        };
        // Two words of 40.8 pt with their margins in 30 pt, 40.8 pt in Word 2010's mode.
        let (old, style) = document(CompatMode::Word2010);
        let (lines_x, _) = laid(&old, &table(style), (30.0, &[]));
        assert!(at(&lines_x, &[-5.4, 15.0, 35.4]), "{lines_x:?}");
        let mut flagged = grown(CompatMode::Word2010);
        let style = flagged.add_run_style(run_style());
        let (lines_x, _) = laid(&flagged, &table(style), (30.0, &[]));
        assert!(at(&lines_x, &[-5.4, 35.4, 76.2]), "{lines_x:?}");
        // Word 2013's mode leaves Word 2010's option out.
        let mut flagged = grown(CompatMode::Word2013);
        let style = flagged.add_run_style(run_style());
        let (lines_x, _) = laid(&flagged, &table(style), (30.0, &[]));
        assert!(at(&lines_x, &[0.0, 15.0, 30.0]), "{lines_x:?}");
    }

    #[test]
    fn room_before_a_row_s_cells_and_a_nested_table_s_width_count() {
        let (document, style) = document(CompatMode::Word2013);
        // Review of #415: a row that leaves 100 pt before its cell (`w:wBefore`), whose grid
        // column no cell lies in; and a column no cell and no such room lies in keeps the
        // grid's width.
        let before = |width: PreferredWidth| {
            Table::default()
                .with_grid([Pt(80.0), Pt(100.0)])
                .with_rows(vec![
                    row(vec![cell(vec![lines(style, 1, "A")])])
                        .with_grid_before(1)
                        .with_width_before(width),
                ])
        };
        let (lines_x, _) = laid(
            &document,
            &before(PreferredWidth::Points(Pt(100.0))),
            (400.0, &[]),
        );
        assert!(at(&lines_x, &[0.0, 100.0, 116.8]), "{lines_x:?}");
        let (lines_x, _) = laid(&document, &before(PreferredWidth::Auto), (400.0, &[]));
        assert!(at(&lines_x, &[0.0, 80.0, 96.8]), "{lines_x:?}");
        // A nested table 300 pt wide that fits its columns to their content wants its
        // width, which its outer column then holds: 300 + 10.8.
        let inner = Table::default()
            .with_grid([Pt(100.0)])
            .with_props(TableProps::default().with_width(PreferredWidth::Points(Pt(300.0))))
            .with_rows(vec![row(vec![cell(vec![lines(style, 1, "A")])])]);
        let outer = Table::default()
            .with_grid([Pt(100.0)])
            .with_rows(vec![row(vec![cell(vec![
                inner.into(),
                Paragraph::new(style).into(),
            ])])]);
        let (lines_x, _) = laid(&document, &outer, (400.0, &[]));
        assert!(at(&lines_x, &[0.0, 310.8]), "{lines_x:?}");
    }

    #[test]
    fn nested_tables_are_measured_as_they_are_laid_out() {
        let (document, style) = document(CompatMode::Word2013);
        let nested = |props: TableProps, cells: Vec<Cell>| -> Block {
            Table::default()
                .with_grid(vec![Pt(100.0); cells.len()])
                .with_props(props)
                .with_rows(vec![row(cells)])
                .into()
        };
        let holder = |inner: Block, other: &str| {
            Table::default()
                .with_grid(vec![Pt(100.0); 2])
                .with_rows(vec![row(vec![
                    cell(vec![inner, Paragraph::new(style).into()]),
                    cell(vec![lines(style, 1, other)]),
                ])])
        };
        // Review of #415: a nested table 300 pt wide is laid out that wide whatever the
        // room, so its column never gives up any of its 310.8 pt to the next one, which
        // wants more than the room leaves.
        let points = nested(
            TableProps::default().with_width(PreferredWidth::Points(Pt(300.0))),
            vec![cell(vec![lines(style, 1, "A")])],
        );
        let (lines_x, _) = laid(&document, &holder(points, &"A ".repeat(40)), (400.0, &[]));
        assert!(at(&lines_x[..2], &[0.0, 310.8]), "{lines_x:?}");
        // A nested table of two 50 % cells is as wide as its shares need, 67.6 pt, and its
        // column holds it with the outer cell's margins.
        let shares = nested(
            TableProps::default(),
            vec![
                cell(vec![lines(style, 1, "A")]).with_width(PreferredWidth::Percent(50.0)),
                cell(vec![lines(style, 1, "A A A")]).with_width(PreferredWidth::Percent(50.0)),
            ],
        );
        let (lines_x, _) = laid(&document, &holder(shares, "A"), (400.0, &[]));
        assert!(at(&lines_x[..2], &[0.0, 78.4]), "{lines_x:?}");
        // Two different nested tables in one row are each measured as themselves.
        let one = nested(
            TableProps::default(),
            vec![cell(vec![lines(style, 1, "A")])],
        );
        let three = nested(
            TableProps::default(),
            vec![cell(vec![lines(style, 1, "A A A")])],
        );
        let both = Table::default()
            .with_grid(vec![Pt(100.0); 2])
            .with_rows(vec![row(vec![
                cell(vec![one, Paragraph::new(style).into()]),
                cell(vec![three, Paragraph::new(style).into()]),
            ])]);
        let (lines_x, _) = laid(&document, &both, (400.0, &[]));
        assert!(at(&lines_x, &[0.0, 27.6, 72.2]), "{lines_x:?}");
    }

    #[test]
    fn a_width_in_points_no_wrap_and_the_largest_preferred_width_count() {
        let (document, style) = document(CompatMode::Word2013);
        // A table of 300 pt that fits its content is 300 pt wide.
        let fixed_width = Table::default()
            .with_grid(vec![Pt(100.0); 2])
            .with_props(TableProps::default().with_width(PreferredWidth::Points(Pt(300.0))))
            .with_rows(vec![row(vec![
                cell(vec![lines(style, 1, "A")]),
                cell(vec![lines(style, 1, "A")]),
            ])]);
        let (lines_x, _) = laid(&document, &fixed_width, (400.0, &[]));
        assert!(at(&lines_x, &[0.0, 150.0, 300.0]), "{lines_x:?}");
        // A cell that keeps its text on one line needs its widest line, 33.8 pt; the
        // other column takes the rest of 55 pt.
        let no_wrap = Table::default()
            .with_grid(vec![Pt(100.0); 2])
            .with_rows(vec![row(vec![
                cell(vec![lines(style, 1, "A A A")]).with_no_wrap(true),
                cell(vec![lines(style, 1, "A A A")]),
            ])]);
        let (lines_x, _) = laid(&document, &no_wrap, (55.0, &[]));
        assert!(at(&lines_x, &[0.0, 33.8, 55.0]), "{lines_x:?}");
        // Of the preferred widths of a column's cells, the largest counts, neither the
        // first nor the last.
        let preferred_row = |width: f64| {
            row(vec![
                cell(vec![lines(style, 1, "A")]).with_width(PreferredWidth::Points(Pt(width))),
            ])
        };
        let preferred = Table::default().with_grid([Pt(100.0)]).with_rows(vec![
            preferred_row(50.0),
            preferred_row(72.0),
            preferred_row(60.0),
        ]);
        let (lines_x, _) = laid(&document, &preferred, (400.0, &[]));
        assert!(at(&lines_x, &[0.0, 72.0]), "{lines_x:?}");
        // Room before a row's cells narrower than the grid's column sets that column.
        let before = Table::default()
            .with_grid([Pt(80.0), Pt(100.0)])
            .with_rows(vec![
                row(vec![cell(vec![lines(style, 1, "A")])])
                    .with_grid_before(1)
                    .with_width_before(PreferredWidth::Points(Pt(50.0))),
            ]);
        let (lines_x, _) = laid(&document, &before, (400.0, &[]));
        assert!(at(&lines_x, &[0.0, 50.0, 66.8]), "{lines_x:?}");
    }

    #[test]
    fn a_cell_s_text_runs_between_its_margins_over_borders_inside_them() {
        // Word's renders of E-table-autofit-*: in Word 2013's mode a cell's text takes its
        // column less its margins where its borders do not reach past them. Five `A` of
        // 30 pt fit a column of 40.8 pt with 6 pt borders on one line.
        let (document, style) = document(CompatMode::Word2013);
        let table = Table::default()
            .with_grid([Pt(40.8)])
            .with_props(fixed_props().with_borders(borders(6.0)))
            .with_rows(vec![row(vec![cell(vec![lines(style, 1, "AAAAA")])])]);
        let (_, bands) = laid(&document, &table, (400.0, &[]));
        let rows: Vec<f64> = glyphs(&bands[0]).iter().map(|(_, y, _)| *y).collect();
        assert_eq!(rows.len(), 1, "{rows:?}");
    }

    #[test]
    fn grown_nested_tables_hidden_cells_and_no_wrap_in_points_count_as_laid_out() {
        // Re-check of #415: in Word 2010's mode with `growAutofit`, a nested table of 40 pt
        // whose two words need 81.6 pt keeps its minima, and is measured so: its outer
        // column holds it with the outer cell's margins.
        let mut grown = Document::new(
            DocumentSettings::default()
                .with_compat_mode(CompatMode::Word2010)
                .with_compat_flags([CompatFlag::GrowAutofit]),
        );
        let style = grown.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let nested: Block = Table::default()
            .with_grid(vec![Pt(20.0); 2])
            .with_props(TableProps::default().with_width(PreferredWidth::Points(Pt(40.0))))
            .with_rows(vec![row(vec![
                cell(vec![lines(style, 1, "AAAAA")]),
                cell(vec![lines(style, 1, "AAAAA")]),
            ])])
            .into();
        let outer = Table::default()
            .with_grid(vec![Pt(100.0); 2])
            .with_rows(vec![row(vec![
                cell(vec![nested, Paragraph::new(style).into()]),
                cell(vec![lines(style, 1, &"A ".repeat(40))]),
            ])]);
        let (lines_x, _) = laid(&grown, &outer, (400.0, &[]));
        assert!(lines_x[1] - lines_x[0] >= 92.4 - 1e-9, "{lines_x:?}");
        let (document, style) = document(CompatMode::Word2013);
        // A cell that hides its mark and has no content needs nothing, its preferred width
        // neither.
        let hidden = Table::default().with_grid([Pt(100.0)]).with_rows(vec![
            row(vec![cell(vec![lines(style, 1, "A")])]),
            row(vec![
                Cell::default()
                    .with_hide_mark(true)
                    .with_width(PreferredWidth::Points(Pt(200.0)))
                    .with_blocks([Paragraph::new(style).into()]),
            ]),
        ]);
        let (lines_x, _) = laid(&document, &hidden, (400.0, &[]));
        assert!(at(&lines_x, &[0.0, 16.8]), "{lines_x:?}");
        // `w:noWrap` with a preferred width in percent keeps the text on one line, the
        // cell's share widened to hold it: 33.8 pt of the 55 pt table.
        let shared_no_wrap = Table::default()
            .with_grid(vec![Pt(100.0); 2])
            .with_props(TableProps::default().with_width(PreferredWidth::Points(Pt(55.0))))
            .with_rows(vec![row(vec![
                cell(vec![lines(style, 1, "A A A")])
                    .with_no_wrap(true)
                    .with_width(PreferredWidth::Percent(10.0)),
                cell(vec![lines(style, 1, "A")]),
            ])]);
        let (lines_x, _) = laid(&document, &shared_no_wrap, (400.0, &[]));
        assert!(lines_x[1] - lines_x[0] >= 33.8 - 1e-9, "{lines_x:?}");
        // `w:noWrap` with a preferred width in points is ignored: the cell takes its 20 pt.
        let fixed_no_wrap = Table::default()
            .with_grid(vec![Pt(100.0); 2])
            .with_rows(vec![row(vec![
                cell(vec![lines(style, 1, "A A A")])
                    .with_no_wrap(true)
                    .with_width(PreferredWidth::Points(Pt(20.0))),
                cell(vec![lines(style, 1, "A")]),
            ])]);
        let (lines_x, _) = laid(&document, &fixed_no_wrap, (400.0, &[]));
        assert!(at(&lines_x, &[0.0, 20.0, 36.8]), "{lines_x:?}");
    }
}
