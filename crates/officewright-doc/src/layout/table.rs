//! Tables as IR tables: the grid, rows and cells with their properties in effect, table
//! styles and their conditional formats applied, also to the paragraphs and runs of the
//! cells (through the formatting in effect), and the borders, cell margins and look of a
//! row's table property exceptions (`w:tblPrEx`). The other table properties of those
//! exceptions and, but for the cell margins, of a style's conditional formats, and the
//! properties the IR has no place for yet are not applied; each is listed.

use std::iter::Peekable;
use std::ops::Range;

use officewright_core::Pt;
use officewright_layout::ReportKind;
use officewright_layout::ir;

use super::paragraph::border;
use super::{Once, Step, Translator};
use crate::model::{
    Block, Border, BorderStyle, CellMerge, HeightRule, HorizontalAlignment, PositionAnchor,
    RowContent, Table, TableBorders, TableCell, TableCellProperties, TableContent,
    TableJustification, TableLayout, TableOverlap, TablePosition, TableProperties, TableRow,
    TableWidth, TextDirection, VerticalAlignment, VerticalJustification,
};

impl<'a> Translator<'a> {
    /// Tables that nothing separates, one or more, as one IR table, or none when they have
    /// no rows or are nested deeper than the IR allows; both are listed.
    ///
    /// Word joins tables with no paragraph between them into one: its re-saved copy of
    /// `word-rules/E-table-header-repeat-off.docx`, case 03, has one table of 35 rows where
    /// the document has a table of 32 and one of 3, and its render lays the second
    /// table's rows out right after the first's (#701). The joined table takes the first
    /// table's properties; its grid has a column between each two edges of the tables'
    /// grids; and the rows of each later table keep that table's borders, cell margins
    /// and shading, which Word's copy writes as their row exceptions (`w:tblPrEx`). Other
    /// table properties of a later table that differ from the first's are listed. The
    /// caller passes the tables Word joins ([`crate::model::JoinedTables`]), or one.
    pub(super) fn tables(&mut self, tables: &[Table<'a>]) -> Option<ir::Table> {
        if self.table_depth >= ir::MAX_TABLE_DEPTH {
            self.leave_out(ReportKind::FeatureUnsupported, || {
                format!(
                    "a table nested more than {} deep is left out",
                    ir::MAX_TABLE_DEPTH
                )
            });
            return None;
        }
        // What is built before and after the rows is built in functions of their own, so
        // that its temporaries take no room in this frame, which every nested table
        // repeats (#187).
        let (tables, parts, grid) = self.parts(tables);
        let props = &parts.first()?.props;
        self.table_depth += 1;
        let mut rows = Vec::new();
        // The row with cells before the one translated, and those from it on.
        let mut previous = None;
        let mut ahead = rows_with_cells(&tables);
        for (&table, part) in tables.iter().zip(&parts) {
            for content in table.content() {
                // A bookmark between rows starts at the next paragraph, the row's first.
                let row = match content {
                    TableContent::Row(row) => row,
                    TableContent::BookmarkStart(start) => {
                        self.bookmark_before(start);
                        continue;
                    }
                    _ => continue,
                };
                self.path
                    .extend([Step::Field("rows"), Step::Index(rows.len())]);
                let this = ahead.next_if(|(_, next)| next.place().1 == row.place().1);
                let ends = [rows.is_empty(), ahead.peek().is_none()];
                let exceptional = self.row_table_props(row, &part.props, props, ends);
                let own = exceptional.as_deref().unwrap_or(&part.props);
                let join = (parts.len() > 1 || exceptional.is_some()).then(|| {
                    // A row without cells, which is left out, has nothing to place.
                    let next = this.and_then(|_| ahead.peek().copied());
                    let previous = this.and(previous);
                    Join::new(part, own, &parts, [previous, next])
                });
                previous = this.or(previous);
                if let Some(row) = self.row(row, own, &part.starts, join.as_ref()) {
                    rows.push(row);
                }
                self.path.truncate(self.path.len().saturating_sub(2));
            }
        }
        self.table_depth -= 1;
        self.finish_table(parts, grid, rows)
    }

    /// The tables to join, those without rows left out and listed when there are more
    /// than one, with their parts and the grid of the table they make; the table
    /// properties of a later table that the joined table does not keep are listed.
    #[inline(never)]
    fn parts(&mut self, tables: &[Table<'a>]) -> (Vec<Table<'a>>, Vec<Part>, Vec<Pt>) {
        // A table without rows is left out of those joined, as it is on its own, so that
        // it gives the joined table no properties.
        let tables: Vec<Table<'a>> = match tables {
            [_] => tables.to_vec(),
            _ => {
                let kept: Vec<Table<'a>> = tables
                    .iter()
                    .copied()
                    .filter(|&table| rows_of(table) > 0)
                    .collect();
                for _ in kept.len()..tables.len() {
                    self.leave_out(ReportKind::FeatureUnsupported, || {
                        "a table without rows is left out".into()
                    });
                }
                kept
            }
        };
        let mut parts: Vec<Part> = tables.iter().map(|&table| self.part(table)).collect();
        let grid = match parts.as_mut_slice() {
            [only] => std::mem::take(&mut only.grid),
            parts => joined_grid(parts),
        };
        let loses = parts.split_first().is_some_and(|(first, later)| {
            later
                .iter()
                .any(|part| !takes_the_props_of(&part.props, &first.props))
        });
        if loses {
            self.leave_out(ReportKind::FeatureUnsupported, || JOINED_PROPERTIES.into());
        }
        (tables, parts, grid)
    }

    /// The table of these rows, with the first part's properties, or none when it has no
    /// rows; that is listed.
    #[inline(never)]
    fn finish_table(
        &mut self,
        parts: Vec<Part>,
        grid: Vec<Pt>,
        mut rows: Vec<ir::Row>,
    ) -> Option<ir::Table> {
        // A vector keeps the room it grew to; a long table would keep it.
        rows.shrink_to_fit();
        if rows.is_empty() {
            self.leave_out(ReportKind::FeatureUnsupported, || {
                "a table without rows is left out".into()
            });
            return None;
        }
        let props = parts.into_iter().next()?.props;
        Some(new_table(props, grid, rows))
    }

    /// A table's properties and grid, and where its grid's columns start and its last
    /// ends.
    #[inline(never)]
    fn part(&mut self, table: Table<'a>) -> Part {
        let props = self.table_props(table);
        // The reader reads w:gridCol as ST_TwipsMeasure, which has no negative widths.
        let grid: Vec<Pt> = table
            .grid_columns()
            .map(Option::unwrap_or_default)
            .collect();
        // Where each column of the grid starts, from the grid's start, and where the last
        // ends: a cell's width is the difference of two, found in one step whatever its
        // span, so that the widths of a table's cells cost one step each.
        let starts: Vec<f64> = std::iter::once(0.0)
            .chain(grid.iter().scan(0.0, |end, width| {
                #[cfg(test)]
                super::work(|work| work.cell_widths += 1);
                *end += width.0;
                Some(*end)
            }))
            .collect();
        Part {
            props,
            grid,
            starts,
            edges: Vec::new(),
        }
    }

    /// The properties of a table, its style listed when it has one.
    #[inline(never)]
    fn table_props(&mut self, table: Table<'a>) -> ir::TableProps {
        let properties = self.formats.table_properties(table);
        let left_out = self.formats.conditional_table_properties_left_out(table);
        if !left_out.is_empty() {
            self.leave_out(ReportKind::FeatureUnsupported, || {
                format!(
                    "the table properties ({}) of the table style's conditional formats are not applied",
                    left_out.join(", ")
                )
            });
        }
        ir::TableProps::default()
            .with_width(preferred(properties.width()))
            .with_layout(match properties.layout() {
                Some(TableLayout::Fixed) => ir::TableLayout::Fixed,
                _ => ir::TableLayout::Autofit,
            })
            .with_indent(length(properties.indentation()).unwrap_or_default())
            .with_alignment(alignment(properties.justification()))
            .with_cell_margins(table_margins(properties.cell_margins()))
            .with_cell_spacing(spacing(properties.cell_spacing()))
            .with_borders(self.table_borders(properties.borders()))
            .with_shading(
                properties
                    .shading()
                    .and_then(|shading| self.shading(shading)),
            )
            .with_position(
                properties
                    .position()
                    .filter(|_| self.floats_here(&properties))
                    .map(|written| position(written, properties.overlap())),
            )
            .with_bidi_visual(properties.right_to_left().unwrap_or(false))
    }

    /// The borders of a table, or those in effect for one of its rows.
    fn table_borders(&mut self, borders: Option<&TableBorders>) -> ir::TableBorders {
        ir::TableBorders::default()
            .with_top(self.side(borders.and_then(TableBorders::top), false))
            .with_start(self.side(borders.and_then(TableBorders::start), false))
            .with_bottom(self.side(borders.and_then(TableBorders::bottom), false))
            .with_end(self.side(borders.and_then(TableBorders::end), false))
            .with_inside_horizontal(
                self.side(borders.and_then(TableBorders::inside_horizontal), false),
            )
            .with_inside_vertical(self.side(borders.and_then(TableBorders::inside_vertical), false))
    }

    /// The properties of a row's table with the borders and the cell margins of the row's
    /// own table property exceptions (`w:tblPrEx`) over them, side by side; none for a row
    /// without either. `table` are the properties of the row's own table, `joined` those of
    /// the table it is joined into, and `ends` says whether the row is that one's first and
    /// last. The exceptions that are not applied are listed; their look is, in the formatting
    /// in effect. Where the cells stand apart, the outline round them is the joined table's,
    /// so the row's own outer borders beside it are listed too.
    ///
    /// Word looks for a cell's border in the cell, then in the table style, then in these
    /// exceptions, then in the table (MS-OI29500 §17.4.66(a)). It saves the tables it joins as
    /// one table whose rows carry what their own table had otherwise so, and its references
    /// are drawn from those copies: borders (`word-rules/E-table-header-repeat-off.docx`, case
    /// 03) and cell margins (`E-table-cell-margins-nil.docx`, where the table has them too).
    /// Hypotheses: that the cell margins of any other row count the same way, and that the
    /// style the note puts before the exceptions is what its conditional formats give the
    /// cells, so that a row's borders go over those the style gives the whole table
    /// (`w:tblBorders`).
    ///
    /// A function of its own, boxed, for the reason [`close`] is.
    #[inline(never)]
    fn row_table_props(
        &mut self,
        row: TableRow<'a>,
        table: &ir::TableProps,
        joined: &ir::TableProps,
        ends: [bool; 2],
    ) -> Option<Box<ir::TableProps>> {
        let exceptions = row.table_property_exceptions();
        let written = exceptions.borders().is_some();
        let own = (written || exceptions.cell_margins().is_some()).then(|| {
            let (borders, margins) = self.formats.row_borders_and_margins(row, &exceptions);
            let borders = self.table_borders(borders.as_ref());
            (borders, table_margins(margins.as_ref()))
        });
        let mut left_out = exceptions_left_out(&exceptions, joined, ends[0]);
        if let Some((borders, _)) = own.filter(|_| written && joined.cell_spacing().0 > 0.0) {
            if !same_outline(&borders, &joined.borders(), ends) {
                left_out.push("outer borders");
            }
        }
        if !left_out.is_empty() {
            self.leave_out(ReportKind::FeatureUnsupported, || {
                format!(
                    "the row's table property exceptions ({}) are not applied; the table's are used",
                    left_out.join(", ")
                )
            });
        }
        let (borders, margins) = own?;
        Some(Box::new(
            table
                .clone()
                .with_borders(borders)
                .with_cell_margins(margins),
        ))
    }

    /// Whether a table of these properties floats here: Word ignores a `w:tblpPr` in a
    /// note (MS-OI29500 §17.4.57(b)).
    fn floats_here(&self, properties: &TableProperties) -> bool {
        !self.in_note && properties.position().is_some_and(TablePosition::floats)
    }

    /// A row, or none when it has no cells; that is listed. `table` are its table's
    /// properties with its own exceptions; `starts` are where the columns of the table's grid
    /// start, and where its last ends; `join` places the row in the table its table is
    /// joined into, if it is, or that its exceptions differ from.
    fn row(
        &mut self,
        row: TableRow<'a>,
        table: &ir::TableProps,
        starts: &[f64],
        join: Option<&Join<'_>>,
    ) -> Option<ir::Row> {
        let head = self.row_head(row, table);
        // The column of the table's grid the next cell starts at.
        let mut column = usize::from(head.grid_before());
        // The column of the table's grid the last cell starts at.
        let mut open_from = column;
        // Whether the last paragraph mark of every cell is deleted or moved away as a
        // tracked change. Word marks them so in a row it deletes, and nothing else marks
        // a row it moves away: its w:trPr has no w:moveFrom (ECMA-376 Part 1, §17.13.5),
        // as LibreOffice's TC-table-rowDND.docx, written by Word, shows.
        let mut gone = true;
        let mut cells: Vec<ir::Cell> = Vec::new();
        // The last cell, kept out of `cells` while the cells after it may widen it.
        let mut open: Option<ir::Cell> = None;
        // In tests, where the last cell's blocks were built.
        #[cfg(test)]
        let mut built_at = 0;
        // The columns each cell built covers, with those of the cells that continue it.
        let mut covers = merged_spans(row).into_iter();
        for content in row.content() {
            // A bookmark between cells starts at the next paragraph, the next cell's first.
            let cell = match content {
                RowContent::Cell(cell) => cell,
                RowContent::BookmarkStart(start) => {
                    self.bookmark_before(start);
                    continue;
                }
                _ => continue,
            };
            let (span, continues, properties) = self.merge(cell);
            // A cell that continues a horizontal merge (`w:hMerge`, ISO/IEC 29500-4
            // §14.4.13) widens the cell before it, as a span does. The widened cell is
            // moved, never copied: a copy per continuing cell costs the content times
            // the cells.
            if continues {
                if let Some(last) = open.take() {
                    let widened = last.grid_span().saturating_add(span);
                    open = Some(last.with_grid_span(widened));
                    // The cells after it start past the columns it covers. The cell it
                    // widens was built with the text width of all of them.
                    column = column.saturating_add(usize::from(span));
                    #[cfg(test)]
                    if open
                        .as_ref()
                        .is_some_and(|cell| cell.blocks().as_ptr().addr() != built_at)
                    {
                        super::work(|work| work.cell_copies += 1);
                    }
                    if has_content(cell) {
                        self.path
                            .extend([Step::Field("cells"), Step::Index(cells.len())]);
                        self.leave_out(ReportKind::FeatureUnsupported, || {
                            "the content of a cell that continues a horizontal merge is left out"
                                .into()
                        });
                        self.path.truncate(self.path.len().saturating_sub(2));
                    }
                    continue;
                }
            }
            close(&mut cells, &mut open, join, open_from);
            self.path
                .extend([Step::Field("cells"), Step::Index(cells.len())]);
            open_from = column;
            let end = column.saturating_add(usize::from(span));
            let at = |index: usize| {
                starts
                    .get(index.min(starts.len().saturating_sub(1)))
                    .copied()
                    .unwrap_or_default()
            };
            let at_start = column == usize::from(head.grid_before());
            // The cell's text is as wide as all the columns it covers once the cells that
            // continue its horizontal merge widen it: the layout lays it out so, and Word
            // places the horizontal rules in it across that width, as its reference of
            // `word-rules/E-rule-hmerge.docx` shows (#683).
            let covered = column.saturating_add(usize::from(covers.next().unwrap_or(span)));
            // The row's last cell, wherever the row ends, and the one at the end of the grid,
            // past which cells have no width.
            let at_end = covers.len() == 0 || covered >= starts.len().saturating_sub(1);
            let props = join.map_or(table, |join| join.joined);
            let width = at(covered) - at(column) - spaced(props, at_start, at_end);
            #[cfg(test)]
            super::work(|work| work.cell_widths += 1);
            column = end;
            let built = self.cell(cell, &properties, (span, Pt(width)), &table.cell_margins());
            gone &= self.ends_deleted;
            #[cfg(test)]
            {
                built_at = built.blocks().as_ptr().addr();
            }
            open = Some(built);
            self.path.truncate(self.path.len().saturating_sub(2));
        }
        close(&mut cells, &mut open, join, open_from);
        cells.shrink_to_fit();
        if cells.is_empty() {
            self.leave_out(ReportKind::FeatureUnsupported, || {
                "a row without cells is left out".into()
            });
            return None;
        }
        if gone {
            self.report_once(Once::DeletedRow, DELETED_ROW);
        }
        Some(finish_row(head, cells, join, column))
    }

    /// A row's properties as an IR row without its cells; what the IR has no place for
    /// is listed.
    #[inline(never)]
    fn row_head(&mut self, row: TableRow<'a>, table: &ir::TableProps) -> ir::Row {
        let properties = self.formats.row_properties(row);
        if properties.deleted == Some(true) {
            self.report_once(Once::DeletedRow, DELETED_ROW);
        }
        // The IR's row has no alignment or cell spacing of its own: Word writes the
        // table's into every row it saves, so only a row whose own differ is listed.
        if properties
            .justification()
            .is_some_and(|justification| alignment(Some(justification)) != table.alignment())
        {
            self.leave_out(ReportKind::FeatureUnsupported, || {
                "the row's own alignment is not applied; the table's is used".into()
            });
        }
        if properties
            .cell_spacing()
            .is_some_and(|written| spacing(Some(written)) != table.cell_spacing())
        {
            self.leave_out(ReportKind::FeatureUnsupported, || {
                "the row's own cell spacing is not applied; the table's is used".into()
            });
        }
        if properties.hidden() == Some(true) {
            self.leave_out(ReportKind::FeatureUnsupported, || {
                "the row's hidden end mark (w:hidden) is not applied".into()
            });
        }
        let height = match properties.height() {
            Some(height) => match (height.height(), height.rule()) {
                (None, _) | (_, Some(HeightRule::Auto)) => ir::RowHeight::Auto,
                (Some(value), Some(HeightRule::Exact)) => ir::RowHeight::Exact(value),
                // Without a rule, at least (MS-OI29500 §17.4.80(a)).
                (Some(value), _) => ir::RowHeight::AtLeast(value),
            },
            None => ir::RowHeight::Auto,
        };
        ir::Row::default()
            .with_height(height)
            .with_cant_split(properties.cant_split().unwrap_or(false))
            .with_header(properties.header().unwrap_or(false))
            .with_grid_before(column_count(properties.grid_before()))
            .with_width_before(preferred(properties.width_before()))
            .with_grid_after(column_count(properties.grid_after()))
            .with_width_after(preferred(properties.width_after()))
    }

    /// A cell, with its properties in effect, the span it has so far and the width of the
    /// columns of the grid it spans.
    fn cell(
        &mut self,
        cell: TableCell<'a>,
        properties: &TableCellProperties,
        (span, width): (u16, Pt),
        margins: &ir::CellMargins,
    ) -> ir::Cell {
        let head = self.cell_head(cell, properties, span, margins);
        let inside = head.margins().unwrap_or(*margins);
        let inside = width.0 - inside.start().0 - inside.end().0;
        let outer = std::mem::replace(&mut self.text_width, Pt(inside.max(0.0)));
        let blocks = self.cell_blocks(cell.blocks());
        self.text_width = outer;
        head.with_blocks(blocks)
    }

    /// A cell's properties as an IR cell without its blocks; what the IR has no place
    /// for is listed. `margins` are its row's table's, over which a conditional format of the
    /// table's style may give the cell others.
    #[inline(never)]
    fn cell_head(
        &mut self,
        cell: TableCell<'a>,
        properties: &TableCellProperties,
        span: u16,
        margins: &ir::CellMargins,
    ) -> ir::Cell {
        if properties.deleted == Some(true) {
            self.report_once(
                Once::DeletedCell,
                "a table cell deleted as a tracked change (w:cellDel) is kept, where Word's PDF of the document without markup leaves it out, here and wherever else the document has one",
            );
        }
        if properties.fit_text() == Some(true) {
            self.leave_out(ReportKind::FeatureUnsupported, || {
                "the cell's text fitting (w:tcFitText) is not applied".into()
            });
        }
        let drawn = |border: Option<&Border>| {
            border.is_some_and(|border| {
                !matches!(
                    border.style(),
                    None | Some(BorderStyle::None | BorderStyle::Nil)
                )
            })
        };
        if properties.borders().is_some_and(|borders| {
            drawn(borders.top_left_to_bottom_right()) || drawn(borders.top_right_to_bottom_left())
        }) {
            self.leave_out(ReportKind::FeatureUnsupported, || {
                "the cell's diagonal borders are not drawn".into()
            });
        }
        // A cell has no inner edges for its own w:insideH and w:insideV (ISO/IEC 29500-1,
        // insideH of tcBorders); a table style's reach the cell's sides through the groups
        // of cells its conditional formats apply to (`Formats::cell_properties`).
        let written = properties.borders().map(|borders| borders.sides());
        let conditional = self
            .formats
            .conditional_cell_margins(cell)
            .map(|given| table_margins(Some(&given)));
        let margins = conditional.as_ref().unwrap_or(margins);
        let borders = ir::CellBorders::default()
            .with_top(self.side(written.and_then(TableBorders::top), true))
            .with_start(self.side(written.and_then(TableBorders::start), true))
            .with_bottom(self.side(written.and_then(TableBorders::bottom), true))
            .with_end(self.side(written.and_then(TableBorders::end), true));
        ir::Cell::default()
            .with_width(preferred(properties.width()))
            .with_grid_span(span)
            .with_vertical_merge(match properties.vertical_merge() {
                Some(CellMerge::Restart) => ir::VerticalMerge::Restart,
                Some(CellMerge::Continue) => ir::VerticalMerge::Continue,
                None => ir::VerticalMerge::None,
            })
            // The sides a cell leaves out come from the table.
            .with_margins(
                properties
                    .margins()
                    .map(|written| cell_margins(Some(written), margins, true))
                    .or(conditional),
            )
            .with_borders(borders)
            .with_shading(
                properties
                    .shading()
                    .and_then(|shading| self.shading(shading)),
            )
            .with_vertical_align(match properties.vertical_justification() {
                Some(VerticalJustification::Center) => ir::CellVerticalAlign::Center,
                Some(VerticalJustification::Bottom) => ir::CellVerticalAlign::Bottom,
                // Word does not take both in a cell (MS-OI29500 §17.4.83(a)).
                _ => ir::CellVerticalAlign::Top,
            })
            .with_no_wrap(properties.no_wrap().unwrap_or(false))
            .with_hide_mark(properties.hide_mark().unwrap_or(false))
            .with_text_direction(text_direction(properties.text_direction()))
    }

    /// The blocks of a cell, which end with a paragraph, as the IR asks. Word refuses a
    /// document with a cell that does not (MS-OI29500 2.1.168 b); the translation adds
    /// an empty paragraph, with the mark of the default paragraph style, and lists it.
    fn cell_blocks(&mut self, blocks: impl Iterator<Item = Block<'a>> + 'a) -> Vec<ir::Block> {
        let mut blocks = self.blocks(blocks);
        if !matches!(blocks.last(), Some(ir::Block::Paragraph(_))) {
            blocks.push(self.added_paragraph());
        }
        // Most cells hold one paragraph; a vector keeps room for four after its first
        // push.
        blocks.shrink_to_fit();
        blocks
    }

    /// A cell's span in effect, 1 for none or one out of range, whether it continues a
    /// horizontal merge, and its properties in effect, read once for the cell. They are
    /// boxed, so that they take no room in the frames of the cells' translation, which
    /// recurses.
    #[inline(never)]
    fn merge(&mut self, cell: TableCell<'a>) -> (u16, bool, Box<TableCellProperties>) {
        let properties = Box::new(self.formats.cell_properties(cell));
        let (span, continues) =
            span_and_continues(properties.grid_span(), properties.horizontal_merge());
        (span, continues, properties)
    }

    /// The empty paragraph added to a cell that does not end with one, listed; built
    /// here, so that the format of its mark takes no room in the frames of the cells'
    /// translation, which recurses.
    #[inline(never)]
    fn added_paragraph(&mut self) -> ir::Block {
        self.leave_out(ReportKind::ValueClamped, || {
            "a cell that does not end with a paragraph gets an empty one".into()
        });
        let mark = self.formats.default_mark();
        let mark = self.run_style(&mark);
        ir::Paragraph::new(mark).into()
    }

    /// A border of a table or a cell: none written is `Inherit`. Word looks a cell's
    /// border up in the table when the cell's own is omitted or of style none
    /// (MS-OI29500 2.1.169 a), so a cell's `none` is `Inherit` too; `nil` is no border,
    /// not even the adjacent cell's.
    fn side(&mut self, written: Option<&Border>, in_cell: bool) -> ir::BorderSide {
        let Some(written) = written else {
            return ir::BorderSide::Inherit;
        };
        match written.style() {
            None => ir::BorderSide::Inherit,
            Some(BorderStyle::None) if in_cell => ir::BorderSide::Inherit,
            Some(BorderStyle::None) => ir::BorderSide::None,
            Some(BorderStyle::Nil) => ir::BorderSide::Nil,
            Some(_) => border(self, written).map_or(ir::BorderSide::None, ir::BorderSide::Line),
        }
    }
}

/// How many columns a row leaves before or after its cells; a negative count, or one too
/// large, is 0.
fn column_count(value: Option<i64>) -> u16 {
    value
        .and_then(|value| u16::try_from(value).ok())
        .unwrap_or(0)
}

/// A cell's span, 1 for none or one out of range, and whether it continues a horizontal
/// merge, from its `w:gridSpan` and `w:hMerge`.
fn span_and_continues(grid_span: Option<i64>, merge: Option<CellMerge>) -> (u16, bool) {
    let span = grid_span
        .and_then(|span| u16::try_from(span.max(1)).ok())
        .unwrap_or(1);
    (span, merge == Some(CellMerge::Continue))
}

/// The columns each cell of a row that the row's translation builds covers: its own span
/// with those of the cells after it that continue its horizontal merge (`w:hMerge`), which
/// widen it, in the order of the cells. The row's cells are read ahead once, for their
/// `w:gridSpan` and `w:hMerge` only, which a table style does not give, so that a cell
/// knows the cells that widen it before its blocks are translated. Built here, so that
/// its temporaries take no room in the frame of [`Translator::row`], which recurses.
#[inline(never)]
fn merged_spans(row: TableRow<'_>) -> Vec<u16> {
    let mut spans: Vec<u16> = Vec::new();
    for content in row.content() {
        let RowContent::Cell(cell) = content else {
            continue;
        };
        let (grid_span, merge) = cell.span_and_merge();
        let (span, continues) = span_and_continues(grid_span, merge);
        // As the translation of the row does, a cell that continues a merge widens the
        // cell before it, and a first cell that continues one starts a cell of its own.
        match spans.last_mut() {
            Some(last) if continues => *last = last.saturating_add(span),
            _ => spans.push(span),
        }
    }
    spans
}

/// The entry of a table row deleted or moved away as a tracked change.
const DELETED_ROW: &str = "a table row deleted or moved away as a tracked change (w:del, or w:moveFrom on the marks of its cells) is kept, where Word's PDF of the document without markup leaves it out, here and wherever else the document has one";

/// The entry of the table properties a table joined to the one before it does not keep
/// (#701): its rows take the joined table's, where Word keeps the table's own as their
/// row exceptions (`w:tblPrEx`).
const JOINED_PROPERTIES: &str = "the row's table property exceptions are not applied: the rows of a table that follows another with nothing between them take that table's width, layout, indent, alignment, cell spacing and right-to-left order, its shading where they have none, and, where its cells stand apart, its shading and outer borders whatever theirs are";

/// Two edges of joined grids nearer than this, in points, are one edge.
const SAME_EDGE: f64 = 1e-6;

/// One of the tables [`Translator::tables`] joins: its properties and grid, where its
/// grid's columns start and its last ends, and the joined grid's edge at each of those.
struct Part {
    props: ir::TableProps,
    grid: Vec<Pt>,
    starts: Vec<f64>,
    edges: Vec<usize>,
}

/// Moves the cell kept open, which starts at column `from` of its table's grid, to the
/// row's `cells`, with its span in the joined table when the row is joined. A function of
/// its own, so that the cell takes no room in the frame of [`Translator::row`], which every
/// nested table repeats (#187).
#[inline(never)]
fn close(
    cells: &mut Vec<ir::Cell>,
    open: &mut Option<ir::Cell>,
    join: Option<&Join<'_>>,
    from: usize,
) {
    let Some(done) = open.take() else {
        return;
    };
    cells.push(match join {
        Some(join) => join.cell(done, from),
        None => done,
    });
}

/// A row's head with its cells, placed in the joined table when the row is joined; `end`
/// is its table's column after the last cell. A function of its own for the reason
/// [`close`] is.
#[inline(never)]
fn finish_row(head: ir::Row, cells: Vec<ir::Cell>, join: Option<&Join<'_>>, end: usize) -> ir::Row {
    let Some(join) = join else {
        return head.with_cells(cells);
    };
    let head = join.head(head, end);
    let cells = join.bordered(cells, usize::from(head.grid_before()));
    head.with_cells(cells)
}

/// A row with cells, with the place of its table among those joined.
type PlacedRow<'a> = (usize, TableRow<'a>);

