//! Columns that a continuous section follows on their page, balanced as Word balances them:
//! as high as the least height at which the columns, each filled before the next, hold the
//! text of the section on the page.
//!
//! The rules, from Word's renders of `E-columns-fill.docx` and `-14` unless another is named:
//!
//! - The text is filled into the columns up to the height with its keep rules, widow control
//!   and rows of tables, as at the foot of a page: 13 lines in two columns are 7 and 6, 10 in
//!   three are 4, 4 and 2, four paragraphs of three lines and one of one, with widow control
//!   or kept together, 6 and 7 (cases 01, 04, 06a, 06b and 07).
//! - Only the last page of the section is balanced, the pages before it are full (case 05).
//! - Columns are not balanced before a section that starts a new page, nor at the end of the
//!   document (cases 02 and 03); where a column break ends one of them on the page
//!   (`E-columns-break.docx` cases 02a and 02b, and the letters
//!   `business/letter-cfpb-validation-notice` and `-es`); nor before Word 2013 with the option
//!   `noColumnBalance` (`E-columns-fill-nobalance-14.docx`; modes 11 and 12 as 14 are a
//!   hypothesis), which Word 2013 and later do not heed (`E-columns-fill-nobalance.docx`).
//! - What the space before the first paragraph takes above it alone counts in the height in
//!   Word 2013 and later, and comes on top of the height of the first column before
//!   (`E-columns-start.docx` cases 02a to 02d, and `-14`).
//! - The notes of the columns stay at the foot of the page (`E-columns-notes.docx` case 03).
//!
//! Hypotheses until a Word render: a floating object counts for the lines it moves alone, a
//! floating table in the text as its rows, and columns that a page break ends, or that a
//! section on a page of another size follows, are not balanced. A height at which a footnote
//! goes on from its column, or a floating table is cut, does not hold the text.
//!
//! An open question about Word (#1090): whether the first of columns of their own widths may
//! stay empty. It does here where its first paragraph goes whole to a wider one, which holds
//! it at a height that the first does not: the paragraphs of the reference with such columns
//! (`E-columns-shape.docx` case 03) take a line each and do not show it.
//!
//! The height is found by laying the columns out again ([`Pager::balance`]) with their text
//! kept to one ([`Pager::column_limit`]), half the way between the greatest that was too low
//! and the least that was not, at most [`MAX_TRIES`] times for a page: each takes time in
//! proportion to what is on the page, and the tables and lines laid out again in one, which
//! take most, are limited over the document ([`BALANCE_LAID_SHARE`]). Text past the last
//! column goes into one more, which tells that the height is too low. What the tries would
//! report is not in the report ([`Fonts::mute`](crate::fonts::Fonts::mute)), but for what
//! laying out a paragraph or footnote reports whose layout stays
//! ([`Fonts::keep_unsaid`](crate::fonts::Fonts::keep_unsaid)); what filling the columns at
//! first reported is there too.
//!
//! Not balanced, which the report says: columns that a table goes on to from the page before,
//! those that a footnote goes on to or on from, those whose text no height holds, such as
//! paragraphs kept together that are higher than a column, and those past the limit. Their
//! text is laid out as filled: each column before the next.

use officewright_core::Pt;

use super::columns::LaidColumns;
use super::{
    AreaNotes, Body, Checkpoint, Content, Flowed, Fragment, Page, PageSink, Pager, paragraph_cost,
    table_cost,
};
use crate::ir::{CompatFlag, CompatMode, Document};
use crate::report::{Location, ReportKind, Step};

/// How many heights are tried for the columns of a page: enough to come within
/// [`HEIGHT_STEP`] of the least on the highest page Word has, 22 inches.
pub(super) const MAX_TRIES: usize = 13;

/// How close to the least height that holds the text the search comes.
const HEIGHT_STEP: f64 = 0.5;

/// How many times the text in several columns may be laid out again to balance them, by
/// [`paragraph_cost`] and [`table_cost`], beside [`MAX_COLUMN_LAID`](super::MAX_COLUMN_LAID):
/// tables, which each try lays out, and lines laid out again for a column of another width or
/// around a floating object. Most pages take fewer tries; lines that fit the next column as
/// they are cost nothing.
const BALANCE_LAID_SHARE: usize = 8;

/// How far down the column after the last goes, which takes what the columns do not hold.
const PAST_LAST_COLUMN: f64 = 1e6;

/// The columns of a section on a page that are balanced where a continuous section follows
/// them there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Band {
    /// What was laid out before them.
    start: Checkpoint,
    /// Whether their first paragraph keeps its space above at the top of a page.
    keeps_space: bool,
    /// The space above their first paragraph, below the top of the columns.
    lead: f64,
}

