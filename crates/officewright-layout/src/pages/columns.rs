//! The columns of a section: the areas its text flows in, side by side down a page, one
//! after the other (design 6.2).
//!
//! Text that does not fit in a column goes on in the next, and from the last of them to a new
//! page; so does what follows a column break, while a page break starts a new page from any
//! column. The letters `business/letter-cfpb-validation-notice` and `-es` show the text of
//! columns of their own widths and of equal ones where [`column_body`] puts it, and column
//! breaks, as `E-columns-break.docx` does (cases 01, 03 and 04).
//!
//! A column is as a page of one column for the keep and widow rules and for the space above
//! a paragraph that goes on to its top, which is dropped (`E-columns-keep.docx`; `-14` too
//! but for its case 01, #936), and for the header rows of a table, repeated in it
//! (`E-columns-objects.docx` case 01). A table wider than its column reaches out of it
//! (cases 02 and 03), and a picture that reaches into the next column keeps the text of
//! that out too (case 04), as floating tables do ([`float_tables`](super::float_tables)).
//!
//! Not laid out yet: the columns of a section that shares its page with another, that Word
//! balances, or that has endnotes under its text, are laid out in one ([`laid_columns`]).
//!
//! Hypotheses until a Word render: that endnotes at the end of the document stand under the
//! columns of its last section as those at the end of a section do under its own;
//! columns that the spaces between them leave no room have
//! no width; the space above a paragraph after a column break is as at the top of a page;
//! the lines of a paragraph that goes on to a column of another width are fitted to that; a
//! table that goes on to one keeps its widths.
//!
//! Footnotes are laid out for a column as for a page, which Word does otherwise: see
//! [`footnotes`](super::footnotes).

use officewright_core::{Color, Pt};

use super::{Area, AreaNotes, Body, EPSILON, Flowed, Page, PageSink, Pager, body, paragraph_cost};
use crate::display::{DisplayItem, LineItem, LineStyle, PageBox, Point};
use crate::error::Result;
use crate::ir::{
    Block, BreakKind, CompatFlag, CompatMode, Document, Inline, MAX_COLUMNS, Paragraph, Section,
    SectionStart, WORD_MAX_LENGTH,
};
use crate::itemize::FieldValues;
use crate::lines::Line;
use crate::lists::Label;
use crate::paragraph::{self, ParagraphLayout};
use crate::report::{Location, ReportKind, Step};
use crate::wrap::{Around, Exclusion};

/// How often the text of the body may be laid out again in all, besides
/// [`MAX_COLUMN_LAID`], where paragraphs go on to columns of another width: a paragraph is
/// laid out again whole each time it does, so that a document whose paragraphs seldom go
/// over more than a few columns has all of them laid out for their widths, and one of a
/// paragraph over thousands of columns takes time in proportion to its size.
pub(super) const COLUMN_LAID_SHARE: usize = 4;

/// The most that is laid out again there besides, by [`paragraph_cost`]: enough for a page
/// of text over twenty columns, and little beside what laying out a small document takes.
pub(super) const MAX_COLUMN_LAID: usize = 1 << 16;

/// How often the text of the footnotes may be laid out again in all, besides
/// [`MAX_COLUMN_LAID`], where notes go on to areas of another width: one of any length is
/// laid out for the columns of two widths. Each layout of a note stays in memory while the
/// note goes on, and while the page of a column it is drawn in is laid out, so this bounds
/// the memory a long note over columns of many widths takes as well as the time: two layouts
/// of it, each about 250 bytes a character in columns a few letters wide.
pub(super) const NOTE_LAID_SHARE: usize = 1;

/// How wide the line between columns is: a hypothesis, as Word's renders at 110 dpi show a
/// line of about this width and no more.
const SEPARATOR_WIDTH: Pt = Pt(0.5);

