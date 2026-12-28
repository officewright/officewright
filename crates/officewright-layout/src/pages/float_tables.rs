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
//! the paragraph, cut between its rows: one measured from the paragraph that would reach
//! below the body, and one measured from the page or the margins that is taller than the
//! page. With either go all the tables measured from the paragraph, which it moves down, so
//! that they keep their order, and the paragraph follows below them, which is reported.
//! The only table of its paragraph that passes the foot of the body is cut as Word cuts it
//! ([`Pager::leave_in_text`]): from its place down, the rest at the top of the next page at
//! the same place across, and the paragraph beside its last rows. What Word does with
//! several tables there is not known.
//!
//! In a section of several columns a table is on the page of its paragraph's first line, and
//! measured from the column of that line where its position says so. The text of that column
//! and of those after it goes around the part of it that reaches into them; that of the
//! columns before stays as it was placed, which is reported. The letters
//! `business/letter-cfpb-validation-notice` and `-es` show a table of the first column with
//! the text of that one below it. Hypotheses until a Word render: that text of the next
//! column goes around a table as around a picture (`E-columns-objects.docx` case 04), that
//! a cut table goes on in the next column, its paragraph with it, what it leaves no room there goes on past that column ([`Pager::objects_reach_in`]), a
//! table of the text among it, and that a floating table laid out in the text stands at the
//! edge of its column.

use officewright_core::Pt;

use super::{Body, Flowed, Page, PageSink, Pager, Place, Repeats, page_box};
use crate::display::{self, DisplayItem, GlyphItem, PageBox};
use crate::error::Result;
use crate::fonts::Fonts;
use crate::ir::{CompatMode, TablePosition, VerticalPlacement, VerticalReference};
use crate::report::{Location, ReportKind};
use crate::tables::{self, Context, Drawn, Prepared};
use crate::wrap::{Exclusion, MAX_EXCLUSIONS};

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
    /// The width of the column it is laid out for.
    width: Pt,
}

/// Where a floating table goes on the current page.
pub(super) struct TablePlace {
    /// How far right and down the page it is drawn.
    pub(super) at: (f64, f64),
    /// What it keeps text out of.
    pub(super) exclusion: Exclusion,
    pub(super) frame: TableFrame,
    /// Whether it is moved up from its position to end on the page.
    raised: bool,
    /// The top of its position, before it is moved to end on the page.
    top: f64,
}

/// A floating table that passes the foot of its page, laid out between the text and cut
/// between its rows (`Pager::leave_in_text`).
pub(super) struct CutTable {
    /// The top of its position on the page it starts on.
    pub(super) top: f64,
    /// Its left and right edges from the area's left edge, once it is laid out.
    pub(super) edges: (f64, f64),
}

/// Where the edges of a floating table are on its page, and whether other floating tables
/// may be there too.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TableFrame {
    /// Its left and right edges.
    sides: (f64, f64),
    /// Its top and bottom.
    ends: (f64, f64),
    may_overlap: bool,
}

/// Whether the spans `a` and `b` have more than an edge in common.
fn meet(a: (f64, f64), b: (f64, f64)) -> bool {
    a.0 < b.1 - super::EPSILON && a.1 > b.0 + super::EPSILON
}

impl TableFrame {
    /// The frame of a table at `position`, drawn from `at`, with its edges at `edges` from
    /// there and `height` high.
    pub(super) fn new(
        position: &TablePosition,
        at: (f64, f64),
        edges: (f64, f64),
        height: f64,
    ) -> Self {
        Self {
            sides: (at.0 + edges.0, at.0 + edges.1),
            ends: (at.1, at.1 + height),
            may_overlap: position.allow_overlap(),
        }
    }

    /// Its top and bottom.
    pub(super) fn ends(&self) -> (f64, f64) {
        self.ends
    }

    /// Whether it and `other` overlap where one of them may not.
    fn overlaps(&self, other: &Self) -> bool {
        !(self.may_overlap && other.may_overlap)
            && meet(self.sides, other.sides)
            && meet(self.ends, other.ends)
    }
}

/// A floating table of the body on a page, by the place of what it keeps text out of in the
/// page's exclusions.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PageTable {
    pub(super) exclusion: usize,
    pub(super) frame: TableFrame,
}

/// A floating table of a header or footer on a page, with the distances text keeps from it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FrameTable {
    pub(super) location: Location,
    pub(super) band: Exclusion,
}

