//! The floating tables of the body (`crate::ir::TablePosition`): each is drawn on the page
//! of the first line of the paragraph after it, its anchor, where its position says
//! ([`display::table_position`]), and the lines of that paragraph and of those after it on
//! the page go around it as around a picture wrapped square (`crate::wrap`). Word's
//! renders of `E-table-float-align` and `E-table-float-center-margins` show the text at
//! its two sides, on the same lines, and those of `form-gsa-pacs-series-form` and
//! `form-gsa-reseller-form` the lines before a table 23.75 pt below its paragraph's top
//! above it, and the others below it, since it leaves them no room beside it.
//!
//! A table that does not fit on the page of its paragraph is laid out in the text before
//! the paragraph, cut between its rows as any table is, which is reported: one measured
//! from the paragraph that would reach below the body, and one measured from the page or
//! the margins that is taller than the page. With either go all the tables measured from
//! the paragraph, which it moves down, so that they keep their order. Hypotheses, as no
//! reference shows such a table: Word cuts it too, but may have text beside its last rows.

use super::{Flowed, PageSink, Pager, Repeats, page_box};
use crate::display::{self, PageBox};
use crate::error::Result;
use crate::ir::{PageSetup, TablePosition, VerticalReference};
use crate::tables::{self, Context, Drawn, Prepared};
use crate::wrap::Exclusion;

/// A floating table laid out for the page of the paragraph after it.
pub(super) struct FloatingTable {
    /// Its place in the flow.
    index: usize,
    position: TablePosition,
    pub(super) drawn: Drawn,
    /// Its left and right edges ([`Prepared::edges`]).
    edges: (f64, f64),
    /// The number of the page it is laid out for, when a `PAGE` field in it shows it.
    page: Option<u32>,
}

/// Where a floating table goes on the current page.
pub(super) struct TablePlace {
    /// How far right and down the page it is drawn.
    pub(super) at: (f64, f64),
    /// What it keeps text out of.
    pub(super) exclusion: Exclusion,
}

impl<'d, S: PageSink> Pager<'d, '_, '_, S> {
    /// Whether item `index` of `flow` is a table drawn with the paragraph after it.
    pub(super) fn floats(&self, flow: &[Flowed<'_>], index: usize) -> bool {
        flow.get(index).is_some_and(|flowed| flowed.floats) && !self.tables_in_text.contains(&index)
    }

    /// The item of `flow` before item `index`, past the tables that float there.
    pub(super) fn item_before(&self, flow: &[Flowed<'_>], index: usize) -> Option<usize> {
        (0..index).rev().find(|&before| !self.floats(flow, before))
    }

    /// The item of `flow` after item `index`, past the tables that float there.
    pub(super) fn item_after<'f>(
        &self,
        flow: &'f [Flowed<'d>],
        index: usize,
    ) -> Option<&'f Flowed<'d>> {
        (index + 1..flow.len())
            .find(|&after| !self.floats(flow, after))
            .and_then(|after| flow.get(after))
    }