/// The rows with cells of tables joined, or of one, in order: a row without cells is left
/// out ([`Translator::row`]). Boxed, so that it takes little room in the frame of
/// [`Translator::tables`], which every nested table repeats (#187).
#[inline(never)]
fn rows_with_cells<'t, 'a: 't>(
    tables: &'t [Table<'a>],
) -> Peekable<Box<dyn Iterator<Item = PlacedRow<'a>> + 't>> {
    let rows = tables.iter().enumerate();
    let rows = rows.flat_map(|(index, table)| table.rows().map(move |row| (index, row)));
    let rows: Box<dyn Iterator<Item = PlacedRow<'a>> + 't> =
        Box::new(rows.filter(|(_, row)| row.cells().next().is_some()));
    rows.peekable()
}

/// Where a row goes whose table properties may be others than those of the IR's table: a
/// row of a table joined into another (#701), or one with table property exceptions
/// (`w:tblPrEx`), as Word writes the former when it saves the document.
struct Join<'j> {
    /// The joined grid's edge at each edge of the row's table's own grid; empty for a table
    /// that is not joined, whose grid is the IR table's.
    edges: &'j [usize],
    /// The properties of the row's table with the row's exceptions: its cells take its
    /// borders, cell margins and shading, where those are not the joined table's and the
    /// cells have none of their own.
    own: &'j ir::TableProps,
    /// The properties of the joined table, the first table's.
    joined: &'j ir::TableProps,
    /// The columns of the joined table that the cells of the row above take, none for the
    /// first row; found only for a row whose borders are not the joined table's.
    above: Range<usize>,
    /// Those that the cells of the row below take, none for the last row.
    below: Range<usize>,
}