impl<S: PageSink> Pager<'_, '_, '_, S> {
    /// Moves the cursor to the top of the area that the text of section `section` goes on
    /// to from the current one: the next of the section's columns, or the first of a new
    /// page.
    pub(super) fn next_area(&mut self, section: usize) -> Result<()> {
        let next = self.pages.last_mut().and_then(|page| {
            let current = page.areas.last()?;
            let column = current.column + 1;
            let ir = self.document.sections().get(section)?;
            let area = Area {
                body: column_body(
                    (ir, self.laid_columns.get(section)?.count),
                    column,
                    (current.body.top, current.body.bottom),
                )?,
                section,
                column,
            };
            page.areas.push(area);
            Some(area)
        });
        let Some(area) = next else {
            return self.new_page(section);
        };
        if let Some(areas) = self.footnotes.last_mut() {
            areas.push(AreaNotes::default());
        }
        self.cursor = area.body.top.0;
        self.above = None;
        self.continue_footnotes(section)
    }

    /// Reports section `index` where it has several columns and is laid out in one, for each
    /// thing that keeps it so ([`laid_columns`]).
    pub(super) fn report_one_column(&mut self, index: usize) {
        let Some(laid) = self.laid_columns.get(index).copied() else {
            return;
        };
        let mut location = Location::default();
        location.push(Step::Field("sections"));
        location.push(Step::Index(index));
        for (kept, message) in [
            (
                laid.joined,
                "text in columns that a continuous section break joins to another section is \
                 laid out in one column",
            ),
            (
                laid.noted,
                "text in columns that endnotes follow is laid out in one column, as are the \
                 endnotes",
            ),
        ] {
            if kept {
                let kind = ReportKind::FeatureUnsupported;
                self.fonts.report_once(kind, &location, message.to_owned());
            }
        }
    }

    /// Reports the columns of the current page, which a continuous section follows, where
    /// Word would balance them: put as much text in each as in the others. A column break
    /// that ends one of them keeps Word from that, as the letters
    /// `business/letter-cfpb-validation-notice` and `-es` and `E-columns-break.docx`, cases
    /// 02a and 02b, show, and so does the option `noColumnBalance` before Word 2013
    /// (`E-columns-fill-nobalance-14.docx`; modes 11 and 12 as 14 are a hypothesis), which
    /// Word 2013 and later do not heed (`E-columns-fill-nobalance.docx`).
    pub(super) fn report_unbalanced(&mut self) {
        let Some((page, area)) = self
            .pages
            .last()
            .and_then(|page| Some((page, page.areas.last()?)))
        else {
            return;
        };
        let section = area.section;
        let columns = self.columns_of(section);
        let lines: usize = page
            .fragments
            .iter()
            .rev()
            .take(2)
            .map(|fragment| fragment.lines.len())
            .sum();
        let settings = self.document.settings();
        let wanted = settings.compat_mode() >= CompatMode::Word2013
            || !settings
                .compat_flags()
                .iter()
                .any(|flag| matches!(flag, CompatFlag::Other(name) if name == "noColumnBalance"));
        if columns > 1 && lines > 1 && !page.column_broken && wanted {
            let mut location = Location::default();
            location.push(Step::Field("sections"));
            location.push(Step::Index(section));
            self.fonts.report_once(
                ReportKind::FeatureUnsupported,
                &location,
                "columns that a continuous section follows are not balanced: each is filled \
                 before the next"
                    .to_owned(),
            );
        }
    }

    /// Lays out the lines of the paragraph of `flowed`, laid out as `layout` for the page
    /// numbered `laid_for`, again from line `first` on for the width of the current area,
    /// where it goes on from a column of another width. Its lines before `first` stay as
    /// they are.
    pub(super) fn fit_column(
        &mut self,
        flowed: &Flowed<'_>,
        (paragraph, label): (&Paragraph, Option<&Label>),
        (layout, laid_for): (&mut ParagraphLayout, u32),
        first: usize,
    ) -> Result<()> {
        let body = self.body()?;
        let cost = paragraph_cost(self.document, paragraph, true);
        if cost > self.column_budget {
            self.fonts.report_once(
                ReportKind::Overflow,
                &flowed.location,
                format!(
                    "paragraphs that go on to columns of another width are laid out again for \
                     them up to {MAX_COLUMN_LAID} characters and pieces and {COLUMN_LAID_SHARE} \
                     times the text of the document: the lines after stay as wide as before"
                ),
            );
            return Ok(());
        }
        self.column_budget -= cost;
        let around = Around {
            kept: layout.lines.iter().take(first).map(Line::kept).collect(),
            exclusions: &[],
            origin: (body.left.0, self.cursor),
            estimate: layout.lines.get(first).map_or(0.0, |line| line.height.0),
        };
        let values = FieldValues {
            page: laid_for,
            ..self.field_values(flowed.section)
        };
        *layout = paragraph::lay_out_around(
            self.document,
            (paragraph, label),
            body.width,
            (&mut *self.fonts, &mut *self.shaper),
            (&flowed.location, Some(&values)),
            &around,
        );
        Ok(())
    }

    /// Whether the text goes on from the current area to a new page.
    pub(super) fn in_last_column(&self) -> bool {
        let area = self.pages.last().and_then(|page| page.areas.last());
        area.is_none_or(|area| area.column + 1 >= self.columns_of(area.section))
    }

    /// How many columns the text of section `section` is laid out in ([`laid_columns`]).
    pub(super) fn columns_of(&self, section: usize) -> usize {
        self.laid_columns.get(section).map_or(1, |laid| laid.count)
    }

    /// Whether what a floating object keeps text out of reaches into the current area. Where
    /// the area holds no text yet, that is an object of a column before: text it leaves too
    /// little room goes on to the next column or page, a hypothesis until a Word render.
    pub(super) fn objects_reach_in(&self) -> bool {
        let edges = self.column_edges();
        self.pages.last().is_some_and(|page| {
            let top = page.areas.last().map_or(0.0, |area| area.body.top.0);
            page.exclusions.iter().any(|exclusion| {
                exclusion.bottom > top + EPSILON
                    && edges.is_none_or(|edges| reaches_into(exclusion, edges))
            })
        })
    }

    /// The left and right edges of the current area, where it is one of several columns.
    pub(super) fn column_edges(&self) -> Option<(f64, f64)> {
        let area = self.pages.last()?.areas.last()?;
        (self.columns_of(area.section) > 1).then(|| {
            let left = area.body.left.0;
            (left, left + area.body.width.0)
        })
    }
}