    /// The first of the tables right before paragraph `index` of `flow` that are anchored
    /// to it, whether they float or are laid out in the text, or `index` itself.
    pub(super) fn first_table_of(flow: &[Flowed<'_>], index: usize) -> usize {
        (0..index)
            .rev()
            .take_while(|&before| flow.get(before).is_some_and(|flowed| flowed.floats))
            .last()
            .unwrap_or(index)
    }

    /// Lays out the floating tables of paragraph `index` of `flow` for the current page
    /// into `tables`, but for those that show the same there as where they were laid out
    /// before.
    pub(super) fn lay_out_floating(
        &mut self,
        flow: &[Flowed<'d>],
        index: usize,
        tables: &mut Option<Vec<FloatingTable>>,
    ) -> Result<()> {
        if let Some(tables) = tables {
            let shown = self.pages.last().map(|page| page.number);
            for table in tables
                .iter_mut()
                .filter(|table| table.page.is_some() && table.page != shown)
            {
                if let Some(again) = self.floating_table(flow, table.index)? {
                    *table = again;
                }
            }
            return Ok(());
        }
        let mut laid = Vec::new();
        for table in Self::first_table_of(flow, index)..index {
            if self.floats(flow, table) {
                laid.extend(self.floating_table(flow, table)?);
            }
        }
        *tables = Some(laid);
        Ok(())
    }

    /// Table `index` of `flow` laid out for the current page.
    fn floating_table(
        &mut self,
        flow: &[Flowed<'d>],
        index: usize,
    ) -> Result<Option<FloatingTable>> {
        let Some((flowed, table, labels)) = flow.get(index).and_then(|flowed| {
            let (table, labels) = flowed.table()?;
            Some((flowed, table, labels))
        }) else {
            return Ok(None);
        };
        let Some(position) = table.props().position().copied() else {
            return Ok(None);
        };
        let width = self.body()?.width;
        let values = self.field_values(flowed.section);
        let mut measured = tables::Measured::new();
        let mut context = Context {
            document: self.document,
            fonts: &mut *self.fonts,
            shaper: &mut *self.shaper,
            leaders: &mut self.leaders,
            values: Some(&values),
            measured: &mut measured,
        };
        let prepared = Prepared::floating(table, labels, width, &flowed.location, &mut context);
        let (drawn, _) = prepared.whole(&mut context);
        Ok(Some(FloatingTable {
            index,
            position,
            drawn,
            edges: prepared.edges(),
            page: Repeats::new(table.rows()).page_field.then_some(values.page),
        }))
    }

    /// Where `tables` go on the current page when the top of their paragraph is at `top`.
    pub(super) fn table_places(&self, tables: &[FloatingTable], top: f64) -> Vec<TablePlace> {
        let Some(page) = self.current_page_box() else {
            return Vec::new();
        };
        tables
            .iter()
            .map(|table| {
                let (left, right) = table.edges;
                let height = table.drawn.height.0;
                let at =
                    display::table_position(&table.position, &page, (left, right, height), top);
                TablePlace {
                    at,
                    exclusion: Exclusion::around_table(
                        (at.0 + left, at.0 + right),
                        (at.1, at.1 + height),
                        table.position.distances(),
                    ),
                }
            })
            .collect()
    }

    /// The current page's box, by the section it started in.
    fn current_page_box(&self) -> Option<PageBox> {
        let page = self.pages.last()?;
        let setup = self
            .document
            .sections()
            .get(page.section)
            .map_or_else(PageSetup::default, |section| *section.page());
        Some(page_box(&setup, page.number))
    }

    /// Leaves in the text the tables that cannot float with paragraph `index` of `flow`:
    /// when one of `tables`, which go at `places`, does not fit on the current page, whose
    /// text ends at `bottom`, it and all those measured from the paragraph. Returns whether
    /// there are any. That is decided once for the paragraph, as those left in the text are
    /// on pages that placing it again does not go back to: one measured from the page that
    /// the page they end on turns out too low for floats all the same.
    pub(super) fn leave_in_text(
        &mut self,
        flow: &[Flowed<'_>],
        index: usize,
        (tables, places): (&[FloatingTable], &[TablePlace]),
        bottom: f64,
    ) -> bool {
        let page_height = self.pages.last().map_or(0.0, |page| page.height.0);
        let from_paragraph = |table: &FloatingTable| {
            matches!(
                table.position.vertical().relative_to(),
                VerticalReference::Paragraph | VerticalReference::Line
            )
        };
        let does_not_fit = |table: &FloatingTable, place: &TablePlace| {
            let height = table.drawn.height.0;
            if from_paragraph(table) {
                place.at.1 + height > bottom + super::EPSILON
            } else {
                height > page_height + super::EPSILON
            }
        };
        let fits: Vec<bool> = tables
            .iter()
            .zip(places)
            .map(|(table, place)| !does_not_fit(table, place))
            .collect();
        let decided = (Self::first_table_of(flow, index)..index)
            .any(|table| self.tables_in_text.contains(&table));
        if decided || fits.iter().all(|&fits| fits) {
            return false;
        }
        for (table, fits) in tables.iter().zip(fits) {
            if !fits || from_paragraph(table) {
                self.tables_in_text.insert(table.index);
            }
        }
        true
    }

    /// Moves `prepared`, a floating table that is laid out in the text, to its place across
    /// the page.
    pub(super) fn move_across(
        &self,
        prepared: &mut Prepared<'_, '_>,
        position: &TablePosition,
    ) -> Result<()> {
        let left = self.body()?.left.0;
        if let Some(page) = self.current_page_box() {
            let (start, end) = prepared.edges();
            let (x, _) = display::table_position(position, &page, (start, end, 0.0), self.cursor);
            prepared.move_by(x - left);
        }
        Ok(())
    }

    /// The bottom of what a floating table of the current page keeps text out of, where a
    /// piece of a table of the text from `top` to `bottom`, with its edges at `edges` from
    /// the body's left edge, would run into it.
    pub(super) fn floating_table_met(
        &self,
        (top, bottom): (f64, f64),
        edges: (f64, f64),
    ) -> Option<f64> {
        let page = self.pages.last()?;
        let (left, right) = (page.body.left.0 + edges.0, page.body.left.0 + edges.1);
        page.tables
            .iter()
            .filter_map(|&index| page.exclusions.get(index))
            .find(|table| {
                table.meets(top, bottom)
                    && left < table.right - super::EPSILON
                    && right > table.left + super::EPSILON
            })
            .map(|table| table.bottom)
    }
}