/// The joined grid's edge at edge `own` of the grid of a table with these `edges`; past its
/// end, as far past the joined grid's edge at its end: the cells a row has past its own grid
/// take the joined grid's next columns, and lie past its end where it has no more.
fn joined_edge(edges: &[usize], own: usize) -> usize {
    let last = edges.len().saturating_sub(1);
    match edges.get(own) {
        Some(edge) => *edge,
        None => edges
            .last()
            .copied()
            .unwrap_or_default()
            .saturating_add(own.saturating_sub(last)),
    }
}

/// How many columns of the joined grid lie where `count` columns of the grid of a table with
/// these `edges` lie from column `from`; none where those have no width.
fn joined_columns(edges: &[usize], from: usize, count: usize) -> u16 {
    let end = joined_edge(edges, from.saturating_add(count));
    u16::try_from(end.saturating_sub(joined_edge(edges, from))).unwrap_or(u16::MAX)
}

/// The span in the joined grid of a cell that spans `count` columns from column `from` of
/// the grid of a table with these `edges`: one at least, since every cell takes a column.
fn joined_span(edges: &[usize], from: usize, count: u16) -> u16 {
    joined_columns(edges, from, usize::from(count)).max(1)
}

/// The columns of the joined table that a row's cells take, from the first cell's to the
/// last's, one after the other as the layout places them; `edges` are its table's.
fn covered(row: TableRow<'_>, edges: &[usize]) -> Range<usize> {
    let mut from = usize::from(column_count(row.properties().grid_before()));
    let start = usize::from(joined_columns(edges, 0, from));
    let mut end = start;
    for span in merged_spans(row) {
        end = end.saturating_add(usize::from(joined_span(edges, from, span)));
        from = from.saturating_add(usize::from(span));
    }
    start..end
}