impl FrameTable {
    /// Whether text in the area `across` and `down` the page may run over it.
    pub(super) fn reaches_into(&self, across: (f64, f64), down: (f64, f64)) -> bool {
        meet((self.band.left, self.band.right), across) && self.band.meets(down.0, down.1)
    }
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
    /// before, in a column as wide.
    pub(super) fn lay_out_floating(
        &mut self,
        flow: &[Flowed<'d>],
        index: usize,
        tables: &mut Option<Vec<FloatingTable>>,
    ) -> Result<()> {
        if let Some(tables) = tables {
            let shown = self.pages.last().map(|page| page.number);
            let width = self.body()?.width;
            for table in tables.iter_mut().filter(|table| {
                table.width != width || (table.page.is_some() && table.page != shown)
            }) {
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
            width,
        }))
    }

    /// Where `tables`, those of one paragraph, go on the current page when the top of their
    /// paragraph is at `top`: each at its position ([`display::table_position`]), but for
    /// these, as the Word sweep's floating tables, rules 1 to 4, show Word to move them:
    ///
    /// - a table with no paragraph between it and the one before it and the same position
    ///   goes right under that one, as Word makes the two one table (that theirs share a
    ///   border is not drawn);
    /// - where one of two tables of the body on the page, of one paragraph or two, may not
    ///   overlap (`w:tblOverlap`), the second, when it overlaps the
    ///   first down the page and, with the distances of both, across, goes right of it, at
    ///   the same height, and where it has no room in the column there, under it, at the
    ///   column's edge (one case; that the column and not the page is the limit is a
    ///   hypothesis).
    ///
    /// One so moved past the foot of the page ends on it, as one at a position too low does,
    /// which no Word render shows for a moved table.
    ///
    /// The first [`MAX_EXCLUSIONS`] tables of the page and of the paragraph are looked at, as
    /// many as text goes around.
    pub(super) fn table_places(&self, tables: &[FloatingTable], top: f64) -> Vec<TablePlace> {
        let Some(page) = self.current_page_box() else {
            return Vec::new();
        };
        let [column_start, _, column_end, _] = page.margins;
        let mut places: Vec<TablePlace> = Vec::with_capacity(tables.len());
        // The tables a table is moved clear of: those of the page's earlier paragraphs and
        // of this one before it, each with the distance text keeps right of it.
        let mut others: Vec<(TableFrame, f64)> = self.pages.last().map_or_else(Vec::new, |last| {
            last.tables
                .iter()
                .take(MAX_EXCLUSIONS)
                .filter_map(|table| {
                    let band = last.exclusions.get(table.exclusion)?;
                    Some((table.frame, band.right - table.frame.sides.1))
                })
                .collect()
        });
        for (number, table) in tables.iter().enumerate() {
            let (left, right) = table.edges;
            let height = table.drawn.height.0;
            let place = |height: f64| {
                display::table_position(&table.position, &page, (left, right, height), top)
            };
            let mut at = place(height);
            let mut raised = at.1 < place(0.0).1 - super::EPSILON;
            let position_top = place(0.0).1;
            let own = at.1;
            let before = number
                .checked_sub(1)
                .and_then(|before| Some((tables.get(before)?, places.get(before)?)));
            let joined = before.filter(|(before, _)| {
                before.index + 1 == table.index && before.position == table.position
            });
            if let Some((_, before)) = joined {
                at = (before.at.0, before.frame.ends.1);
            } else if number < MAX_EXCLUSIONS {
                let distances = table.position.distances();
                // Each move takes the table right of or under another: down past one for
                // good, so the moves end.
                while let Some(&(other, apart)) = others.iter().find(|(other, apart)| {
                    !(table.position.allow_overlap() && other.may_overlap)
                        && meet((at.1, at.1 + height), other.ends)
                        && at.0 + left - distances.left().0 < other.sides.1 + apart - super::EPSILON
                        && at.0 + right > other.sides.0 + super::EPSILON
                }) {
                    let beside = other.sides.1 + apart + distances.left().0;
                    if beside + (right - left) <= column_end + super::EPSILON {
                        at.0 = beside - left;
                    } else {
                        at = (column_start + distances.left().0 - left, other.ends.1);
                    }
                }
            }
            // A table moved down ends on the page, as one at a position too low does, though
            // it runs over the one it was moved under there.
            if at.1 > own && at.1 + height > page.height {
                at.1 = (page.height - height).max(own.min(0.0));
                raised = true;
            }
            let frame = TableFrame::new(&table.position, at, (left, right), height);
            others.push((frame, table.position.distances().right().0));
            places.push(TablePlace {
                at,
                exclusion: Exclusion::around_table(
                    (at.0 + left, at.0 + right),
                    (at.1, at.1 + height),
                    table.position.distances(),
                ),
                frame,
                raised,
                top: position_top + (at.1 - own),
            });
        }
        places
    }