/// Columns being balanced.
pub(super) struct Balancing {
    /// The first paragraph or table of the flow in the columns, and its first line there.
    from: (usize, usize),
    /// The first of the section after them.
    end: usize,
    /// The height their text is kept to, if any.
    height: Option<f64>,
    /// A height that no less than holds the text, and the least the text takes in columns
    /// that hold it.
    between: (f64, f64),
    /// The least height known to hold the text: at first what it takes in full columns.
    best: f64,
    tries: usize,
    /// Whether the columns are laid out for good.
    last: bool,
    /// What laying them out may still draw and lay out again, given back after each try.
    budgets: Budgets,
    /// What laying out their tables takes, by [`table_cost`].
    tables: usize,
}

/// What a pass may still draw and lay out again, of tables, around floating objects, for
/// columns of other widths and of footnotes.
#[derive(Clone, Copy)]
struct Budgets {
    table: usize,
    wrap: usize,
    column: usize,
    note: usize,
}

/// Where the columns are laid out again from.
#[derive(Clone, Copy)]
pub(super) struct Again {
    /// The paragraph or table of the flow, and its first line.
    pub(super) index: usize,
    pub(super) line: usize,
    pub(super) keeps_space: bool,
}

impl Again {
    /// Takes the pieces of what is laid out again, up to part `end` of the flow, out of
    /// `counts`: a table of the text there may float this time, and then has none.
    pub(super) fn forget(&self, end: usize, counts: &mut [usize]) {
        if let Some(counts) = counts.get_mut(self.index..end) {
            counts.fill(0);
        }
    }
}