impl<'j> Join<'j> {
    /// The place of a row of `part`, one of `parts`, with the properties `own`, between the
    /// rows with cells before and after it.
    #[inline(never)]
    fn new(
        part: &'j Part,
        own: &'j ir::TableProps,
        parts: &'j [Part],
        beside: [Option<PlacedRow<'_>>; 2],
    ) -> Self {
        let joined = parts.first().map_or(&part.props, |first| &first.props);
        let [above, below] = beside.map(|row| {
            row.filter(|_| own.borders() != joined.borders())
                .and_then(|(table, row)| Some(covered(row, &parts.get(table)?.edges)))
                .unwrap_or_default()
        });
        Self {
            edges: &part.edges,
            own,
            joined,
            above,
            below,
        }
    }

    /// The row's head with its columns before and after its cells in the joined grid;
    /// `end` is the own grid's column after its last cell.
    fn head(&self, head: ir::Row, end: usize) -> ir::Row {
        let before = usize::from(head.grid_before());
        let after = usize::from(head.grid_after());
        head.with_grid_before(joined_columns(self.edges, 0, before))
            .with_grid_after(joined_columns(self.edges, end, after))
    }

    /// Whether the cells stand apart ([`spaced`]): then the layout has frames of the borders
    /// between cells at the table's edges too, and the table's shading in the gaps alone.
    fn apart(&self) -> bool {
        self.joined.cell_spacing().0 > 0.0
    }

    /// A cell of the row that starts at column `from` of the own grid, with its span in the
    /// joined grid and what it takes of its row's cell margins and shading: no shading where
    /// the cells stand apart, since the gaps beside it are the joined table's.
    fn cell(&self, cell: ir::Cell, from: usize) -> ir::Cell {
        let span = joined_span(self.edges, from, cell.grid_span());
        // What differs from the joined table's, for a cell without its own.
        let margins = Some(self.own.cell_margins());
        let margins = margins.filter(|own| *own != self.joined.cell_margins());
        let margins = cell.margins().or(margins);
        let shading = self.own.shading();
        let shading = shading.filter(|_| !self.apart() && shading != self.joined.shading());
        let shading = cell.shading().or(shading);
        cell.with_grid_span(span)
            .with_margins(margins)
            .with_shading(shading)
    }

    /// The cells of the row, the first at column `next` of the joined table, with what they
    /// take of its borders. The columns are counted as the layout counts them, cell after
    /// cell: a cell over columns without a width takes one too.
    fn bordered(&self, cells: Vec<ir::Cell>, mut next: usize) -> Vec<ir::Cell> {
        let last = cells.len().saturating_sub(1);
        let bordered = cells.into_iter().enumerate().map(|(index, cell)| {
            let from = next;
            next = from.saturating_add(usize::from(cell.grid_span()));
            let sides = self.sides(cell.borders(), from..next, [index == 0, index == last]);
            cell.with_borders(sides)
        });
        bordered.collect()
    }

    /// The sides of a cell over these columns of the joined table with those it has none of
    /// from its row's own borders; `ends` says whether it is the row's first and last cell.
    /// A side whose border is the joined table's too is left to the layout, which takes it
    /// from there. A border that is not written is none.
    ///
    /// As the layout does with a table's, a side takes the row's outer border where no cell
    /// lies across from it, and its inside one elsewhere: at the top and bottom of the
    /// joined table and where the row above or below it is shorter. That Word does so with a
    /// row's exceptions is a hypothesis: no reference has their borders in a first row or
    /// beside a shorter one. A side with cells across from a part of it alone takes the
    /// inside border, since the IR's cell has one border a side; where that is the joined
    /// table's, the layout draws the joined table's outer border along the rest of it. Where
    /// the cells stand apart every side takes the inside border, as in the layout.
    fn sides(
        &self,
        sides: ir::CellBorders,
        columns: Range<usize>,
        ends: [bool; 2],
    ) -> ir::CellBorders {
        type Side = fn(&ir::TableBorders) -> ir::BorderSide;
        let (own, joined) = (self.own.borders(), self.joined.borders());
        let side = |written: ir::BorderSide, outer: bool, edge: Side, inside: Side| {
            let taken = if outer && !self.apart() { edge } else { inside };
            match (written, taken(&own)) {
                (ir::BorderSide::Inherit, border) if border == taken(&joined) => written,
                (ir::BorderSide::Inherit, ir::BorderSide::Inherit) => ir::BorderSide::None,
                (ir::BorderSide::Inherit, border) => border,
                _ => written,
            }
        };
        let beside =
            |cells: &Range<usize>| columns.end <= cells.start || cells.end <= columns.start;
        let (above, below) = (beside(&self.above), beside(&self.below));
        let [first, last] = ends;
        let (across, down): (Side, Side) = (|b| b.inside_horizontal(), |b| b.inside_vertical());
        sides
            .with_top(side(sides.top(), above, |b| b.top(), across))
            .with_bottom(side(sides.bottom(), below, |b| b.bottom(), across))
            .with_start(side(sides.start(), first, |b| b.start(), down))
            .with_end(side(sides.end(), last, |b| b.end(), down))
    }
}

/// The grid of tables joined into one: a column between each two edges of their grids,
/// laid side by side from their start; it fills each part's `edges` with the joined
/// grid's edge at each edge of its own.
#[inline(never)]
fn joined_grid(parts: &mut [Part]) -> Vec<Pt> {
    let mut edges: Vec<f64> = parts
        .iter()
        .flat_map(|part| part.starts.iter().copied())
        .collect();
    edges.sort_by(f64::total_cmp);
    edges.dedup_by(|later, earlier| *later - *earlier < SAME_EDGE);
    for part in parts.iter_mut() {
        part.edges = part
            .starts
            .iter()
            .map(|start| edges.partition_point(|edge| *edge < start - SAME_EDGE))
            .collect();
    }
    edges
        .windows(2)
        .map(|pair| match pair {
            [start, end] => Pt(end - start),
            _ => Pt(0.0),
        })
        .collect()
}

/// What the spacing between the cells of a table takes from the columns of one of them, as the
/// layout sets them apart: the spacing at each of its sides and, at the table's edges, the
/// spacing again and the table's outer border there.
fn spaced(table: &ir::TableProps, at_start: bool, at_end: bool) -> f64 {
    let spacing = table.cell_spacing().0;
    if spacing <= 0.0 {
        return 0.0;
    }
    let edge = |at_edge: bool, side: ir::BorderSide| match side {
        _ if !at_edge => 0.0,
        ir::BorderSide::Line(border) if border.style() == ir::BorderStyle::Double => {
            spacing + border.width().0 * 3.0
        }
        ir::BorderSide::Line(border) => spacing + border.width().0,
        _ => spacing,
    };
    let borders = table.borders();
    2.0 * spacing + edge(at_start, borders.start()) + edge(at_end, borders.end())
}

/// How many rows a table has.
fn rows_of(table: Table<'_>) -> usize {
    table
        .content()
        .filter(|content| matches!(content, TableContent::Row(_)))
        .count()
}

/// Whether the rows of a table of properties `own` lose nothing by taking those of the
/// table they are joined into, `joined`, besides the borders, cell margins and shading
/// their cells keep: where cells stand apart, the shading and the outer borders beside them
/// are those of `joined`.
fn takes_the_props_of(own: &ir::TableProps, joined: &ir::TableProps) -> bool {
    own.width() == joined.width()
        && own.layout() == joined.layout()
        && own.indent() == joined.indent()
        && own.alignment() == joined.alignment()
        && own.cell_spacing() == joined.cell_spacing()
        && own.bidi_visual() == joined.bidi_visual()
        && if joined.cell_spacing().0 > 0.0 {
            own.shading() == joined.shading()
                && same_outline(&own.borders(), &joined.borders(), [false, true])
        } else {
            own.shading().is_some() || joined.shading().is_none()
        }
}

/// Whether the outer borders of `own` beside rows are those of `joined`: at their sides and,
/// as `ends` says that the table's first and last are among them, above and below.
fn same_outline(own: &ir::TableBorders, joined: &ir::TableBorders, ends: [bool; 2]) -> bool {
    let [first, last] = ends;
    own.start() == joined.start()
        && own.end() == joined.end()
        && (!first || own.top() == joined.top())
        && (!last || own.bottom() == joined.bottom())
}

/// The names of a row's table property exceptions that are not applied: those but the
/// borders, the cell margins and the look that differ from the properties of the IR's
/// table, `joined`, and a shading whatever it is, even one like the table's. `first` says
/// whether the row is its first: Word takes the width, the layout, when it is fixed, and
/// the indent from the table's first row only, for the whole table, and ignores them in
/// others (MS-OI29500 §17.4.64(a), §17.4.53(a), §17.4.51(a)).
fn exceptions_left_out(
    exceptions: &TableProperties,
    joined: &ir::TableProps,
    first: bool,
) -> Vec<&'static str> {
    let width = exceptions.width().map(|width| preferred(Some(width)));
    let indent = length(exceptions.indentation());
    let own_alignment = exceptions.justification().map(|own| alignment(Some(own)));
    let own_spacing = exceptions.cell_spacing().map(|own| spacing(Some(own)));
    [
        (
            "width",
            first && width.is_some_and(|own| own != joined.width()),
        ),
        (
            "layout",
            first
                && exceptions.layout() == Some(TableLayout::Fixed)
                && joined.layout() != ir::TableLayout::Fixed,
        ),
        (
            "indent",
            first && indent.is_some_and(|own| own != joined.indent()),
        ),
        (
            "alignment",
            own_alignment.is_some_and(|own| own != joined.alignment()),
        ),
        ("shading", exceptions.shading().is_some()),
        (
            "cell spacing",
            own_spacing.is_some_and(|own| own != joined.cell_spacing()),
        ),
    ]
    .into_iter()
    .filter_map(|(name, left_out)| left_out.then_some(name))
    .collect()
}