impl PageBox {
    /// It for a paragraph in the column `area`.
    pub(super) fn in_column(self, area: &Body) -> Self {
        Self {
            column: [area.left.0, area.left.0 + area.width.0],
            ..self
        }
    }

    /// Whether the column is one of several: narrower than what the margins leave.
    pub(super) fn has_columns(&self) -> bool {
        let ([left, right], [from, _, to, _]) = (self.column, self.margins);
        right - left < to - from - EPSILON
    }
}

/// The lines between the columns of `page` where its section asks for them: in the middle of
/// the gap before each column up to the last that text is in, from the top of the columns to
/// the bottom of the text of the deepest, black, as Word's render of `E-columns-shape.docx`
/// shows (cases 01 and 02), and [`SEPARATOR_WIDTH`] wide. That the text is drawn over it,
/// and that no line stands before a column without text, are hypotheses.
pub(super) fn separators(document: &Document, page: &Page) -> Vec<DisplayItem> {
    let Some(first) = page.areas.first().filter(|area| {
        let section = document.sections().get(area.section);
        section.is_some_and(|section| section.columns().separator())
    }) else {
        return Vec::new();
    };
    // The last column that holds text, and where the text of the deepest ends.
    let mut last = 0;
    let mut bottom = first.body.top.0;
    for fragment in &page.fragments {
        last = last.max(fragment.area);
        bottom = bottom.max(fragment.top.0 + fragment.height.0);
    }
    let columns = page.areas.iter().take(last + 1);
    columns
        .clone()
        .zip(columns.skip(1))
        .map(|(left, right)| {
            let x = Pt((left.body.left.0 + left.body.width.0 + right.body.left.0) / 2.0);
            DisplayItem::Line(LineItem {
                from: Point {
                    x,
                    y: first.body.top,
                },
                to: Point { x, y: Pt(bottom) },
                width: SEPARATOR_WIDTH,
                style: LineStyle::Solid,
                color: Color::BLACK,
                of_text: false,
            })
        })
        .collect()
}

/// How many columns `section` has, 1 to [`MAX_COLUMNS`].
pub(super) fn column_count(section: &Section) -> usize {
    let columns = section.columns();
    let count = match columns.widths().len() {
        0 => usize::from(columns.count()),
        widths => widths,
    };
    count.clamp(1, usize::from(MAX_COLUMNS))
}

/// How the columns of a section are laid out ([`laid_columns`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LaidColumns {
    /// How many its text is laid out in.
    pub(crate) count: usize,
    /// Whether it has several and is laid out in one for a continuous section break that
    /// joins it to another section.
    joined: bool,
    /// Whether it has several and is laid out in one for the endnotes under its text.
    noted: bool,
}