/// How much balancing the columns of `document`, whose text is `flow` and whose sections are
/// laid out in the columns `laid`, may lay out again: [`BALANCE_LAID_SHARE`] times the text
/// in several columns, and `most` besides.
pub(super) fn balance_budget(
    document: &Document,
    flow: &[Flowed<'_>],
    laid: &[LaidColumns],
    most: usize,
) -> usize {
    flow.iter()
        .filter(|part| laid.get(part.section).is_some_and(|laid| laid.count > 1))
        .map(|part| match &part.content {
            Content::Paragraph(paragraph, _) => paragraph_cost(document, paragraph, true),
            Content::Table(table, _) => table_cost(document, table),
        })
        .fold(0, usize::saturating_add)
        .saturating_mul(BALANCE_LAID_SHARE)
        .saturating_add(most)
}

/// The body of the column past the last, after one with `body`, where `columns` are kept to a
/// height.
pub(super) fn past_last_column(columns: Option<&Balancing>, body: Body) -> Option<Body> {
    columns?.height?;
    Some(Body {
        bottom: Pt(body.top.0 + PAST_LAST_COLUMN),
        ..body
    })
}

#[cfg(test)]
thread_local! {
    /// How many times columns were laid out again.
    pub(super) static LAID_AGAIN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl<'d, S: PageSink> Pager<'d, '_, '_, S> {
    /// Whether columns are balanced in the document at all.
    fn balances(&self) -> bool {
        let settings = self.document.settings();
        settings.compat_mode() >= CompatMode::Word2013
            || !settings
                .compat_flags()
                .iter()
                .any(|flag| matches!(flag, CompatFlag::Other(name) if name == "noColumnBalance"))
    }

    /// Notes that the columns of section `section` start here, at the top of the current area,
    /// where a continuous section follows it that they may have to be balanced before.
    pub(super) fn start_columns(&mut self, section: usize) {
        if self.columns_of(section) > 1 && self.shares_page(section, section + 1) && self.balances()
        {
            let start = self.checkpoint(0);
            if let Some(area) = self.pages.last_mut().and_then(|page| page.areas.last_mut()) {
                area.band = Some(Band {
                    start,
                    keeps_space: false,
                    lead: 0.0,
                });
            }
        }
    }

    /// The columns the current area is one of, where they may have to be balanced.
    fn band(&self) -> Option<&Band> {
        let page = self.pages.last()?;
        page.areas.get(page.band_start())?.band.as_ref()
    }

    /// Notes, where the paragraph being placed is the first in columns that may have to be
    /// balanced, that `gap` is above it, and whether it keeps its space above at the top of a
    /// page.
    pub(super) fn note_first_space(&mut self, keeps_space: bool, gap: f64) {
        let Some(page) = self.pages.last_mut() else {
            return;
        };
        let (start, placed) = (page.band_start(), page.fragments.len());
        let band = page
            .areas
            .get_mut(start)
            .and_then(|area| area.band.as_mut());
        if let Some(band) = band.filter(|band| band.start.fragments == placed) {
            band.keeps_space = keeps_space;
            band.lead = gap;
        }
    }

    /// The first paragraph or table of the flow that is in columns that may have to be
    /// balanced, whose layouts are kept until they are.
    pub(super) fn first_in_columns(&self) -> Option<usize> {
        let first = self.band()?.start.fragments;
        let fragment = self.pages.last()?.fragments.get(first)?;
        Some(fragment.paragraph)
    }

    /// How far down the page the text of the current area may go in columns being balanced:
    /// no limit elsewhere, and in the column past the last.
    pub(super) fn column_limit(&self) -> f64 {
        let height = self.balancing.as_ref().and_then(|columns| columns.height);
        let area = self.pages.last().and_then(|page| page.areas.last());
        match (height, area, self.band()) {
            (Some(height), Some(area), Some(band))
                if area.column < self.columns_of(area.section) =>
            {
                area.body.top.0 + height + self.lead(band, area.column)
            }
            _ => f64::INFINITY,
        }
    }

    /// What comes on top of the height of column `column` of `band`.
    fn lead(&self, band: &Band, column: usize) -> f64 {
        if column == 0 && self.document.settings().compat_mode() < CompatMode::Word2013 {
            band.lead
        } else {
            0.0
        }
    }

    /// Whether columns are being laid out to try whether a height holds their text, not for
    /// good.
    pub(super) fn is_trying(&self) -> bool {
        self.balancing.as_ref().is_some_and(|columns| !columns.last)
    }

    /// Whether text of columns being kept to a height went past the last.
    pub(super) fn is_past_last_column(&self) -> bool {
        self.balancing
            .as_ref()
            .is_some_and(|columns| columns.height.is_some())
            && self
                .pages
                .last()
                .and_then(|page| page.areas.last())
                .is_some_and(|area| area.column >= self.columns_of(area.section))
    }

    /// Where the columns of the current page, which section `next` follows, whose text starts
    /// at part `end` of `flow`, are laid out again from: for the next height to try, or for
    /// good at the least that holds their text. `None` where they stand as they are.
    pub(super) fn balance(
        &mut self,
        flow: &[Flowed<'d>],
        end: usize,
        next: usize,
    ) -> Option<Again> {
        if self.balancing.is_some() {
            return self.try_next(true);
        }
        let band = *self.band()?;
        let page = self.pages.last()?;
        let first = page.band_start();
        let areas = page.areas.get(first..)?;
        let section = areas.first()?.section;
        if section + 1 != next || areas.iter().any(|area| area.broken) {
            return None;
        }
        let fragments = page.fragments.get(band.start.fragments..)?;
        let lines = fragments.iter().take(2).map(|part| part.lines.len());
        if lines.sum::<usize>() < 2 {
            return None;
        }
        let from = self.first_part(flow, fragments.first()?);
        let Some(from) = from.filter(|_| self.balance_budget > 0 && !self.notes_go_on()) else {
            self.report_unbalanced(section);
            return None;
        };
        // As many equal columns hold no text at less than their share of its height, where no
        // floating object is in the way. Tables that may float at another height take none.
        let equal = self.document.sections().get(section)?.columns().widths();
        let least = if equal.is_empty() && page.exclusions.is_empty() {
            let floats = |part: &Fragment| flow.get(part.paragraph).is_some_and(|f| f.floats);
            let own = fragments.iter();
            let own = own.filter(|part| !part.repeated && !floats(part));
            let height: f64 = own.map(|part| part.height.0 - part.below_text.0).sum();
            height / self.columns_of(section) as f64
        } else {
            0.0
        };
        let tables = flow.get(from.0..end).unwrap_or_default().iter();
        let tables = tables.filter_map(Flowed::table);
        let tables = tables.map(|(table, _)| table_cost(self.document, table));
        let filled = self.height_taken()?;
        let columns = Balancing {
            from,
            end,
            height: Some(least.min(filled)),
            between: (least.min(filled), filled),
            best: filled,
            tries: 0,
            last: false,
            budgets: self.budgets(),
            tables: tables.fold(0, usize::saturating_add),
        };
        self.lay_out_columns(columns)
    }

    /// The part of the flow that the first piece on the page of columns is of, `first`, with
    /// the floating tables before a paragraph that starts with it, unless some of them are in
    /// the text before the columns, and its first line there; `None` for a table that goes on
    /// from the page before.
    fn first_part(&self, flow: &[Flowed<'d>], first: &Fragment) -> Option<(usize, usize)> {
        let index = first.paragraph;
        let part = flow.get(index)?;
        let line = first.lines.start;
        let tables = Self::first_table_of(flow, index);
        match part.content {
            Content::Table(..) if line > 0 || first.repeated => None,
            Content::Paragraph(..)
                if line == 0 && (tables..index).all(|table| self.floats(flow, table)) =>
            {
                Some((tables, 0))
            }
            _ => Some((index, line)),
        }
    }

    /// Whether a footnote goes on from one of the current columns, or to the first.
    fn notes_go_on(&self) -> bool {
        let first = self.pages.last().map_or(0, Page::band_start);
        let columns = self.footnotes.last().and_then(|areas| areas.get(first..));
        let mut columns = columns.unwrap_or_default().iter();
        columns.any(|notes| notes.closed() || AreaNotes::continues(notes))
    }

    /// The height that the text of the current columns takes: that of the deepest.
    fn height_taken(&self) -> Option<f64> {
        let band = self.band()?;
        let page = self.pages.last()?;
        let heights = (page.band_start()..page.areas.len()).filter_map(|index| {
            let area = page.areas.get(index)?;
            let ends = page.area_fragments(index).iter();
            let ends = ends.map(|part| part.top.0 + part.height.0 - part.below_text.0);
            let end = ends.fold(area.body.top.0, f64::max);
            Some(end - area.body.top.0 - self.lead(band, area.column))
        });
        Some(heights.fold(0.0, f64::max))
    }

    fn budgets(&self) -> Budgets {
        Budgets {
            table: self.table_budget,
            wrap: self.wrap_budget,
            column: self.column_budget,
            note: self.note_budget,
        }
    }

    /// Goes on from columns laid out at a height, which hold their text where `holds`, to the
    /// next height to try, or to the least that does for good; `None` where that is done.
    pub(super) fn try_next(&mut self, holds: bool) -> Option<Again> {
        let mut columns = self.balancing.take()?;
        self.fonts.mute(false);
        let holds = holds
            && !self.notes_go_on()
            && !(columns.from.0..columns.end).any(|index| self.tables_cut.contains_key(&index));
        if columns.last {
            if holds || columns.height.is_none() {
                return None;
            }
            // Not at the height of full columns, which hold it.
            let area = self.pages.last().and_then(|page| page.areas.last());
            self.report_unbalanced(area.map_or(0, |area| area.section));
            columns.height = None;
            return self.lay_out_columns(columns);
        }
        let (before, after) = (columns.budgets, self.budgets());
        let laid = [
            (before.wrap, after.wrap),
            (before.column, after.column),
            (before.note, after.note),
        ];
        let laid = laid.map(|(before, after)| before.saturating_sub(after));
        let laid = laid.into_iter().fold(columns.tables, usize::saturating_add);
        self.balance_budget = self.balance_budget.saturating_sub(laid);
        columns.tries += 1;
        let height = columns.height.unwrap_or_default();
        if holds {
            columns.best = height;
            columns.between.1 = height;
        } else {
            columns.between.0 = height;
        }
        let (low, high) = columns.between;
        let found = high - low <= HEIGHT_STEP || columns.tries >= MAX_TRIES;
        columns.last = found || self.balance_budget == 0;
        columns.height = Some(if columns.last {
            columns.best
        } else {
            (low + high) / 2.0
        });
        if !found && columns.last {
            let area = self.pages.last().and_then(|page| page.areas.last());
            self.report_unbalanced(area.map_or(0, |area| area.section));
        }
        self.lay_out_columns(columns)
    }

    /// Goes back to the start of `columns`, to lay them out again.
    fn lay_out_columns(&mut self, columns: Balancing) -> Option<Again> {
        let band = *self.band()?;
        self.restore(band.start);
        self.table_budget = columns.budgets.table;
        self.wrap_budget = columns.budgets.wrap;
        self.column_budget = columns.budgets.column;
        self.note_budget = columns.budgets.note;
        // Where their floating tables go is decided again.
        for index in columns.from.0..columns.end {
            self.tables_in_text.remove(&index);
            self.tables_cut.remove(&index);
        }
        #[cfg(test)]
        LAID_AGAIN.with(|laid| laid.set(laid.get() + 1));
        let (index, line) = columns.from;
        self.balancing = Some(columns);
        self.fonts.mute(self.is_trying());
        Some(Again {
            index,
            line,
            keeps_space: band.keeps_space,
        })
    }

    /// Reports the columns of section `section`, which Word would balance.
    fn report_unbalanced(&mut self, section: usize) {
        let mut location = Location::default();
        location.push(Step::Field("sections"));
        location.push(Step::Index(section));
        self.fonts.report_once(
            ReportKind::FeatureUnsupported,
            &location,
            "columns that a continuous section follows are not balanced: each is filled before \
             the next"
                .to_owned(),
        );
    }
}