/// A table of these parts; built here, so that its temporaries take no room in the
/// frame of [`Translator::tables`], which recurses.
#[inline(never)]
fn new_table(props: ir::TableProps, grid: Vec<Pt>, rows: Vec<ir::Row>) -> ir::Table {
    ir::Table::default()
        .with_props(props)
        .with_grid(grid)
        .with_rows(rows)
}

/// A preferred width of a table, a cell or the space before or after a row: automatic
/// when it is written so, as `nil` or as 0 (MS-OI29500 §17.4.63(a), (b) for a table's,
/// §17.4.71(a), (b) for a cell's), or not written; a negative one, which Word does not
/// expect (MS-OI29500 §17.4.87(d)), is automatic too.
fn preferred(width: Option<TableWidth>) -> ir::PreferredWidth {
    match width {
        Some(TableWidth::Length(length)) if length.0 > 0.0 => ir::PreferredWidth::Points(length),
        Some(TableWidth::Percent(percent)) if percent > 0.0 => ir::PreferredWidth::Percent(percent),
        _ => ir::PreferredWidth::Auto,
    }
}

/// A width in points; none for automatic, `nil` and percentages.
fn length(width: Option<TableWidth>) -> Option<Pt> {
    match width {
        Some(TableWidth::Length(length)) => Some(length),
        _ => None,
    }
}