    /// The current page's box, by the section it started in, for what is in its current area.
    pub(super) fn current_page_box(&self) -> Option<PageBox> {
        let page = self.pages.last()?;
        let area = page.areas.last()?;
        let setup = self.setup_of(page.section);
        Some(page_box(&setup, page.number).in_column(&area.body))
    }

    /// Leaves in the text the tables that cannot float with paragraph `index` of `flow`:
    /// when one of `tables`, which go at `places`, does not fit on the current page, whose
    /// text ends at `bottom`, it and all those measured from the paragraph. Returns whether
    /// there are any. That is decided once for the paragraph, as those left in the text are
    /// on pages that placing it again does not go back to: one measured from the page that
    /// the page they end on turns out too low for floats all the same. `stays` says whether
    /// the paragraph's first line is on the page, and `alone` whether it would be without
    /// the tables.
    ///
    /// The only table of its paragraph is cut between its rows where it passes the foot of
    /// the page (`Pager::tables_cut`), as Word cuts it: one measured from the paragraph in
    /// every mode, and one a distance from the page or the margins in Word 2013's mode
    /// only, which earlier modes move up to end on the page (the Word sweep, floating tables,
    /// rules 5 to 7, and `E-table-float-pages` and `-14`). Not cut, as no Word render shows
    /// it: one aligned to the page or the margins, one whose position is below the foot,
    /// one of a paragraph with a page break before it, and one of a paragraph with others,
    /// which are all laid out in the text before it.
    pub(super) fn leave_in_text(
        &mut self,
        flow: &[Flowed<'_>],
        index: usize,
        (tables, places): (&[FloatingTable], &[TablePlace]),
        (bottom, stays, alone): (f64, bool, bool),
    ) -> bool {
        let page_height = self.pages.last().map_or(0.0, |page| page.height.0);
        let from_paragraph = |table: &FloatingTable| {
            matches!(
                table.position.vertical().relative_to(),
                VerticalReference::Paragraph | VerticalReference::Line
            )
        };
        let modern = self.document.settings().compat_mode() >= CompatMode::Word2013;
        let breaks_before = flow
            .get(index)
            .and_then(Flowed::paragraph)
            .is_some_and(|paragraph| paragraph.props().page_break_before());
        let cuts = |table: &FloatingTable, place: &TablePlace| {
            let measured = from_paragraph(table)
                || modern
                    && matches!(
                        table.position.vertical().placement(),
                        VerticalPlacement::Offset(_)
                    );
            tables.len() == 1
                && !breaks_before
                && measured
                && place.top < bottom - super::EPSILON
                && place.top + table.drawn.height.0 > bottom + super::EPSILON
        };
        let does_not_fit = |table: &FloatingTable, place: &TablePlace| {
            let height = table.drawn.height.0;
            if from_paragraph(table) {
                // One moved up to end on the page reaches below the text where that ends at
                // the page's edge, as with a bottom margin of nothing.
                place.raised || place.at.1 + height > bottom + super::EPSILON
            } else {
                height > page_height + super::EPSILON
            }
        };
        let cut = tables
            .first()
            .zip(places.first())
            .filter(|&(table, place)| alone && cuts(table, place))
            .map(|(table, place)| (table.index, place.top));
        let fits: Vec<bool> = tables
            .iter()
            .zip(places)
            .map(|(table, place)| cut.is_none() && (!stays || !does_not_fit(table, place)))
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
        if let Some((table, top)) = cut {
            let edges = (0.0, 0.0);
            self.tables_cut.insert(table, CutTable { top, edges });
        }
        true
    }

    /// Puts the cursor, after a cut table `index` of `flow` that went on from the area
    /// `from`, at the top of the area it ends in, beside its last rows: the paragraph after
    /// it starts there, its lines going around them, and nothing goes beside the table on
    /// the pages before (rule 7 of the Word sweep's floating tables).
    pub(super) fn beside_cut_table(&mut self, flow: &[Flowed<'_>], index: usize, from: Place) {
        let Some(edges) = self.tables_cut.get(&index).map(|cut| cut.edges) else {
            return;
        };
        let position = flow
            .get(index)
            .and_then(Flowed::table)
            .and_then(|(table, _)| table.props().position().copied());
        let (Some(position), Ok(body)) = (position, self.body()) else {
            return;
        };
        if self.here() == from {
            return;
        }
        let ends = (body.top.0, self.cursor);
        let sides = (body.left.0 + edges.0, body.left.0 + edges.1);
        let Some(page) = self.pages.last_mut() else {
            return;
        };
        page.tables.push(PageTable {
            exclusion: page.exclusions.len(),
            frame: TableFrame {
                sides,
                ends,
                may_overlap: position.allow_overlap(),
            },
        });
        page.exclusions
            .push(Exclusion::around_table(sides, ends, position.distances()));
        self.cursor = ends.0;
        self.above = None;
    }

    /// Moves `prepared`, a floating table that is laid out in the text, to its place across
    /// the page. In one of several columns it stays at the column's edge, as any table of the
    /// text: its place may be in another column, whose text does not go around it.
    pub(super) fn move_across(
        &self,
        prepared: &mut Prepared<'_, '_>,
        position: &TablePosition,
    ) -> Result<()> {
        let left = self.body()?.left.0;
        if let Some(page) = self
            .current_page_box()
            .filter(|_| self.column_edges().is_none())
        {
            let (start, end) = prepared.edges();
            let (x, _) = display::table_position(position, &page, (start, end, 0.0), self.cursor);
            prepared.move_by(x - left);
        }
        Ok(())
    }

    /// Whether the current page holds floating tables.
    pub(super) fn has_floating_tables(&self) -> bool {
        self.pages
            .last()
            .is_some_and(|page| !page.tables.is_empty())
    }

    /// The bottom of what a floating table of the current page keeps text out of, where a
    /// piece of a table of the text from `top` to `bottom`, with its edges at `edges` from
    /// the area's left edge, would run into it.
    pub(super) fn floating_table_met(
        &self,
        (top, bottom): (f64, f64),
        edges: (f64, f64),
    ) -> Option<f64> {
        let page = self.pages.last()?;
        let from = page.areas.last()?.body.left.0;
        let (left, right) = (from + edges.0, from + edges.1);
        page.tables
            .iter()
            .filter_map(|table| page.exclusions.get(table.exclusion))
            .find(|table| {
                table.meets(top, bottom)
                    && left < table.right - super::EPSILON
                    && right > table.left + super::EPSILON
            })
            .map(|table| table.bottom)
    }

    /// Reports, once, where one of `tables`, floating tables of one page and story in the
    /// order they are drawn, may not overlap others and does: Word moves such a table
    /// (`w:tblOverlap`, ECMA-376 Part 1, §17.4.56). As text goes around the first
    /// [`MAX_EXCLUSIONS`] objects of a page only, the first as many are looked at. That one
    /// of the body and one of a header or footer may overlap all the same is a hypothesis,
    /// as no reference shows them.
    pub(super) fn report_overlap<'t>(
        &mut self,
        location: &Location,
        tables: impl Iterator<Item = &'t TableFrame>,
    ) {
        let tables: Vec<&TableFrame> = tables.take(MAX_EXCLUSIONS).collect();
        let overlap = tables.iter().enumerate().any(|(at, table)| {
            tables
                .iter()
                .skip(at + 1)
                .any(|other| table.overlaps(other))
        });
        if overlap {
            self.fonts.report_once(
                ReportKind::FeatureUnsupported,
                location,
                "floating tables that may not overlap others are not moved apart yet \
                 (w:tblOverlap): they run over each other where their places meet"
                    .to_owned(),
            );
        }
    }

    /// Reports, once, a floating table that draws `items` from `ends.0` down to `ends.1`,
    /// floating or laid out in the text, where it or what it holds reaches past an edge of
    /// `page`.
    pub(super) fn report_past_page_edge(
        &mut self,
        location: &Location,
        (ends, items): ((f64, f64), &[DisplayItem]),
        page: &PageBox,
    ) {
        if past_page_edge(self.fonts, ends, items, page) {
            self.fonts.report_once(
                ReportKind::Overflow,
                location,
                "a floating table, or what it holds, reaches past an edge of its page, and \
                 does not show there"
                    .to_owned(),
            );
        }
    }

    /// Reports, once, a table of the text, or of a footnote, in one of several columns of
    /// `page` that draws `items` from `ends.0` down to `ends.1`, where it or what it holds
    /// reaches past an edge of the page: one that keeps its widths may be wider than what the
    /// page has from the last column on.
    pub(super) fn report_column_past_page_edge(
        &mut self,
        location: &Location,
        (ends, items): ((f64, f64), &[DisplayItem]),
        page: &PageBox,
    ) {
        if page.has_columns() && past_page_edge(self.fonts, ends, items, page) {
            self.fonts.report_once(
                ReportKind::Overflow,
                location,
                "a table, or what it holds, reaches past an edge of its page, and does not \
                 show there"
                    .to_owned(),
            );
        }
    }

    /// Reports, once, a floating table of the header or footer of `page` that its text from
    /// `top` to `bottom`, of the body or its footnotes, runs over.
    pub(super) fn report_over_frame_tables(&mut self, page: &Page, (top, bottom): (f64, f64)) {
        if let Some(table) = page
            .frame_tables
            .iter()
            .find(|table| table.band.meets(top, bottom))
        {
            self.fonts.report_once(
                ReportKind::FeatureUnsupported,
                &table.location,
                display::NOT_AROUND_FRAME_FLOATS.to_owned(),
            );
        }
    }
}

/// Whether a floating table from `ends.0` down to `ends.1` reaches past the top or the bottom of `page`, as
/// one taller than the page does ([`display::table_position`] keeps any other on it),
/// borders and shading included, or text, a line under or through it or a picture of its
/// `items` is past any edge, wholly or in part, where no reader sees it. Past a side, borders and shading alone lose nothing: those of
/// a band drawn from edge to edge of the page reach past both. What a clip on the page
/// hides is not on the page anyway.
fn past_page_edge(
    fonts: &mut Fonts<'_>,
    ends: (f64, f64),
    items: &[DisplayItem],
    page: &PageBox,
) -> bool {
    let past = |sides: (f64, f64), ends: (f64, f64)| {
        sides.0 < -super::EPSILON
            || sides.1 > page.width + super::EPSILON
            || ends.0 < -super::EPSILON
            || ends.1 > page.height + super::EPSILON
    };
    if ends.0 < -super::EPSILON || ends.1 > page.height + super::EPSILON {
        return true;
    }
    // Whether what a run of glyphs shows is past an edge.
    let mut text_past = |run: &GlyphItem| {
        // Spaces, those of a symbol font (U+F020) too, show nothing: those that end a
        // line may be past the edge of a table that is all on the page. A letter shows
        // as far as it is wide.
        let space = |ch: char| ch.is_whitespace() || ch == '\u{F020}';
        let face = fonts.face(run.face);
        let width = |glyph| {
            let face = face.as_ref()?.face();
            let units = f64::from(face.units_per_em().max(1));
            Some(f64::from(face.advance_width(glyph)?) * run.size.0 / units * run.h_scale)
        };
        let shown = run
            .clusters
            .iter()
            .filter(|cluster| cluster.text.is_empty() || !cluster.text.chars().all(space))
            .flat_map(|cluster| &cluster.glyphs)
            .map(|glyph| {
                let from = run.origin.x.0 + glyph.x.0;
                (from, from + width(glyph.glyph).unwrap_or(0.0))
            });
        let sides = shown.fold(None, |sides, (from, to)| {
            let (start, end): (f64, f64) = sides.unwrap_or((from, to));
            Some((start.min(from), end.max(to)))
        });
        sides.is_some_and(|sides| past(sides, (run.origin.y.0, run.origin.y.0)))
    };
    // For each clip open, whether it keeps what it holds on the page.
    let mut clips = Vec::new();
    items.iter().any(|item| match item {
        DisplayItem::PushClip { at, width, height } => {
            let sides = (at.x.0, at.x.0 + width.0);
            clips.push(!past(sides, (at.y.0, at.y.0 + height.0)));
            false
        }
        DisplayItem::PopClip => {
            clips.pop();
            false
        }
        _ if clips.contains(&true) => false,
        DisplayItem::Glyphs(run) => text_past(run),
        // A leader draws whole glyphs only, so it may end before its tab does.
        DisplayItem::Leader(leader) => {
            let (from, y) = (leader.run.origin.x.0, leader.run.origin.y.0);
            past((from, from + leader.width.0), (y, y))
                && leader.glyphs().is_some_and(|run| text_past(&run))
        }
        // The line under spaces shows, as the blank of a form does.
        DisplayItem::Line(line) if line.of_text => {
            past((line.from.x.0, line.to.x.0), (line.from.y.0, line.to.y.0))
        }
        DisplayItem::Image(image) => {
            let sides = (image.at.x.0, image.at.x.0 + image.width.0);
            past(sides, (image.at.y.0, image.at.y.0 + image.height.0))
        }
        _ => false,
    })
}

/// Those of `tables`, floating tables of the header or footer of a page, that reach into
/// `body`, where its text may run over them: the first [`MAX_EXCLUSIONS`], as many as text
/// goes around on a page.
pub(super) fn in_body(tables: Vec<FrameTable>, body: &Body) -> impl Iterator<Item = FrameTable> {
    let across = (body.left.0, body.left.0 + body.width.0);
    let down = (body.top.0, body.bottom.0);
    tables
        .into_iter()
        .filter(move |table| table.reaches_into(across, down))
        .take(MAX_EXCLUSIONS)
}