/// How many columns the text of each section of `document`, whose text and endnotes are
/// `flow`, is laid out in: those it has, or one where a continuous section break joins it to
/// another section in a way that is not laid out yet, or where endnotes follow its text,
/// which is reported.
///
/// - The section goes on, on the same page, below a section laid out in one column.
/// - A continuous section follows it, and no column break in it keeps Word from balancing
///   its columns ([`Pager::report_unbalanced`]). With one, its columns are laid out, and
///   the section that follows starts a new page.
///
/// In several columns, such a section would leave its page or the next one to itself, and
/// take more pages than in one, as `E-rule-cell-width.docx`, `E-columns-fill.docx` and
/// `E-columns-start.docx` show.
///
/// Word sets endnotes at the end of a section in its columns too, under those of its text,
/// both as even as they can be (`E-endnote-section-columns.docx`, cases 01 to 03). That it
/// does so with those at the end of the document, under a last section in columns, is a
/// hypothesis: no render shows them.
pub(crate) fn laid_columns(document: &Document, flow: &[Flowed<'_>]) -> Vec<LaidColumns> {
    let sections = document.sections();
    let continuous = |section: &Section| section.start() == SectionStart::Continuous;
    let mut with_endnotes = vec![false; sections.len()];
    for part in flow.iter().filter(|part| part.endnote.is_some()) {
        if let Some(noted) = with_endnotes.get_mut(part.section) {
            *noted = true;
        }
    }
    let mut all: Vec<LaidColumns> = Vec::with_capacity(sections.len());
    // The section before, where it is laid out in one column.
    let mut above: Option<&Section> = None;
    for ((index, section), noted) in sections.iter().enumerate().zip(with_endnotes) {
        let mut laid = LaidColumns {
            count: column_count(section),
            joined: false,
            noted: false,
        };
        if laid.count > 1 {
            let goes_on = continuous(section)
                && above
                    .is_some_and(|above| above.page() == section.page() && !ends_with_break(above));
            let next = sections.get(index + 1);
            laid.joined = goes_on
                || (next.is_some_and(continuous)
                    && !ends_with_break(section)
                    && !has_column_break(section));
            laid.noted = noted;
            if laid.joined || laid.noted {
                laid.count = 1;
            }
        }
        above = (laid.count == 1).then_some(section);
        all.push(laid);
    }
    all
}

/// The inlines of the paragraphs of `section`, those in its tables left out.
fn paragraphs(section: &Section) -> impl DoubleEndedIterator<Item = &[Inline]> {
    section.blocks().iter().map(|block| match block {
        Block::Paragraph(paragraph) => paragraph.inlines(),
        Block::Table(_) => &[],
    })
}

/// Whether a page or column break is the last thing in `section`: what follows starts a page
/// or a column whatever its section says.
fn ends_with_break(section: &Section) -> bool {
    let last = paragraphs(section).next_back().and_then(<[_]>::last);
    let kind = last.and_then(|inline| match inline {
        Inline::Break { kind, .. } => Some(kind),
        _ => None,
    });
    matches!(kind, Some(BreakKind::Page | BreakKind::Column))
}

/// Whether a column break is in a paragraph of `section`.
fn has_column_break(section: &Section) -> bool {
    paragraphs(section).flatten().any(|inline| {
        matches!(
            inline,
            Inline::Break {
                kind: BreakKind::Column,
                ..
            }
        )
    })
}

/// Column `column` of `section`, laid out in `count` columns ([`laid_columns`]), from `top`
/// to `bottom` down the page, if it has so many:
/// the area between its margins, where it has one column, whatever width the document gives
/// that; else columns of equal width, which take what the spaces between them leave, or
/// those of their own widths, one after the other from the left margin, also past the right
/// one (`E-columns-shape.docx` case 04). That columns the spaces leave nothing have no width
/// is a hypothesis until a Word render.
pub(crate) fn column_body(
    (section, count): (&Section, usize),
    column: usize,
    (top, bottom): (Pt, Pt),
) -> Option<Body> {
    let page = body(section.page());
    if column >= count {
        return None;
    }
    // No length is longer than the widest page Word has, so that every place is finite.
    let length = |length: Pt| length.0.min(WORD_MAX_LENGTH.0);
    let columns = section.columns();
    let widths = columns.widths();
    let (start, width) = if count == 1 {
        (0.0, page.width.0)
    } else if widths.is_empty() {
        let (count, spacing) = (count as f64, length(columns.spacing()));
        let width = ((page.width.0 - (count - 1.0) * spacing) / count).max(0.0);
        (column as f64 * (width + spacing), width)
    } else {
        let start = widths
            .iter()
            .take(column)
            .map(|before| length(before.width()) + length(before.spacing()))
            .sum();
        (start, length(widths.get(column)?.width()))
    };
    Some(Body {
        left: Pt(page.left.0 + start),
        top,
        width: Pt(width),
        bottom,
    })
}

/// The width of the narrowest column of `section`, laid out in `count`.
#[cfg(feature = "fuzzing")]
pub(crate) fn narrowest_column(section: &Section, count: usize) -> Pt {
    (0..count)
        .filter_map(|column| column_body((section, count), column, (Pt(0.0), Pt(0.0))))
        .map(|body| body.width)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .unwrap_or_default()
}

/// Whether `exclusion` reaches between `left` and `right` across the page.
pub(super) fn reaches_into(exclusion: &Exclusion, (left, right): (f64, f64)) -> bool {
    exclusion.right > left + EPSILON && exclusion.left < right - EPSILON
}