/// A table's alignment between the edges of its column.
fn alignment(justification: Option<TableJustification>) -> ir::TableAlignment {
    match justification {
        Some(TableJustification::Center) => ir::TableAlignment::Center,
        Some(TableJustification::End | TableJustification::Right) => ir::TableAlignment::End,
        _ => ir::TableAlignment::Start,
    }
}

/// A cell spacing: Word gives one in percent or auto no space (MS-OI29500 §17.4.45(a)),
/// and expects every table measurement but the indent to be at least 0 (MS-OI29500
/// §17.4.87(d)), so a negative one is 0.
fn spacing(width: Option<TableWidth>) -> Pt {
    length(width).map_or(Pt(0.0), |length| Pt(length.0.max(0.0)))
}

/// Where a floating table is. Without anchors Word measures from the text across and from
/// the margin down (MS-OI29500 §17.4.57(c)), and always from the left edge (§17.4.57(a));
/// the text is the column across and the paragraph after the table down. It reads 1 twip
/// as 0 (§17.4.57(e)). An alignment wins over a distance. Word places a `w:tblpX` that is
/// not 0 one twip left of it, and a `w:tblpY` from the page or the margins one twip above;
/// a `w:tblpX` of -4 twips is `center` to it and one of -8 `right` (the Word sweep, floating
/// tables, `S8-0420` and `S8-0421` of its family 8). Hypotheses, as no reference
/// shows them: down from the text there is none, so that `w:tblpY` counts there, and
/// `inline` is the top of the paragraph after the table. A negative distance from the text
/// around the table, which Word does not allow (§17.4.57(d)), the reader does not take.
fn position(position: &TablePosition, overlap: Option<TableOverlap>) -> ir::TablePosition {
    // In twips, as the file has them.
    let twips = |distance: Option<Pt>| distance.map_or(0.0, |distance| (distance.0 * 20.0).round());
    // One twip before the value, but for 0; so 1 twip is 0.
    let before = |twips: f64| {
        if twips == 0.0 {
            Pt(0.0)
        } else {
            Pt((twips - 1.0) / 20.0)
        }
    };
    let across = ir::HorizontalAnchor::default()
        .with_relative_to(match position.horizontal_anchor() {
            Some(PositionAnchor::Page) => ir::HorizontalReference::Page,
            Some(PositionAnchor::Margin) => ir::HorizontalReference::Margin,
            Some(PositionAnchor::Text) | None => ir::HorizontalReference::Column,
        })
        .with_placement(match position.horizontal_alignment() {
            Some(alignment) => ir::HorizontalPlacement::Align(match alignment {
                HorizontalAlignment::Left => ir::AnchorHorizontalAlign::Left,
                HorizontalAlignment::Center => ir::AnchorHorizontalAlign::Center,
                HorizontalAlignment::Right => ir::AnchorHorizontalAlign::Right,
                HorizontalAlignment::Inside => ir::AnchorHorizontalAlign::Inside,
                HorizontalAlignment::Outside => ir::AnchorHorizontalAlign::Outside,
            }),
            None => match twips(position.x()) {
                -4.0 => ir::HorizontalPlacement::Align(ir::AnchorHorizontalAlign::Center),
                -8.0 => ir::HorizontalPlacement::Align(ir::AnchorHorizontalAlign::Right),
                x => ir::HorizontalPlacement::Offset(before(x)),
            },
        });
    let reference = match position.vertical_anchor() {
        Some(PositionAnchor::Page) => ir::VerticalReference::Page,
        Some(PositionAnchor::Text) => ir::VerticalReference::Paragraph,
        Some(PositionAnchor::Margin) | None => ir::VerticalReference::Margin,
    };
    let align = |align| (reference, ir::VerticalPlacement::Align(align));
    let from_text = reference == ir::VerticalReference::Paragraph;
    let (reference, placement) = match position.vertical_alignment().filter(|_| !from_text) {
        Some(VerticalAlignment::Inline) => (
            ir::VerticalReference::Paragraph,
            ir::VerticalPlacement::Offset(Pt(0.0)),
        ),
        Some(VerticalAlignment::Top) => align(ir::AnchorVerticalAlign::Top),
        Some(VerticalAlignment::Center) => align(ir::AnchorVerticalAlign::Center),
        Some(VerticalAlignment::Bottom) => align(ir::AnchorVerticalAlign::Bottom),
        Some(VerticalAlignment::Inside) => align(ir::AnchorVerticalAlign::Inside),
        Some(VerticalAlignment::Outside) => align(ir::AnchorVerticalAlign::Outside),
        None => (
            reference,
            ir::VerticalPlacement::Offset(match position.y() {
                // Down from the text the value counts whole, but for 1 twip.
                y if from_text => y.filter(|_| twips(y) != 1.0).unwrap_or_default(),
                y => before(twips(y)),
            }),
        ),
    };
    ir::TablePosition::default()
        .with_horizontal(across)
        .with_vertical(
            ir::VerticalAnchor::default()
                .with_relative_to(reference)
                .with_placement(placement),
        )
        .with_distances(
            ir::Insets::default()
                .with_left(position.left_from_text().unwrap_or_default())
                .with_top(position.top_from_text().unwrap_or_default())
                .with_right(position.right_from_text().unwrap_or_default())
                .with_bottom(position.bottom_from_text().unwrap_or_default()),
        )
        // Without a distance at a side Word still keeps text 10 twips from the table (the
        // Word sweep, floating tables, rule b.6). Whether that is the width of the border is
        // open: every case there has a border of 10 twips.
        .with_text_gap(Pt(0.5))
        .with_allow_overlap(overlap != Some(TableOverlap::Never))
}

/// Whether a cell holds anything but a single empty paragraph.
fn has_content(cell: TableCell<'_>) -> bool {
    let mut blocks = cell.blocks();
    match (blocks.next(), blocks.next()) {
        (None, _) => false,
        (Some(Block::Paragraph(paragraph)), None) => paragraph.inlines().next().is_some(),
        _ => true,
    }
}

/// A table's cell margins, or those in effect for one of its rows or cells.
fn table_margins(written: Option<&crate::model::CellMargins>) -> ir::CellMargins {
    cell_margins(written, &ir::CellMargins::default(), false)
}

/// Cell margins: those written, the others from `below`: the table's for a cell
/// (`of_cell`), the IR's defaults, which are Word's, for a table.
///
/// A margin of the table written as a percentage, automatic or `nil` is 0: Word reads
/// percent and auto so at the start and end (MS-OI29500 2.1.146 a, 2.1.125 a), as the
/// IR's `CellMargins` describes, and its render of `word-rules/E-table-cell-margins-nil`
/// starts and ends the text at the cell's edge for `nil` too, where the table style's
/// margins are 10 pt; at the top and bottom, where the IR's defaults are 0 already,
/// they are taken so as well. A side of a cell's own `w:tcMar` that is not a length
/// comes from the table: Word ignores `nil` there (MS-OI29500 §17.4.2(a), §17.4.10(a),
/// §17.4.77(a), and the same note for the start), and its render of
/// `word-rules/E-table-cell-margins` starts the text of cells whose margins are of type
/// `pct` and `auto` where it starts that of a cell without margins of its own. At the
/// top and bottom such a side reaches here only when the table style gives none there:
/// otherwise the cell's properties in effect have the style's.
fn cell_margins(
    written: Option<&crate::model::CellMargins>,
    below: &ir::CellMargins,
    of_cell: bool,
) -> ir::CellMargins {
    let Some(written) = written else {
        return *below;
    };
    let side = |width: Option<TableWidth>, default: Pt| match width {
        Some(TableWidth::Length(length)) => Pt(length.0.max(0.0)),
        None => default,
        Some(_) if of_cell => default,
        Some(_) => Pt(0.0),
    };
    ir::CellMargins::default()
        .with_top(side(written.top(), below.top()))
        .with_start(side(written.start(), below.start()))
        .with_bottom(side(written.bottom(), below.bottom()))
        .with_end(side(written.end(), below.end()))
}

fn text_direction(direction: Option<TextDirection>) -> ir::TextDirection {
    match direction {
        None | Some(TextDirection::LeftToRightTopToBottom) => {
            ir::TextDirection::LeftToRightTopToBottom
        }
        Some(TextDirection::TopToBottomRightToLeft) => ir::TextDirection::TopToBottomRightToLeft,
        Some(TextDirection::BottomToTopLeftToRight) => ir::TextDirection::BottomToTopLeftToRight,
        Some(TextDirection::LeftToRightTopToBottomRotated) => {
            ir::TextDirection::LeftToRightTopToBottomRotated
        }
        Some(TextDirection::TopToBottomRightToLeftRotated) => {
            ir::TextDirection::TopToBottomRightToLeftRotated
        }
        Some(TextDirection::TopToBottomLeftToRightRotated) => {
            ir::TextDirection::TopToBottomLeftToRightRotated
        }
    }
}
