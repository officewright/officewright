//! Pagination: the body text of every section flowed onto pages, each page with the
//! display list of what it draws.

// reason: the render entry point (plan PR 8c) uses this; until then only the tests and
// the `fuzzing` module do.
#![cfg_attr(not(any(test, feature = "fuzzing")), allow(dead_code))]

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use officewright_core::Pt;

use crate::display::{
    self, DisplayItem, Float, LeaderBudget, PageBox, Painting, Point, table_position,
};
use crate::edges::{PastEdges, past_lines};
use crate::error::{Error, Result};
use crate::fonts::Fonts;
use crate::ir::{
    Block, Border, CompatFlag, CompatMode, Document, FieldKind, HorizontalReference, Inline,
    MAX_TABLE_DEPTH, NoteKind, PageSetup, PageVerticalAlign, Paragraph, ParagraphProps, Row,
    Section, SectionStart, Table, VerticalReference, Wrap,
};
use crate::itemize::{self, FieldValues, Item};
use crate::lines::{Line, LineEnd, PieceKind, inline_at};
use crate::lists::{Counters, Label};
use crate::notes::NoteNumbers;
use crate::paragraph::{self, ParagraphLayout};
use crate::report::{Location, ReportKind, Step};
use crate::shape::Shaper;
use crate::tables::{self, BandEnd, Context, Drawn, Prepared};
use crate::wrap::{Around, Exclusion, MAX_EXCLUSIONS, MAX_PAGE_OUTLINE_POINTS};

mod columns;
#[cfg(test)]
mod columns_tests;
#[cfg(test)]
mod edges_tests;
mod endnotes;
#[cfg(test)]
mod endnotes_tests;
#[cfg(test)]
mod float_column_tests;
#[cfg(test)]
mod float_table_tests;
mod float_tables;
mod footnotes;
#[cfg(test)]
mod wrap_tests;

#[cfg(feature = "fuzzing")]
pub(crate) use columns::narrowest_column;
use columns::{
    COLUMN_LAID_SHARE, LaidColumns, MAX_COLUMN_LAID, NOTE_LAID_SHARE, reaches_into, separators,
};
pub(crate) use columns::{column_body, laid_columns};
pub(crate) use endnotes::Endnote;
use endnotes::Endnotes;
use float_tables::{CutTable, FloatingTable, FrameTable, PageTable, TableFrame, TablePlace};
pub(crate) use footnotes::references_footnote;
use footnotes::{AreaNotes, NoteLayouts, Specials, Waiting};

/// Lengths closer than this are equal, so that lines that reach the bottom of the body
/// but for rounding still fit.
const EPSILON: f64 = 1e-6;

/// A page: its size, its body area and what it draws.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Page {
    /// The section whose page setup it has, by its place in the document: the one in
    /// effect where it starts.
    pub(crate) section: usize,
    pub(crate) width: Pt,
    pub(crate) height: Pt,
    /// Its number as page numbers show it.
    pub(crate) number: u32,
    pub(crate) body: Body,
    /// The areas its text flows in, in the order it goes through them: the last is the one
    /// it is in.
    pub(crate) areas: Vec<Area>,
    /// The parts of paragraphs of the body on it, in the order of its areas, in each from
    /// top to bottom.
    pub(crate) fragments: Vec<Fragment>,
    /// What it draws: its header and footer with their floating objects behind or in
    /// front of them, then its body; once it goes to the sink, the body's floating
    /// objects too, behind or in front of the body's text. The header and footer are a
    /// layer under the body, its floating objects behind the text included, as a public
    /// description of Word's layers says (Microsoft Q&A, "the header/footer layer, which
    /// will always be behind everything"). Hypothesis until a Word render (#314).
    pub(crate) items: Vec<DisplayItem>,
    /// How many of `items` are the header's and footer's.
    pub(crate) frame_items: usize,
    /// The floating objects its body anchors, until they are stacked into `items`.
    pub(crate) floats: Vec<Float>,
    /// What those of them that text wraps around keep the body's text out of, in the order
    /// their paragraphs were placed.
    pub(crate) exclusions: Vec<Exclusion>,
    /// The floating tables among them.
    pub(crate) tables: Vec<PageTable>,
    /// The floating tables of its header and footer that reach into its body.
    pub(crate) frame_tables: Vec<FrameTable>,
    /// Whether it is a blank page an odd- or even-page section start put in, which has
    /// no header or footer.
    pub(crate) blank: bool,
    /// Whether a column break ended one of its columns.
    pub(crate) column_broken: bool,
    /// The top of its footer, or of a floating object of the footer that starts higher and
    /// ends below the body; the bottom edge of the page where it has no footer.
    pub(crate) footer_top: Pt,
    /// The room that the continuation separator of endnotes takes at the top of its body, if
    /// it is there.
    pub(crate) under_separator: Option<Pt>,
    /// The bottom of the continuation notice of endnotes, which is none of its fragments, if
    /// it is there.
    pub(crate) notice_bottom: Option<Pt>,
}

/// The area of a page the body text flows in, in points from the page's top left
/// corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Body {
    pub(crate) left: Pt,
    pub(crate) top: Pt,
    pub(crate) width: Pt,
    pub(crate) bottom: Pt,
}

/// A part of a page that body text flows in, from its top to its bottom, before it goes on
/// to the next: a column of a section, or the page's body for a section of one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Area {
    pub(crate) body: Body,
    /// The section whose text is in it, and which of its columns it is.
    pub(crate) section: usize,
    pub(crate) column: usize,
}

impl Page {
    /// The parts of paragraphs in its area `area`.
    pub(crate) fn area_fragments(&self, area: usize) -> &[Fragment] {
        let start = self
            .fragments
            .partition_point(|fragment| fragment.area < area);
        let end = self
            .fragments
            .partition_point(|fragment| fragment.area <= area);
        self.fragments.get(start..end).unwrap_or(&[])
    }
}

/// Lines of a paragraph, or a piece of a table, on a page.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Fragment {
    /// The area of its page it is in, by its place among them.
    pub(crate) area: usize,
    /// The paragraph or table, by its place in the flow: every paragraph and table of
    /// the body in reading order.
    pub(crate) paragraph: usize,
    /// Its lines, or for a table its piece: the pieces of a table are counted in the
    /// order they are put on pages, its header rows repeated included.
    pub(crate) lines: Range<usize>,
    /// The top of its first line.
    pub(crate) top: Pt,
    /// The height of its lines.
    pub(crate) height: Pt,
    /// The part of `height` that may reach past the bottom of the body: the room multiple
    /// line spacing adds below the text of its last line, none for a piece of a table.
    pub(crate) below_text: Pt,
    /// Whether it is a table's header rows repeated at the top of a page.
    pub(crate) repeated: bool,
    /// Whether it is a piece of a cut floating table, which the paragraph after it may go
    /// beside: it may start above the end of that piece.
    pub(crate) beside: bool,
    /// The width of the column its lines are laid out for, or that its table is fitted to;
    /// `None` for the pieces of a table after its first, which keep that width.
    pub(crate) fitted: Option<Pt>,
}

/// What an item of the flow is.
pub(crate) enum Content<'a> {
    /// A paragraph, with its list label when it is a list item, as the counters of its
    /// story make it.
    Paragraph(&'a Paragraph, Option<Label>),
    /// A table, with the list labels of its paragraphs, nested tables' included, in
    /// reading order.
    Table(&'a Table, Vec<Option<Label>>),
}

/// A paragraph or a table of the flow, with where it comes from.
pub(crate) struct Flowed<'a> {
    /// Its section, by its place in the document.
    pub(crate) section: usize,
    pub(crate) content: Content<'a>,
    pub(crate) location: Location,
    /// What of the endnotes it is, none for the body's text.
    pub(crate) endnote: Option<Endnote>,
    /// Whether it is a table laid out at its position ([`TablePosition`]), anchored to the
    /// paragraph after it, and takes no room among the others.
    pub(crate) floats: bool,
}

impl<'a> Flowed<'a> {
    /// The paragraph, unless it is a table.
    pub(crate) fn paragraph(&self) -> Option<&'a Paragraph> {
        match self.content {
            Content::Paragraph(paragraph, _) => Some(paragraph),
            Content::Table(..) => None,
        }
    }

    /// Whether it is kept with what follows it: where its paragraph asks for it, and the
    /// separator of endnotes with their first lines (a hypothesis, see `endnotes`).
    fn keeps_next(&self) -> bool {
        self.endnote == Some(Endnote::Separator)
            || self
                .paragraph()
                .is_some_and(|paragraph| paragraph.props().keep_next())
    }

    /// The table with the labels of its paragraphs, unless it is a paragraph.
    pub(crate) fn table(&self) -> Option<(&'a Table, &[Option<Label>])> {
        match &self.content {
            Content::Table(table, labels) => Some((*table, labels)),
            Content::Paragraph(..) => None,
        }
    }
}

/// The paragraphs and tables of the body of every section of `document`, in reading
/// order, and the endnotes after those of their section or of the document; and what the
/// separators of endnotes took of [`footnotes::MAX_SEPARATORS`].
pub(crate) fn flow<'a>(
    document: &'a Document,
    fonts: &mut Fonts<'_>,
) -> Result<(Vec<Flowed<'a>>, usize)> {
    let mut out = Vec::new();
    let mut location = Location::default();
    // The lists of the body count on from section to section.
    let mut counters = Counters::default();
    let mut endnotes = Endnotes::default();
    location.push(Step::Field("sections"));
    for (index, section) in document.sections().iter().enumerate() {
        location.push(Step::Index(index));
        location.push(Step::Field("blocks"));
        let mut walk = Walk {
            document,
            section: index,
            location: &mut location,
            counters: &mut counters,
            out: &mut out,
        };
        walk.blocks(section.blocks())?;
        location.pop();
        location.pop();
        endnotes.end_section(document, index, &mut out, fonts)?;
    }
    let last = document.sections().len().saturating_sub(1);
    endnotes.put(document, last, &mut out, fonts)?;
    report_list_formats(&counters, fonts);
    Ok((out, endnotes.spent))
}

/// Which of `blocks` are tables laid out at their positions: those with one that a
/// paragraph follows, past other such tables, their anchor (ECMA-376 Part 1, §17.4.57: the
/// next paragraph), and that hold no reference of a footnote. That a table in the text
/// between them leaves a floating table without an anchor is our choice: such a table is
/// laid out in the text and reported.
fn floating(document: &Document, blocks: &[Block]) -> Vec<bool> {
    let mut floats = vec![false; blocks.len()];
    let mut anchored = false;
    for (floats, block) in floats.iter_mut().zip(blocks).rev() {
        match block {
            Block::Paragraph(_) => anchored = true,
            Block::Table(table) => {
                anchored = anchored
                    && table.props().position().is_some()
                    && !footnotes::has_footnote(document, table, 0);
                *floats = anchored;
            }
        }
    }
    floats
}

/// A walk over the blocks of a section for [`flow`].
struct Walk<'a, 'w> {
    document: &'a Document,
    section: usize,
    location: &'w mut Location,
    /// The counters of the lists of the story walked.
    counters: &'w mut Counters,
    out: &'w mut Vec<Flowed<'a>>,
}

/// Reports, once each, at the first of them, labels with a number written otherwise than
/// its format says: in decimal because the layout does not write the format or the format
/// cannot represent the number, or in English for a language without words, and labels
/// that are cut.
pub(crate) fn report_list_formats(counters: &Counters, fonts: &mut Fonts<'_>) {
    let departures = [
        (
            &counters.unsupported_format,
            "list numbers in a format the layout does not write are written in decimal",
        ),
        (
            &counters.unrepresentable,
            "list numbers that their format cannot represent are written in decimal",
        ),
        (
            &counters.other_language,
            "list numbers in words and ordinals in languages other than English and German \
             are written in English",
        ),
    ];
    for (first, message) in departures {
        if let Some(location) = first {
            fonts.report_once(ReportKind::FeatureUnsupported, location, message.to_owned());
        }
    }
    if let Some(location) = &counters.long_label {
        fonts.report_once(
            ReportKind::ValueClamped,
            location,
            format!(
                "list labels longer than {} characters are cut to that length, and the templates \
                 they are written from are read up to {} characters",
                crate::lists::MAX_SHOWN_CHARS,
                crate::lists::MAX_LABEL_CHARS
            ),
        );
    }
}

impl<'a> Walk<'a, '_> {
    /// Adds the paragraphs and tables of `blocks`.
    fn blocks(&mut self, blocks: &'a [Block]) -> Result<()> {
        let floats = floating(self.document, blocks);
        for ((index, block), floats) in blocks.iter().enumerate().zip(floats) {
            self.location.push(Step::Index(index));
            let content = match block {
                Block::Paragraph(paragraph) => Content::Paragraph(paragraph, self.label(paragraph)),
                Block::Table(table) => {
                    let mut labels = Vec::new();
                    self.table_labels(table, 0, &mut labels)?;
                    Content::Table(table, labels)
                }
            };
            self.out.push(Flowed {
                section: self.section,
                content,
                location: self.location.clone(),
                endnote: None,
                floats,
            });
            self.location.pop();
        }
        Ok(())
    }

    /// The list label of `paragraph`, at the walk's place, which advances its list.
    fn label(&mut self, paragraph: &Paragraph) -> Option<Label> {
        paragraph
            .list()
            .and_then(|item| self.counters.label(self.document, &item, self.location))
    }

    /// Adds to `labels` those of the paragraphs of `table`, nested `depth` deep in other
    /// tables, in reading order, nested tables' included: the lists count through table
    /// cells as through the text around them.
    fn table_labels(
        &mut self,
        table: &Table,
        depth: usize,
        labels: &mut Vec<Option<Label>>,
    ) -> Result<()> {
        if depth >= MAX_TABLE_DEPTH {
            return Err(Error::NestingTooDeep {
                location: self.location.clone(),
                limit: MAX_TABLE_DEPTH,
            });
        }
        self.location.push(Step::Field("rows"));
        for (row_index, row) in table.rows().iter().enumerate() {
            self.location.push(Step::Index(row_index));
            self.location.push(Step::Field("cells"));
            for (cell_index, cell) in row.cells().iter().enumerate() {
                self.location.push(Step::Index(cell_index));
                self.location.push(Step::Field("blocks"));
                for (index, block) in cell.blocks().iter().enumerate() {
                    self.location.push(Step::Index(index));
                    match block {
                        Block::Paragraph(paragraph) => labels.push(self.label(paragraph)),
                        Block::Table(table) => self.table_labels(table, depth + 1, labels)?,
                    }
                    self.location.pop();
                }
                self.location.pop();
                self.location.pop();
            }
            self.location.pop();
            self.location.pop();
        }
        self.location.pop();
        Ok(())
    }
}
/// The body of a document laid out on pages.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Paginated {
    pub(crate) pages: Vec<Page>,
    /// The number of lines of every paragraph of the flow, and of pieces of every table.
    pub(crate) lines: Vec<usize>,
}

/// Where laid-out pages go, one at a time and in order, as soon as nothing can change them
/// any more, so that a document's pages are not all held at once (#332).
pub(crate) trait PageSink {
    /// Takes `page`, the next one, when the layout has made `made` pages so far; `fonts`
    /// are those of the layout.
    fn take(&mut self, page: Page, made: usize, fonts: &mut Fonts<'_>) -> Result<()>;
}

/// Every page, kept.
impl PageSink for Vec<Page> {
    fn take(&mut self, page: Page, _: usize, _: &mut Fonts<'_>) -> Result<()> {
        self.push(page);
        Ok(())
    }
}

/// What a layout of the pages hands on.
struct Laid<S> {
    /// The sink of the last layout pass, which has taken every page.
    sink: S,
    /// The number of lines of every paragraph of the flow, and of pieces of every table.
    lines: Vec<usize>,
    /// The most pages held at once before they went to the sink, and the most paragraph
    /// layouts.
    #[cfg_attr(not(test), allow(dead_code))] // reason: read by the tests of that bound only
    most_held: (usize, usize),
    /// How many times a header or footer was laid out in the last pass.
    #[cfg_attr(not(test), allow(dead_code))] // reason: read by the tests of that bound only
    frames_laid: usize,
    /// How many times where a header or footer is cut was worked out in the last pass.
    #[cfg_attr(not(test), allow(dead_code))] // reason: read by the test of the cut's cost only
    frames_cut: usize,
    /// The pieces of lines painting headers and footers walked in the last pass.
    #[cfg_attr(not(test), allow(dead_code))] // reason: read by the tests of that bound only
    frames_walked: usize,
    /// How many times header rows to repeat were laid out, and copied onto a page, in
    /// the last pass.
    #[cfg_attr(not(test), allow(dead_code))] // reason: read by the tests of that bound only
    headers_laid: usize,
    #[cfg_attr(not(test), allow(dead_code))] // reason: read by the tests of that bound only
    headers_copied: usize,
    /// The most layouts of one footnote held at a time.
    #[cfg(test)]
    note_layouts_held: usize,
}

/// Lays out the body of every section of `document` on pages, at most `max_pages` of
/// them. A document without sections has one empty page of the default setup.
pub(crate) fn paginate(
    document: &Document,
    fonts: &mut Fonts<'_>,
    shaper: &mut Shaper,
    max_pages: usize,
) -> Result<Paginated> {
    let laid = paginate_with(
        document,
        fonts,
        shaper,
        max_pages,
        (MAX_FRAME_DRAWN, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN),
        Vec::new,
    )?;
    Ok(Paginated {
        pages: laid.sink,
        lines: laid.lines,
    })
}

/// [`paginate`], handing every page on to a sink as soon as nothing can change it any more:
/// a sink that `sink` makes for each layout pass, of which that of the last pass, which
/// has taken every page, is returned. A pass that `NUMPAGES` or `SECTIONPAGES` makes
/// necessary drops the sink of the one before.
pub(crate) fn paginate_into<S: PageSink>(
    document: &Document,
    fonts: &mut Fonts<'_>,
    shaper: &mut Shaper,
    max_pages: usize,
    sink: impl FnMut() -> S,
) -> Result<S> {
    paginate_with(
        document,
        fonts,
        shaper,
        max_pages,
        (MAX_FRAME_DRAWN, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN),
        sink,
    )
    .map(|laid| laid.sink)
}

/// Reports, once, the numbers of notes that the layout writes otherwise than the document
/// says.
fn report_note_numbers(notes: &NoteNumbers, fonts: &mut Fonts<'_>) {
    let departures = [
        (
            notes.departures.unsupported,
            "note numbers in a format the layout does not write are written as decimal",
        ),
        (
            notes.departures.unrepresentable,
            "note numbers that their format cannot represent are written as decimal",
        ),
        (
            notes.departures.language,
            "note numbers in words and ordinals in languages other than English and German \
             are written in English",
        ),
    ];
    for (departs, message) in departures {
        if departs {
            fonts.report_once(
                ReportKind::FeatureUnsupported,
                &Location::default(),
                message.to_owned(),
            );
        }
    }
}

/// [`paginate_into`], with headers and footers drawing at most `max_frame_drawn` in all,
/// by [`drawn`] and what painting walks, and laying out at most `max_frame_laid` in a pass,
/// by [`layout_cost`].
fn paginate_with<S: PageSink>(
    document: &Document,
    fonts: &mut Fonts<'_>,
    shaper: &mut Shaper,
    max_pages: usize,
    budgets: (usize, usize, usize),
    sink: impl FnMut() -> S,
) -> Result<Laid<S>> {
    paginate_wrapping(
        document,
        (fonts, shaper),
        max_pages,
        (budgets, (MAX_WRAP_LAID, MAX_COLUMN_LAID)),
        sink,
    )
}

/// [`paginate_with`], laying the body's paragraphs out again around floating objects at
/// most `max_wrap_laid` in a pass, by [`paragraph_cost`], and for columns of another width
/// at most `max_column_laid` and [`COLUMN_LAID_SHARE`] times the text of the body; its
/// footnotes at most that and [`NOTE_LAID_SHARE`] times their own text.
fn paginate_wrapping<S: PageSink>(
    document: &Document,
    (fonts, shaper): (&mut Fonts<'_>, &mut Shaper),
    max_pages: usize,
    ((max_frame_drawn, max_frame_laid, max_table_redrawn), (max_wrap_laid, max_column_laid)): (
        (usize, usize, usize),
        (usize, usize),
    ),
    mut sink: impl FnMut() -> S,
) -> Result<Laid<S>> {
    let (flow, spent) = flow(document, fonts)?;
    let mut notes = Arc::new(NoteNumbers::new(document));
    // `NUMPAGES` and `SECTIONPAGES` depend on the layout they are part of: each pass lays
    // out with the counts the one before found, until they agree.
    let counted = counts_pages(document);
    let mut totals = Totals {
        pages: 1,
        sections: vec![1; document.sections().len()],
    };
    // Only the last pass's pages are kept, and only what it reports: each pass reports
    // from what the report held before the first (#607).
    let before = fonts.mark();
    let mut pass = 1;
    // Notes of the body's text and its cells go on to pages of another width too.
    let max_note_laid = document
        .notes()
        .iter()
        .filter(|note| note.kind() == NoteKind::Footnote)
        .map(|note| layout_cost(document, note.blocks()))
        .fold(0, usize::saturating_add)
        .saturating_mul(NOTE_LAID_SHARE)
        .saturating_add(max_column_laid);
    let max_column_laid = if document
        .sections()
        .iter()
        .any(|section| section.columns().widths().len() > 1)
    {
        flow.iter()
            .filter_map(Flowed::paragraph)
            .map(|paragraph| paragraph_cost(document, paragraph, true))
            .fold(0, usize::saturating_add)
            .saturating_mul(COLUMN_LAID_SHARE)
            .saturating_add(max_column_laid)
    } else {
        0
    };
    loop {
        if pass > 1 {
            fonts.rewind(&before);
        }
        report_note_numbers(&notes, fonts);
        let mut pager = Pager {
            document,
            fonts: &mut *fonts,
            shaper: &mut *shaper,
            max_pages,
            pages: Vec::new(),
            sink: sink(),
            taken: 0,
            taken_by_section: vec![0; document.sections().len()],
            flow_sections: flow.iter().map(|flowed| flowed.section).collect(),
            keep_from: usize::MAX,
            most_held: 0,
            layouts_held: 0,
            most_layouts: 0,
            frames_laid: 0,
            frames_cut: 0,
            frames_walked: 0,
            headers_laid: 0,
            #[cfg(test)]
            note_layouts_held: 0,
            headers_copied: 0,
            cursor: 0.0,
            above: None,
            last_piece: None,
            tables_in_text: HashSet::new(),
            tables_cut: HashMap::new(),
            next_number: 1,
            leaders: LeaderBudget::default(),
            frame_budget: max_frame_drawn,
            table_budget: max_table_redrawn,
            wrap_budget: max_wrap_laid,
            laid_columns: laid_columns(document, &flow),
            column_budget: max_column_laid,
            note_budget: max_note_laid,
            frame_laid_budget: max_frame_laid,
            totals: totals.clone(),
            notes: Arc::clone(&notes),
            endnote: None,
            notice: None,
            frames: HashMap::new(),
            footnotes: Vec::new(),
            placed: HashSet::new(),
            note_layouts: HashMap::new(),
            specials: Specials::new(document, spent),
            pending: Vec::new(),
            noted: Vec::new(),
        };
        let lines = pager.run(&flow)?;
        if pager.page_count() == 0 {
            pager.new_page(0)?;
        }
        pager.hand_on(usize::MAX)?;
        let found = Totals::of(pager.taken, &pager.taken_by_section, document);
        // Notes numbered again on each page take the numbers of the pages this pass put
        // their references on.
        let renumbered = notes.by_page(&pager.noted);
        let counts_settled = !counted || found == totals;
        if (counts_settled && renumbered.is_none()) || pass == MAX_PASSES {
            if !counts_settled {
                pager.fonts.report_once(
                    ReportKind::FieldCached,
                    &Location::default(),
                    format!(
                        "the number of pages changed in each of {MAX_PASSES} layouts; NUMPAGES \
                         and SECTIONPAGES show the count of the one before the last"
                    ),
                );
            }
            if renumbered.is_some() {
                pager.fonts.report_once(
                    ReportKind::FeatureUnsupported,
                    &Location::default(),
                    format!(
                        "the numbers of notes that start again on each page changed in each of \
                         {MAX_PASSES} layouts; they show those of the one before the last"
                    ),
                );
            }
            if notes.unplaced(&pager.noted) {
                pager.fonts.report_once(
                    ReportKind::FeatureUnsupported,
                    &Location::default(),
                    "notes that start their numbers again on each page are numbered through \
                     their section where they are endnotes or no page lays them out"
                        .to_owned(),
                );
            }
            return Ok(Laid {
                sink: pager.sink,
                lines,
                most_held: (pager.most_held, pager.most_layouts),
                frames_laid: pager.frames_laid,
                frames_cut: pager.frames_cut,
                frames_walked: pager.frames_walked,
                headers_laid: pager.headers_laid,
                #[cfg(test)]
                note_layouts_held: pager.note_layouts_held,
                headers_copied: pager.headers_copied,
            });
        }
        totals = found;
        if let Some(renumbered) = renumbered {
            notes = Arc::new(renumbered);
        }
        pass += 1;
    }
}

/// The most times a document is laid out for its page counts to settle; a document whose
/// count changes every time (it must oscillate) keeps the last one.
const MAX_PASSES: u32 = 3;

/// The page counts `NUMPAGES` and `SECTIONPAGES` show.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Totals {
    pages: u32,
    /// Of every section.
    sections: Vec<u32>,
}

impl Totals {
    /// The counts of a document of `pages` pages, `by_section` of them in each section of
    /// `document`: all of them, but one less when the first section has a title page numbered
    /// 0 (MS-OI29500 2.1.489 a; an odd start raises that number to 1, and the title page then
    /// counts, a hypothesis like the raise itself). A section counts the page it starts
    /// on when it is continuous, as the section before does (Word's render of
    /// `E-section-continuous-title.docx`; that a section whose first text goes on to the
    /// next page starts there is a hypothesis, see `add_page`). The blank page of an odd or
    /// even start counts in the pages of the document but in no section's (Word's render
    /// of `E-section-restart-parity.docx`).
    fn of(pages: usize, by_section: &[u32], document: &Document) -> Self {
        let count = |section: usize| by_section.get(section).copied().unwrap_or(0);
        let all = u32::try_from(pages).unwrap_or(u32::MAX);
        let less = document.sections().first().is_some_and(|section| {
            section.title_page()
                && section.page_numbering().start() == Some(0)
                && section.start() != SectionStart::OddPage
        });
        Self {
            pages: all.saturating_sub(u32::from(less)),
            sections: (0..document.sections().len()).map(count).collect(),
        }
    }

    fn section(&self, section: usize) -> u32 {
        self.sections.get(section).copied().unwrap_or(1)
    }
}

/// Whether a paragraph of `document`, in its body or in a header or footer, has a
/// `NUMPAGES` or `SECTIONPAGES` field.
fn counts_pages(document: &Document) -> bool {
    document
        .sections()
        .iter()
        .any(|section| section_field_kinds(section).1)
}

/// [`field_kinds`] of the body and every header and footer of `section`.
fn section_field_kinds(section: &Section) -> (bool, bool) {
    let sets = [section.headers(), section.footers()];
    let parts = sets
        .iter()
        .flat_map(|set| [set.primary(), set.first(), set.even()]);
    std::iter::once(section.blocks())
        .chain(parts)
        .map(|blocks| field_kinds(blocks, 0))
        .fold((false, false), |kinds, (page, count)| {
            (kinds.0 || page, kinds.1 || count)
        })
}

/// What `item` costs of the budget of what headers and footers draw: one for the item,
/// and for each cluster of glyphs its glyphs, or the characters of the text it stands for
/// where those are more, since painting copies that text into the PDF on every page (a
/// face without a space deletes zero-width characters, so one glyph can stand for many).
fn drawn(item: &DisplayItem) -> usize {
    match item {
        DisplayItem::Glyphs(run) => run
            .clusters
            .iter()
            .map(|cluster| cluster.glyphs.len().max(cluster.text.chars().count()))
            .fold(1, usize::saturating_add),
        // Its dots, and a space on each side of them, each a run of one glyph.
        DisplayItem::Leader(leader) => {
            leader
                .most()
                .saturating_add(if leader.space.is_some() { 5 } else { 1 })
        }
        _ => 1,
    }
}

/// Whether a `PAGE` field of `layout`, paragraph `index` of the flow, shows text in a line
/// after those on `first`, the page its first lines are on: one of its text, or one of a
/// text box it shows, which is where the object that shows the box is.
fn field_past_first_page(layout: &ParagraphLayout, first: Option<&Page>, index: usize) -> bool {
    let on_first = first
        .and_then(|page| page.fragments.iter().rev().find(|f| f.paragraph == index))
        .map_or(0, |fragment| fragment.lines.end);
    last_page_field(layout).is_some_and(|line| line >= on_first)
}

/// The last line of `layout` in which a `PAGE` field shows text: one of its text, or one of
/// a text box it shows, which is where the object that shows the box is.
fn last_page_field(layout: &ParagraphLayout) -> Option<usize> {
    let shows = |fields: &[Range<usize>]| fields.iter().any(|field| !field.is_empty());
    // Lines hold the drawn text in order: a field starts in the first line whose text ends
    // after its start.
    let in_text = layout
        .itemized
        .page_fields
        .iter()
        .filter(|field| !field.is_empty())
        .map(|field| field.start)
        .max()
        .map(|start| {
            layout
                .lines
                .iter()
                .position(|line| {
                    line.pieces.iter().any(
                        |piece| matches!(&piece.kind, PieceKind::Text { text, .. } if text.end > start),
                    )
                })
                .unwrap_or(layout.lines.len().saturating_sub(1))
        });
    let boxes: HashSet<usize> = layout
        .boxes
        .iter()
        .filter(|laid| {
            laid.paragraphs
                .iter()
                .any(|(_, inner, _)| shows(&inner.itemized.page_fields))
        })
        .map(|laid| laid.item)
        .collect();
    if boxes.is_empty() {
        return in_text;
    }
    let in_box = layout.lines.iter().rposition(|line| {
        line.pieces.iter().any(
            |piece| matches!(piece.kind, PieceKind::Object { item, .. } if boxes.contains(&item)),
        )
    });
    in_text.max(in_box)
}

/// Whether `paragraph` has a `PAGE` field, whose value depends on the page it lands on: in
/// its text, or in a text box it shows.
fn has_page_field(paragraph: &Paragraph) -> bool {
    paragraph_field_kinds(paragraph).0
}

/// Whether `paragraph` has a `PAGE` field, and whether it has a page count (`NUMPAGES`,
/// `SECTIONPAGES`).
fn paragraph_field_kinds(paragraph: &Paragraph) -> (bool, bool) {
    let mut kinds = (false, false);
    inline_field_kinds(paragraph.inlines(), true, &mut kinds);
    kinds
}

/// Adds to `kinds` whether `inlines` have a `PAGE` field and a page count, with those of
/// the paragraphs of the text boxes they show when `boxes` holds: those are laid out with
/// the paragraph that holds the box, and no box is laid out in a box. The result of a field
/// the layout does not compute is laid out, so the boxes it shows count too.
fn inline_field_kinds(inlines: &[Inline], boxes: bool, kinds: &mut (bool, bool)) {
    for inline in inlines {
        if let Inline::Field(field) = inline {
            match field.kind() {
                FieldKind::Page => kinds.0 = true,
                FieldKind::NumPages | FieldKind::SectionPages => kinds.1 = true,
                _ => {}
            }
            if !itemize::computed(field.kind()) {
                inline_field_kinds(field.result(), boxes, kinds);
            }
        } else if let Some((text_box, _)) = paragraph::text_box(inline).filter(|_| boxes) {
            for block in text_box.blocks() {
                if let Block::Paragraph(inner) = block {
                    inline_field_kinds(inner.inlines(), false, kinds);
                }
            }
        }
    }
}

/// Whether `blocks` have a `PAGE` field, and whether they have a page count
/// (`NUMPAGES`, `SECTIONPAGES`), at any depth of tables.
pub(crate) fn field_kinds(blocks: &[Block], depth: usize) -> (bool, bool) {
    let mut kinds = (false, false);
    for block in blocks {
        match block {
            Block::Paragraph(paragraph) => {
                let (page, count) = paragraph_field_kinds(paragraph);
                kinds = (kinds.0 || page, kinds.1 || count);
            }
            Block::Table(table) if depth < MAX_TABLE_DEPTH => {
                for cell in table.rows().iter().flat_map(|row| row.cells()) {
                    let (page, count) = field_kinds(cell.blocks(), depth + 1);
                    kinds = (kinds.0 || page, kinds.1 || count);
                }
            }
            Block::Table(_) => {}
        }
    }
    kinds
}

/// Which of its section's headers and footers a page has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Kind {
    /// That of the section's first page.
    First,
    /// That of even pages.
    Even,
    /// That of every other page.
    Primary,
}

/// The most work of a header or footer that is laid out and drawn: a paragraph counts
/// one, a table its paragraphs, rows, cells and grid columns, nested tables' included
/// ([`tables::work`]); more is left out, and reported, so that a frame drawn on every
/// page stays bounded.
const MAX_FRAME_WORK: usize = 256;

/// The most glyphs and shapes the headers and footers of a document draw in all, on every
/// page together, with the characters glyphs stand for where those are more ([`drawn`]),
/// and the pieces of their lines that painting walks, where those are more; past it they
/// are left out, and reported. A frame is drawn on every page, so without it a
/// short document of many pages could draw without bound, and one whose lines hold much
/// that draws nothing, such as tabs or breaks, would cost the whole of it on every page
/// (#384).
const MAX_FRAME_DRAWN: usize = 1 << 20;

/// The most the headers and footers of a document lay out in a pass, on every page
/// together, by [`layout_cost`], or the characters laid out ([`held`]) where those are
/// more; past it they are left out as past [`MAX_FRAME_DRAWN`]. A
/// frame with a `PAGE` field is laid out again for every page, so without it one that lays
/// out much and draws little, such as one of many tabs or breaks, would cost the whole of
/// it on every page (#374).
const MAX_FRAME_LAID: usize = 1 << 20;

/// The most the body's paragraphs are laid out again in a pass, by [`paragraph_cost`],
/// where their lines go around floating objects (`Pager::wrap`); past it they are left as
/// they were laid out, and that is reported. A paragraph is laid out again whole on each
/// page it goes on where it meets an object, so without it a long paragraph beside
/// objects on many pages would cost its length on every page.
const MAX_WRAP_LAID: usize = 1 << 20;

/// The room under which the header and footer of a page leave its body no room, and are
/// cut to [`FRAME_CUT_SHARE`] of the page's height. Word cut them with 15 to 19 pt of room
/// left, by whole points, on A3, A4 and A5, with a footer and without one, under a document
/// grid of 18 pt and of 24 pt (`E-header-cut-room.docx`), and with less (case 01 of
/// `E-header-cut-distance.docx`, case 17 of `E-header-cut-threshold.docx`,
/// `E-header-no-room.docx`), but not with 19.9 pt (case 16 of
/// `E-header-cut-threshold.docx`, A5, a header alone), under body lines of 12 pt and of
/// 24 pt alike (`E-header-cut-threshold-24.docx`, #723). Where between 19 and 19.9 pt the
/// limit lies is a hypothesis: 19.5 pt.
const LEAST_BODY_ROOM: f64 = 19.5;

/// How much of the page's height a header and a footer that leave the body no room are
/// each drawn down to, in whole lines: 28 lines of 12 pt on A4 and 19 on A5 in Word's
/// renders (`E-header-no-room.docx`, `E-header-cut.docx`).
const FRAME_CUT_SHARE: f64 = 0.4;

/// A header or footer as each pass prepares it once: the paragraphs that may be drawn,
/// in order (the first [`MAX_FRAME_WORK`]), each with whether it has a field the layout
/// computes; whether any of them has a `PAGE` field; and where it is, for the report.
struct Candidates<'d> {
    parts: Vec<(Flowed<'d>, bool)>,
    page_field: bool,
    location: Location,
}

/// A header or footer laid out for a page: its candidates; the paragraphs drawn, each by
/// its place among the candidates, with its layout and its top from the frame's top, which
/// for a floating table is that of the paragraph it is anchored to, space before included; its
/// height; when it has a `PAGE` field, the field values it was laid out with; and where
/// it is cut on a page whose body it leaves no room, worked out once with the layout, as
/// the frame is drawn on every page.
struct Frame<'d> {
    candidates: Rc<Candidates<'d>>,
    parts: Vec<(usize, Rc<FramePart>, f64)>,
    height: f64,
    values: Option<FieldValues>,
    cut: Option<FrameCut>,
}

/// A paragraph of a header or footer laid out, with the pieces painting it walks (one for
/// each line that has none), or a table of it drawn, with where each of its bands ends, or
/// a floating table of it drawn, with its left and right edges ([`Prepared::edges`]).
enum FramePart {
    Paragraph(Box<ParagraphLayout>, usize),
    Table(Drawn, Vec<BandEnd>),
    Floating(Drawn, (f64, f64)),
}

/// Where a header or footer cut at a height ends: the parts drawn whole, by their place in
/// the frame's parts, then the first lines of the next part when it is a paragraph that
/// crosses the height, or its first bands when it is a table, and the bottom of what is
/// drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FrameCut {
    whole: usize,
    lines: usize,
    bottom: f64,
}

impl FramePart {
    /// A paragraph's part of `layout`.
    fn paragraph(layout: ParagraphLayout) -> Self {
        let walked = walked(&layout);
        Self::Paragraph(Box::new(layout), walked)
    }

    /// The height it takes among the others.
    fn height(&self) -> f64 {
        match self {
            Self::Paragraph(layout, _) => layout.height().0,
            Self::Table(drawn, _) => drawn.height.0,
            Self::Floating(..) => 0.0,
        }
    }

    /// The characters its layout holds ([`held`]), which its budgets count where they are
    /// more than what its content or its drawing costs.
    fn held(&self) -> usize {
        match self {
            Self::Paragraph(layout, _) => held(layout),
            Self::Table(drawn, _) | Self::Floating(drawn, _) => drawn.held,
        }
    }

    /// What keeping its layout takes ([`kept`]). A table keeps what it draws, and the line
    /// that closes each of its bands ([`kept_drawn`]).
    fn kept(&self) -> usize {
        match self {
            Self::Paragraph(layout, _) => kept(layout),
            Self::Table(drawn, ends) => ends
                .iter()
                .map(|end| kept_drawn(&end.closing).saturating_add(BAND_KEPT))
                .fold(kept_drawn(drawn), usize::saturating_add),
            Self::Floating(drawn, _) => kept_drawn(drawn),
        }
    }
}

/// The characters `layout` holds as they are drawn, the label of its list item included,
/// with those of the paragraphs of its text boxes. Neither [`layout_cost`], which reads the
/// document's content, nor what is drawn counts all of them: a label is no content, and
/// one of characters that draw nothing puts nothing on the page (#941).
pub(crate) fn held(layout: &ParagraphLayout) -> usize {
    layout
        .boxes
        .iter()
        .flat_map(|laid| &laid.paragraphs)
        .map(|(_, inner, _)| held(inner))
        .fold(layout.itemized.text.chars().count(), usize::saturating_add)
}

/// What a paragraph, a line of it and a piece of a line take where a layout is kept, in
/// characters, each of which takes about 50 bytes: about 600, 400 and 250 bytes, by the
/// memory that documents of 1,000 kept layouts take.
const PARAGRAPH_KEPT: usize = 10;
const LINE_KEPT: usize = 8;
const PIECE_KEPT: usize = 4;
/// What each thing a table draws takes, a run of glyphs without its characters, a border,
/// an underline or a shading, and the end of each of its bands, counted the same way.
const ITEM_KEPT: usize = 3;
const BAND_KEPT: usize = 2;

/// What keeping `layout` takes, in characters: those it holds ([`held`]), and what its
/// paragraphs, lines and pieces take without them. So an empty paragraph counts in the
/// limit on separators as the 18 characters whose memory it takes (#964).
fn kept(layout: &ParagraphLayout) -> usize {
    let lines = layout
        .lines
        .iter()
        .map(|line| LINE_KEPT.saturating_add(line.pieces.len().saturating_mul(PIECE_KEPT)));
    let boxes = layout
        .boxes
        .iter()
        .flat_map(|laid| &laid.paragraphs)
        .map(|(_, inner, _)| kept(inner));
    lines.chain(boxes).fold(
        layout
            .itemized
            .text
            .chars()
            .count()
            .saturating_add(PARAGRAPH_KEPT),
        usize::saturating_add,
    )
}

/// What keeping `drawn` takes, as [`kept`] counts it: the characters it holds and the
/// things it draws, which may be many more, such as the borders of empty cells (#964).
fn kept_drawn(drawn: &Drawn) -> usize {
    drawn
        .held
        .saturating_add(drawn.items.len().saturating_mul(ITEM_KEPT))
}

/// The pieces painting walks in `layout`, one for each line that has none, with those of
/// the paragraphs of its text boxes, which hold no text box.
fn walked(layout: &ParagraphLayout) -> usize {
    layout
        .lines
        .iter()
        .map(|line| line.pieces.len().max(1))
        .chain(
            layout
                .boxes
                .iter()
                .flat_map(|laid| &laid.paragraphs)
                .map(|(_, inner, _)| walked(inner)),
        )
        .fold(0, usize::saturating_add)
}

/// The space between `above` and `below` in a stack of paragraphs and tables, or above
/// `below` when it comes first: a table has no spacing of its own (design 8.6).
fn stack_space(document: &Document, above: Option<&Flowed<'_>>, below: &Flowed<'_>) -> f64 {
    match (above.and_then(Flowed::paragraph), below.paragraph()) {
        (Some(above), Some(below)) => {
            paragraph::space_between(document, above.props(), below.props()).0
        }
        (None, Some(below)) => paragraph::space_before(document, below.props()).0,
        (Some(above), None) => paragraph::space_after(document, above.props()).0,
        (None, None) => 0.0,
    }
}

/// The borders of `part` of a stack of a header or footer, between `above` and `below` in
/// it ([`paragraph::box_borders`]).
fn stack_borders(
    above: Option<&Flowed<'_>>,
    part: &Flowed<'_>,
    below: Option<&Flowed<'_>>,
) -> (Option<Border>, Option<Border>, bool) {
    let Some(paragraph) = part.paragraph() else {
        return (None, None, false);
    };
    paragraph::box_borders(
        above.and_then(Flowed::paragraph).map(Paragraph::props),
        paragraph.props(),
        below.and_then(Flowed::paragraph).map(Paragraph::props),
    )
}

/// How far above its first line the top of a paragraph with `props` is, which the objects
/// it anchors are positioned from, where `gap` is laid out between it and the paragraph
/// with `above`, or what is above it where that is no paragraph or nothing is: the part of
/// the gap below that paragraph's space after (`float_position`).
fn space_laid_above(
    document: &Document,
    above: Option<&ParagraphProps>,
    props: &ParagraphProps,
    gap: f64,
) -> f64 {
    let after = above.map_or(0.0, |above| {
        paragraph::own_space_after(document, above, Some(props)).0
    });
    (gap - after).max(0.0)
}

/// [`space_laid_above`] for `part` of a stack below `above`, `gap` apart; none for a table.
fn paragraph_space(
    document: &Document,
    above: Option<&Flowed<'_>>,
    part: &Flowed<'_>,
    gap: f64,
) -> f64 {
    let above = above.and_then(Flowed::paragraph).map(Paragraph::props);
    part.paragraph().map_or(0.0, |paragraph| {
        space_laid_above(document, above, paragraph.props(), gap)
    })
}

/// The space below `last`, the last of a stack.
fn trailing_space(document: &Document, last: &Flowed<'_>) -> f64 {
    last.paragraph()
        .map_or(0.0, |last| paragraph::space_after(document, last.props()).0)
}

/// What is laid out so far, to return to when a keep rule moves paragraphs.
#[derive(Clone, Copy)]
struct Checkpoint {
    /// The paragraph of the flow placed next.
    index: usize,
    pages: usize,
    /// The areas of the last page.
    areas: usize,
    items: usize,
    fragments: usize,
    floats: usize,
    exclusions: usize,
    /// The footnotes in the last area.
    notes: usize,
    cursor: f64,
    above: Option<usize>,
    next_number: u32,
    /// The leader glyphs the run could still draw.
    leaders: LeaderBudget,
    /// What headers and footers could still draw by [`drawn`] and painting walk, and what
    /// they could still lay out.
    frame_budget: usize,
    frame_laid_budget: usize,
    /// Whether moving a chain from here gives it no more room ([`Pager::area_is_bare`]).
    at_top: bool,
}

/// A table's header rows as they are repeated on the pages it goes on to: whether they
/// have a `PAGE` field, their layout, made once, whether one of them was cut over pages,
/// so that they take more than a page's body and are never repeated, and whether they
/// were left off the current page for taking more than its body. Their height, the room
/// they leave and what drawing them costs are checked before they are copied onto a page,
/// so that header rows that are not repeated cost nothing more on the pages after.
struct Repeats {
    page_field: bool,
    laid: Option<LaidHeader>,
    cut: bool,
    too_tall: bool,
}

/// Whether a cell of `rows` has a `PAGE` field, at any depth of tables.
fn rows_have_page_field(rows: &[Row]) -> bool {
    rows.iter()
        .flat_map(|row| row.cells())
        .any(|cell| field_kinds(cell.blocks(), 0).0)
}

/// What became of a table's header rows on a page or in a column it goes on to.
enum HeaderRows {
    /// They stand at its top.
    Repeated,
    /// They are not repeated, and the table goes on without them.
    LeftOut,
    /// The rest of a footnote, or a floating object of a column before, leaves them no room
    /// with more of their table, which goes on in the next column or on the next page.
    Later,
}

/// Header rows laid out: each band, the height of all with the border below the last,
/// and what drawing them costs by [`drawn`], with the line below them
/// ([`Prepared::header_line_cells`]).
struct LaidHeader {
    bands: Vec<Drawn>,
    height: f64,
    drawn: usize,
}

impl Repeats {
    /// For the header rows `rows` of a table.
    fn new(rows: &[Row]) -> Self {
        Self {
            page_field: rows_have_page_field(rows),
            laid: None,
            cut: false,
            too_tall: false,
        }
    }
}

/// An area of a page: the page by its place among those made, and the area by its place on
/// the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Place {
    page: usize,
    area: usize,
}

/// Where a paragraph's lines, or a table's pieces, went.
#[derive(Clone, Copy)]
struct Placed {
    first: Place,
    last: Place,
}

/// The last lines of paragraph `index`, kept with the next one, that go on to the area of
/// the next one's first line where the chain kept with the next from them does not end in
/// their area: its lines from `from` were put last, from `piece`, placed with
/// `keeps_space`; those from `cut` on start an area when they go.
#[derive(Clone, Copy)]
struct KeptLines {
    index: usize,
    piece: Checkpoint,
    from: usize,
    cut: usize,
    keeps_space: bool,
}

struct Pager<'d, 'f, 'b, S> {
    document: &'d Document,
    fonts: &'f mut Fonts<'b>,
    shaper: &'f mut Shaper,
    max_pages: usize,
    /// The pages made and not yet handed on to the sink: the last ones.
    pages: Vec<Page>,
    /// Where pages go once nothing can change them.
    sink: S,
    /// How many pages went to the sink, of each section.
    taken: usize,
    taken_by_section: Vec<u32>,
    /// The section of each paragraph and table of the flow, by its place in it.
    flow_sections: Vec<usize>,
    /// The first page that going back to a checkpoint could still change: where a chain
    /// of paragraphs kept with the next one starts while the chain can still move (it
    /// does not start at the top of a page), where the last piece of an earlier paragraph
    /// of the chain starts while its last lines may still go on to the next page, or where the
    /// paragraph being placed starts when its `PAGE` fields may lay it out again or it may
    /// start such a chain. The pages before it, and before the last, can go to the sink.
    keep_from: usize,
    /// The most pages held at once.
    most_held: usize,
    /// The paragraph layouts held, and the most at once.
    layouts_held: usize,
    most_layouts: usize,
    /// How many times a header or footer was laid out, where one is cut was worked out,
    /// and the pieces of lines painting them walked.
    frames_laid: usize,
    frames_cut: usize,
    frames_walked: usize,
    /// How many times header rows to repeat were laid out, and copied onto a page.
    headers_laid: usize,
    headers_copied: usize,
    /// The most layouts of one footnote held at a time.
    #[cfg(test)]
    note_layouts_held: usize,
    /// The top of what comes next on the current page: under the last line placed,
    /// without the space below it.
    cursor: f64,
    /// The paragraph of the flow above on this page, whose space below meets the space
    /// above the next one.
    above: Option<usize>,
    /// Where the last piece of lines [`Pager::place`] put begins: what was laid out
    /// before it, and its first line.
    last_piece: Option<(Checkpoint, usize)>,
    /// The floating tables laid out in the text for want of room on the page of their
    /// paragraph (`Pager::leave_in_text`), by their place in the flow. Not kept at
    /// checkpoints: a table stays in the text once it is.
    tables_in_text: HashSet<usize>,
    /// Those among them cut between their rows as Word cuts a floating table.
    tables_cut: HashMap<usize, CutTable>,
    /// The number of the next page.
    next_number: u32,
    /// The leader glyphs the run may still draw.
    leaders: LeaderBudget,
    /// What headers and footers may still draw by [`drawn`] and painting walk, and what they
    /// may still lay out by [`layout_cost`], what [`paginate_with`] is given at first.
    frame_budget: usize,
    frame_laid_budget: usize,
    /// What table rows may still draw again on later pages, [`tables::MAX_TABLE_REDRAWN`]
    /// at first: repeated header rows, and the shading and borders of cut rows. It is not
    /// kept at checkpoints: nothing goes back past a table's first piece, before which a
    /// table draws nothing again.
    table_budget: usize,
    /// What the body's paragraphs may still be laid out again around floating objects,
    /// [`MAX_WRAP_LAID`] at first. Not kept at checkpoints: going back does not undo the
    /// work.
    wrap_budget: usize,
    /// What the body's paragraphs may still be laid out again for columns of another width,
    /// by [`paragraph_cost`]. Not kept at checkpoints either.
    column_budget: usize,
    /// How many columns the text of each section is laid out in.
    laid_columns: Vec<LaidColumns>,
    /// What the footnotes may still be laid out again for areas of another width that they
    /// go on to, by [`layout_cost`]. Not kept at checkpoints either.
    note_budget: usize,
    /// The page counts of the pass before, for `NUMPAGES` and `SECTIONPAGES`.
    totals: Totals,
    /// The numbers of the notes, which the references show.
    notes: Arc<NoteNumbers>,
    /// What of the endnotes the paragraph or table of the flow being placed is, which shows
    /// the number of its note and may go on to the next page under their continuation
    /// separator.
    endnote: Option<Endnote>,
    /// The room kept at the bottom of the current page for the continuation notice of its
    /// endnotes, with where in the flow those notes start.
    notice: Option<(usize, f64)>,
    /// The last layout of each header and footer, by section, side and kind: kept while
    /// its `PAGE` fields show the same, and for its paragraphs without fields after.
    frames: HashMap<FrameKey, Rc<Frame<'d>>>,
    /// The footnotes of each page of `pages`, by its areas.
    footnotes: Vec<Vec<AreaNotes<'d>>>,
    /// The footnotes on a page, held or handed on to the sink.
    placed: HashSet<crate::ir::NoteId>,
    /// The footnotes laid out, and the special notes laid out at each width, by its bits.
    note_layouts: NoteLayouts<'d>,
    specials: Specials<'d>,
    /// What of the footnotes of the last area of a page that is not blank goes on to the
    /// next.
    pending: Vec<Waiting<'d>>,
    /// The notes whose references each page handed on holds, in order: what numbers the
    /// notes the next pass numbers again on each page.
    noted: Vec<Vec<crate::ir::NoteId>>,
}

/// Which header or footer: its section, whether it is the header, and its kind.
type FrameKey = (usize, bool, Kind);

/// The paragraph above a paragraph on its page and the one after it, by their properties.
type Neighbours<'a> = (Option<&'a ParagraphProps>, Option<&'a ParagraphProps>);

impl<'d, S: PageSink> Pager<'d, '_, '_, S> {
    /// Places every paragraph of `flow`, section by section. Returns the number of lines
    /// of each.
    fn run(&mut self, flow: &[Flowed<'d>]) -> Result<Vec<usize>> {
        let sections = self.document.sections();
        // Each paragraph's layout, with the page number its `PAGE` fields show, while it
        // may be placed again: from where a chain kept with the next paragraph starts while
        // the chain can still move, or from the item placed next. Those before are dropped
        // (`dropped` of them), their number of lines kept, as tables keep their number of
        // pieces.
        let mut layouts: Vec<Option<(ParagraphLayout, u32)>> = Vec::new();
        layouts.resize_with(flow.len(), || None);
        let mut dropped = 0;
        let mut line_counts = vec![0; flow.len()];
        let mut placed: Vec<Option<Placed>> = vec![None; flow.len()];
        // The start of the chain of paragraphs kept with the next one that the
        // paragraph placed next would end, and the chains moved to a page of their own
        // once, which are not moved again.
        let mut chain: Option<Checkpoint> = None;
        let mut moved: HashSet<usize> = HashSet::new();
        // The last lines of a paragraph of the chain, kept with the next one, from which
        // the chain goes on: where it does not end on their page, they go on to the next,
        // and the paragraphs of the chain after them with them.
        let mut kept_lines: Option<KeptLines> = None;
        // Whether the paragraph placed next starts after a page break of its own: a
        // section start, a page break, or a page break before it.
        let mut index = 0;
        let mut section_started: Option<usize> = None;
        let mut broke_page = false;
        // A page or column break that ended the paragraph before, or a table that ended its
        // area (`place_table`): the next one starts a new page or goes on in the next area,
        // unless a section start makes one anyway. At the end of the document it makes none,
        // as in Word 2013 and later, which keeps the paragraph mark on the page of the break.
        let mut pending_break: Option<Break> = None;
        while let Some(flowed) = flow.get(index) {
            self.endnote = flowed.endnote;
            // A floating table is placed with the paragraph after it.
            if self.floats(flow, index) {
                index += 1;
                continue;
            }
            // From the last column of a section, a column break makes a new page: of the
            // section that starts after it, if one does.
            if pending_break == Some(Break::Area) && self.in_last_column() {
                pending_break = Some(Break::Page);
            }
            // The sections from the last one started up to this paragraph's, those
            // without paragraphs included.
            let mut kept_top = false;
            let mut section_here = false;
            while section_started.is_none_or(|started| started < flowed.section) {
                section_here = true;
                let next = section_started.map_or(0, |started| started + 1);
                let Some(section) = sections.get(next) else {
                    break;
                };
                if self.start_section(next, section, pending_break == Some(Break::Page))? {
                    // The first paragraph of a section that starts a page keeps its space
                    // above there (`E-space-before-top.docx`, `-11`, `-12` and `-14`), before
                    // Word 2013 less the space below the paragraph before it
                    // (`paragraph::space_at_page_start`).
                    kept_top = true;
                    broke_page = true;
                    pending_break = None;
                }
                section_started = Some(next);
            }
            if sections.get(flowed.section).is_none() {
                index += 1;
                continue;
            }
            match pending_break.take() {
                Some(Break::Page) => self.new_page(flowed.section)?,
                Some(Break::Area) => self.next_area(flowed.section)?,
                None => {}
            }
            let (paragraph, label) = match &flowed.content {
                Content::Paragraph(paragraph, label) => (*paragraph, label.as_ref()),
                Content::Table(table, labels) => {
                    if footnotes::nested_footnote(self.document, table) {
                        self.fonts.report_once(
                            ReportKind::FeatureUnsupported,
                            &flowed.location,
                            "footnotes referenced in tables nested in table cells are not laid \
                             out yet: their texts are left out"
                                .to_owned(),
                        );
                    }
                    // A table, piece by piece. It ends a chain kept with the next paragraph,
                    // which moves to the next page, once, when the table's first piece is
                    // not on the page where the chain's last paragraph ends: from the last
                    // lines it goes on from, if any, as before a paragraph (Word's render of
                    // `E-keepnext-last-lines.docx`, case 06: the last line of 56 goes on to
                    // the page of a first row that may not split), else whole. The table is
                    // kept with nothing itself yet.
                    let boundary = broke_page || section_here;
                    let kept = kept_lines.filter(|kept| {
                        !boundary && matches!(layouts.get(kept.index), Some(Some(_)))
                    });
                    let ends = chain.filter(|_| !boundary).map(|start| {
                        let previous = self
                            .item_before(flow, index)
                            .and_then(|i| placed.get(i).copied().flatten())
                            .map(|previous| previous.last);
                        (
                            start,
                            kept.is_some() || (!start.at_top && !moved.contains(&start.index)),
                            previous,
                        )
                    });
                    // A table cut on the page the text before it ends on moves no chain,
                    // wherever its first row goes; one cut on a later page, where the first
                    // line of its paragraph goes, moves it as that line would.
                    let cut = self.tables_cut.get(&index).map(|cut| cut.area);
                    let ends = ends.filter(|&(.., previous)| cut.is_none() || cut != previous);
                    let decided = ends.map(|(_, movable, previous)| (movable, previous));
                    let (first, pieces, ends_area) = match (
                        self.place_table((flow, index), (table, labels), decided)?,
                        ends,
                    ) {
                        (Some(table), _) => table,
                        (None, Some((start, ..))) => {
                            // Where its paragraph goes with the chain, whether and where the
                            // table is cut is decided again.
                            if self.tables_cut.remove(&index).is_some() {
                                self.tables_in_text.remove(&index);
                            }
                            if let Some((kept, Some(Some((before, laid_for))))) =
                                kept.map(|kept| (kept, layouts.get_mut(kept.index)))
                            {
                                let last = self.move_kept_lines(flow, kept, (before, *laid_for))?;
                                // Laid out again around what floats there, the lines moved may be fewer or more.
                                if let Some(count) = line_counts.get_mut(kept.index) {
                                    *count = before.lines.len();
                                }
                                if let Some(Some(before)) = placed.get_mut(kept.index) {
                                    before.last = last;
                                }
                                // Moved once; the chain, which does not move whole from
                                // where it goes on from last lines, starts at the top of
                                // their page now.
                                kept_lines = None;
                                index = kept.index + 1;
                                broke_page = false;
                                continue;
                            }
                            // The whole chain to the next area, once.
                            moved.insert(start.index);
                            self.restore(start);
                            chain = None;
                            kept_lines = None;
                            let section = flow.get(start.index).map_or(0, |f| f.section);
                            self.next_area(section)?;
                            index = start.index;
                            broke_page = false;
                            continue;
                        }
                        // A table moves only the chain it ends.
                        (None, None) => (self.here(), 0, false),
                    };
                    if let Some(count) = line_counts.get_mut(index) {
                        *count = pieces;
                    }
                    let here = Placed {
                        first,
                        last: self.here(),
                    };
                    if let Some(slot) = placed.get_mut(index) {
                        *slot = Some(here);
                    }
                    self.beside_cut_table(flow, index);
                    chain = None;
                    kept_lines = None;
                    // Nothing goes back past the next item's start now.
                    self.keep_from = usize::MAX;
                    self.release()?;
                    for slot in layouts.iter_mut().take(index + 1).skip(dropped) {
                        if slot.take().is_some() {
                            self.layouts_held -= 1;
                        }
                    }
                    dropped = dropped.max(index + 1);
                    broke_page = false;
                    pending_break = ends_area.then_some(Break::Area);
                    index += 1;
                    continue;
                }
            };
            let props = paragraph.props();
            // Placing goes back here, before a page break before the paragraph, when a
            // floating table of it is laid out in the text after all.
            let first_table = Self::first_table_of(flow, index);
            let before_tables = (first_table < index)
                .then(|| (self.checkpoint(first_table), broke_page || section_here));
            if let Some((start, _)) = &before_tables {
                self.keep_from = self.keep_from.min(start.pages.saturating_sub(1));
            }
            // A page break before a paragraph that already starts a page makes no page.
            // Hypothesis until a Word render (`E-page-break-before-top.docx`).
            let break_before_made = props.page_break_before() && !self.page_is_empty();
            if break_before_made {
                self.new_page(flowed.section)?;
                broke_page = true;
            }
            // An area that a footnote goes on from takes no more paragraphs
            // (`fitting_with_notes`): the paragraph starts in the next, under the rest of the
            // note, where its checkpoint is taken, so that a chain it starts and that does not
            // fit beside the rest moves past that area, as from one with text. Word's render
            // of `E-footnote-rest-beside-text.docx` (case 02, #728) moves six lines kept with
            // six more kept together from beside the rest of a note cut on the page before.
            // The area it starts in is then neither its section's first nor that of its page
            // break, and drops its space above as the top of any other does.
            let mut moved_on = false;
            while self.area_notes().is_some_and(AreaNotes::closed) {
                self.next_area(flowed.section)?;
                moved_on = true;
            }
            let checkpoint = self.checkpoint(index);
            // Placing goes back here when the paragraph's `PAGE` fields land on another page
            // than the one they were laid out for, and moving a chain it starts goes back
            // here later, unless it starts at the top of a page, from where a chain does not
            // move: its first page stays until then.
            let page_field = has_page_field(paragraph);
            let starts_chain = flowed.keeps_next() && !checkpoint.at_top;
            if page_field || starts_chain {
                self.keep_from = self.keep_from.min(checkpoint.pages.saturating_sub(1));
            }
            let values = self.field_values(flowed.section);
            let (layout, laid_for) = match layouts.get_mut(index) {
                Some(Some((layout, laid_for))) => (layout, laid_for),
                // Fields show the values of the page it is laid out for: where it starts,
                // unless keep and widow rules move it further.
                Some(slot) => {
                    let layout = paragraph::lay_out_with(
                        self.document,
                        (paragraph, label),
                        self.body()?.width,
                        (&mut *self.fonts, &mut *self.shaper),
                        &flowed.location,
                        Some(&values),
                    );
                    self.layouts_held += 1;
                    self.most_layouts = self.most_layouts.max(self.layouts_held);
                    let (layout, laid_for) = slot.insert((layout, values.page));
                    (layout, laid_for)
                }
                None => break,
            };
            // Before Word 2013, a paragraph whose page break before starts a new page keeps
            // its space above there, less the space below the paragraph before it
            // (`paragraph::space_at_page_start`); Word 2013 and later drop it, as at the top
            // of any other page (`E-space-before-top.docx` case 3 against `-11`, `-12` and
            // `-14`; `E-table-vmerge-heights.docx` against `-14`, #714). That a page break
            // before after a page break, which makes no new page, drops the space in every
            // mode is a hypothesis until a Word render.
            let break_kept =
                break_before_made && self.document.settings().compat_mode() < CompatMode::Word2013;
            let keeps_space =
                (kept_top || self.item_before(flow, index).is_none() || break_kept) && !moved_on;
            let mut here = self.place(
                flow,
                index,
                (&mut *layout, *laid_for),
                keeps_space,
                (0, None),
            )?;
            // A `PAGE` field shows the number of the page its paragraph starts on: laid out
            // for the page it began on (or, kept from before a keep chain moved, the page it
            // was first placed on), a paragraph that lands on another page is laid out again
            // for that page, and placed again.
            let landed = here
                .and_then(|(first, _)| self.page_at(first.page))
                .map(|page| page.number);
            if let Some(landed) = landed.filter(|&n| n != *laid_for && page_field) {
                self.restore(checkpoint);
                let values = FieldValues {
                    page: landed,
                    ..values.clone()
                };
                *laid_for = landed;
                *layout = paragraph::lay_out_with(
                    self.document,
                    (paragraph, label),
                    self.body()?.width,
                    (&mut *self.fonts, &mut *self.shaper),
                    &flowed.location,
                    Some(&values),
                );
                here = self.place(
                    flow,
                    index,
                    (&mut *layout, *laid_for),
                    keeps_space,
                    (0, None),
                )?;
                if here.is_some_and(|(first, _)| {
                    self.page_at(first.page).map(|page| page.number) != Some(landed)
                }) {
                    self.fonts.report_once(
                        ReportKind::FieldCached,
                        &flowed.location,
                        "a PAGE field in the body text shows the number of a page next to the \
                         one its paragraph starts on"
                            .to_owned(),
                    );
                }
            }
            let Some((first, ends_with_break)) = here else {
                // The tables in the text first, then the paragraph again.
                if let Some((start, broke)) = before_tables {
                    self.restore(start);
                    broke_page = broke;
                }
                index = first_table;
                continue;
            };
            // A paragraph split over pages is laid out once, for its first: a `PAGE` field
            // in its later lines shows that page's number, where Word shows the number of
            // the page the field is on.
            if page_field && field_past_first_page(layout, self.page_at(first.page), index) {
                self.fonts.report_once(
                    ReportKind::FieldCached,
                    &flowed.location,
                    "a PAGE field of a paragraph split over pages shows the number of the page \
                     the paragraph starts on"
                        .to_owned(),
                );
            }
            let count = layout.lines.len();
            if let Some(slot) = line_counts.get_mut(index) {
                *slot = count;
            }
            // A page or column break before its last line: its last lines start a page
            // whatever comes before them.
            let inner_break = layout
                .lines
                .iter()
                .rev()
                .skip(1)
                .any(|line| matches!(line.end, LineEnd::PageBreak | LineEnd::ColumnBreak));
            let here = Placed {
                first,
                last: self.here(),
            };
            if let Some(slot) = placed.get_mut(index) {
                *slot = Some(here);
            }
            // A chain kept with this paragraph must end in the area where it starts. A
            // section start or a page break before this paragraph ends the chain: keeping
            // with the next does not reach past them, so moving a chain never undoes one.
            // Hypothesis until a Word render (`E-keepnext-chain.docx`).
            let boundary = broke_page || section_here;
            if let Some(start) = chain.filter(|_| !boundary) {
                let previous = self
                    .item_before(flow, index)
                    .and_then(|i| placed.get(i).copied().flatten());
                let apart = previous.is_some_and(|previous| previous.last != here.first);
                if apart {
                    // A chain that goes on from the last lines of a paragraph (see
                    // `kept_lines` below) moves from them: they go on to the next page,
                    // the rest of their paragraph stays, and the paragraphs after them are
                    // placed again after them. Word's renders of
                    // `E-keepnext-last-lines.docx`: in cases 02 and 03, of a paragraph of 6
                    // lines kept with 3 lines kept together that start mid-page and do not
                    // fit below it, 5 lines stay, or 4 with widow control; in case 07, 9
                    // lines of 10 stay at the top of a page, and the last goes on with 54
                    // one-line paragraphs kept with the next. Moved once, they stay on
                    // their new page even when this paragraph does not start there either:
                    // in case 05, the last line of 56 stays alone on its page, and the 58
                    // lines kept together after it start the page after.
                    let kept = kept_lines.take();
                    if let Some((kept, Some(Some((before, laid_for))))) =
                        kept.map(|kept| (kept, layouts.get_mut(kept.index)))
                    {
                        let last = self.move_kept_lines(flow, kept, (before, *laid_for))?;
                        // Laid out again around what floats there, the lines moved may be fewer or more.
                        if let Some(count) = line_counts.get_mut(kept.index) {
                            *count = before.lines.len();
                        }
                        if let Some(Some(before)) = placed.get_mut(kept.index) {
                            before.last = last;
                        }
                        // The chain, which does not move whole from where it goes on from
                        // last lines, starts at the top of their page now.
                        index = kept.index + 1;
                        broke_page = false;
                        continue;
                    }
                    if !start.at_top && moved.insert(start.index) {
                        // The whole chain to the next area, once.
                        self.restore(start);
                        chain = None;
                        kept_lines = None;
                        let section = flow.get(start.index).map_or(0, |f| f.section);
                        self.next_area(section)?;
                        index = start.index;
                        broke_page = false;
                        continue;
                    }
                    self.report_split_chain(&flowed.location);
                }
            }
            chain = match chain {
                _ if !flowed.keeps_next() => None,
                // Its last lines, kept with the next paragraph, start a page after the
                // break inside it: the chain starts there, at the top of a page, and
                // moving it would only take the lines before the break along.
                _ if inner_break => Some(Checkpoint {
                    at_top: true,
                    ..checkpoint
                }),
                Some(start) if !boundary => Some(start),
                _ => Some(checkpoint),
            };
            // Of a paragraph kept with the next one, only its last lines are: as many as
            // widow control lets go on to another page while the rest of its last piece
            // stays, one, or two with widow control. The chain goes on from them, wherever
            // the paragraph starts, and a chain before it ends at its first line, which
            // stays where it is. Word's renders: `E-keepnext-last-lines.docx`, the last
            // line, or two with widow control, of a paragraph that starts mid-page (cases
            // 02 and 03), from a page break before (cases 04, 06 and 07) or after a page
            // break inside it (case 01 with widow control, `E-keepnext-break.docx` case 02
            // without), and `E-keepnext-last-lines-section.docx`, of one that starts a
            // section, without and with widow control. A paragraph that cannot leave
            // lines behind moves whole with the chain: one kept together, one of a line,
            // or one with fewer lines than widow control asks to stay, two where it
            // starts in its last piece (a hypothesis until a Word render); and one with
            // `PAGE` fields, which were laid out for the page it starts on (ours, not
            // Word's). A paragraph that moves whole goes on the chain from the last lines
            // before it, as the one-line paragraphs of case 07. One that ends in a page
            // break keeps nothing with the next, which starts a page all the same.
            let own = match (chain, self.last_piece.take()) {
                (Some(_), Some((piece, from)))
                    if ends_with_break.is_none() && !props.keep_lines() && !page_field =>
                {
                    let (go, stay) = match (props.widow_control(), from) {
                        (true, 0) => (2, 2),
                        (true, _) => (2, 1),
                        (false, _) => (1, 1),
                    };
                    count
                        .checked_sub(go)
                        .filter(|&cut| cut >= from + stay)
                        .map(|cut| KeptLines {
                            index,
                            piece,
                            from,
                            cut,
                            keeps_space,
                        })
                }
                _ => None,
            };
            // Last lines go on past a paragraph of the chain only while it is on one page:
            // past one that split over pages, moving them could not bring the next
            // paragraph onto its last page (from the review of #745; a hypothesis until a
            // Word render).
            let goes_on = chain.is_some() && !boundary && !inner_break && here.first == here.last;
            kept_lines = match (own, kept_lines) {
                (Some(own), _) => {
                    // Not the whole chain: it goes on from these lines.
                    chain = chain.map(|start| Checkpoint {
                        at_top: true,
                        ..start
                    });
                    Some(own)
                }
                (None, before) => {
                    // A paragraph of the chain split over pages without last lines of its
                    // own (its last piece too short to leave lines behind) holds the chain
                    // where it is, as a chain at the top of a page: moving it whole would
                    // only move its last lines again from the top of the next page, leaving
                    // its first lines alone there (from the re-check of #745; a hypothesis
                    // until a Word render). One with `PAGE` fields moves whole all the same.
                    if here.first != here.last && !page_field {
                        chain = chain.map(|start| Checkpoint {
                            at_top: true,
                            ..start
                        });
                    }
                    before.filter(|_| goes_on)
                }
            };
            // Only a chain that can still move goes back past the next paragraph's start:
            // one that does not start at the top of a page. A chain moved once starts again
            // at the top of the page it moved to, so it cannot move twice. Last lines that
            // may go on go back to the start of their piece, and keep their paragraph's
            // layout.
            let movable = chain.filter(|start| !start.at_top);
            self.keep_from = match (movable, kept_lines) {
                (Some(start), _) => start.pages.saturating_sub(1),
                (None, Some(kept)) => kept.piece.pages.saturating_sub(1),
                (None, None) => usize::MAX,
            };
            self.release()?;
            let placed_again = match (movable, kept_lines) {
                (Some(start), _) => start.index,
                (None, Some(kept)) => kept.index,
                (None, None) => index + 1,
            };
            for slot in layouts.iter_mut().take(placed_again).skip(dropped) {
                if slot.take().is_some() {
                    self.layouts_held -= 1;
                }
            }
            dropped = dropped.max(placed_again);
            broke_page = ends_with_break.is_some();
            pending_break = ends_with_break;
            index += 1;
        }
        self.endnote = None;
        // Sections after the last paragraph, with none of their own.
        if pending_break == Some(Break::Area) && self.in_last_column() {
            pending_break = Some(Break::Page);
        }
        let mut next = section_started.map_or(0, |started| started + 1);
        while let Some(section) = sections.get(next) {
            if self.start_section(next, section, pending_break == Some(Break::Page))? {
                pending_break = None;
            }
            next += 1;
        }
        // Areas for what of the last notes goes on, each taking at least a line of them.
        while !self.pending.is_empty() {
            let area = self.pages.last().and_then(|page| page.areas.last());
            let Some(section) = area.map(|area| area.section) else {
                break;
            };
            self.next_area(section)?;
        }
        // The count the bound is measured by is the layouts really held.
        debug_assert_eq!(
            self.layouts_held,
            layouts.iter().flatten().count(),
            "paragraph layouts held"
        );
        Ok(line_counts)
    }

    /// Starts section `index`: on a new page, or, unless a page break (`after_break`) ended
    /// the paragraph before, on the current one for a continuous section of one column and
    /// the same page setup. Returns whether it started a new page. The current page keeps
    /// the section it started in: a continuous section's headers and footers apply from its
    /// next page, as Word's renders of `E-section-continuous-headers.docx` and
    /// `E-section-continuous-title.docx` show.
    fn start_section(
        &mut self,
        index: usize,
        section: &Section,
        after_break: bool,
    ) -> Result<bool> {
        let mut location = Location::default();
        location.push(Step::Field("sections"));
        location.push(Step::Index(index));
        if section.vertical_align() != PageVerticalAlign::Top {
            self.fonts.report_once(
                ReportKind::FeatureUnsupported,
                &location,
                "the body text of a section is laid out from the top of its pages, whatever \
                 its vertical alignment"
                    .to_owned(),
            );
        }
        self.report_one_column(index);
        if let Some(start) = section.page_numbering().start() {
            self.next_number = start;
        }
        // Chapter numbers go before the numbers of `PAGE` fields only.
        if section.page_numbering().chapter_style().is_some() && section_field_kinds(section).0 {
            self.fonts.report_once(
                ReportKind::FeatureUnsupported,
                &location,
                "chapter numbers before page numbers are not written".to_owned(),
            );
        }
        // An odd or even start whose first page would have a number of the wrong parity
        // raises the number by one. The skipped number becomes a blank page only when the
        // section continues the numbering of the one before; the first section, and one
        // that starts its numbering again, at 0 too, start on the next page, numbered one
        // more (Word's renders of `E-section-odd.docx`, `E-section-odd-first.docx` and
        // `E-section-restart-parity.docx`; that a first section numbered from 0 does so is
        // a hypothesis).
        let restarts = section.page_numbering().start().is_some();
        let wrong_parity = match section.start() {
            SectionStart::OddPage => self.next_number % 2 == 0,
            SectionStart::EvenPage => self.next_number % 2 == 1,
            _ => false,
        };
        let Some(current) = self.pages.last() else {
            if wrong_parity {
                self.next_number = self.next_number.saturating_add(1);
            }
            self.new_page(index)?;
            return Ok(true);
        };
        let previous = self
            .document
            .sections()
            .get(current.section)
            .filter(|previous| previous.page() == section.page());
        let one_column = |section: usize| self.columns_of(section) == 1;
        let goes_on = previous.is_some() && one_column(current.section) && one_column(index);
        match section.start() {
            // After a page break, the break makes the new page, when a paragraph follows.
            SectionStart::Continuous if after_break || goes_on => Ok(false),
            SectionStart::Continuous => {
                self.report_unbalanced();
                self.fonts.report_once(
                    ReportKind::FeatureUnsupported,
                    &location,
                    "a continuous section with another page size or other margins, or after \
                     columns, starts on a new page"
                        .to_owned(),
                );
                self.new_page(index)?;
                Ok(true)
            }
            SectionStart::EvenPage | SectionStart::OddPage => {
                if wrong_parity {
                    if restarts {
                        self.next_number = self.next_number.saturating_add(1);
                    } else {
                        self.add_page(index, true)?;
                    }
                }
                self.new_page(index)?;
                Ok(true)
            }
            // A next-column start is a next-page start, in one column as Word's render of
            // `E-section-next-column.docx` shows, and after a section of the same two columns
            // that fills part of the first, as `E-columns-break.docx` case 05 does. Between
            // sections of other columns, and in modes before 15, it is a hypothesis.
            _ => {
                self.new_page(index)?;
                Ok(true)
            }
        }
    }

    /// Puts the last lines `kept` of a paragraph kept with the next one, laid out as
    /// `layout` for the page numbered `laid_for`, on to the next area, where the chain that
    /// goes on from them does not end in their area: goes back to the start of the
    /// paragraph's last piece and places it again, its lines from `kept.cut` on starting an
    /// area. Returns the paragraph's last area.
    fn move_kept_lines(
        &mut self,
        flow: &[Flowed<'d>],
        kept: KeptLines,
        (layout, laid_for): (&mut ParagraphLayout, u32),
    ) -> Result<Place> {
        self.restore(kept.piece);
        self.place(
            flow,
            kept.index,
            (layout, laid_for),
            kept.keeps_space,
            (kept.from, Some(kept.cut)),
        )?;
        Ok(self.here())
    }

    /// Places the lines of paragraph `index` of `flow`, laid out as `layout` for the page
    /// numbered `laid_for`, from line `from` on and from the cursor on, those from `cut` on
    /// starting an area; the space above it is kept at the top of an area when `keeps_space`.
    /// Where its lines go around floating objects, they are laid out again for each area
    /// they go on in (`Pager::wrap`), as they are for a column of another width
    /// (`Pager::fit_column`), and `layout` is left as they were placed. Returns the
    /// area of the first line it places, and the break its last line ends in, if any, after
    /// which the next paragraph starts on a new page or in the next area.
    ///
    /// Its floating tables go on the page of its first line, which goes around them with
    /// the others. Where they do not fit there, it places nothing and returns `None`: they
    /// are laid out in the text before it (`Pager::leave_in_text`).
    fn place(
        &mut self,
        flow: &[Flowed<'d>],
        index: usize,
        (layout, laid_for): (&mut ParagraphLayout, u32),
        keeps_space: bool,
        (from, cut): (usize, Option<usize>),
    ) -> Result<Option<(Place, Option<Break>)>> {
        let Some((flowed, paragraph, label)) =
            flow.get(index).and_then(|flowed| match &flowed.content {
                Content::Paragraph(paragraph, label) => Some((flowed, *paragraph, label.as_ref())),
                Content::Table(..) => None,
            })
        else {
            return Ok(Some((self.here(), None)));
        };
        self.endnote = flowed.endnote;
        let props = paragraph.props();
        let keep_lines = props.keep_lines();
        let widow_control = props.widow_control();
        let page_height = self.setup_of(flowed.section).size().height().0;
        let mut first = from;
        let mut first_place = None;
        // Whether the lines from `first` on are all laid out for a column of one width: a
        // paragraph placed again may have some that went on to a column of another.
        let mut even = false;
        let mut tables = None;
        loop {
            let width = self.body()?.width;
            let fits = |line: &crate::lines::Line| line.column == width;
            let mut left = layout.lines.iter().skip(first);
            let fitted = if even {
                left.next().is_none_or(fits)
            } else {
                left.all(fits)
            };
            if !fitted {
                self.fit_column(flowed, (paragraph, label), (layout, laid_for), first)?;
            }
            even = true;
            self.last_piece = Some((self.checkpoint(index), first));
            let empty = self.area_is_empty();
            // Whether nothing moves the paragraph further.
            let bare = self.area_is_bare();
            // Space above: between this paragraph and the one above it in the area, or
            // its own below a table; at the top of an area only at the start of the document
            // or of a section, or after a page break before in modes before 15
            // (`keeps_space`). Word's renders of `E-space-before-top.docx` in each mode:
            // dropped after flowing and after page breaks alike.
            // The space above a paragraph that begins with a page or column break goes with its
            // text, to the top of the next page: from Word 2013 on it is dropped there, as after
            // any page break, and before it is kept, as that of a paragraph with a page break
            // before it is (`Pager::run`). Word's references: `business/form-gsa-pacs-series-form`,
            // mode 15, whose heading with 24 pt above it leaves its break on a page with 26.5 pt
            // to go and starts the next at its top; `business/report-hhs-usability-test-plan` and
            // `-report`, mode 12, whose headings are 4 and 10 pt below it (#791). Modes 11 and 14
            // as mode 12: a hypothesis until a Word render. It is kept whole, whatever the space
            // below the paragraph before the break, which comes off that of a page break before
            // (#804): a hypothesis too.
            let at_text = beside_text(layout, first);
            let gap = if at_text.is_some_and(Ordering::is_le) {
                let above = self.above.filter(|_| !empty);
                match above.and_then(|i| flow.get(i)).and_then(Flowed::paragraph) {
                    Some(above) => {
                        paragraph::own_space_after(self.document, above.props(), Some(props)).0
                    }
                    None if at_text == Some(Ordering::Equal)
                        && self.document.settings().compat_mode() < CompatMode::Word2013 =>
                    {
                        paragraph::space_before(self.document, props).0
                    }
                    None => 0.0,
                }
            } else if first > 0 {
                0.0
            } else if let Some(above) = self.above.filter(|_| !empty).and_then(|i| flow.get(i)) {
                match above.paragraph() {
                    Some(above) => paragraph::space_between(self.document, above.props(), props).0,
                    None => paragraph::space_before(self.document, props).0,
                }
            } else if keeps_space && index == 0 {
                paragraph::first_space_before(self.document, props).0
            } else if let Some(space) = self.space_under_continuation(flowed) {
                space
            } else if keeps_space {
                let above = index.checked_sub(1).and_then(|i| flow.get(i));
                let above = above.and_then(Flowed::paragraph).map(Paragraph::props);
                paragraph::space_at_page_start(self.document, above, props).0
            } else {
                0.0
            };
            let here = self.here();
            if layout.lines.len() <= first {
                return Ok(Some((first_place.unwrap_or(here), None)));
            }
            self.keep_notice_room(flow, index, Some((&layout.lines, first)), gap)?;
            // On an empty page, the space above never pushes the first line off the body:
            // it shrinks to the room the line leaves. Ours, not Word's.
            let bottom = self.text_bottom()?;
            let gap = match layout.lines.get(first) {
                Some(line) if empty => gap.min((bottom - self.cursor - line.advance()).max(0.0)),
                _ => gap,
            };
            // The paragraphs it meets, whose styles decide whether contextual spacing leaves
            // its own spacing out: the one above it on the page, and the next.
            let neighbours = (
                self.above
                    .filter(|_| !empty)
                    .and_then(|i| flow.get(i))
                    .and_then(|above| above.paragraph())
                    .map(Paragraph::props),
                self.item_after(flow, index)
                    .and_then(Flowed::paragraph)
                    .map(Paragraph::props),
            );
            // Its top border, under the space above and over its first line, unless the
            // paragraph above on the page shares its box (`E-cut-lines-text`; #597). That a
            // box going on at the top of a page draws its top border there again is a
            // hypothesis until a Word render.
            let border = if first == 0 {
                paragraph::border_room_above(props, neighbours.0)
            } else {
                0.0
            };
            let top = self.cursor + gap + border;
            // Floating objects are positioned from the paragraph's top (`float_position`),
            // above its top border's room, as `put` draws them.
            let space = space_laid_above(self.document, neighbours.0, props, gap) + border;
            // Its floating tables are positioned from there too, on the page the line fits on.
            // Lines put again where they were (`cut`) have their tables where they were.
            let mut places = Vec::new();
            if first == 0 {
                self.lay_out_floating(flow, index, &mut tables)?;
                let tables = tables.as_deref().unwrap_or_default();
                places = self.table_places(tables, top - space);
            }
            // The lines go around the objects of the lines that stay on the page, those the
            // page draws (`Painting::float`), and those of line `first` whatever happens to
            // it: where one they went around goes on to a later page with its line, they are
            // laid out again without it and those after it, and where one they did not go
            // around would stay, the page takes no line from its line on, and of the lines
            // before it what keeping together and widow control let it (`lines_taken`).
            // Each round leaves out an object more, so the rounds end. The objects of the lines
            // that cannot be on the page, as they stand, are left out from the first round
            // on, so that each round walks the lines of a page, whatever the paragraph's
            // length (`beyond`). The lines stand as they were laid out where they went
            // before, which may take more room than the page gives them laid out again: where
            // those laid out again for it hold an object left out so, the rounds start over
            // with no object left out, once.
            let mut guess = beyond(layout, first, top, self.body_bottom()?);
            let mut limit = guess;
            // The item from which the objects are left out because going around them would
            // take the page's first line past its bottom edge, if any.
            let mut past_page = None;
            let (fit, breaks, rest, taken) = loop {
                self.wrap(
                    flowed,
                    (paragraph, label),
                    (layout, laid_for),
                    first,
                    (top, space, limit, past_page.is_some()),
                    if past_page.is_some() { &[] } else { &places },
                );
                let rest = layout.lines.len().saturating_sub(first);
                if rest == 0 {
                    return Ok(Some((first_place.unwrap_or(here), None)));
                }
                let (mut fit, mut breaks) = self.fitting_with_notes(
                    (flowed.section, paragraph, neighbours.1),
                    layout,
                    (first, bare),
                    top,
                )?;
                if let Some(cut) = cut.filter(|&cut| first < cut && first + fit > cut) {
                    (fit, breaks) = (cut - first, true);
                }
                // The line of the first object left out among the lines that fit, if any: the
                // lines before it fit, the last of them ending in no break, as a break the
                // lines that fit end in comes at or after its line.
                // Objects left out because going around them would take the page's first line
                // past its edge stay on the page: they do not end it.
                let left_out = limit.filter(|_| past_page.is_none()).and_then(|limit| {
                    wrapping_objects(layout, paragraph, first + 1..first + fit)
                        .find(|&(_, item)| item >= limit)
                        .map(|(line, _)| line)
                });
                // An object the guess left out that the lines laid out again bring onto the
                // page, line `first` too, which takes in text of the next where it kept a room
                // from where it was laid out before: the rounds start over.
                let brought = guess.is_some()
                    && limit == guess
                    && limit.is_some_and(|limit| {
                        wrapping_objects(layout, paragraph, first..first + fit.max(1))
                            .any(|(_, item)| item >= limit)
                    });
                if brought {
                    (guess, limit) = (None, None);
                    continue;
                }
                if let Some(line) = left_out {
                    (fit, breaks) = (line - first, false);
                }
                // On a bare page, a first line that does not fit, whose text goes below the band
                // of an object reaching past the page's bottom edge, would be drawn where no page
                // shows it (#655): the
                // paragraph is laid out again without going around the objects of its lines from
                // that line on, so that its text runs over or under them, which is reported.
                // What Word does there is not known yet.
                if bare && fit == 0 && past_page.is_none() {
                    let item = layout
                        .lines
                        .get(first)
                        .filter(|line| {
                            // The bottom of its glyphs: the room below the text of a line of
                            // multiple spacing, or the box of a line of exact spacing, may pass
                            // the edge while all its text is on the page; raised text, and
                            // superscripts, end above the line's descent (#676).
                            let text_bottom =
                                top + line.above.0 + line.baseline.0 + line.glyph_descent.0;
                            line.above.0 > EPSILON && text_bottom > page_height + EPSILON
                        })
                        .and_then(|line| line.pieces.first())
                        .map(item_of)
                        // Also the guess's own item: a line laid out before may be guessed
                        // off the page for the room it took there.
                        .filter(|&item| limit.is_none_or(|bound| item < bound) || limit == guess);
                    if let Some(item) = item {
                        past_page = Some(item);
                        (guess, limit) = (None, Some(item));
                        continue;
                    }
                }
                let taken = lines_taken(
                    (fit, breaks, rest),
                    (first, keep_lines, widow_control, bare),
                );
                // The objects of line `first` stay with it: it is the first the page may take.
                // Those it went around are before `limit`, in the lines before the one that
                // starts there.
                let from = first + taken.max(1);
                let until =
                    limit.map_or(layout.lines.len(), |limit| line_from(layout, from, limit));
                let gone = wrapping_objects(layout, paragraph, from..until)
                    .map(|(_, item)| item)
                    .find(|&item| limit.is_none_or(|limit| item < limit));
                match gone {
                    Some(item) => limit = Some(item),
                    None => break (fit, breaks, rest, taken),
                }
            };
            // An object left out can come back to the page's first line, as the text goes on
            // without it: that line takes it to the next page where it goes around it, and
            // back where it does not. It stays, the line not going around it.
            let back = limit.is_some_and(|limit| {
                wrapping_objects(layout, paragraph, first..first + taken)
                    .any(|(_, item)| item >= limit)
            });
            // Its floating tables go with its first line: where that stays on the page, as
            // laid out around them, and one of them does not fit there, they are left in the
            // text. Where it goes on to the next page, they go with it.
            let stays = fit == rest || (breaks && fit > 0) || taken > 0;
            let floating = tables.as_deref().unwrap_or_default();
            // Whether it would stay were no table beside it, which a table to be cut at the
            // foot of the page asks. Where it would not, the page takes no line, and the next
            // lays them out again.
            let past_foot = places
                .iter()
                .any(|place| place.frame.ends().1 > bottom + EPSILON);
            let alone = stays
                || first == 0 && past_foot && {
                    let around = (top, space, limit, past_page.is_some());
                    self.wrap(
                        flowed,
                        (paragraph, label),
                        (layout, laid_for),
                        0,
                        around,
                        &[],
                    );
                    let lines = (flowed.section, paragraph, neighbours.1);
                    let (fit, breaks) = self.fitting_with_notes(lines, layout, (0, bare), top)?;
                    let fit = (fit, breaks, layout.lines.len());
                    lines_taken(fit, (0, keep_lines, widow_control, bare)) > 0
                };
            if first == 0
                && cut.is_none()
                && self.leave_in_text(flow, index, (floating, &places), (bottom, stays, alone))
            {
                return Ok(None);
            }
            if past_page.is_some() {
                self.fonts.report_once(
                    ReportKind::FeatureUnsupported,
                    &flowed.location,
                    "a line does not go around a floating object it holds where going below it \
                     would take the line past the bottom of its page: it runs over or under it"
                        .to_owned(),
                );
            } else if back {
                self.fonts.report_once(
                    ReportKind::FeatureUnsupported,
                    &flowed.location,
                    "a line does not go around a floating object it holds where going around it \
                     would take the object to the next page: it runs over or under it"
                        .to_owned(),
                );
            }
            let lines = &layout.lines;
            let count = lines.len();
            if fit == rest || (breaks && fit > 0) {
                self.put(
                    index,
                    (flowed, paragraph, neighbours),
                    layout,
                    first..first + fit,
                    top,
                    (tables.take(), std::mem::take(&mut places)),
                )?;
                first_place.get_or_insert(here);
                first += fit;
                let ends = first
                    .checked_sub(1)
                    .and_then(|last| lines.get(last))
                    .and_then(|line| Break::after(line.end));
                if let (Some(Break::Area), Some(page)) = (ends, self.pages.last_mut()) {
                    page.column_broken = true;
                }
                if first == count {
                    if ends.is_some() {
                        self.report_mark_after_break(flowed);
                    }
                    return Ok(Some((first_place.unwrap_or(here), ends)));
                }
                // A page break inside the paragraph: the rest on the next page. After a
                // column break, or before the lines a chain takes on, in the next area.
                match ends {
                    Some(Break::Page) => self.new_page(flowed.section)?,
                    Some(Break::Area) | None => self.next_area(flowed.section)?,
                }
                continue;
            }
            // The paragraph does not fit: split it, or move it (`lines_taken`).
            let take = lines_taken(
                (fit, breaks, rest),
                (first, keep_lines, widow_control, bare),
            );
            if take == 0 {
                self.next_area(flowed.section)?;
                continue;
            }
            // Nothing moved it further, and no line fits: the first, all the same.
            if fit == 0 && fitting(lines, first, top, bottom).0 == 0 {
                self.fonts.report_once(
                    ReportKind::Overflow,
                    &flowed.location,
                    "a line is taller than the body of its page".to_owned(),
                );
            }
            self.put(
                index,
                (flowed, paragraph, neighbours),
                layout,
                first..first + take,
                top,
                (tables.take(), places),
            )?;
            first_place.get_or_insert(here);
            first += take;
            if first == count {
                return Ok(Some((first_place.unwrap_or(here), None)));
            }
            self.next_area(flowed.section)?;
        }
    }

    /// Lays out the lines of the paragraph of `flowed`, laid out as `layout` for the page
    /// numbered `laid_for`, again from line `first` on, where they go around floating
    /// objects on the current page, from `top` down, `space` below the paragraph's top: the
    /// objects of the paragraphs above on the page, and those the paragraph anchors in
    /// these lines, positioned from its top (`float_position`), but for those of its items
    /// from `limit` on, if any, after line `first`, or with `first_too` in line `first` too
    /// (see `Pager::place`), and `tables`, its floating tables. Its lines before
    /// `first` stay as they are. A layout whose lines from `first` on meet none of them, and
    /// went around none or met none past their end (`Line::objects`) where they were placed
    /// before, stays as it is: a document without floating objects that text wraps around
    /// is laid out as without this.
    ///
    /// An object positioned from its line, or across from its character, is not where
    /// its paragraph's lines are yet: it is taken to be at the paragraph's first line, at
    /// the column's start edge, for those lines, which is reported, and at its own line and
    /// character for the paragraphs after it.
    ///
    /// In a section of several columns, the lines go around the objects that reach into
    /// their column only: around a square one as Word's render of `E-columns-objects.docx`
    /// case 04 shows; for one that text wraps above and below, a hypothesis.
    fn wrap(
        &mut self,
        flowed: &Flowed<'_>,
        (paragraph, label): (&Paragraph, Option<&Label>),
        (layout, laid_for): (&mut ParagraphLayout, u32),
        first: usize,
        (top, space, limit, first_too): (f64, f64, Option<usize>, bool),
        tables: &[TablePlace],
    ) {
        let (Some(page), Ok(body)) = (self.pages.last(), self.body()) else {
            return;
        };
        let mut exclusions: Vec<Exclusion> = page
            .exclusions
            .iter()
            .filter(|exclusion| exclusion.bottom > top + EPSILON)
            .cloned()
            .collect();
        // The outline points the page has left, spent on the paragraph's objects in the
        // order it lays them out, as painting spends them (`Painting::float`).
        let mut points = outline_points_left(&page.exclusions);
        let page_box = page_box(&self.setup_of(page.section), page.number).in_column(&body);
        let height = layout.lines.get(first).map_or(0.0, |line| line.height.0);
        let mut guessed = false;
        // Past the most a page wraps around, the paragraph's own objects are left out. That is
        // reported where the page takes their lines (`put`), not here: lines this lays out
        // again may go on to later pages with their objects (#654).
        exclusions.extend(
            tables
                .iter()
                .take(MAX_EXCLUSIONS.saturating_sub(exclusions.len()))
                .map(|table| table.exclusion.clone()),
        );
        for (index, line) in layout.lines.iter().enumerate().skip(first) {
            // The lines from the one that starts at `limit` on hold no object to go around.
            let after = index > first || first_too;
            if after && limit.is_some_and(|limit| starts_from(line, limit)) {
                break;
            }
            count_walked();
            for piece in &line.pieces {
                let PieceKind::Object { item, height: None } = piece.kind else {
                    continue;
                };
                if after && limit.is_some_and(|limit| item >= limit) {
                    continue;
                }
                let Some(object) = anchored(layout, paragraph, item) else {
                    continue;
                };
                if object.wrap() == Wrap::None {
                    continue;
                }
                guessed |= object.horizontal().relative_to() == HorizontalReference::Character
                    || object.vertical().relative_to() == VerticalReference::Line;
                // The first line's box reaches up through the space laid out above it, as
                // where the page draws the object (`Painting::paint_with_space_before`).
                let anchor = (body.left.0, (top - space, top + height), top - space);
                let mode = self.document.settings().compat_mode();
                let at = display::float_position(mode, object, &page_box, anchor);
                if exclusions.len() < MAX_EXCLUSIONS {
                    if let Some(exclusion) = Exclusion::within(mode, object, at, points) {
                        points = points.saturating_sub(exclusion.outline_points());
                        exclusions.push(exclusion);
                    }
                }
            }
        }
        if let Some(edges) = self.column_edges() {
            exclusions.retain(|exclusion| reaches_into(exclusion, edges));
        }
        // Whether the lines from `first` on, as they are, meet an object, or went around one
        // or met one past their end where they were laid out before: those that can be on
        // the page, up to a page or column break, and the first that cannot, which a gap or
        // a room from where it was laid out before may keep off the page only until it is
        // laid out again for it. The lines after it are measured where they go.
        let bottom = self.bottom_of(page);
        let mut y = top;
        let mut stale = false;
        let mut meets = false;
        for line in layout.lines.iter().skip(first) {
            count_walked();
            stale |= line.above.0 != 0.0 || !line.parts.is_empty() || !line.objects.is_empty();
            let line_top = y + line.above.0;
            if line_top >= bottom - EPSILON && y > top {
                break;
            }
            meets |= exclusions
                .iter()
                .any(|exclusion| exclusion.meets(line_top, line_top + line.height.0));
            if ends_page(line) {
                break;
            }
            y += line.advance();
        }
        if !meets && !stale {
            return;
        }
        let cost = paragraph_cost(self.document, paragraph, true);
        if cost > self.wrap_budget {
            // A first line that keeps, from where it was laid out before, room above it that
            // would put its glyphs past the page's bottom edge, starts at the page's top
            // instead, over or under the objects, so that its text is on the page (#667).
            if let Some(line) = layout.lines.get_mut(first) {
                let text_bottom = top + line.above.0 + line.baseline.0 + line.glyph_descent.0;
                if line.above.0 > EPSILON && text_bottom > page_box.height + EPSILON {
                    line.above = Pt(0.0);
                }
            }
            self.fonts.report_once(
                ReportKind::Overflow,
                &flowed.location,
                format!(
                    "text stops wrapping around floating objects past {MAX_WRAP_LAID} characters \
                     and pieces of paragraphs laid out again around them: the lines after stay as \
                     first laid out"
                ),
            );
            return;
        }
        self.wrap_budget -= cost;
        if guessed && meets {
            self.fonts.report_once(
                ReportKind::FeatureUnsupported,
                &flowed.location,
                "the lines of a paragraph go around a floating object it positions from a line \
                 or a character as if it were positioned from its first line and the column's \
                 start"
                    .to_owned(),
            );
        }
        let around = Around {
            kept: layout.lines.iter().take(first).map(Line::kept).collect(),
            exclusions: &exclusions,
            origin: (body.left.0, top),
            estimate: height,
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
    }

    /// Reports, once, that text goes around only the first [`MAX_EXCLUSIONS`] floating
    /// objects of a page.
    fn report_exclusions_left_out(&mut self, location: &Location) {
        self.fonts.report_once(
            ReportKind::Overflow,
            location,
            format!(
                "text wraps around the first {MAX_EXCLUSIONS} floating objects of a page only: \
                 it runs over or under the others"
            ),
        );
    }

    /// Reports, once, that a page break at the end of a paragraph keeps the paragraph
    /// mark on its page, as Word 2013 and later do, where a document of an older mode
    /// without `splitPgBreakAndParaMark` puts it on the next page.
    fn report_mark_after_break(&mut self, flowed: &Flowed<'_>) {
        let settings = self.document.settings();
        if settings.compat_mode() != CompatMode::Word2013
            && !settings.has_compat_flag(&CompatFlag::SplitPgBreakAndParaMark)
        {
            self.fonts.report_once(
                ReportKind::CompatIgnored,
                &flowed.location,
                "a page break at the end of a paragraph keeps the paragraph mark on its page, as \
                 in Word 2013 and later"
                    .to_owned(),
            );
        }
    }

    /// Puts `lines` of paragraph `index` on the current page, the first with its top at
    /// `top`, and with them the footnotes they reference that no page holds yet, and its
    /// floating tables with where they go, under its text.
    fn put(
        &mut self,
        index: usize,
        (flowed, paragraph, neighbours): (&Flowed<'_>, &Paragraph, Neighbours<'_>),
        layout: &ParagraphLayout,
        lines: Range<usize>,
        top: f64,
        (tables, places): (Option<Vec<FloatingTable>>, Vec<TablePlace>),
    ) -> Result<()> {
        let area = self.body()?;
        let height: f64 = layout
            .lines
            .get(lines.clone())
            .unwrap_or(&[])
            .iter()
            .map(crate::lines::Line::advance)
            .sum();
        // The notes of the lines go on the page first, so that what the paragraph draws
        // below its last line stops above them at the bottom of the page, the space after
        // the last note included. Notes beneath the text start under its last line, and a
        // bar tab reaching through the space after it crosses their separator: a
        // hypothesis until a Word render, as no reference has both.
        self.add_footnotes(
            (flowed.section, paragraph, neighbours.1),
            layout,
            lines.clone(),
            top + height,
        )?;
        let bottom = self.notes_top()?;
        let mut items = Vec::new();
        let edges = self.current_page_box();
        for (table, place) in tables.into_iter().flatten().zip(&places) {
            let mut drawn = table.drawn.items;
            let at = Point {
                x: Pt(place.at.0),
                y: Pt(place.at.1),
            };
            if let Some(edges) = &edges {
                let to = (at, place.frame.ends());
                self.put_table(&mut drawn, to, edges, (&flowed.location, true));
            }
            items.append(&mut drawn);
        }
        tables::report_bar(paragraph, &flowed.location, self.fonts);
        let origin = Point {
            x: area.left,
            y: Pt(top),
        };
        let page = self
            .pages
            .last()
            .map(|page| page_box(&self.setup_of(page.section), page.number).in_column(&area));
        if let Some(page) = page {
            let of = (self.document, paragraph);
            let placed = (layout, lines.clone());
            past_lines(of, placed, origin, (page.width, page.height), self.fonts)
                .report(self.fonts, &flowed.location);
        }
        // Bar tabs run through the paragraph's own space before and after, as far as the page
        // lays them out: above, within the gap its lines are placed under, which is none for
        // those that go on after a page; below, within the body, after its last line; neither
        // where contextual spacing leaves it out. Word's render of `E-bar-tab.docx` shows the
        // bar unbroken through case 04's 12 pt before and after, between paragraphs that have
        // the same bar, where this rule and one joining bars across the gaps give the same.
        // Hypotheses until a Word reference: a neighbour without a bar (each bar reaching
        // through its own paragraph's space only), a gap larger than the paragraph's own
        // space, the cut at the body's bottom and a paragraph split over pages.
        let props = paragraph.props();
        let above = paragraph::own_space_before(self.document, props, neighbours.0)
            .0
            .min((top - self.cursor).max(0.0));
        let below = if lines.end >= layout.lines.len() {
            paragraph::own_space_after(self.document, props, neighbours.1)
                .0
                .min((bottom - top - height).max(0.0))
        } else {
            0.0
        };
        let mut painting = Painting {
            document: self.document,
            paragraph,
            layout,
            fonts: self.fonts,
            location: &flowed.location,
            background: None,
            leaders: &mut self.leaders,
            page,
            floats: Vec::new(),
            exclusions: Some((
                Vec::new(),
                self.pages.last().map_or(MAX_PAGE_OUTLINE_POINTS, |page| {
                    outline_points_left(&page.exclusions)
                }),
            )),
            bar_reach: (above, below),
        };
        // The top border where the part starts the paragraph's box, the bottom one, or the
        // one between it and the next paragraph of its box, where it ends the paragraph:
        // as `place` and the end of this function keep room for them. Where the paragraph
        // above on the page shares its box, the side borders reach up through the space
        // between them.
        let borders = props.borders();
        let shares_above = neighbours
            .0
            .is_some_and(|above| paragraph::same_border_box(above, props));
        let top_border = borders.top().filter(|_| lines.start == 0 && !shares_above);
        let joined = if lines.start == 0 && shares_above {
            (top - self.cursor).max(0.0)
        } else {
            0.0
        };
        let bottom_border = if lines.end >= layout.lines.len() {
            if neighbours
                .1
                .is_some_and(|below| paragraph::same_border_box(props, below))
            {
                borders.between()
            } else {
                borders.bottom()
            }
        } else {
            None
        };
        let gap = painting.paint_shading(
            lines.clone(),
            origin,
            (top_border, bottom_border),
            neighbours.0.map(|above| (above, joined)),
            &mut items,
        );
        painting.paint_borders(
            lines.clone(),
            origin,
            (top_border, bottom_border, joined),
            &mut items,
        );
        // Floating objects positioned from the paragraph are measured from its top
        // (`float_position`), above its top border's room, as `place` lays the lines out
        // around them.
        let border = top_border.map_or(0.0, paragraph::border_room);
        let space = space_laid_above(
            self.document,
            neighbours.0,
            props,
            top - self.cursor - border,
        ) + border;
        painting.paint_with_space_before(lines.clone(), origin, space, &mut items);
        let floats = painting.floats;
        let own = painting.exclusions.map(|(exclusions, _)| exclusions);
        let frames: Vec<TableFrame> = places.iter().map(|place| place.frame).collect();
        if !frames.is_empty() {
            let placed = self.pages.last().map(|page| page.tables.clone());
            let placed = placed.iter().flatten().map(|table| &table.frame);
            self.report_overlap(&flowed.location, placed.chain(&frames));
        }
        let exclusions: Vec<Exclusion> = places
            .into_iter()
            .map(|table| table.exclusion)
            .chain(own.into_iter().flatten())
            .collect();
        // The lines above the paragraph on its page stay as they were placed, where the band
        // of an object reaches up to them.
        let edges = self.column_edges();
        let highest = exclusions
            .iter()
            .filter(|exclusion| edges.is_none_or(|edges| reaches_into(exclusion, edges)))
            .map(|exclusion| exclusion.top)
            .fold(f64::INFINITY, f64::min);
        self.report_over_text_above(&flowed.location, highest);
        // The objects of the lines the page takes past the most it wraps around, which the
        // lines laid out around its objects (`wrap`) left out too: text runs over or under
        // them.
        let room = self.pages.last().map_or(0, |page| {
            MAX_EXCLUSIONS.saturating_sub(page.exclusions.len())
        });
        // The text of the columns before stays as it was placed as well, where the band of
        // one of the objects the page wraps text around reaches it.
        let wrapping = self
            .pages
            .last()
            .filter(|_| room > 0 && !exclusions.is_empty());
        let reaches_before = wrapping.is_some_and(|page| {
            let current = page.areas.len().saturating_sub(1);
            page.fragments
                .iter()
                .take_while(|fragment| fragment.area < current)
                .any(|fragment| {
                    let (top, bottom) = (fragment.top.0, fragment.top.0 + fragment.height.0);
                    page.areas.get(fragment.area).is_some_and(|area| {
                        let left = area.body.left.0;
                        let edges = (left, left + area.body.width.0);
                        exclusions.iter().take(room).any(|exclusion| {
                            exclusion.meets(top, bottom) && reaches_into(exclusion, edges)
                        })
                    })
                })
        });
        if reaches_before {
            self.fonts.report_once(
                ReportKind::FeatureUnsupported,
                &flowed.location,
                "text in the columns before the one that anchors a floating object does not \
                 wrap around it yet: it runs over or under it"
                    .to_owned(),
            );
        }
        if exclusions.len() > room {
            self.report_exclusions_left_out(&flowed.location);
        }
        if let Some(page) = self.pages.last_mut() {
            // The paragraph above is on the page already.
            if let Some(gap) = gap {
                gap.lay(&mut page.items);
            }
            page.items.extend(items);
            page.floats.extend(floats);
            let from = page.exclusions.len();
            page.tables.extend(
                frames
                    .into_iter()
                    .take(room)
                    .enumerate()
                    .map(|(at, frame)| PageTable {
                        exclusion: from + at,
                        frame,
                        cut: None,
                    }),
            );
            page.exclusions.extend(exclusions.into_iter().take(room));
            page.fragments.push(Fragment {
                area: page.areas.len().saturating_sub(1),
                paragraph: index,
                lines: lines.clone(),
                top: Pt(top),
                height: Pt(height),
                below_text: lines
                    .end
                    .checked_sub(1)
                    .and_then(|last| layout.lines.get(last))
                    .map_or(Pt(0.0), |line| line.below_text),
                repeated: false,
                beside: false,
                fitted: Some(layout.width),
            });
        }
        // Its bottom border, or the border between it and the next paragraph of its box,
        // below its last line (#597). That the room may reach past the bottom of the body,
        // as it does not count where the lines fit, is a hypothesis until a Word render.
        let border = if lines.end >= layout.lines.len() {
            paragraph::border_room_below(props, neighbours.1)
        } else {
            0.0
        };
        self.cursor = top + height + border;
        self.above = Some(index);
        Ok(())
    }

    /// Places table `index` of the flow, `flowed`, piece by piece: each band whole, or a
    /// row cut between the lines of its cells where it does not fit (`Prepared::piece`),
    /// each laid out with the field values of the page it starts on. Where the table goes
    /// on to the next page, the page it leaves is closed by the line below its last piece
    /// there, and the next starts with its header rows again, unless they alone take more
    /// than the page's body (Word's renders of `E-table-row-split.docx`,
    /// `E-table-header-repeat.docx` and `E-table-header-repeat-tall.docx`). A row that
    /// stays on one page (`w:cantSplit`), and each header row, splits only on a page that
    /// holds nothing else, or only header rows repeated where it takes more than a page
    /// (a hypothesis until a Word render for the latter, as is that a page holding only
    /// the table's own first header rows does not count so, and a row moves off it); the
    /// header rows start the table on a page together, else on the next. Hypothesis until
    /// a Word render: header rows that fit at the foot of a page where nothing of the row
    /// after them does stay there, and are repeated at the top of the next. A table that
    /// ends on a page it went on to without its header rows, as they alone take more than
    /// the page's body, ends that page: what follows it starts on the next (Word's render
    /// of `E-table-header-repeat-tall.docx`, whose last paragraph Word puts on a page of
    /// its own; a hypothesis until a Word render for header rows cut over pages). Returns
    /// the page of its first piece, its number of pieces, and whether it ends its last
    /// page so.
    fn place_table(
        &mut self,
        (flow, index): (&[Flowed<'d>], usize),
        (table, labels): (&'d Table, &[Option<Label>]),
        ends: Option<(bool, Option<Place>)>,
    ) -> Result<Option<(Place, usize, bool)>> {
        let Some(flowed) = flow.get(index) else {
            return Ok(Some((self.here(), 0, false)));
        };
        // An area that a note goes on from takes no more of the text, so the table is not
        // fitted to it: it is fitted twice at most, to the area it starts in and, where its
        // first row does not fit below what is there, to the next.
        while self.area_notes().is_some_and(AreaNotes::closed) {
            self.next_area(flowed.section)?;
        }
        // A cut table starts at its position, in the area that was measured in.
        let cut = self.tables_cut.get(&index).map(|cut| (cut.area, cut.top));
        while cut.is_some_and(|(area, _)| self.here() < area) {
            self.next_area(flowed.section)?;
        }
        let cut = cut.map(|(_, top)| top);
        let mut width = self.body()?.width;
        let mut prepared = self.prepare_table((flowed, cut.is_some()), table, labels, width)?;
        let mut edges = prepared.edges();
        // Where the table starts below the floating tables it would run into.
        let mut start = f64::NEG_INFINITY;
        // The top of a cut table on the page it starts on, at its position, above the
        // cursor too, until it goes on to another.
        let mut at = cut;
        let cell_notes = footnotes::has_footnote(self.document, table, 0);
        let count = prepared.band_count();
        let header = prepared.header_bands();
        let mut repeats = Repeats::new(prepared.header_rows());
        // The areas of its first piece and of its last yet.
        let mut first_place = None;
        let mut last_place = None;
        let mut pieces = 0;
        let mut band = 0;
        let mut laid = None;
        // The line below the table's last piece on the page, drawn when the next piece
        // goes on to another page.
        let mut closing = None;
        // Whether the page holds nothing but the table's header rows repeated.
        let mut repeated = false;
        while band < count {
            // A table whose first row goes to the next column is fitted to the width of that
            // one; in a column of another width that it goes on to from its first rows, it
            // keeps its widths, a hypothesis until a Word render.
            let column = self.body()?.width;
            if pieces == 0 && column != width {
                width = column;
                prepared = self.prepare_table((flowed, cut.is_some()), table, labels, width)?;
                edges = prepared.edges();
                repeats.laid = None;
            }
            // Whether the page holds nothing else, and no notes going on from the page
            // before or floating objects of a column before, which leave the next more room.
            let at_top = self.area_is_empty();
            let empty =
                (repeated || at_top) && !self.holds_continued_notes() && !self.objects_reach_in();
            // Below the top of the body, the rows that do not fit at a cut table's position
            // go on to the next page.
            let empty = empty && at.is_none_or(|at| at <= self.cursor + EPSILON);
            // The space below the paragraph above (design 8.6: a table has no
            // spacing of its own).
            let above = self
                .above
                .filter(|_| !empty && pieces == 0)
                .and_then(|above| flow.get(above))
                .and_then(Flowed::paragraph);
            let gap = above.map_or(0.0, |above| {
                paragraph::space_after(self.document, above.props()).0
            });
            let mut top = at
                .filter(|_| pieces == 0)
                .unwrap_or(self.cursor + gap)
                .max(start);
            if pieces == 0 {
                self.keep_notice_room(flow, index, None, gap)?;
            }
            let mut room = self.text_bottom()? - top;
            let block = if pieces == 0 && header > 0 && !empty {
                Some(self.lay_out_header(&prepared, &mut repeats, flowed.section))
            } else {
                None
            };
            let values = self.field_values(flowed.section);
            let mut measured = tables::Measured::new();
            let keep = band < header || prepared.cant_split(band);
            let flags = (empty, empty || !keep);
            let mut notes = Vec::new();
            let piece = if block.is_some_and(|block| block > room + EPSILON) {
                None
            } else {
                let current = {
                    let mut context = Context {
                        document: self.document,
                        fonts: &mut *self.fonts,
                        shaper: &mut *self.shaper,
                        leaders: &mut self.leaders,
                        values: Some(&values),
                        measured: &mut measured,
                    };
                    laid.get_or_insert_with(|| prepared.lay_out(band, &mut context))
                };
                let above = if closing.is_some() {
                    band.checked_sub(1)
                } else {
                    header.checked_sub(1).filter(|_| repeated)
                };
                prepared.put_under(current, above.and_then(|above| prepared.last_row(above)));
                // A table whose start would run into a floating table starts below it, as
                // those of `contract-usds-agile-task-order` after its floating tables would
                // (a hypothesis, as no Word render shows one), and so does the part of one
                // that goes on to a column a floating table of a column before reaches into.
                // What the piece would take tells, so that the band, which may be long, is
                // laid out once.
                let mut piece_room;
                let fits = |room: f64| block.is_none_or(|block| block <= room + EPSILON);
                loop {
                    // The footnotes its cells reference take room from the piece.
                    piece_room = room;
                    if cell_notes {
                        (piece_room, notes) = self.table_room(
                            (&prepared, current),
                            (top, room),
                            flags,
                            flowed.section,
                        )?;
                    }
                    let below = ((pieces == 0 || at_top) && self.has_floating_tables())
                        .then(|| prepared.trial(current, Some(piece_room), flags))
                        .flatten()
                        .and_then(|trial| {
                            self.floating_table_met((top, top + trial.height), edges)
                        });
                    let Some(below) = below else {
                        break;
                    };
                    start = below;
                    top = below;
                    room = self.text_bottom()? - top;
                }
                let mut context = Context {
                    document: self.document,
                    fonts: &mut *self.fonts,
                    shaper: &mut *self.shaper,
                    leaders: &mut self.leaders,
                    values: Some(&values),
                    measured: &mut measured,
                };
                let budget = &mut self.table_budget;
                fits(room)
                    .then(|| {
                        prepared.piece(current, (Some(piece_room), budget), flags, &mut context)
                    })
                    .flatten()
            };
            let Some(piece) = piece else {
                let uncut = if prepared.ties_rows(band) {
                    Some(
                        "rows that a vertically merged cell ties together are not split \
                         across pages",
                    )
                } else if prepared.wide(band) {
                    Some(
                        "table rows of more than 63 cells, more than Word holds, or next to one, \
                         are not split across pages",
                    )
                } else {
                    None
                };
                if let Some(note) = uncut.filter(|_| block.is_none() && !keep) {
                    self.fonts.report_once(
                        ReportKind::FeatureUnsupported,
                        &flowed.location,
                        note.to_owned(),
                    );
                }
                // Laid out again with the field values of the next page, unless a piece
                // of it is on this one.
                if laid
                    .as_ref()
                    .is_some_and(|laid: &tables::LaidBand<'_>| !laid.started())
                {
                    laid = None;
                }
                self.close_table_page(closing.take());
                // The floating tables it started below are in an area before.
                start = f64::NEG_INFINITY;
                at = None;
                repeated = self.next_table_page(
                    (index, flowed.section),
                    (&prepared, band, header),
                    (&mut repeats, &mut laid),
                    &mut pieces,
                )?;
                continue;
            };
            // Later pieces, which run over a floating table further down, stay where they
            // are (a hypothesis).
            if pieces > 0
                && self
                    .floating_table_met((top, top + piece.drawn.height.0), edges)
                    .is_some()
            {
                self.report_table_over_object(&flowed.location);
            }
            if piece.drawn.height.0 > room + EPSILON {
                self.fonts.report_once(
                    ReportKind::Overflow,
                    &flowed.location,
                    "table rows are taller than the body of their page".to_owned(),
                );
            }
            let here = self.here();
            if pieces == 0 {
                if let Some((movable, previous)) = ends {
                    if previous.is_some_and(|previous| previous != here) {
                        if movable {
                            // The chain before the table moves; the run places it and the
                            // table again.
                            return Ok(None);
                        }
                        self.report_split_chain(&flowed.location);
                    }
                }
                // Nothing goes back past the table's first piece: the pages before it go
                // on.
                self.keep_from = usize::MAX;
                self.release()?;
            }
            first_place.get_or_insert(here);
            if last_place.replace(here) != Some(here) {
                self.report_table_beside_object(&flowed.location);
            }
            // The notes start under the border below a band that does not end the table,
            // which the next band or the line closing the page draws.
            let below = if piece.done && band + 1 < count {
                prepared.border_below(band)
            } else {
                0.0
            };
            let end = top + piece.drawn.height.0 + below;
            let fitted = (pieces == 0).then_some(width);
            let drawn = (piece.drawn, &prepared);
            if pieces == 0 && at.is_some() {
                let position = table.props().position();
                let above = position.map_or(0.0, |position| position.distances().top().0);
                self.report_over_text_above(&flowed.location, top - above);
            }
            self.put_band((index, pieces), drawn, top, false, fitted);
            self.put_footnotes(notes, flowed.section, end)?;
            pieces += 1;
            repeated = false;
            // A header row cut over pages, which happens only on a page of its own, takes
            // more than a page's body.
            repeats.cut |= band < header && !piece.done;
            if piece.done {
                closing = (band + 1 < count).then(|| prepared.closing(band, self.fonts));
                band += 1;
                laid = None;
            } else {
                closing = None;
                // The floating tables it started below are in an area before.
                start = f64::NEG_INFINITY;
                at = None;
                repeated = self.next_table_page(
                    (index, flowed.section),
                    (&prepared, band, header),
                    (&mut repeats, &mut laid),
                    &mut pieces,
                )?;
            }
        }
        if let Some(cut) = self.tables_cut.get_mut(&index) {
            cut.edges = edges;
        }
        Ok(Some((
            first_place.unwrap_or_else(|| self.here()),
            pieces,
            repeats.too_tall,
        )))
    }

    /// Reports a table at `location` that goes on from the cursor in the current area where
    /// a floating object that text wraps around, but for a floating table, reaches below it.
    fn report_table_beside_object(&mut self, location: &Location) {
        let edges = self.column_edges();
        if self.pages.last().is_some_and(|page| {
            page.exclusions.iter().enumerate().any(|(at, exclusion)| {
                exclusion.bottom > self.cursor + EPSILON
                    && edges.is_none_or(|edges| reaches_into(exclusion, edges))
                    && !page.tables.iter().any(|table| table.exclusion == at)
            })
        }) {
            self.report_table_over_object(location);
        }
    }

    /// Reports, once, that a table of the text runs over a floating object.
    fn report_table_over_object(&mut self, location: &Location) {
        self.fonts.report_once(
            ReportKind::FeatureUnsupported,
            location,
            "tables do not wrap around floating objects yet: a table that reaches one runs \
             over or under it"
                .to_owned(),
        );
    }

    /// Fits `table`, that of `flowed`, to a column `width` wide, once: one that fits its
    /// columns to their content measures it with the field values of the current page. A
    /// floating table laid out in the text for want of room keeps its place across the page.
    fn prepare_table<'l>(
        &mut self,
        (flowed, cut): (&Flowed<'d>, bool),
        table: &'d Table,
        labels: &'l [Option<Label>],
        width: Pt,
    ) -> Result<Prepared<'d, 'l>> {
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
        let Some(position) = table.props().position().filter(|_| flowed.floats) else {
            let location = &flowed.location;
            return Ok(Prepared::new(table, labels, width, location, &mut context));
        };
        let mut prepared = Prepared::floating(table, labels, width, &flowed.location, &mut context);
        // A cut table is where Word puts it, but in one of several columns, where it stays
        // at the column's edge.
        if !cut || self.column_edges().is_some() {
            tables::report_in_text(&flowed.location, self.fonts);
        }
        self.move_across(&mut prepared, position)?;
        Ok(prepared)
    }

    /// Draws `closing`, the line below a table's last piece on the page, under it.
    fn close_table_page(&mut self, closing: Option<Drawn>) {
        let (Some(closing), Ok(body), cursor) = (closing, self.body(), self.cursor) else {
            return;
        };
        let Some(page) = self.pages.last_mut() else {
            return;
        };
        let mut items = closing.items;
        tables::shift(&mut items, body.left.0, cursor);
        page.items.extend(items);
    }

    /// Lays out the header rows of `prepared` with the field values of the current page
    /// of section `section`, into `repeats`; returns their height.
    fn lay_out_header(
        &mut self,
        prepared: &Prepared<'d, '_>,
        repeats: &mut Repeats,
        section: usize,
    ) -> f64 {
        let values = self.field_values(section);
        let mut measured = tables::Measured::new();
        let mut context = Context {
            document: self.document,
            fonts: &mut *self.fonts,
            shaper: &mut *self.shaper,
            leaders: &mut self.leaders,
            values: Some(&values),
            measured: &mut measured,
        };
        let (bands, height) = prepared.header(&mut context);
        self.headers_laid += 1;
        let drawn = bands
            .iter()
            .flat_map(|band| &band.items)
            .map(drawn)
            .fold(prepared.header_line_cells(), usize::saturating_add);
        repeats.laid = Some(LaidHeader {
            bands,
            height,
            drawn,
        });
        height
    }

    /// Starts the area, of section `section`, that table `index` of the flow goes on to
    /// before band `band`, with its header rows as [`Pager::repeat_header`] puts them, whose
    /// parameters the others are; returns whether they are repeated there. The areas before it
    /// hold none of the table: those the rest of a footnote goes on past, which take no text,
    /// so that nothing is laid out for them, and those where that, or a floating object of a
    /// column before, leaves no room for the header rows with more of the table.
    fn next_table_page(
        &mut self,
        (index, section): (usize, usize),
        table: (&Prepared<'d, '_>, usize, usize),
        (repeats, laid): (&mut Repeats, &mut Option<tables::LaidBand<'d>>),
        pieces: &mut usize,
    ) -> Result<bool> {
        loop {
            self.next_area(section)?;
            // Every area takes at least a line of the note, so one is the last, and no
            // object of a column before reaches into the first of a page.
            if self.area_notes().is_some_and(AreaNotes::closed) {
                continue;
            }
            match self.repeat_header(index, table, (repeats, laid), pieces)? {
                HeaderRows::Repeated => return Ok(true),
                HeaderRows::LeftOut => return Ok(false),
                // Laid out again with the field values of the next page, unless a piece of
                // it is on a page before.
                HeaderRows::Later => {
                    if laid.as_ref().is_some_and(|laid| !laid.started()) {
                        *laid = None;
                    }
                }
            }
        }
    }

    /// Puts the header bands `0..header` of `prepared`, table `index` of the flow, at
    /// the top of the page it goes on to before band `band`, laid out in `laid` when it is
    /// not yet, as its pieces from `pieces` on; returns whether it did. They are laid out
    /// once, so that a `PAGE` field in them shows the number of the page they were laid
    /// out for (reported), and drawn on every page within what table rows may draw again.
    /// They are not repeated on a page they alone take more than (`repeats.too_tall`), nor
    /// on one where they leave no room for the least of the band after them (reported): a
    /// hypothesis until a Word render, as such a page would hold them and a row running off
    /// it.
    ///
    /// The rest of a footnote going on from the page before takes its room before them, as
    /// before any text: page 2 of Word's render of `E-footnote-longer-than-page.docx` holds
    /// the middle of a note alone. Where it leaves no room for them with a piece of the band
    /// below, they wait for the next page with it ([`HeaderRows::Later`]), so that they
    /// stand only above more of their table (#881). Hypotheses until a Word render, as no
    /// reference has both: that Word gives header rows no room before the note, and that the
    /// band does not go on the page without them.
    fn repeat_header(
        &mut self,
        index: usize,
        (prepared, band, header): (&Prepared<'d, '_>, usize, usize),
        (repeats, laid): (&mut Repeats, &mut Option<tables::LaidBand<'d>>),
        pieces: &mut usize,
    ) -> Result<HeaderRows> {
        // Header rows one of which was cut over pages take more than a page's body.
        repeats.too_tall = header > 0 && band >= header && repeats.cut;
        if header == 0 || band < header || repeats.cut {
            return Ok(HeaderRows::LeftOut);
        }
        // From the top of the body, or from under the separator of endnotes going on.
        let room = self.body_bottom()? - self.cursor + EPSILON;
        let section = self.pages.last().map_or(0, |page| page.section);
        if repeats.laid.is_none() {
            self.lay_out_header(prepared, repeats, section);
        }
        let height = repeats.laid.as_ref().map_or(0.0, |laid| laid.height);
        if height > room {
            repeats.too_tall = true;
            return Ok(HeaderRows::LeftOut);
        }
        // Past what table rows may draw again, the row is not measured under them either.
        if repeats
            .laid
            .as_ref()
            .is_some_and(|laid| laid.drawn > self.table_budget)
        {
            self.table_budget = 0;
            self.report_header_rows_left_out();
            return Ok(HeaderRows::LeftOut);
        }
        let values = self.field_values(section);
        let mut measured = tables::Measured::new();
        let mut context = Context {
            document: self.document,
            fonts: &mut *self.fonts,
            shaper: &mut *self.shaper,
            leaders: &mut self.leaders,
            values: Some(&values),
            measured: &mut measured,
        };
        let next = laid.get_or_insert_with(|| prepared.lay_out(band, &mut context));
        // The border below them is the one above the band after them: counted once. A row
        // that stays on one page, and fits a page alone, is kept whole: below the header
        // rows, or on the page without them (a hypothesis until a Word render).
        let above = height - prepared.header_below();
        prepared.put_under(next, None);
        let whole =
            prepared.cant_split(band) && !next.started() && prepared.whole_height(next) <= room;
        prepared.put_under(next, prepared.last_row(header - 1));
        let least = if whole {
            prepared.whole_height(next)
        } else {
            prepared.least(next)
        };
        // They go below the floating tables of a column before that they or the least of the
        // row would run into, as the start of a table does (a hypothesis).
        let mut top = self.cursor;
        while let Some(below) =
            self.floating_table_met((top, top + above + least), prepared.edges())
        {
            top = below;
        }
        if above + least > room - (top - self.cursor) {
            // The line below the header rows was found through their cells all the same.
            self.table_budget = self
                .table_budget
                .saturating_sub(prepared.header_line_cells());
            self.fonts.report_once(
                ReportKind::FeatureUnsupported,
                prepared.location(),
                "table header rows are not repeated on a page where they leave no room for \
                 the row after them"
                    .to_owned(),
            );
            return Ok(HeaderRows::LeftOut);
        }
        if self.holds_continued_notes() || self.objects_reach_in() {
            // What `place_table` puts below them beside the notes, the notes of the band
            // itself included, or under the floating tables. A row that stays on one page and
            // is taller than it goes on past such a column, its header rows with it.
            let top = top + above;
            let flags = (false, !prepared.cant_split(band));
            let left = self.text_bottom()? - top;
            let (left, _) = self.table_room((prepared, next), (top, left), flags, section)?;
            if prepared.trial(next, Some(left), flags).is_none() {
                return Ok(HeaderRows::Later);
            }
        }
        let Some(bands) = self.copy_header(repeats) else {
            return Ok(HeaderRows::LeftOut);
        };
        self.cursor = top;
        if repeats.page_field {
            self.fonts.report_once(
                ReportKind::FeatureUnsupported,
                prepared.location(),
                "a PAGE field in table header rows repeated on later pages shows the number \
                 of the page they were first laid out for"
                    .to_owned(),
            );
        }
        for drawn in bands {
            let drawn = (drawn, prepared);
            self.put_band((index, *pieces), drawn, self.cursor, true, None);
            *pieces += 1;
        }
        Ok(HeaderRows::Repeated)
    }

    /// A copy of the header rows of `repeats` for a page, taken from what table rows may
    /// still draw again; `None` past it.
    fn copy_header(&mut self, repeats: &Repeats) -> Option<Vec<Drawn>> {
        let laid = repeats.laid.as_ref()?;
        self.table_budget = self.table_budget.checked_sub(laid.drawn)?;
        self.headers_copied += 1;
        Some(laid.bands.clone())
    }

    /// Reports, once, that header rows are not repeated past what table rows may draw
    /// again on later pages.
    fn report_header_rows_left_out(&mut self) {
        self.fonts.report_once(
            ReportKind::Overflow,
            &Location::default(),
            format!(
                "table header rows are not repeated past {} shapes and glyphs that table rows \
                 draw again on later pages",
                tables::MAX_TABLE_REDRAWN
            ),
        );
    }

    /// Reports, once, that a chain of paragraphs kept with the next one is split.
    fn report_split_chain(&mut self, location: &Location) {
        self.fonts.report_once(
            ReportKind::Overflow,
            location,
            "paragraphs kept with the next one do not fit on a page together, so they are \
             split"
                .to_owned(),
        );
    }

    /// Puts piece `piece` of table `index`, `prepared`, which draws `drawn`, on the current
    /// page with its top at `top`; `repeated` when it is header rows repeated, and `fitted`
    /// as the fragment says it. What of it is past the page's edges is reported.
    fn put_band(
        &mut self,
        (index, piece): (usize, usize),
        (drawn, prepared): (Drawn, &Prepared<'d, '_>),
        top: f64,
        repeated: bool,
        fitted: Option<Pt>,
    ) {
        let edges = self.current_page_box();
        let Ok(body) = self.body() else {
            return;
        };
        let mut items = drawn.items;
        let at = Point {
            x: body.left,
            y: Pt(top),
        };
        if let Some(edges) = edges {
            let floats = prepared.positioned().is_some();
            let to = (at, (top, top + drawn.height.0));
            self.put_table(&mut items, to, &edges, (prepared.location(), floats));
        }
        let Some(page) = self.pages.last_mut() else {
            return;
        };
        page.items.extend(items);
        page.fragments.push(Fragment {
            area: page.areas.len().saturating_sub(1),
            paragraph: index,
            lines: piece..piece + 1,
            top: Pt(top),
            height: drawn.height,
            below_text: Pt(0.0),
            repeated,
            beside: self.tables_cut.contains_key(&index),
            fitted,
        });
        self.cursor = top + drawn.height.0;
        self.above = Some(index);
    }

    /// The page setup of section `section`.
    fn setup_of(&self, section: usize) -> PageSetup {
        self.document
            .sections()
            .get(section)
            .map_or_else(PageSetup::default, |section| *section.page())
    }

    /// Adds a page of section `section`, and moves the cursor to the top of its body: under
    /// the continuation separator of the endnotes that go on to it, whose notice comes under
    /// those that stay.
    fn new_page(&mut self, section: usize) -> Result<()> {
        if !self.endnotes_go_on() {
            return self.add_page(section, false);
        }
        self.put_continuation_notice(section)?;
        self.add_page(section, false)?;
        self.put_continuation_separator(section)
    }

    /// Reports, once, the margins of page `number` of section `section` with `setup` that
    /// the layout does not lay out: every page takes the left and right margins of an odd
    /// page, with the gutter on its left (#376). So mirrored margins are reported on an
    /// even page whose margins they would move, and a gutter at the top where there is a
    /// gutter and the margins are not mirrored, which leaves `w:gutterAtTop` out (ECMA-376
    /// Part 1, §17.15.1.49).
    fn report_margins(&mut self, section: usize, setup: &PageSetup, number: u32) {
        let settings = self.document.settings();
        let margins = setup.margins();
        let gutter = margins.gutter().0;
        let mut location = Location::default();
        location.push(Step::Field("sections"));
        location.push(Step::Index(section));
        if settings.mirror_margins()
            && number % 2 == 0
            && margins.left().0 + gutter != margins.right().0
        {
            self.fonts.report_once(
                ReportKind::FeatureUnsupported,
                &location,
                "mirrored margins are not laid out: even pages take the left and right \
                 margins of odd pages"
                    .to_owned(),
            );
        }
        if settings.gutter_at_top() && !settings.mirror_margins() && gutter != 0.0 {
            self.fonts.report_once(
                ReportKind::FeatureUnsupported,
                &location,
                "a gutter at the top of the page is laid out on its left".to_owned(),
            );
        }
    }

    /// Adds a page of section `section`, `blank` or with the header and
    /// footer it has, and moves the cursor to the top of its body: below the header and
    /// above the footer where they reach past the margins, unless a margin is negative,
    /// which fixes it (ECMA-376 Part 1, §17.6.11). Hypothesis until Word renders
    /// (`E-header-tall.docx`, `E-header-space-after.docx`): no gap is added between them,
    /// and the space after the last paragraph of a header or footer is part of its height.
    fn add_page(&mut self, section: usize, blank: bool) -> Result<()> {
        let setup = &self.setup_of(section);
        if self.page_count() >= self.max_pages {
            return Err(Error::TooManyPages {
                limit: self.max_pages,
            });
        }
        let number = self.next_number;
        let mut body = body(setup);
        let mut items = Vec::new();
        let mut floats = Vec::new();
        let mut frame_tables = Vec::new();
        let mut below = setup.size().height().0;
        if !blank {
            self.report_margins(section, setup, number);
        }
        if let Some(ir) = self.document.sections().get(section).filter(|_| !blank) {
            // The section's first page is the one it starts on, also when it is continuous
            // and starts on a page that keeps the header of the section before: Word's
            // render of `E-section-continuous-title.docx` gives the page after that one the
            // section's default header, not its title page's. A continuous section starts on
            // the page that holds its first text, so that one whose first text goes on to the
            // next page (a keep chain that moves, widow control, a page break before its
            // first paragraph) starts there: a hypothesis until a Word render, which might
            // count the page that holds the section break instead. The sink takes no page before
            // a later one is made, so the last page is held: a page that is not blank, or a
            // blank one that an odd or even section start put before that section's first
            // page, after a page of another section.
            let first = self
                .pages
                .iter()
                .rev()
                .find(|page| !page.blank)
                .is_none_or(|page| self.last_section(page) < section);
            let kind = if ir.title_page() && first {
                Kind::First
            } else if self.document.settings().even_and_odd_headers() && number % 2 == 0 {
                Kind::Even
            } else {
                Kind::Primary
            };
            let values = FieldValues {
                page: number,
                note: None,
                ..self.field_values(section)
            };
            let margins = setup.margins();
            let room = (body.width, setup.size().height());
            let header = self.cached_frame(ir, section, true, kind, &values, room)?;
            let footer = self.cached_frame(ir, section, false, kind, &values, room)?;
            let header_top = margins.header().0;
            let footer_bottom = setup.size().height().0 - margins.footer().0;
            // The body the margins alone leave.
            let within_margins = body;
            // An empty header or footer takes no room (design 6.4).
            if margins.top().0 >= 0.0 && !header.parts.is_empty() {
                body.top = Pt(body.top.0.max(header_top + header.height));
            }
            if margins.bottom().0 >= 0.0 && !footer.parts.is_empty() {
                body.bottom = Pt(body.bottom.0.min(footer_bottom - footer.height));
            }
            if body.bottom.0 <= body.top.0 {
                self.fonts.report_once(
                    ReportKind::Overflow,
                    &Location::default(),
                    "the margins, header and footer of a page leave no room for its body text"
                        .to_owned(),
                );
            }
            // Where they leave the body less than `LEAST_BODY_ROOM`, Word draws each only
            // down to a share of the page's height, in whole lines, a cut footer ending at
            // its distance from the bottom; the body stays where the uncut header puts it
            // (`E-header-no-room.docx`, `E-header-taller-than-page.docx`, case 5 of
            // `E-header-cut.docx`, case 01 of `E-header-cut-distance.docx`). Only where the
            // header or the footer takes room the margins leave the body: Word drew all 30
            // lines of a header taller than 0.4 of the page above fixed margins that left
            // the body 6.9 pt (case 01 of `E-header-cut-margins.docx`, #725). Hypotheses
            // until a Word render: positive margins that leave the body as little room,
            // which neither reaches past, cut neither either; and where one of them takes
            // room, both are cut.
            let taken =
                body.top.0 > within_margins.top.0 || body.bottom.0 < within_margins.bottom.0;
            let (header_cut, footer_cut) = if taken && body.bottom.0 - body.top.0 < LEAST_BODY_ROOM
            {
                (header.cut, footer.cut)
            } else {
                (None, None)
            };
            for (cut, frame) in [(header_cut, &header), (footer_cut, &footer)] {
                if cut.is_some() {
                    self.fonts.report_once(
                        ReportKind::Overflow,
                        &frame.candidates.location,
                        format!(
                            "a header or footer that leaves the body of its page little room \
                             is drawn down to {FRAME_CUT_SHARE} of the page's height, as Word \
                             draws it"
                        ),
                    );
                }
            }
            let page = page_box(setup, number);
            let mut tables = self.paint_frame(
                &header,
                Point {
                    x: body.left,
                    y: Pt(header_top),
                },
                (&mut items, &mut floats),
                (page, body.width, header_cut),
            );
            let footer_top = footer_bottom - footer_cut.map_or(footer.height, |cut| cut.bottom);
            let (of_header, tables_of_header) = (floats.len(), tables.len());
            tables.extend(self.paint_frame(
                &footer,
                Point {
                    x: body.left,
                    y: Pt(footer_top),
                },
                (&mut items, &mut floats),
                (page, body.width, footer_cut),
            ));
            if !footer.parts.is_empty() {
                below = floats
                    .iter()
                    .skip(of_header)
                    .filter(|float| float.bottom > body.bottom)
                    .fold(below.min(footer_top), |below, float| below.min(float.top.0));
                // A floating table of the footer counts as its floating objects do.
                below = tables
                    .iter()
                    .skip(tables_of_header)
                    .filter(|table| table.band.bottom > body.bottom.0)
                    .fold(below, |below, table| below.min(table.band.top));
            }
            frame_tables.extend(float_tables::in_body(tables, &body));
        }
        // The header's and footer's floating objects are stacked at once with them: nothing
        // adds to their layer.
        let items = display::stack(items, floats);
        self.pages.push(Page {
            section,
            width: setup.size().width(),
            height: setup.size().height(),
            number,
            body,
            areas: vec![Area {
                body: self
                    .document
                    .sections()
                    .get(section)
                    .and_then(|ir| {
                        let columns = (ir, self.columns_of(section));
                        column_body(columns, 0, (body.top, body.bottom))
                    })
                    .unwrap_or(body),
                section,
                column: 0,
            }],
            fragments: Vec::new(),
            frame_items: items.len(),
            items,
            floats: Vec::new(),
            exclusions: Vec::new(),
            tables: Vec::new(),
            frame_tables,
            blank,
            column_broken: false,
            footer_top: Pt(below),
            under_separator: None,
            notice_bottom: None,
        });
        self.footnotes.push(vec![AreaNotes::default()]);
        if !blank {
            self.continue_footnotes(section)?;
        }
        self.most_held = self.most_held.max(self.pages.len());
        self.next_number = self.next_number.saturating_add(1);
        self.cursor = body.top.0;
        self.above = None;
        self.notice = None;
        self.release()
    }

    /// Hands on to the sink the pages that nothing can change any more: those before the
    /// last and before [`Pager::keep_from`].
    fn release(&mut self) -> Result<()> {
        self.hand_on(self.keep_from.min(self.page_count().saturating_sub(1)))
    }

    /// The number of pages made, those handed on to the sink included.
    fn page_count(&self) -> usize {
        self.taken + self.pages.len()
    }

    /// The last section whose body is on `page`: its own, or a continuous one whose first
    /// text is on it (see `add_page` for the hypothesis this takes).
    fn last_section(&self, page: &Page) -> usize {
        page.fragments
            .last()
            .and_then(|fragment| self.flow_sections.get(fragment.paragraph))
            .map_or(page.section, |&section| section.max(page.section))
    }

    /// Page `index` of those made, unless it went to the sink.
    fn page_at(&self, index: usize) -> Option<&Page> {
        index
            .checked_sub(self.taken)
            .and_then(|index| self.pages.get(index))
    }

    /// Hands the pages before page `upto` on to the sink.
    fn hand_on(&mut self, upto: usize) -> Result<()> {
        let count = upto.saturating_sub(self.taken).min(self.pages.len());
        let made = self.page_count();
        let pages: Vec<Page> = self.pages.drain(..count).collect();
        let notes: Vec<Vec<AreaNotes<'d>>> = self
            .footnotes
            .drain(..count.min(self.footnotes.len()))
            .collect();
        let mut notes = notes.into_iter();
        let going_on: HashSet<crate::ir::NoteId> = if pages.is_empty() {
            HashSet::new()
        } else {
            self.pending.iter().map(Waiting::note).collect()
        };
        for mut page in pages {
            // A page counts for its own section, and for every continuous one that starts
            // on it: Word's render of `E-section-continuous-title.docx` counts the page a
            // continuous section starts on in that section's SECTIONPAGES as well. A blank
            // page before an odd or even start counts for none
            // (`E-section-restart-parity.docx`).
            let last = self.last_section(&page);
            if !page.blank {
                for taken in self
                    .taken_by_section
                    .get_mut(page.section..=last)
                    .unwrap_or_default()
                {
                    *taken = taken.saturating_add(1);
                }
            }
            self.taken += 1;
            let text = page.fragments.iter().map(|fragment| {
                let top = fragment.top.0;
                (top, top + fragment.height.0)
            });
            if let Some(reach) = text.reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))) {
                self.report_over_frame_tables(&page, reach);
            }
            // Its footnotes, now that nothing can add to them; their layouts are not needed
            // again.
            if let Some(notes) = notes.next() {
                for (area, notes) in notes.iter().enumerate() {
                    self.paint_footnotes(&mut page, area, notes);
                    for note in notes.notes() {
                        // One that still goes on keeps its layouts, for the columns of each
                        // width it goes on to.
                        if !going_on.contains(&note) {
                            self.note_layouts.remove(&note);
                        }
                    }
                }
                self.noted
                    .push(notes.iter().flat_map(AreaNotes::referenced).collect());
            }
            // Its body's floating objects go behind or in front of the body's text, over the
            // header and footer, now that nothing can add to them.
            let mut items = std::mem::take(&mut page.items);
            let mut body = separators(self.document, &page);
            body.extend(items.split_off(page.frame_items.min(items.len())));
            let floats = std::mem::take(&mut page.floats);
            items.extend(display::stack(body, floats));
            page.items = items;
            self.sink.take(page, made, self.fonts)?;
        }
        Ok(())
    }

    /// The values of the fields of section `section` on the current page, for what of the
    /// flow is laid out.
    fn field_values(&self, section: usize) -> FieldValues {
        let format = self
            .document
            .sections()
            .get(section)
            .map(|section| section.page_numbering().format().clone())
            .unwrap_or_default();
        FieldValues {
            page: self
                .pages
                .last()
                .map_or(self.next_number, |page| page.number),
            format,
            pages: self.totals.pages,
            section_pages: self.totals.section(section),
            notes: Arc::clone(&self.notes),
            note: self.endnote.and_then(Endnote::note),
            of_endnotes: false,
        }
    }

    /// The header (`header`) or footer of `kind` of section `section` for a page whose
    /// field values are `values`, `room.0` wide on a page `room.1` high: the last layout of
    /// it while its `PAGE` fields show the same; otherwise laid out again, its paragraphs
    /// without fields the layout computes taken from the last layout. A page touches at
    /// most [`MAX_FRAME_WORK`] of its work: the rest is walked once a pass. Past what
    /// headers and footers may draw or lay out, nothing of them is laid out: the last
    /// layout stands in for the room it takes, or an empty one for a frame never laid out,
    /// which is then reported.
    fn cached_frame(
        &mut self,
        ir: &'d Section,
        section: usize,
        header: bool,
        kind: Kind,
        values: &FieldValues,
        room: (Pt, Pt),
    ) -> Result<Rc<Frame<'d>>> {
        let key = (section, header, kind);
        let last = self.frames.get(&key).cloned();
        // Past the budget of what headers and footers draw, nothing more of them is
        // drawn, so none is laid out (#374).
        if self.frame_budget == 0 {
            return Ok(self.stand_in(last, ir, header, kind));
        }
        let candidates = match &last {
            Some(frame) => Rc::clone(&frame.candidates),
            None => Rc::new(self.candidates(ir, section, header, kind)?),
        };
        // Only a `PAGE` field changes from page to page: the number format and the page
        // counts are the same on every page of a section in a pass.
        let shown = candidates.page_field.then(|| values.clone());
        if let Some(frame) = last.as_ref().filter(|frame| frame.values == shown) {
            return Ok(Rc::clone(frame));
        }
        // Past what they may lay out, none is laid out either, and none is drawn any more,
        // since the layouts that stand in show the numbers of other pages.
        if self.frame_laid_budget == 0 {
            self.frame_budget = 0;
            return Ok(self.stand_in(last, ir, header, kind));
        }
        let frame = Rc::new(self.frame(candidates, (values, shown), room, last)?);
        self.frames_laid += 1;
        self.frames.insert(key, Rc::clone(&frame));
        Ok(frame)
    }

    /// What stands in for the header (`header`) or footer of `kind` of `section` past what
    /// headers and footers may draw or lay out: its `last` layout, for the room it takes,
    /// or, for one never laid out, an empty one, which takes none and is reported when the
    /// frame has content (painting reports the others). The empty one is not kept as the
    /// frame's last layout, which it must never be taken for.
    fn stand_in(
        &mut self,
        last: Option<Rc<Frame<'d>>>,
        ir: &Section,
        header: bool,
        kind: Kind,
    ) -> Rc<Frame<'d>> {
        if let Some(last) = last {
            return last;
        }
        if !frame_blocks(ir, header, kind).is_empty() {
            self.report_frames_left_out();
        }
        Rc::new(Frame {
            candidates: Rc::new(Candidates {
                parts: Vec::new(),
                page_field: false,
                location: Location::default(),
            }),
            parts: Vec::new(),
            height: 0.0,
            values: None,
            cut: None,
        })
    }

    /// The [`Candidates`] of the header (`header`) or footer of `kind` of section
    /// `section`. What is past [`MAX_FRAME_WORK`] is left out, and reported.
    fn candidates(
        &mut self,
        ir: &'d Section,
        section: usize,
        header: bool,
        kind: Kind,
    ) -> Result<Candidates<'d>> {
        let blocks = frame_blocks(ir, header, kind);
        let name = match kind {
            Kind::First => "first",
            Kind::Even => "even",
            Kind::Primary => "primary",
        };
        let mut location = Location::default();
        location.push(Step::Field("sections"));
        location.push(Step::Index(section));
        location.push(Step::Field(if header { "headers" } else { "footers" }));
        location.push(Step::Field(name));
        let mut flowed = Vec::new();
        // The lists of each header and footer count from their start: a hypothesis until a
        // Word render, since no reference document has a list in a header or footer.
        let mut counters = Counters::default();
        let mut walk = Walk {
            document: self.document,
            section,
            location: &mut location,
            counters: &mut counters,
            out: &mut flowed,
        };
        walk.blocks(blocks)?;
        report_list_formats(&counters, self.fonts);
        // A header or footer is laid out from its first paragraph, as Word leaves out the
        // last lines of a footer it cuts (`E-header-no-room.docx`). A table counts its
        // paragraphs, rows, cells and grid columns, nested tables' too, as it is laid out
        // again on every page where a field in it changes.
        let weight = |part: &Flowed<'_>| match &part.content {
            Content::Paragraph(..) => 1,
            Content::Table(table, _) => tables::table_work(table),
        };
        let mut taken = 0usize;
        let mut fits = |part: &Flowed<'_>| {
            taken = taken.saturating_add(weight(part));
            taken <= MAX_FRAME_WORK
        };
        let kept = flowed.iter().take_while(|part| fits(part)).count();
        if kept < flowed.len() {
            self.report_cut(&location);
            flowed.truncate(kept);
        }
        let kinds = |part: &Flowed<'_>| match &part.content {
            Content::Paragraph(paragraph, _) => paragraph_field_kinds(paragraph),
            Content::Table(table, _) => table
                .rows()
                .iter()
                .flat_map(|row| row.cells())
                .map(|cell| field_kinds(cell.blocks(), 1))
                .fold((false, false), |a, b| (a.0 || b.0, a.1 || b.1)),
        };
        let parts: Vec<(Flowed<'d>, bool)> = flowed
            .into_iter()
            .map(|part| {
                let fields = kinds(&part) != (false, false);
                (part, fields)
            })
            .collect();
        let page_field = parts.iter().any(|(part, _)| kinds(part).0);
        Ok(Candidates {
            parts,
            page_field,
            location,
        })
    }

    /// Reports, once, that a header or footer is cut.
    fn report_cut(&mut self, location: &Location) {
        self.fonts.report_once(
            ReportKind::Overflow,
            location,
            format!(
                "a header or footer taller than its page, or of more than \
                 {MAX_FRAME_WORK} paragraphs, table rows, cells and columns together, is cut"
            ),
        );
    }

    /// `candidates` laid out `room.0` wide with the field values `values.0` (of which
    /// `values.1` are those it shows): its paragraphs one under the other with the space
    /// between them, the space before the first and after the last included. The layouts
    /// of its paragraphs without fields are taken from `last` when it has them. Paragraphs
    /// that would start past the page's height `room.1`, spacing included, are left out,
    /// and reported: the last ones, of a footer too, as Word leaves out the last lines of
    /// a footer it cuts (`E-header-no-room.docx`).
    fn frame(
        &mut self,
        candidates: Rc<Candidates<'d>>,
        (values, shown): (&FieldValues, Option<FieldValues>),
        (width, page_height): (Pt, Pt),
        last: Option<Rc<Frame<'d>>>,
    ) -> Result<Frame<'d>> {
        let document = self.document;
        let reusable: HashMap<usize, Rc<FramePart>> = last
            .iter()
            .flat_map(|frame| frame.parts.iter())
            .filter(|(index, _, _)| {
                candidates
                    .parts
                    .get(*index)
                    .is_some_and(|(_, fields)| !fields)
            })
            .map(|(index, part, _)| (*index, Rc::clone(part)))
            .collect();
        let mut kept: Vec<(usize, Rc<FramePart>)> = Vec::new();
        let mut taken = 0.0;
        // The part laid out before, above this one.
        let mut before: Option<&Flowed<'d>> = None;
        for (index, (part, _)) in candidates.parts.iter().enumerate() {
            // The space between it and the part before, or before the first: a part that
            // would start past the page's height is not laid out, nor any after it.
            let gap = if part.floats {
                0.0
            } else {
                stack_space(document, before, part)
            };
            if taken + gap >= page_height.0 {
                self.report_cut(&candidates.location);
                break;
            }
            let laid = match reusable.get(&index) {
                Some(laid) => Rc::clone(laid),
                None => {
                    let cost = match &part.content {
                        Content::Paragraph(paragraph, _) => {
                            paragraph_cost(document, paragraph, true)
                        }
                        Content::Table(table, _) => table_cost(document, table),
                    };
                    let laid = self.frame_part(part, values, width);
                    let cost = cost.max(laid.held());
                    self.frame_laid_budget = self.frame_laid_budget.saturating_sub(cost);
                    Rc::new(laid)
                }
            };
            taken += gap + laid.height();
            if !part.floats {
                before = Some(part);
            }
            kept.push((index, laid));
        }
        let part_at = |index: usize| candidates.parts.get(index).map(|(part, _)| part);
        // A floating table goes with the paragraph after it, its anchor.
        let anchored = |(index, _): &(usize, _)| part_at(*index).is_some_and(|part| !part.floats);
        kept.truncate(kept.iter().rposition(anchored).map_or(0, |last| last + 1));
        // The part below each, past the floating tables, which take no room.
        let mut nexts = vec![None; kept.len()];
        let mut next = None;
        for (slot, (index, _)) in nexts.iter_mut().zip(&kept).rev() {
            *slot = next;
            next = part_at(*index).filter(|part| !part.floats).or(next);
        }
        let mut parts: Vec<(usize, Rc<FramePart>, f64)> = Vec::new();
        let mut height = 0.0;
        let mut above: Option<&Flowed<'d>> = None;
        // The first of the floating tables whose anchor comes next.
        let mut floating = 0;
        for ((index, laid), below) in kept.into_iter().zip(nexts) {
            let Some(part) = part_at(index) else {
                continue;
            };
            if part.floats {
                parts.push((index, laid, 0.0));
                continue;
            }
            let (top_border, bottom_border, _) = stack_borders(above, part, below);
            let gap = stack_space(document, above, part);
            let anchor = height + gap - paragraph_space(document, above, part, gap);
            for (_, _, top) in parts.iter_mut().skip(floating) {
                *top = anchor;
            }
            floating = parts.len() + 1;
            height += gap;
            height += top_border.map_or(0.0, paragraph::border_room);
            let top = height;
            height += laid.height() + bottom_border.map_or(0.0, paragraph::border_room);
            above = Some(part);
            parts.push((index, laid, top));
        }
        if let Some(last) = above {
            height += trailing_space(document, last);
        }
        let cut = self.frame_cut(&parts, FRAME_CUT_SHARE * page_height.0);
        Ok(Frame {
            candidates,
            parts,
            height,
            values: shown,
            cut,
        })
    }

    /// Where the frame of `parts` ends cut at `limit` below its top, in whole lines and
    /// table rows, or `None` when all of it is within it. Its first line, or its first
    /// table's first row, is kept however tall, and nothing after it where it passes the
    /// limit: Word drew only the first line of exact 400 pt of a header and a footer, and
    /// only the first row of exact 400 pt of a table there (`E-header-cut-first-line.docx`),
    /// and the whole first line of a picture 400 pt tall (`E-header-cut-first-picture.docx`).
    /// A floating table takes no room in it and is drawn whole where a line of the paragraph
    /// it is anchored to is: a hypothesis, as no reference cuts a header with one.
    fn frame_cut(&mut self, parts: &[(usize, Rc<FramePart>, f64)], limit: f64) -> Option<FrameCut> {
        self.frames_cut += 1;
        let mut bottom = 0.0;
        let mut first = true;
        // The first of the floating tables anchored to the part, which go with it.
        let mut floating = None;
        for (at, (_, laid, top)) in parts.iter().enumerate() {
            if matches!(laid.as_ref(), FramePart::Floating(..)) {
                floating.get_or_insert(at);
                continue;
            }
            let anchored = floating.take().unwrap_or(at);
            match laid.as_ref() {
                FramePart::Paragraph(layout, _) => {
                    let mut end = *top;
                    let mut lines = 0;
                    for line in &layout.lines {
                        if end + line.advance() > limit + EPSILON && !(first && lines == 0) {
                            break;
                        }
                        end += line.advance();
                        lines += 1;
                    }
                    if lines < layout.lines.len() {
                        if lines > 0 {
                            bottom = end;
                        }
                        return Some(FrameCut {
                            whole: if lines > 0 { at } else { anchored },
                            lines,
                            bottom,
                        });
                    }
                    bottom = end;
                }
                FramePart::Table(drawn, ends) => {
                    // Its rows are kept while the line closing the last of them ends within
                    // the limit, and that line is drawn below the last: Word kept 18 of 30
                    // rows of exact 12 pt below 10 lines of a header, with a border below the
                    // 18th (`E-header-cut-table.docx`, #724), and a cut footer's table ended
                    // with that border at the footer's distance (case 02 of
                    // `E-header-cut-first-line.docx`). Hypotheses until a Word render:
                    // the border below a row counts in fitting it, as where a page ends
                    // below it (`E-table-header-repeat.docx`), rows that a vertically merged
                    // cell ties are kept or left out together, and a row is not cut between
                    // its lines.
                    let mut end = bottom;
                    let mut bands = 0;
                    for band in ends {
                        let below = top + band.bottom + band.closing.height.0;
                        if below > limit + EPSILON && !(first && bands == 0) {
                            break;
                        }
                        end = below;
                        bands += 1;
                    }
                    if bands < ends.len() {
                        return Some(FrameCut {
                            whole: at,
                            lines: bands,
                            bottom: end,
                        });
                    }
                    bottom = top + drawn.height.0;
                }
                FramePart::Floating(..) => {}
            }
            first = false;
        }
        None
    }

    /// A paragraph of a header or footer laid out `width` wide, or a table of it drawn,
    /// with the field values `values`.
    fn frame_part(&mut self, part: &Flowed<'d>, values: &FieldValues, width: Pt) -> FramePart {
        match &part.content {
            Content::Paragraph(paragraph, label) => FramePart::paragraph(paragraph::lay_out_with(
                self.document,
                (paragraph, label.as_ref()),
                width,
                (&mut *self.fonts, &mut *self.shaper),
                &part.location,
                Some(values),
            )),
            Content::Table(table, labels) => {
                let mut measured = tables::Measured::new();
                let mut context = Context {
                    document: self.document,
                    fonts: &mut *self.fonts,
                    shaper: &mut *self.shaper,
                    leaders: &mut self.leaders,
                    values: Some(values),
                    measured: &mut measured,
                };
                if part.floats {
                    let prepared =
                        Prepared::floating(table, labels, width, &part.location, &mut context);
                    let (drawn, _) = prepared.whole(&mut context);
                    return FramePart::Floating(drawn, prepared.edges());
                }
                let prepared = Prepared::new(table, labels, width, &part.location, &mut context);
                let (drawn, ends) = prepared.whole(&mut context);
                FramePart::Table(drawn, ends)
            }
        }
    }

    /// Adds to `items` what `frame` draws, its top left corner at `origin` and `width` wide,
    /// down to where `cut` ends it, and as far as the budget of what frames draw goes: a
    /// part that would take more than is left is not drawn, nor is anything of a frame after
    /// it. A
    /// paragraph costs what it draws, or the pieces painting walks where those are more.
    /// Returns the floating tables it draws.
    fn paint_frame(
        &mut self,
        frame: &Frame<'d>,
        origin: Point,
        (items, floats): (&mut Vec<DisplayItem>, &mut Vec<Float>),
        (page, width, cut): (PageBox, Pt, Option<FrameCut>),
    ) -> Vec<FrameTable> {
        // From where to where what is drawn in the frame reaches, its floating objects left
        // out.
        let mut reach: Option<(f64, f64)> = None;
        let mut tables: Vec<FrameTable> = Vec::new();
        let mut frames: Vec<TableFrame> = Vec::new();
        // The part above, past floating tables.
        let mut above_part: Option<&Flowed<'d>> = None;
        for (at_part, (index, laid, top)) in frame.parts.iter().enumerate() {
            // The lines of a paragraph, or the bands of a table, drawn: all, or the first of
            // the one the cut crosses.
            let drawn_lines = match cut {
                Some(cut) if at_part > cut.whole || (at_part == cut.whole && cut.lines == 0) => {
                    break;
                }
                Some(cut) if at_part == cut.whole => Some(cut.lines),
                _ => None,
            };
            let Some((part, _)) = frame.candidates.parts.get(*index) else {
                continue;
            };
            let walked = match laid.as_ref() {
                FramePart::Paragraph(_, walked) => *walked,
                FramePart::Table(..) | FramePart::Floating(..) => 0,
            };
            if self.frame_budget > 0 {
                let start = items.len();
                let at = Point {
                    x: origin.x,
                    y: Pt(origin.y.0 + top),
                };
                let mut anchored = Vec::new();
                let mut past = PastEdges::default();
                match (laid.as_ref(), part.paragraph()) {
                    (FramePart::Paragraph(layout, _), Some(paragraph)) => {
                        self.frames_walked = self.frames_walked.saturating_add(walked);
                        tables::report_bar(paragraph, &part.location, self.fonts);
                        // Its borders, as the frame keeps room for them: the bottom one only
                        // where all its lines are drawn (#597).
                        let below = frame
                            .parts
                            .iter()
                            .skip(at_part + 1)
                            .filter_map(|(index, _, _)| frame.candidates.parts.get(*index))
                            .map(|(part, _)| part)
                            .find(|part| !part.floats);
                        let (top_border, bottom_border, shares_above) =
                            stack_borders(above_part, part, below);
                        let bottom_border = bottom_border.filter(|_| drawn_lines.is_none());
                        let gap = stack_space(self.document, above_part, part);
                        let joined = if shares_above { gap } else { 0.0 };
                        let mut painting = Painting {
                            document: self.document,
                            paragraph,
                            layout,
                            fonts: self.fonts,
                            location: &part.location,
                            background: None,
                            leaders: &mut self.leaders,
                            page: Some(page),
                            floats: Vec::new(),
                            exclusions: None,
                            // Hypothesis: in headers and footers, as no reference shows them,
                            // bar tabs reach only through the lines.
                            bar_reach: (0.0, 0.0),
                        };
                        let lines = 0..drawn_lines.unwrap_or(layout.lines.len());
                        let border = top_border.map_or(0.0, paragraph::border_room);
                        let above = above_part.and_then(Flowed::paragraph).map(Paragraph::props);
                        let space =
                            space_laid_above(self.document, above, paragraph.props(), gap) + border;
                        let gap = painting.paint_shading(
                            lines.clone(),
                            at,
                            (top_border, bottom_border),
                            above.map(|above| (above, joined)),
                            items,
                        );
                        if let Some(gap) = gap {
                            gap.lay(items);
                        }
                        painting.paint_borders(
                            lines.clone(),
                            at,
                            (top_border, bottom_border, joined),
                            items,
                        );
                        painting.paint_with_space_before(lines.clone(), at, space, items);
                        anchored = painting.floats;
                        let (of, drawn) = ((self.document, paragraph), (&**layout, lines));
                        past = past_lines(of, drawn, at, (page.width, page.height), self.fonts);
                    }
                    (FramePart::Table(drawn, ends), _) => {
                        // The bands of a table the cut crosses, closed by the line below the
                        // last.
                        let last = drawn_lines
                            .and_then(|bands| bands.checked_sub(1))
                            .and_then(|last| ends.get(last));
                        let mut table = match last {
                            Some(last) => {
                                let mut table =
                                    drawn.items.get(..last.items).unwrap_or_default().to_vec();
                                let mut closing = last.closing.items.clone();
                                tables::shift(&mut closing, 0.0, last.bottom);
                                table.extend(closing);
                                table
                            }
                            None => drawn.items.clone(),
                        };
                        let floats = matches!(
                            &part.content,
                            Content::Table(table, _) if tables::positioned(table, 0)
                        );
                        let bottom =
                            last.map_or(drawn.height.0, |last| last.bottom + last.closing.height.0);
                        let to = (at, (at.y.0, at.y.0 + bottom));
                        self.put_table(&mut table, to, &page, (&part.location, floats));
                        items.extend(table);
                    }
                    (FramePart::Floating(drawn, edges), _) => {
                        let position = match &part.content {
                            Content::Table(table, _) => table.props().position(),
                            Content::Paragraph(..) => None,
                        };
                        let position = position.copied().unwrap_or_default();
                        let (left, right) = *edges;
                        let height = drawn.height.0;
                        let (x, y) =
                            table_position(&position, &page, (left, right, height), at.y.0);
                        let mut table = drawn.items.clone();
                        let frame = TableFrame::new(&position, (x, y), (left, right), height);
                        let at = Point { x: Pt(x), y: Pt(y) };
                        let to = (at, frame.ends());
                        self.put_table(&mut table, to, &page, (&part.location, true));
                        items.extend(table);
                        frames.push(frame);
                        tables.push(FrameTable {
                            location: part.location.clone(),
                            band: Exclusion::around_table(
                                (x + left, x + right),
                                (y, y + height),
                                &position,
                            ),
                        });
                    }
                    (FramePart::Paragraph(..), None) => {}
                }
                if !part.floats {
                    above_part = Some(part);
                    if items.len() > start {
                        let end = at.y.0 + laid.height();
                        reach = Some(reach.map_or((at.y.0, end), |(top, bottom): (f64, f64)| {
                            (top.min(at.y.0), bottom.max(end))
                        }));
                    }
                }
                let cost: usize = items
                    .iter()
                    .skip(start)
                    .chain(anchored.iter().flat_map(|float| &float.items))
                    .map(drawn)
                    .sum::<usize>()
                    .max(walked)
                    .max(laid.held());
                if cost <= self.frame_budget {
                    self.frame_budget -= cost;
                    floats.extend(anchored);
                    past.report(self.fonts, &part.location);
                    continue;
                }
                items.truncate(start);
            }
            self.frame_budget = 0;
            self.report_frames_left_out();
            break;
        }
        if let Some(first) = tables.first() {
            self.report_overlap(&first.location, frames.iter());
        }
        let across = (origin.x.0, origin.x.0 + width.0);
        let beside =
            reach.and_then(|down| tables.iter().find(|table| table.reaches_into(across, down)));
        if let Some(table) = beside {
            self.fonts.report_once(
                ReportKind::FeatureUnsupported,
                &table.location,
                display::NOT_AROUND_FRAME_FLOATS.to_owned(),
            );
        }
        tables
    }

    /// Reports, once, that headers and footers are left out past what they may draw or lay
    /// out on all pages together.
    fn report_frames_left_out(&mut self) {
        self.fonts.report_once(
            ReportKind::Overflow,
            &Location::default(),
            format!(
                "headers and footers are left out past {MAX_FRAME_DRAWN} glyphs, characters, \
                 shapes and pieces painted, or {MAX_FRAME_LAID} characters and pieces laid out, on \
                 all pages together"
            ),
        );
    }

    /// The area the text is in.
    fn body(&self) -> Result<Body> {
        self.pages
            .last()
            .and_then(|page| page.areas.last())
            .map(|area| area.body)
            .ok_or_else(|| Error::InvalidDocument {
                location: Location::default(),
                problem: "no page to lay out on".to_owned(),
            })
    }

    /// Whether nothing is on the current page yet.
    fn page_is_empty(&self) -> bool {
        self.pages
            .last()
            .is_none_or(|page| page.fragments.is_empty())
    }

    /// Whether no text is in the current area yet.
    fn area_is_empty(&self) -> bool {
        self.pages.last().is_none_or(|page| {
            page.fragments
                .last()
                .is_none_or(|last| last.area + 1 < page.areas.len())
        })
    }

    /// Whether nothing moves text that does not fit in the current area further: it holds
    /// no text, nor notes going on from the area before, which leave the next more room (a
    /// hypothesis, see `footnotes`), and no floating object of a column before reaches into
    /// it (`Pager::objects_reach_in`).
    fn area_is_bare(&self) -> bool {
        self.area_is_empty() && !self.holds_continued_notes() && !self.objects_reach_in()
    }

    /// The current area.
    fn here(&self) -> Place {
        Place {
            page: self.page_count().saturating_sub(1),
            area: self
                .pages
                .last()
                .map_or(0, |page| page.areas.len().saturating_sub(1)),
        }
    }

    /// The footnotes of the current area.
    fn area_notes(&self) -> Option<&AreaNotes<'d>> {
        self.footnotes.last().and_then(|areas| areas.last())
    }

    fn checkpoint(&self, index: usize) -> Checkpoint {
        let page = self.pages.last();
        Checkpoint {
            index,
            pages: self.page_count(),
            areas: page.map_or(0, |page| page.areas.len()),
            items: page.map_or(0, |page| page.items.len()),
            fragments: page.map_or(0, |page| page.fragments.len()),
            floats: page.map_or(0, |page| page.floats.len()),
            exclusions: page.map_or(0, |page| page.exclusions.len()),
            notes: self.area_notes().map_or(0, AreaNotes::len),
            cursor: self.cursor,
            above: self.above,
            next_number: self.next_number,
            leaders: self.leaders,
            frame_budget: self.frame_budget,
            frame_laid_budget: self.frame_laid_budget,
            at_top: self.area_is_bare(),
        }
    }

    /// Goes back to what was laid out at `checkpoint`.
    fn restore(&mut self, checkpoint: Checkpoint) {
        // `keep_from` holds the checkpoint's last page back from the sink.
        debug_assert!(
            checkpoint.pages > self.taken,
            "a checkpoint at page {} goes back past the {} pages handed on",
            checkpoint.pages,
            self.taken
        );
        let held = checkpoint.pages.saturating_sub(self.taken);
        self.pages.truncate(held);
        // The notes the dropped areas reference; the rest of a note going on there stays
        // placed in the area of its reference.
        let mut dropped: Vec<AreaNotes<'d>> = self
            .footnotes
            .drain(held.min(self.footnotes.len())..)
            .flatten()
            .collect();
        if let Some(areas) = self.footnotes.last_mut() {
            dropped.extend(areas.drain(checkpoint.areas.min(areas.len())..));
        }
        for note in dropped.iter().flat_map(AreaNotes::referenced) {
            self.placed.remove(&note);
        }
        if let Some(page) = self.pages.last_mut() {
            page.areas.truncate(checkpoint.areas);
            page.items.truncate(checkpoint.items);
            page.fragments.truncate(checkpoint.fragments);
            page.floats.truncate(checkpoint.floats);
            page.exclusions.truncate(checkpoint.exclusions);
            page.tables
                .retain(|table| table.exclusion < checkpoint.exclusions);
        }
        if let Some(notes) = self.footnotes.last_mut().and_then(|areas| areas.last_mut()) {
            for note in notes.truncate(checkpoint.notes) {
                self.placed.remove(&note);
            }
        }
        self.reset_continued_footnotes();
        self.cursor = checkpoint.cursor;
        self.above = checkpoint.above;
        self.notice = None;
        self.frame_budget = checkpoint.frame_budget;
        self.frame_laid_budget = checkpoint.frame_laid_budget;
        self.next_number = checkpoint.next_number;
        self.leaders = checkpoint.leaders;
    }
}

/// The blocks of the header (`header`) or footer of `kind` of `section`.
fn frame_blocks(section: &Section, header: bool, kind: Kind) -> &[Block] {
    let set = if header {
        section.headers()
    } else {
        section.footers()
    };
    match kind {
        Kind::First => set.first(),
        Kind::Even => set.even(),
        Kind::Primary => set.primary(),
    }
}

/// What laying out `blocks` of `document` again costs, as [`MAX_FRAME_LAID`] counts it:
/// one for each paragraph and each inline, the bytes of their text, the stored results of
/// fields the layout does not compute, and a table's rows, cells and grid columns, nested
/// tables' included. A hidden inline, which is not laid out, costs one.
fn layout_cost(document: &Document, blocks: &[Block]) -> usize {
    blocks
        .iter()
        .map(|block| match block {
            Block::Paragraph(paragraph) => paragraph_cost(document, paragraph, true),
            Block::Table(table) => table_cost(document, table),
        })
        .fold(0, usize::saturating_add)
}

/// [`layout_cost`] of `paragraph`, with the paragraphs of the text boxes it shows when
/// `boxes` holds.
fn paragraph_cost(document: &Document, paragraph: &Paragraph, boxes: bool) -> usize {
    paragraph
        .inlines()
        .iter()
        .map(|inline| inline_cost(document, inline, boxes))
        .fold(1, usize::saturating_add)
}

/// [`layout_cost`] of `inline`. Headers and footers are laid out with field values, so a
/// field the layout computes shows its number, not its stored result; the result of any
/// other field is laid out, and counts (a result holds no fields). An object that shows a
/// text box counts the box's paragraphs when `boxes` holds: they are laid out with the
/// paragraph that holds it, and no box is laid out in a box.
fn inline_cost(document: &Document, inline: &Inline, boxes: bool) -> usize {
    if itemize::hidden(document, inline) {
        return 1;
    }
    match inline {
        Inline::Text { text, .. } => text.len().max(1),
        Inline::Field(field) if !itemize::computed(field.kind()) => field
            .result()
            .iter()
            .map(|inline| inline_cost(document, inline, boxes))
            .fold(1, usize::saturating_add),
        _ => match paragraph::text_box(inline).filter(|_| boxes) {
            Some((text_box, _)) => text_box
                .blocks()
                .iter()
                .map(|block| match block {
                    Block::Paragraph(inner) => paragraph_cost(document, inner, false),
                    // Not laid out, but passed over each time the box is.
                    Block::Table(_) => 1,
                })
                .fold(1, usize::saturating_add),
            None => 1,
        },
    }
}

/// [`layout_cost`] of `table`.
fn table_cost(document: &Document, table: &Table) -> usize {
    table
        .rows()
        .iter()
        .flat_map(|row| row.cells())
        .map(|cell| layout_cost(document, cell.blocks()).saturating_add(1))
        .fold(0, usize::saturating_add)
        .saturating_add(table.rows().len())
        .saturating_add(table.grid().len())
}

/// The page `setup` gives, numbered `number`, as floating objects are positioned on it.
pub(crate) fn page_box(setup: &PageSetup, number: u32) -> PageBox {
    let body = body(setup);
    PageBox {
        width: setup.size().width().0,
        height: setup.size().height().0,
        margins: [
            body.left.0,
            body.top.0,
            body.left.0 + body.width.0,
            body.bottom.0,
        ],
        column: [body.left.0, body.left.0 + body.width.0],
        odd: number % 2 == 1,
    }
}

/// The body of a page of `setup`: inside the margins, the gutter on the left; a
/// negative top or bottom margin is a fixed one of its size (ECMA-376 Part 1, §17.6.11).
pub(crate) fn body(setup: &PageSetup) -> Body {
    let size = setup.size();
    let margins = setup.margins();
    let left = margins.left().0 + margins.gutter().0;
    let right = size.width().0 - margins.right().0;
    let top = margins.top().0.abs();
    let bottom = size.height().0 - margins.bottom().0.abs();
    Body {
        left: Pt(left),
        top: Pt(top),
        width: Pt((right - left).max(0.0)),
        bottom: Pt(bottom),
    }
}

/// The floating object of `layout`'s item `item`, a paragraph's laid out from `paragraph`,
/// if it is one.
fn anchored<'p>(
    layout: &ParagraphLayout,
    paragraph: &'p Paragraph,
    item: usize,
) -> Option<&'p crate::ir::AnchoredObject> {
    let Some(Item::Anchored(path)) = layout.itemized.items.get(item) else {
        return None;
    };
    match inline_at(paragraph.inlines(), path) {
        Some(Inline::Anchored(object)) => Some(object),
        _ => None,
    }
}

/// The floating objects that text wraps around in `lines` of `layout`, a paragraph's laid
/// out from `paragraph`, in order: each line's index, and the object's item.
fn wrapping_objects<'a>(
    layout: &'a ParagraphLayout,
    paragraph: &'a Paragraph,
    lines: Range<usize>,
) -> impl Iterator<Item = (usize, usize)> + 'a {
    let first = lines.start;
    layout
        .lines
        .get(lines)
        .unwrap_or(&[])
        .iter()
        .zip(first..)
        .inspect(|_| count_walked())
        .flat_map(|(line, index)| line.pieces.iter().map(move |piece| (index, piece)))
        .filter_map(move |(index, piece)| match piece.kind {
            PieceKind::Object { item, height: None } => anchored(layout, paragraph, item)
                .filter(|object| object.wrap() != Wrap::None)
                .map(|_| (index, item)),
            _ => None,
        })
}

/// The first item of the first line of `layout` from line `first` on, `top` its top down
/// the page, that cannot be on a page whose body ends at `bottom`, as the lines stand: the
/// first after line `first` whose top is at or below that bottom, or after a line that ends
/// in a page or column break; `None` where all can be.
fn beyond(layout: &ParagraphLayout, first: usize, top: f64, bottom: f64) -> Option<usize> {
    let mut y = top;
    for (index, line) in layout.lines.iter().enumerate().skip(first) {
        count_walked();
        if y + line.above.0 >= bottom - EPSILON && y > top {
            return line.pieces.first().map(item_of);
        }
        if ends_page(line) {
            let next = layout.lines.get(index + 1);
            return next.and_then(|next| next.pieces.first()).map(item_of);
        }
        y += line.advance();
    }
    None
}

/// Whether line `line` of `layout` is before, at or after the one its paragraph's text starts
/// on, where the paragraph begins with page or column breaks (`Itemized::leading`); `None`
/// where it begins with none. The line and the one before it tell, so that a paragraph of many
/// breaks, each of which starts a page, does not walk all of them for every page.
pub(crate) fn beside_text(layout: &ParagraphLayout, line: usize) -> Option<Ordering> {
    let leading = layout.itemized.leading;
    if leading == 0 {
        return None;
    }
    // A line that holds nothing is that of the paragraph mark, after the text.
    let of_text = |line: usize| {
        count_walked();
        let first = layout.lines.get(line).and_then(|line| line.pieces.first());
        first.is_none_or(|piece| item_of(piece) >= leading)
    };
    Some(if !of_text(line) {
        Ordering::Less
    } else if line.checked_sub(1).is_some_and(of_text) {
        Ordering::Greater
    } else {
        Ordering::Equal
    })
}

/// A break that ends an area: after a page break the text goes on on a new page, after a
/// column break in the next area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Break {
    Area,
    Page,
}

impl Break {
    /// The break a line that ends in `end` ends in, if any.
    fn after(end: LineEnd) -> Option<Self> {
        match end {
            LineEnd::PageBreak => Some(Self::Page),
            LineEnd::ColumnBreak => Some(Self::Area),
            _ => None,
        }
    }
}

/// Whether `line` ends in a page or column break, after which the next line starts the
/// next area.
fn ends_page(line: &crate::lines::Line) -> bool {
    Break::after(line.end).is_some()
}

/// The index of the first line of `layout` from line `from` on that starts at item `item`
/// or after it, or the number of its lines where none does.
fn line_from(layout: &ParagraphLayout, from: usize, item: usize) -> usize {
    let lines = layout.lines.get(from..).unwrap_or(&[]);
    for (index, line) in lines.iter().enumerate() {
        count_walked();
        if starts_from(line, item) {
            return from + index;
        }
    }
    layout.lines.len()
}

/// The outline points a page with `exclusions` has left of [`MAX_PAGE_OUTLINE_POINTS`].
fn outline_points_left(exclusions: &[Exclusion]) -> usize {
    MAX_PAGE_OUTLINE_POINTS.saturating_sub(exclusions.iter().map(Exclusion::outline_points).sum())
}

/// Whether `line` starts at item `item` or after it, so that every floating object in it
/// and after it has an item from `item` on.
fn starts_from(line: &crate::lines::Line, item: usize) -> bool {
    line.pieces
        .first()
        .is_some_and(|piece| item_of(piece) >= item)
}

/// The item of `piece`.
fn item_of(piece: &crate::lines::Piece) -> usize {
    match &piece.kind {
        PieceKind::Text { item, .. }
        | PieceKind::Hyphen { item, .. }
        | PieceKind::Tab { item, .. }
        | PieceKind::Break { item }
        | PieceKind::Object { item, .. } => *item,
    }
}

#[cfg(test)]
thread_local! {
    /// How many lines the wrapping of paragraphs around floating objects walked on this
    /// thread: for the tests of its cost.
    static WRAP_WALKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Counts a line the wrapping walks, for the tests of its cost.
fn count_walked() {
    #[cfg(test)]
    WRAP_WALKED.with(|walked| walked.set(walked.get() + 1));
}

/// How many of a paragraph's `rest` lines from line `first` on its page takes, where `fit`
/// of them fit on it, and `breaks` says the last of those ends in a break, after which the
/// rest goes on on the next page; none moves the paragraph to the next page. A paragraph
/// kept on one page, `keep_lines`, that does not fit moves; one taller than a page moves to
/// a new page all the same, and is split there (hypothesis until a Word render,
/// `E-keeplines-long.docx`). With `widow_control`, at least two lines stay at the bottom of
/// a page and go on at the top of the next. On a `bare` page, where nothing moves the
/// paragraph further, the lines that fit, at least one, and of its footnotes what fits,
/// the rest going on on the next page.
fn lines_taken(
    (fit, breaks, rest): (usize, bool, usize),
    (first, keep_lines, widow_control, bare): (usize, bool, bool, bool),
) -> usize {
    if fit == rest || (breaks && fit > 0) {
        return fit;
    }
    if first == 0 && keep_lines && !bare {
        return 0;
    }
    let mut take = fit;
    if widow_control {
        if rest.saturating_sub(take) < 2 {
            take = rest.saturating_sub(2);
        }
        let least = if first == 0 { 2 } else { 1 };
        if take < least {
            take = 0;
        }
    }
    if take == 0 && bare { fit.max(1) } else { take }
}

/// How many of `lines` from `first` on fit between `top` and `bottom`, the room multiple
/// line spacing adds below the text of the last allowed past it, and whether the last of
/// those ends in a page or column break, which ends the page.
fn fitting(lines: &[crate::lines::Line], first: usize, top: f64, bottom: f64) -> (usize, bool) {
    let mut y = top;
    let mut count = 0;
    for line in lines.iter().skip(first) {
        if y + line.advance() - line.below_text.0 > bottom + EPSILON {
            break;
        }
        y += line.advance();
        count += 1;
        if matches!(line.end, LineEnd::PageBreak | LineEnd::ColumnBreak) {
            return (count, true);
        }
    }
    (count, false)
}

#[cfg(test)]
mod tests {
    use officewright_core::PageSize;

    use super::*;
    use crate::ir::{
        BreakClear, Cell, HeaderFooterSet, Inline, LineSpacing, Margins, ParagraphProps, Row,
        RowHeight, RunFonts, RunStyle, RunStyleId, Spacing, Table, VerticalMerge,
    };
    use crate::report::LayoutReport;
    use crate::testing::{book, minimal};

    /// Pages 200 pt high, 300 wide, with 20 pt margins: a body 160 pt high, eight lines
    /// of 20 pt.
    fn setup() -> PageSetup {
        PageSetup::new(PageSize::new(Pt(300.0), Pt(200.0))).with_margins(
            Margins::default()
                .with_top(Pt(20.0))
                .with_bottom(Pt(20.0))
                .with_left(Pt(20.0))
                .with_right(Pt(20.0)),
        )
    }

    /// Spacing of exact 20 pt lines, `before` above and `after` below.
    fn spacing(before: f64, after: f64) -> ParagraphProps {
        ParagraphProps::default().with_spacing(
            Spacing::default()
                .with_line(LineSpacing::Exact(Pt(20.0)))
                .with_before(Pt(before))
                .with_after(Pt(after)),
        )
    }

    /// A paragraph of `lines` lines of `A`, with `props`.
    fn lines(style: RunStyleId, count: usize, props: ParagraphProps) -> Block {
        let mut inlines = Vec::new();
        for line in 0..count {
            if line > 0 {
                inlines.push(Inline::line_break(BreakClear::None, style));
            }
            inlines.push(Inline::text("A", style));
        }
        Paragraph::new(style)
            .with_props(props)
            .with_inlines(inlines)
            .into()
    }

    /// A document of the test font at 10 pt with the sections `make` gives.
    fn document(make: impl Fn(RunStyleId) -> Vec<Section>) -> Document {
        document_in(crate::ir::DocumentSettings::default().compat_mode(), make)
    }

    /// [`document`] in compatibility mode `mode`.
    fn document_in(mode: CompatMode, make: impl Fn(RunStyleId) -> Vec<Section>) -> Document {
        let mut document =
            Document::new(crate::ir::DocumentSettings::default().with_compat_mode(mode));
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        for section in make(style) {
            document.add_section(section);
        }
        document
    }

    fn laid(document: &Document, max_pages: usize) -> (Result<Paginated>, LayoutReport) {
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let laid = paginate(document, &mut fonts, &mut shaper, max_pages);
        (laid, fonts.into_report())
    }

    /// The number of every page the sink took, in order, and the most pages and paragraph
    /// layouts held at once.
    fn held(document: &Document) -> (Vec<u32>, (usize, usize)) {
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let laid = paginate_with(
            document,
            &mut fonts,
            &mut shaper,
            1000,
            (MAX_FRAME_DRAWN, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN),
            Vec::new,
        )
        .expect("pages");
        let numbers = laid.sink.iter().map(|page| page.number).collect();
        (numbers, laid.most_held)
    }

    #[test]
    fn pages_go_to_the_sink_as_soon_as_nothing_can_change_them() {
        // Issue #332: a document's pages are not all held at once, nor the layouts of its
        // paragraphs. Eight 20 pt lines fill a page: 400 paragraphs of a line, and one
        // paragraph of 400 lines, make 50 pages each, held two at a time: the new page and
        // the one before it. A paragraph's layout goes once it is placed.
        let fifty: Vec<u32> = (1..=50).collect();
        let paragraphs = document(|style| {
            one_section(
                (0..400)
                    .map(|_| lines(style, 1, spacing(0.0, 0.0)))
                    .collect(),
            )
        });
        assert_eq!(held(&paragraphs), (fifty.clone(), (2, 1)));
        let paragraph = document(|style| one_section(vec![lines(style, 400, spacing(0.0, 0.0))]));
        assert_eq!(held(&paragraph), (fifty, (2, 1)));
        // A chain of paragraphs kept with the next one holds its pages back while it can
        // still move, since moving it goes back to where it starts: 20 one-line paragraphs
        // kept with the next after 7 others start on page 1 and hold it, with the layouts
        // of the two placed there, until they reach page 2 and move there. Moved once and
        // at the top of a page, the chain cannot move again, so its pages over 2 to 4 go on
        // as they fill, and the 100 paragraphs after it fill 12 more pages, two at a time.
        let chain = document(|style| {
            let mut blocks: Vec<Block> =
                (0..7).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            blocks.extend((0..20).map(|_| lines(style, 1, spacing(0.0, 0.0).with_keep_next(true))));
            blocks.extend((0..100).map(|_| lines(style, 1, spacing(0.0, 0.0))));
            one_section(blocks)
        });
        assert_eq!(held(&chain), ((1..=16).collect(), (2, 2)));
        // A chain from the top of the first page cannot move at all: 400 paragraphs, every
        // one kept with the next, go on two pages at a time (#332's document with keepNext
        // everywhere, which held every page until the chain ended).
        let all_kept = document(|style| {
            one_section(
                (0..400)
                    .map(|_| lines(style, 1, spacing(0.0, 0.0).with_keep_next(true)))
                    .collect(),
            )
        });
        assert_eq!(held(&all_kept), ((1..=50).collect(), (2, 1)));
        // Nor can one paragraph of 400 lines kept with the next at the top of page 1: it
        // holds none of its pages while it is placed.
        let one_kept = document(|style| {
            one_section(vec![lines(
                style,
                400,
                spacing(0.0, 0.0).with_keep_next(true),
            )])
        });
        assert_eq!(held(&one_kept), ((1..=50).collect(), (2, 1)));
        // A table of 400 rows of one line goes on its 50 pages the same way: its pieces are
        // placed like lines.
        let table = document(|style| {
            let row = || {
                Row::default().with_cells(vec![Cell::default().with_blocks([lines(
                    style,
                    1,
                    spacing(0.0, 0.0),
                )])])
            };
            one_section(vec![
                Table::default()
                    .with_grid([Pt(50.0)])
                    .with_rows((0..400).map(|_| row()).collect::<Vec<_>>())
                    .into(),
            ])
        });
        assert_eq!(held(&table), ((1..=50).collect(), (2, 0)));
        // A heading kept with the table after it holds its page only until the table's
        // first row is placed: then the table goes on two pages at a time too.
        let kept = document(|style| {
            let row = || {
                Row::default().with_cells(vec![Cell::default().with_blocks([lines(
                    style,
                    1,
                    spacing(0.0, 0.0),
                )])])
            };
            one_section(vec![
                lines(style, 1, spacing(0.0, 0.0)),
                lines(style, 1, spacing(0.0, 0.0).with_keep_next(true)),
                Table::default()
                    .with_grid([Pt(50.0)])
                    .with_rows((0..400).map(|_| row()).collect::<Vec<_>>())
                    .into(),
            ])
        });
        let (numbers, (pages, _)) = held(&kept);
        assert_eq!((numbers.len(), pages), (51, 2));
    }

    /// A table of `rows` rows of one cell of one line, over a column 100 pt wide; the
    /// first row a header row with `header`.
    fn table_of(style: RunStyleId, rows: usize, header: bool) -> Block {
        let row = |n: usize| {
            let header = header && n == 0;
            let text = if header { "H" } else { "A" };
            Row::default().with_header(header).with_cells(vec![
                Cell::default().with_blocks([Paragraph::new(style)
                    .with_props(spacing(0.0, 0.0))
                    .with_inlines([Inline::text(text, style)])
                    .into()]),
            ])
        };
        Table::default()
            .with_grid([Pt(100.0)])
            .with_rows((0..rows).map(row).collect::<Vec<_>>())
            .into()
    }

    #[test]
    fn a_paragraph_kept_with_a_table_goes_with_its_first_row() {
        // Seven lines, then a heading kept with the next on the last line of page 1, then a
        // table whose first row is two lines: the row does not fit, so the heading goes to
        // page 2 with it.
        let moved = document(|style| {
            let mut blocks: Vec<Block> =
                (0..7).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            blocks.push(lines(style, 1, spacing(0.0, 0.0).with_keep_next(true)));
            let cell = Cell::default().with_blocks([lines(style, 2, spacing(0.0, 0.0))]);
            blocks.push(
                Table::default()
                    .with_grid([Pt(100.0)])
                    .with_rows(vec![Row::default().with_cells(vec![cell])])
                    .into(),
            );
            one_section(blocks)
        });
        let moved = pages(&moved);
        assert_eq!(moved[0].len(), 7);
        assert_eq!(moved[1], [(7, 0..1, 20.0), (8, 0..1, 40.0)]);
        // A heading at the top of a page cannot move: the table's first row of eight lines,
        // which stays on one page, goes to the next page without it, and the split is
        // reported.
        let split = document(|style| {
            let cell = Cell::default().with_blocks([lines(style, 8, spacing(0.0, 0.0))]);
            one_section(vec![
                lines(style, 1, spacing(0.0, 0.0).with_keep_next(true)),
                Table::default()
                    .with_grid([Pt(100.0)])
                    .with_rows(vec![
                        Row::default().with_cant_split(true).with_cells(vec![cell]),
                    ])
                    .into(),
            ])
        });
        let (laid, report) = laid(&split, 100);
        assert_eq!(laid.expect("pages").pages.len(), 2);
        assert!(
            messages(&report)
                .iter()
                .any(|message| message.starts_with("paragraphs kept with the next one")),
            "{report:?}"
        );
    }

    #[test]
    fn repeated_header_rows_are_laid_out_once_and_drawn_within_what_page_headers_may_draw() {
        // Header rows are laid out once to be repeated, so that a `PAGE` field in them
        // shows the number of the page they were laid out for, and that is reported.
        // Twenty rows after a header row with a `PAGE` field: "1" on page 1, as the table
        // starts there, then "2" on pages 2 and 3.
        let numbered = |budgets: (usize, usize, usize)| {
            let document = document(|style| {
                let header = Row::default().with_header(true).with_cells(vec![
                    Cell::default().with_blocks([Paragraph::new(style)
                        .with_props(spacing(0.0, 0.0))
                        .with_inlines([Inline::Field(crate::ir::Field::new(
                            FieldKind::Page,
                            style,
                        ))])
                        .into()]),
                ]);
                let mut rows = vec![header];
                rows.extend((0..20).map(|_| row_of(style, &[1], false)));
                one_section(vec![table_with(rows, 0.0).into()])
            });
            let book = book(vec![minimal()]);
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            let laid = paginate_with(&document, &mut fonts, &mut shaper, 100, budgets, Vec::new)
                .expect("pages");
            let firsts: Vec<Option<String>> = laid
                .sink
                .iter()
                .map(|page| {
                    page.items.iter().find_map(|item| match item {
                        DisplayItem::Glyphs(run) => {
                            Some(run.clusters.iter().map(|c| c.text.as_str()).collect())
                        }
                        _ => None,
                    })
                })
                .collect();
            (firsts, messages(&fonts.into_report()))
        };
        let left_out = "table header rows are not repeated past";
        let field = "a PAGE field in table header rows repeated";
        let has = |report: &[String], start: &str| {
            report.iter().any(|message| message.starts_with(start))
        };
        let shown = |texts: [&str; 3]| texts.map(|text| Some(text.to_owned())).to_vec();
        let all = (MAX_FRAME_DRAWN, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN);
        let (firsts, report) = numbered(all);
        assert_eq!(firsts, shown(["1", "2", "2"]));
        assert!(has(&report, field) && !has(&report, left_out), "{report:?}");
        // They draw within a budget of their own, not that of page headers and footers:
        // with none for those, they are repeated all the same.
        let (firsts, _) = numbered((0, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN));
        assert_eq!(firsts, shown(["1", "2", "2"]));
        // Past what table rows may draw again, they are not repeated, and that is
        // reported: with nothing to draw, not on page 2.
        let (firsts, report) = numbered((MAX_FRAME_DRAWN, MAX_FRAME_LAID, 0));
        assert_eq!(firsts, shown(["1", "A", "A"]));
        assert!(has(&report, left_out), "{report:?}");
    }

    #[test]
    fn header_rows_are_repeated_only_on_pages_where_they_leave_room() {
        // Header rows are repeated on a page only where they leave room for the least of
        // the row after them; on a page where they do not, they are left out, and that is
        // reported. Each case: the pages' fragments and the copies of the header rows.
        let laid = |rows: &dyn Fn(RunStyleId) -> Vec<Row>| {
            let document = document(|style| one_section(vec![table_with(rows(style), 0.0).into()]));
            let book = book(vec![minimal()]);
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            let laid = paginate_with(
                &document,
                &mut fonts,
                &mut shaper,
                100,
                (MAX_FRAME_DRAWN, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN),
                Vec::new,
            )
            .expect("pages");
            let counts: Vec<usize> = laid.sink.iter().map(|page| page.fragments.len()).collect();
            let noted = messages(&fonts.into_report())
                .iter()
                .any(|message| message.starts_with("table header rows are not repeated on a page"));
            (counts, laid.headers_copied, noted)
        };
        // A header row of eight lines fills a page: not repeated above the ten rows of a
        // line after it, eight on page 2 and two on page 3.
        let full = laid(&|style| {
            let mut rows = vec![row_of(style, &[8], false).with_header(true)];
            rows.extend((0..10).map(|_| row_of(style, &[1], false)));
            rows
        });
        assert_eq!(full, (vec![1, 8, 2], 0, true));
        // A header row of a line, ten rows, a row of an exact height taller than a page,
        // and twenty rows: the header row is left off the page of the tall row only, and
        // comes back on the pages after it.
        let back = laid(&|style| {
            let mut rows = vec![row_of(style, &[1], false).with_header(true)];
            rows.extend((0..10).map(|_| row_of(style, &[1], false)));
            rows.push(row_of(style, &[1], false).with_height(RowHeight::Exact(Pt(300.0))));
            rows.extend((0..20).map(|_| row_of(style, &[1], false)));
            rows
        });
        assert_eq!(back, (vec![8, 4, 1, 8, 8, 7], 4, true));
        // A row of ten lines cut below a header row of a line: the header row and seven
        // lines on page 1, and again above the three lines left on page 2, which need the
        // room of their first line only.
        let cut = laid(&|style| {
            vec![
                row_of(style, &[1], false).with_header(true),
                row_of(style, &[10], false),
            ]
        });
        assert_eq!(cut, (vec![2, 2], 1, false));
        // A row of seven lines, then one of ten not yet started on page 2: the header row
        // is repeated above the first lines of each.
        let unstarted = laid(&|style| {
            vec![
                row_of(style, &[1], false).with_header(true),
                row_of(style, &[7], false),
                row_of(style, &[10], false),
            ]
        });
        assert_eq!(unstarted, (vec![2, 2, 2], 2, false));
        // A paragraph kept on one page (`w:keepLines`) of twenty lines, taller than a
        // page, is cut all the same on pages that hold nothing else, also below the header
        // row repeated there: so the header row is repeated on each of them.
        let kept = laid(&|style| {
            let cell = Cell::default().with_blocks([lines(
                style,
                20,
                spacing(0.0, 0.0)
                    .with_widow_control(false)
                    .with_keep_lines(true),
            )]);
            vec![
                row_of(style, &[1], false).with_header(true),
                Row::default().with_cells(vec![cell]),
            ]
        });
        assert_eq!(kept, (vec![1, 2, 2, 2], 3, false));
        // A row of two cells, one a line of 150 pt, the other five lines, after a page of
        // a header row and seven rows: the header row is repeated on page 2 above the five
        // lines, the tall line waiting for page 3, where it goes alone.
        let tall_line = |style, height: f64| {
            Paragraph::new(style)
                .with_props(
                    ParagraphProps::default()
                        .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(height)))),
                )
                .with_inlines([Inline::text("A", style)])
                .into()
        };
        let waiting = laid(&|style| {
            let mut rows = vec![row_of(style, &[1], false).with_header(true)];
            rows.extend((0..7).map(|_| row_of(style, &[1], false)));
            rows.push(Row::default().with_cells(vec![
                Cell::default().with_blocks([tall_line(style, 150.0)]),
                Cell::default().with_blocks([lines(
                    style,
                    5,
                    spacing(0.0, 0.0).with_widow_control(false),
                )]),
            ]));
            rows
        });
        assert_eq!(waiting, (vec![8, 2, 1], 1, true));
        // A header row of seven lines above a row of four: each page has room for the
        // header row and one line, so the header row is repeated on each.
        let one_line = laid(&|style| {
            vec![
                row_of(style, &[7], false).with_header(true),
                row_of(style, &[4], false),
            ]
        });
        assert_eq!(one_line, (vec![2, 2, 2, 2], 3, false));
        // A cell of a line of 100 pt and then ten lines, below a header row of four lines:
        // the tall line goes alone with three lines on page 2, and the header row comes
        // back above the lines after it, measured from where the cell goes on.
        let from_where = laid(&|style| {
            vec![
                row_of(style, &[4], false).with_header(true),
                Row::default().with_cells(vec![Cell::default().with_blocks(vec![
                    tall_line(style, 100.0),
                    lines(style, 10, spacing(0.0, 0.0).with_widow_control(false)),
                ])]),
            ]
        });
        assert_eq!(from_where, (vec![1, 1, 2, 2], 2, true));
        // A cell's margins count: a line with a top margin of 10 pt does not fit below a
        // header row of seven lines, so the header row is left off.
        let margins = laid(&|style| {
            use crate::ir::CellMargins;

            let cell = Cell::default()
                .with_margins(Some(CellMargins::default().with_top(Pt(10.0))))
                .with_blocks([lines(style, 1, spacing(0.0, 0.0))]);
            vec![
                row_of(style, &[7], false).with_header(true),
                Row::default().with_cells(vec![cell]),
            ]
        });
        assert_eq!(margins, (vec![1, 1], 0, true));
        // Where no cell can end a page before its paragraph's end, the first line of each
        // decides: a paragraph of three lines kept on one page, below a header row of
        // seven lines, is cut a line a page below the header row repeated.
        let kept_lines = |style, count| -> Block {
            lines(
                style,
                count,
                spacing(0.0, 0.0)
                    .with_widow_control(false)
                    .with_keep_lines(true),
            )
        };
        let a_line = laid(&|style| {
            vec![
                row_of(style, &[7], false).with_header(true),
                Row::default()
                    .with_cells(vec![Cell::default().with_blocks([kept_lines(style, 3)])]),
            ]
        });
        assert_eq!(a_line, (vec![1, 2, 2, 2], 3, false));
        // Measured from where the cell goes on: a line of 100 pt, then ten lines kept on one
        // page, below a header row of four lines. The tall line goes alone on page 2, and
        // the header row comes back above the kept lines, four, four and two a page.
        let goes_on = laid(&|style| {
            vec![
                row_of(style, &[4], false).with_header(true),
                Row::default().with_cells(vec![
                    Cell::default()
                        .with_blocks(vec![tall_line(style, 100.0), kept_lines(style, 10)]),
                ]),
            ]
        });
        assert_eq!(goes_on, (vec![1, 1, 2, 2, 2], 3, true));
        // A cell that waits takes its margins: a row of two cells, a line, and a line with
        // margins of 11 pt above and below, after a page of a header row of seven lines and
        // a row. Below the header row the second cell would run off, so the header row is
        // left off page 2, which holds the row whole; without header rows, the row is not
        // cut where that cell's margins do not fit, and goes whole to page 2.
        let margined = |style| {
            use crate::ir::CellMargins;

            let wide = CellMargins::default()
                .with_top(Pt(11.0))
                .with_bottom(Pt(11.0));
            Row::default().with_cells(vec![
                Cell::default().with_blocks([lines(style, 1, spacing(0.0, 0.0))]),
                Cell::default().with_margins(Some(wide)).with_blocks([lines(
                    style,
                    1,
                    spacing(0.0, 0.0),
                )]),
            ])
        };
        let waits = laid(&|style| {
            vec![
                row_of(style, &[7], false).with_header(true),
                row_of(style, &[1], false),
                margined(style),
            ]
        });
        assert_eq!(waits, (vec![2, 1], 0, true));
        let no_header = laid(&|style| {
            let mut rows: Vec<Row> = (0..7).map(|_| row_of(style, &[1], false)).collect();
            rows.push(margined(style));
            rows
        });
        assert_eq!(no_header, (vec![7, 1], 0, false));
        // A row that stays on one page (`w:cantSplit`), of a line of 150 pt and five lines,
        // fits a page alone but not below the header row: the header row is left off page 2,
        // which holds the row whole.
        let kept_whole = laid(&|style| {
            let mut rows = vec![row_of(style, &[1], false).with_header(true)];
            rows.extend((0..7).map(|_| row_of(style, &[1], false)));
            rows.push(Row::default().with_cant_split(true).with_cells(vec![
                Cell::default().with_blocks([tall_line(style, 150.0)]),
                Cell::default().with_blocks([lines(style, 5, spacing(0.0, 0.0))]),
            ]));
            rows
        });
        assert_eq!(kept_whole, (vec![8, 1], 0, true));
        // One taller than a page, of ten lines, is cut below the header row repeated: seven
        // lines on page 2, three on page 3.
        let kept_tall = laid(&|style| {
            let mut rows = vec![row_of(style, &[1], false).with_header(true)];
            rows.extend((0..7).map(|_| row_of(style, &[1], false)));
            rows.push(row_of(style, &[10], false).with_cant_split(true));
            rows
        });
        assert_eq!(kept_tall, (vec![8, 2, 2], 2, false));
        // A cell that has ended still takes its margins on the pages its row goes on to: a
        // line with margins of 50 pt above and below, beside thirty lines, after a page of
        // a header row of seven lines and a row. The header row is left off every page of
        // the row, as it and the ended cell's margins leave no room for a line. The top
        // margin is the row's, so the thirty lines start 50 pt down on every page too, as
        // Word moves the text of every cell of a row down by one cell's top margin
        // (`tables::Prepared::lay_out_cell`; that it does so on every page of a row cut
        // over pages is a hypothesis until a Word render).
        let ended = laid(&|style| {
            use crate::ir::CellMargins;

            let wide = CellMargins::default()
                .with_top(Pt(50.0))
                .with_bottom(Pt(50.0));
            vec![
                row_of(style, &[7], false).with_header(true),
                row_of(style, &[1], false),
                Row::default().with_cells(vec![
                    Cell::default().with_margins(Some(wide)).with_blocks([lines(
                        style,
                        1,
                        spacing(0.0, 0.0),
                    )]),
                    Cell::default().with_blocks([lines(
                        style,
                        30,
                        spacing(0.0, 0.0).with_widow_control(false),
                    )]),
                ]),
            ]
        });
        assert_eq!(ended, (vec![2, 1, 1, 1, 1, 1, 1], 0, true));
        // Each cell's first piece is measured from where it goes on, down to where a page
        // may end there: two cells, a line of 100 pt then ten lines, and a line of 100 pt
        // then one of 120 pt, below a header row of four lines.
        let pieces = laid(&|style| {
            vec![
                row_of(style, &[4], false).with_header(true),
                Row::default().with_cells(vec![
                    Cell::default().with_blocks(vec![
                        tall_line(style, 100.0),
                        lines(style, 10, spacing(0.0, 0.0).with_widow_control(false)),
                    ]),
                    Cell::default()
                        .with_blocks(vec![tall_line(style, 100.0), tall_line(style, 120.0)]),
                ]),
            ]
        });
        assert_eq!(pieces, (vec![1, 1, 2, 2, 1], 2, true));
        // Three lines kept together beside a line of 30 pt, below a header row of seven
        // lines: neither cell's first piece fits below it, so the row goes whole to page 2.
        let together = laid(&|style| {
            vec![
                row_of(style, &[7], false).with_header(true),
                Row::default().with_cells(vec![
                    Cell::default().with_blocks([kept_lines(style, 3)]),
                    Cell::default().with_blocks([tall_line(style, 30.0)]),
                ]),
            ]
        });
        assert_eq!(together, (vec![1, 1], 0, true));
    }

    #[test]
    fn a_least_height_is_filled_as_far_as_the_page_leaves_room() {
        // A row of a line at least 150 pt high after a page of a header row and seven rows:
        // on page 2 below the header row it is 140 pt high, all the room left; alone on a
        // page, a row at least 200 pt high is 160 pt, the page's body. Neither runs off.
        let heights = |rows: &dyn Fn(RunStyleId) -> Vec<Row>, border: f64| {
            let document =
                document(|style| one_section(vec![table_with(rows(style), border).into()]));
            let (on_pages, report) = laid(&document, 100);
            let heights: Vec<Vec<f64>> = on_pages
                .expect("pages")
                .pages
                .iter()
                .map(|page| page.fragments.iter().map(|f| f.height.0).collect())
                .collect();
            let off = messages(&report)
                .iter()
                .any(|message| message.starts_with("table rows are taller than the body"));
            (heights, off)
        };
        let least = |style, height: f64| {
            row_of(style, &[1], false).with_height(RowHeight::AtLeast(Pt(height)))
        };
        let (pages, off) = heights(
            &|style| {
                let mut rows = vec![row_of(style, &[1], false).with_header(true)];
                rows.extend((0..7).map(|_| row_of(style, &[1], false)));
                rows.push(least(style, 150.0));
                rows.extend((0..3).map(|_| row_of(style, &[1], false)));
                rows
            },
            0.0,
        );
        assert_eq!(pages.get(1), Some(&vec![20.0, 140.0]));
        assert!(!off);
        let (pages, off) = heights(&|style| vec![least(style, 200.0)], 0.0);
        assert_eq!((pages, off), (vec![vec![160.0]], false));
        // With 2 pt borders, the filled row leaves room for the line that closes the page:
        // the header row 22 pt, the row 136 pt with its border above, the closing 2 pt.
        let (pages, _) = heights(
            &|style| {
                let mut rows = vec![row_of(style, &[1], false).with_header(true)];
                rows.extend((0..6).map(|_| row_of(style, &[1], false)));
                rows.push(least(style, 150.0));
                rows.extend((0..3).map(|_| row_of(style, &[1], false)));
                rows
            },
            2.0,
        );
        assert_eq!(pages.get(1), Some(&vec![22.0, 136.0]));
        // On a page that holds something else, the row is not filled: it moves.
        let after_line = document(|style| {
            one_section(vec![
                lines(style, 1, spacing(0.0, 0.0)),
                table_with(vec![least(style, 150.0)], 0.0).into(),
            ])
        });
        assert_eq!(pages_of(&after_line), [vec![20.0], vec![150.0]]);
        // The border between header rows and the row after them is counted once: with
        // 2 pt borders, a header row (22 pt) and a row of a line of 133 pt (137 pt with its
        // borders) fill page 2 to 159 pt.
        let (pages, _) = heights(
            &|style| {
                let tall = Row::default().with_cells(vec![
                    Cell::default().with_blocks([Paragraph::new(style)
                        .with_props(ParagraphProps::default().with_spacing(
                            Spacing::default().with_line(LineSpacing::Exact(Pt(133.0))),
                        ))
                        .with_inlines([Inline::text("A", style)])
                        .into()]),
                ]);
                let mut rows = vec![row_of(style, &[1], false).with_header(true)];
                rows.extend((0..6).map(|_| row_of(style, &[1], false)));
                rows.push(tall);
                rows
            },
            2.0,
        );
        assert_eq!(pages.get(1).map(Vec::len), Some(2));
        // A line of 135 pt does not fit there: the header row is left off page 2.
        let (pages, _) = heights(
            &|style| {
                let tall = Row::default().with_cells(vec![
                    Cell::default().with_blocks([Paragraph::new(style)
                        .with_props(ParagraphProps::default().with_spacing(
                            Spacing::default().with_line(LineSpacing::Exact(Pt(135.0))),
                        ))
                        .with_inlines([Inline::text("A", style)])
                        .into()]),
                ]);
                let mut rows = vec![row_of(style, &[1], false).with_header(true)];
                rows.extend((0..6).map(|_| row_of(style, &[1], false)));
                rows.push(tall);
                rows
            },
            2.0,
        );
        assert_eq!(pages.get(1).map(Vec::len), Some(1));
        // The border below the header rows is the line between them and the next row, not
        // the table's top border: with a top border of 6 pt and others of 2 pt, a header row
        // (28 pt with the line below it) and a row of a line of 132 pt (136 pt) do not fit.
        let top_border = document(|style| {
            use crate::ir::{Border, BorderSide, TableBorders, TableLayout, TableProps};

            let line = |width: f64| BorderSide::Line(Border::default().with_width(Pt(width)));
            let borders = TableBorders::default()
                .with_top(line(6.0))
                .with_start(line(2.0))
                .with_bottom(line(2.0))
                .with_end(line(2.0))
                .with_inside_horizontal(line(2.0))
                .with_inside_vertical(line(2.0));
            let tall =
                Row::default().with_cells(vec![
                    Cell::default().with_blocks([Paragraph::new(style)
                        .with_props(ParagraphProps::default().with_spacing(
                            Spacing::default().with_line(LineSpacing::Exact(Pt(132.0))),
                        ))
                        .with_inlines([Inline::text("A", style)])
                        .into()]),
                ]);
            let mut rows = vec![row_of(style, &[1], false).with_header(true)];
            rows.extend((0..6).map(|_| row_of(style, &[1], false)));
            rows.push(tall);
            let table = Table::default()
                .with_grid([Pt(100.0)])
                .with_props(
                    TableProps::default()
                        .with_layout(TableLayout::Fixed)
                        .with_borders(borders),
                )
                .with_rows(rows);
            one_section(vec![table.into()])
        });
        assert_eq!(pages_of(&top_border).get(1).map(Vec::len), Some(1));
    }

    /// The heights of the fragments of each page of `document`.
    fn pages_of(document: &Document) -> Vec<Vec<f64>> {
        let (on_pages, _) = laid(document, 100);
        on_pages
            .expect("pages")
            .pages
            .iter()
            .map(|page| page.fragments.iter().map(|f| f.height.0).collect())
            .collect()
    }

    #[test]
    fn a_cut_row_draws_its_borders_again_within_what_table_rows_may_draw_again() {
        // A row cut over pages draws its borders again on every page, within what table
        // rows may draw again on later pages; past it, its later pieces are drawn without
        // them, and that is reported. A row of twenty lines with 2 pt borders.
        let drawn = |budget: usize| {
            let document = document(|style| {
                one_section(vec![
                    table_with(vec![row_of(style, &[20], false)], 2.0).into(),
                ])
            });
            let book = book(vec![minimal()]);
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            let laid = paginate_with(
                &document,
                &mut fonts,
                &mut shaper,
                100,
                (MAX_FRAME_DRAWN, MAX_FRAME_LAID, budget),
                Vec::new,
            )
            .expect("pages");
            let lines: Vec<usize> = laid
                .sink
                .iter()
                .map(|page| {
                    page.items
                        .iter()
                        .filter(|item| matches!(item, DisplayItem::Line(_)))
                        .count()
                })
                .collect();
            let noted = messages(&fonts.into_report()).iter().any(|message| {
                message.starts_with("the shading and borders of table rows cut over pages")
            });
            (lines, noted)
        };
        // Each piece: the border above, the line below, and the two vertical borders.
        assert_eq!(drawn(tables::MAX_TABLE_REDRAWN), (vec![4, 4, 4], false));
        // With room for one page's borders again: page 2 has them, page 3 not.
        assert_eq!(drawn(4), (vec![4, 4, 0], true));
    }

    #[test]
    fn a_nested_table_is_cut_between_its_rows_inside_the_row_it_is_in() {
        // Word's render of `E-table-row-split-nested.docx`: the outer row is cut where its
        // content is, the nested table between its rows; each level is closed by a border
        // on page 1, the outer outermost, and opened by one on page 2. The empty paragraph
        // after the nested table, which ends the cell, takes no room. 2 pt borders, a line
        // and a nested table of ten rows of a line: the line and six rows on page 1.
        let document = document(|style| {
            let nested = table_with((0..10).map(|_| row_of(style, &[1], false)).collect(), 2.0);
            let cell = Cell::default().with_blocks(vec![
                lines(style, 1, spacing(0.0, 0.0)),
                nested.into(),
                Paragraph::new(style).with_props(spacing(0.0, 0.0)).into(),
            ]);
            one_section(vec![
                table_with(vec![Row::default().with_cells(vec![cell])], 2.0).into(),
            ])
        });
        let (on_pages, report) = laid(&document, 100);
        let on_pages = on_pages.expect("pages");
        let horizontal = |page: &Page| -> Vec<f64> {
            let mut lines: Vec<f64> = page
                .items
                .iter()
                .filter_map(|item| match item {
                    DisplayItem::Line(line) if line.from.y == line.to.y => Some(line.from.y.0),
                    _ => None,
                })
                .collect();
            lines.sort_by(f64::total_cmp);
            lines
        };
        assert_eq!(on_pages.pages.len(), 2);
        assert_eq!(
            horizontal(&on_pages.pages[0]),
            [21.0, 43.0, 65.0, 87.0, 109.0, 131.0, 153.0, 175.0, 177.0]
        );
        assert_eq!(baselines(&on_pages.pages[0], 1000.0).0.len(), 7);
        assert_eq!(
            horizontal(&on_pages.pages[1]),
            [21.0, 23.0, 45.0, 67.0, 89.0, 111.0, 113.0]
        );
        assert!(messages(&report).is_empty(), "{report:?}");
    }

    #[test]
    fn what_is_not_cut_as_word_cuts_it_is_reported() {
        // Rows that a vertically merged cell of two lines ties together go to the next page
        // whole.
        let merged = document(|style| {
            let cell = |merge, count| {
                Cell::default()
                    .with_vertical_merge(merge)
                    .with_blocks([lines(style, count, spacing(0.0, 0.0))])
            };
            let rows = vec![
                Row::default().with_cells(vec![cell(VerticalMerge::Restart, 2)]),
                Row::default().with_cells(vec![cell(VerticalMerge::Continue, 0)]),
            ];
            let mut blocks: Vec<Block> =
                (0..7).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            blocks.push(table_with(rows, 0.0).into());
            blocks.push(table_with(vec![row_of(style, &[1], false)], 0.0).into());
            one_section(blocks)
        });
        let (_, report) = laid(&merged, 100);
        assert!(
            messages(&report)
                .iter()
                .any(|message| message.starts_with("rows that a vertically merged cell ties")),
            "{report:?}"
        );
        // A nested table with a header row, cut over two pages, does not repeat it.
        let nested = document(|style| {
            let mut rows = vec![row_of(style, &[1], false).with_header(true)];
            rows.extend((0..10).map(|_| row_of(style, &[1], false)));
            let cell = Cell::default().with_blocks(vec![
                table_with(rows, 0.0).into(),
                Paragraph::new(style).into(),
            ]);
            one_section(vec![
                table_with(vec![Row::default().with_cells(vec![cell])], 0.0).into(),
            ])
        });
        let (on_pages, report) = laid(&nested, 100);
        assert_eq!(on_pages.expect("pages").pages.len(), 2);
        assert!(
            messages(&report)
                .iter()
                .any(|message| message.starts_with("header rows of a table in a table cell")),
            "{report:?}"
        );
    }

    #[test]
    fn rows_of_an_exact_height_or_of_more_cells_than_word_holds_move_whole() {
        // A row of an exact height of three lines does not fit in the two lines left after
        // six: it goes to page 2 whole.
        let exact = document(|style| {
            let mut blocks: Vec<Block> =
                (0..6).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            let row = row_of(style, &[3], false).with_height(RowHeight::Exact(Pt(60.0)));
            blocks.push(table_with(vec![row], 0.0).into());
            one_section(blocks)
        });
        assert_eq!(pages(&exact)[1], [(6, 0..1, 20.0)]);
        // A row is cut with 63 cells, Word's most; one of 64 goes to page 2 whole, and
        // that is reported, since it would draw its cells again on every page.
        let wide = |cells: usize| {
            let document = document(|style| {
                let mut blocks: Vec<Block> =
                    (0..6).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
                let row = row_of(style, &vec![3; cells], false);
                blocks.push(table_with(vec![row], 0.0).into());
                one_section(blocks)
            });
            let (on_pages, report) = laid(&document, 100);
            let first = on_pages.expect("pages").pages[0].fragments.len();
            let noted = messages(&report)
                .iter()
                .any(|message| message.starts_with("table rows of more than 63 cells"));
            (first, noted)
        };
        assert_eq!(wide(63), (7, false));
        assert_eq!(wide(64), (6, true));
        // Nor is a row of one cell under a row whose cells alternate a bottom border and
        // none, when the line between them has more segments than two rows of Word's make
        // (127): 300 cells give 150; 63 give 32, and the row is cut.
        let beside = |cells: usize| {
            use crate::ir::{Border, BorderSide, CellBorders};

            let document = document(|style| {
                let mut blocks: Vec<Block> =
                    (0..5).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
                let line = BorderSide::Line(Border::default().with_width(Pt(1.0)));
                let above = Row::default().with_cells(
                    (0..cells)
                        .map(|index| {
                            let bottom = if index % 2 == 0 {
                                line
                            } else {
                                BorderSide::None
                            };
                            Cell::default()
                                .with_borders(CellBorders::default().with_bottom(bottom))
                                .with_blocks([lines(style, 1, spacing(0.0, 0.0))])
                        })
                        .collect::<Vec<_>>(),
                );
                let rows = vec![above, row_of(style, &[3], false)];
                blocks.push(table_with(rows, 0.0).into());
                one_section(blocks)
            });
            let (on_pages, report) = laid(&document, 100);
            let first = on_pages.expect("pages").pages[0].fragments.len();
            let noted = messages(&report)
                .iter()
                .any(|message| message.starts_with("table rows of more than 63 cells"));
            (first, noted)
        };
        assert_eq!(beside(63), (7, false));
        assert_eq!(beside(300), (6, true));
        // The same with the row of many cells below the row of one cell, whose top borders
        // alternate.
        let below = |cells: usize| {
            use crate::ir::{Border, BorderSide, CellBorders};

            let document = document(|style| {
                let mut blocks: Vec<Block> =
                    (0..6).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
                let line = BorderSide::Line(Border::default().with_width(Pt(1.0)));
                let after = Row::default().with_cells(
                    (0..cells)
                        .map(|index| {
                            let top = if index % 2 == 0 {
                                line
                            } else {
                                BorderSide::None
                            };
                            Cell::default()
                                .with_borders(CellBorders::default().with_top(top))
                                .with_blocks([lines(style, 1, spacing(0.0, 0.0))])
                        })
                        .collect::<Vec<_>>(),
                );
                let rows = vec![row_of(style, &[3], false), after];
                blocks.push(table_with(rows, 0.0).into());
                one_section(blocks)
            });
            let (on_pages, report) = laid(&document, 100);
            let first = on_pages.expect("pages").pages[0].fragments.len();
            let noted = messages(&report)
                .iter()
                .any(|message| message.starts_with("table rows of more than 63 cells"));
            (first, noted)
        };
        assert_eq!(below(63), (7, false));
        assert_eq!(below(300), (6, true));
    }

    #[test]
    fn a_cell_keeps_lines_together_as_the_body_does_and_moved_rows_show_their_page() {
        // A paragraph kept on one page (`w:keepLines`) is not cut in a cell: five lines
        // after six go to page 2 whole.
        let kept = document(|style| {
            let mut blocks: Vec<Block> =
                (0..6).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            let cell = Cell::default().with_blocks([lines(
                style,
                5,
                spacing(0.0, 0.0)
                    .with_widow_control(false)
                    .with_keep_lines(true),
            )]);
            let row = Row::default().with_cells(vec![cell]);
            blocks.push(table_with(vec![row], 0.0).into());
            one_section(blocks)
        });
        assert_eq!(pages(&kept)[1], [(6, 0..1, 20.0)]);
        // A row that goes to the next page whole is laid out with that page's field values:
        // a `PAGE` field after seven lines shows "2".
        let numbered = |cut: bool| {
            let document = document(|style| {
                let mut blocks: Vec<Block> =
                    (0..7).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
                let field = Paragraph::new(style)
                    .with_props(spacing(0.0, 0.0))
                    .with_inlines([Inline::Field(crate::ir::Field::new(FieldKind::Page, style))])
                    .into();
                // Cut: two lines first, of which one fits on page 1, the field on page 2.
                let count = if cut { 2 } else { 1 };
                let cell = Cell::default().with_blocks(vec![
                    lines(style, count, spacing(0.0, 0.0).with_widow_control(false)),
                    field,
                ]);
                let row = Row::default().with_cant_split(!cut).with_cells(vec![cell]);
                blocks.push(table_with(vec![row], 0.0).into());
                one_section(blocks)
            });
            let (on_pages, report) = laid(&document, 100);
            let texts: Vec<String> = on_pages.expect("pages").pages[1]
                .items
                .iter()
                .filter_map(|item| match item {
                    DisplayItem::Glyphs(run) => {
                        Some(run.clusters.iter().map(|c| c.text.as_str()).collect())
                    }
                    _ => None,
                })
                .collect();
            let noted = messages(&report)
                .iter()
                .any(|message| message.starts_with("a PAGE field in a table row cut"));
            (texts.last().cloned(), noted)
        };
        assert_eq!(numbered(false), (Some("2".to_owned()), false));
        // A row cut over pages keeps the values of the page it starts on: reported.
        assert_eq!(numbered(true), (Some("1".to_owned()), true));
    }

    #[test]
    fn lines_kept_together_that_take_more_than_a_page_fill_the_pages_they_go_on() {
        // A paragraph kept on one page (`w:keepLines`) of twenty lines cannot be: on the
        // pages it goes on to it takes as many lines as fit, eight, then four, beside a
        // cell of three lines that page 1 takes.
        let document = document(|style| {
            let kept = Cell::default().with_blocks([lines(
                style,
                20,
                spacing(0.0, 0.0)
                    .with_widow_control(false)
                    .with_keep_lines(true),
            )]);
            let short = Cell::default().with_blocks([lines(style, 3, spacing(0.0, 0.0))]);
            let row = Row::default().with_cells(vec![kept, short]);
            one_section(vec![table_with(vec![row], 0.0).into()])
        });
        let (on_pages, _) = laid(&document, 100);
        let per_page: Vec<usize> = on_pages
            .expect("pages")
            .pages
            .iter()
            .map(|page| baselines(page, 120.0).0.len())
            .collect();
        assert_eq!(per_page, [0, 8, 8, 4]);
    }

    #[test]
    fn lines_kept_together_beside_a_long_cell_are_not_walked_on_the_pages_they_wait() {
        // A paragraph kept on one page (`w:keepLines`), taller than a page, waits in its
        // cell while the cell beside it goes on over 50 pages: a page that cannot end
        // among its lines tries one end of it, not each of the 3200 lines that would fit.
        // Four such cells and a cell of 400 lines: a few ends a page, not thousands.
        let document = document(|style| {
            let tiny = ParagraphProps::default()
                .with_widow_control(false)
                .with_keep_lines(true)
                .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(0.05))));
            let kept = || Cell::default().with_blocks([lines(style, 4000, tiny.clone())]);
            let long = Cell::default().with_blocks(
                (0..400)
                    .map(|_| lines(style, 1, spacing(0.0, 0.0)))
                    .collect::<Vec<_>>(),
            );
            let row = Row::default().with_cells(vec![kept(), kept(), kept(), kept(), long]);
            one_section(vec![table_with(vec![row], 0.0).into()])
        });
        tables::FIT_TRIES.with(|tries| tries.set(0));
        let (on_pages, _) = laid(&document, 1000);
        let pages = on_pages.expect("pages").pages.len();
        let tries = tables::FIT_TRIES.with(std::cell::Cell::get);
        assert!(pages >= 50, "{pages} pages");
        assert!(
            tries < 10 * (pages + 400),
            "{tries} ends tried on {pages} pages"
        );
    }

    #[test]
    fn header_rows_tied_to_a_body_row_are_not_repeated() {
        // A header row merged vertically with the row below, which is no header row, makes
        // a band that is not all header rows: Word repeats only header rows, so nothing is
        // repeated on page 2. The merged cell's line and a line for the row that holds
        // only its rest (Word's render of `E-table-vmerge-heights.docx`, case 10), then ten
        // rows: the band and six rows on page 1, four rows on page 2.
        let document = document(|style| {
            let cell = |merge| {
                Cell::default()
                    .with_vertical_merge(merge)
                    .with_blocks([lines(style, 1, spacing(0.0, 0.0))])
            };
            let mut rows = vec![
                Row::default()
                    .with_header(true)
                    .with_cells(vec![cell(VerticalMerge::Restart)]),
                Row::default().with_cells(vec![cell(VerticalMerge::Continue)]),
            ];
            rows.extend((0..10).map(|_| row_of(style, &[1], false)));
            one_section(vec![table_with(rows, 0.0).into()])
        });
        let counts: Vec<usize> = pages(&document).iter().map(Vec::len).collect();
        assert_eq!(counts, [7, 4]);
    }

    #[test]
    fn header_rows_that_are_not_repeated_cost_nothing_on_the_pages_after() {
        // Header rows are laid out to be repeated once, however many pages they are
        // repeated on, and copied onto each of those pages only. Header rows too tall for
        // a page are not copied, nor laid out again for every page, even with a `PAGE`
        // field: once one of them was cut over pages they are not laid out at all, and
        // otherwise once. Each case: the header rows, then 40 rows of a line.
        let repeated = |header: &dyn Fn(RunStyleId) -> Vec<Row>, after_line: bool| {
            let document = document(|style| {
                let mut rows = header(style);
                rows.extend((0..40).map(|_| row_of(style, &[1], false)));
                let mut blocks = Vec::new();
                if after_line {
                    blocks.push(lines(style, 1, spacing(0.0, 0.0)));
                }
                blocks.push(table_with(rows, 0.0).into());
                one_section(blocks)
            });
            let book = book(vec![minimal()]);
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            let laid = paginate_with(
                &document,
                &mut fonts,
                &mut shaper,
                100,
                (MAX_FRAME_DRAWN, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN),
                Vec::new,
            )
            .expect("pages");
            (laid.sink.len(), laid.headers_laid, laid.headers_copied)
        };
        let header = |count: usize| {
            move |style: RunStyleId| vec![row_of(style, &[count], false).with_header(true)]
        };
        // A header row of a line, repeated on five pages.
        assert_eq!(repeated(&header(1), false), (6, 1, 5));
        // Laid out once more for the table's start below a line, whether its rows start
        // the table together: that layout is the one repeated.
        assert_eq!(repeated(&header(1), true), (6, 1, 5));
        // A header row of ten lines, cut over pages one and two.
        assert_eq!(repeated(&header(10), false), (7, 0, 0));
        // Two header rows of five lines, each kept whole, ten lines together: never
        // repeated, laid out once to know, with or without a `PAGE` field.
        let two = |field: bool| {
            move |style: RunStyleId| {
                let mut blocks = vec![lines(style, 5, spacing(0.0, 0.0))];
                if field {
                    blocks = vec![
                        lines(style, 4, spacing(0.0, 0.0)),
                        Paragraph::new(style)
                            .with_props(spacing(0.0, 0.0))
                            .with_inlines([Inline::Field(crate::ir::Field::new(
                                FieldKind::Page,
                                style,
                            ))])
                            .into(),
                    ];
                }
                (0..2)
                    .map(|_| {
                        Row::default()
                            .with_header(true)
                            .with_cells(vec![Cell::default().with_blocks(blocks.clone())])
                    })
                    .collect()
            }
        };
        assert_eq!(repeated(&two(false), false), (7, 1, 0));
        assert_eq!(repeated(&two(true), false), (7, 1, 0));
    }

    #[test]
    fn header_rows_start_every_page_their_table_goes_on_to() {
        // Word's render of `E-table-header-repeat.docx`: the header rows are repeated at
        // the top of the next page. Twelve rows of a line, the first a header row: the
        // header and seven rows on page 1, the header again and the last four on page 2.
        let repeated = document(|style| one_section(vec![table_of(style, 12, true)]));
        let pieces: Vec<Vec<(Range<usize>, f64)>> = pages(&repeated)
            .into_iter()
            .map(|page| {
                page.into_iter()
                    .map(|(_, lines, top)| (lines, top))
                    .collect()
            })
            .collect();
        let tops = |from: usize, count: usize| -> Vec<(Range<usize>, f64)> {
            (0..count)
                .map(|n| (from + n..from + n + 1, 20.0 + 20.0 * n as f64))
                .collect()
        };
        assert_eq!(pieces, [tops(0, 8), tops(8, 5)]);
        let (on_pages, _) = laid(&repeated, 100);
        let first = on_pages.expect("pages").pages[1]
            .items
            .iter()
            .find_map(|item| match item {
                DisplayItem::Glyphs(run) => Some(run.clusters.first()?.text.clone()),
                _ => None,
            });
        assert_eq!(first.as_deref(), Some("H"));
        // Word's render of `E-table-header-repeat-tall.docx`: header rows that alone take
        // more than a page are not repeated, and they start the table on a page together,
        // or on the next, each kept whole. Two header rows of five lines after a line:
        // page 1 holds the line only, page 2 the first header row, page 3 the second and
        // three rows, page 4 the last eight, no header row again.
        let tall = document(|style| {
            let header = |count| row_of(style, &[count], false).with_header(true);
            let mut rows = vec![header(5), header(5)];
            rows.extend((0..11).map(|_| row_of(style, &[1], false)));
            one_section(vec![
                lines(style, 1, spacing(0.0, 0.0)),
                table_with(rows, 0.0).into(),
            ])
        });
        let counts: Vec<usize> = pages(&tall).iter().map(Vec::len).collect();
        assert_eq!(counts, [1, 1, 4, 8]);
    }

    #[test]
    fn the_borders_below_repeated_header_rows_are_those_below_the_header_rows() {
        // Double borders below a header row, all round the cells or only round the table:
        // on page 2 they meet the borders of the header row repeated above them as on page 1
        // they meet those of the header row, also where only the header row's cells have them,
        // and at the top of a page without header rows they are the frame of what the page
        // shows.
        use crate::ir::{Border, BorderSide, BorderStyle, CellBorders, TableBorders};
        let side =
            |style| BorderSide::Line(Border::default().with_style(style).with_width(Pt(1.0)));
        let (single, double) = (side(BorderStyle::Single), side(BorderStyle::Double));
        let borders = |lines: &Page, below: f64| -> Vec<[f64; 4]> {
            let mut lines: Vec<_> = lines
                .items
                .iter()
                .filter_map(|item| match item {
                    DisplayItem::Line(line) => {
                        Some([line.from.x.0, line.from.y.0, line.to.x.0, line.to.y.0])
                    }
                    _ => None,
                })
                .filter(|[_, _, _, to]| *to < below)
                .collect();
            lines.sort_by(|a, b| a.partial_cmp(b).expect("numbers"));
            lines
        };
        for (inside, own) in [(single, false), (double, false), (single, true)] {
            let on_pages = |header: bool| {
                let document = document(|style| {
                    let framed = CellBorders::default()
                        .with_top(double)
                        .with_start(double)
                        .with_bottom(double)
                        .with_end(double);
                    let row = |header| {
                        let row = row_of(style, &[1, 1], false).with_header(header);
                        let cells = row.cells().iter().map(|cell| {
                            let borders = if own && header {
                                framed
                            } else {
                                CellBorders::default()
                            };
                            cell.clone().with_borders(borders)
                        });
                        let cells: Vec<_> = cells.collect();
                        row.with_cells(cells)
                    };
                    let rows = (0..12).map(|index| row(header && index == 0)).collect();
                    let table = table_with(rows, 0.0);
                    let outside = if own { single } else { double };
                    let props = table.props().clone().with_borders(
                        TableBorders::default()
                            .with_top(outside)
                            .with_start(outside)
                            .with_bottom(outside)
                            .with_end(outside)
                            .with_inside_horizontal(inside)
                            .with_inside_vertical(inside),
                    );
                    one_section(vec![table.with_props(props).into()])
                });
                laid(&document, 100).0.expect("pages").pages
            };
            // The header row and the row after it, on each page.
            let pages = on_pages(true);
            let first = borders(&pages[0], 60.0);
            assert!(first.len() > 6, "{first:?}");
            assert_eq!(borders(&pages[1], 60.0), first);
            // Without header rows double borders at the top of page 2 are the frame's at the
            // top of page 1.
            if inside == double {
                let pages = on_pages(false);
                let first = borders(&pages[0], 60.0);
                assert!(first.len() > 6, "{first:?}");
                assert_eq!(borders(&pages[1], 60.0), first);
            }
        }
    }

    #[test]
    fn a_page_under_repeated_header_rows_is_the_page_under_the_header_rows() {
        // A header row with a border below it 9 pt thick over shaded rows with none between
        // them: page 2, with the header row repeated, is page 1 again before Word 2013,
        // borders, shading, text and all, for rows of a line, whether pages may cut them or
        // not, and for one row of many lines that two pages cut. So it is where every line of
        // the rows has a footnote, but for the notes' numbers.
        use crate::ir::{
            Border, BorderSide, BorderStyle, CellBorders, ColorValue, NotePosition, Shading,
        };
        let below = Border::default()
            .with_style(BorderStyle::Double)
            .with_width(Pt(3.0));
        let grey = ColorValue::Rgb(officewright_core::Color::rgb(200, 200, 200));
        let shaded = |blocks: Vec<Block>| {
            Cell::default()
                .with_shading(Some(Shading::default().with_fill(grey)))
                .with_blocks(blocks)
        };
        for (rows, count, whole) in [(30, 1, false), (30, 1, true), (1, 30, false)] {
            for noted in [false, true] {
                let document = with_notes_in(
                    CompatMode::Word2010,
                    setup(),
                    NotePosition::PageBottom,
                    Inline::separator,
                    |document, style, mark| {
                        // With notes, the room left on each page takes no line more.
                        let after = if noted { 14.0 } else { 0.0 };
                        let header = shaded(vec![lines(style, 1, spacing(0.0, after))])
                            .with_borders(
                                CellBorders::default().with_bottom(BorderSide::Line(below)),
                            );
                        let mut all = vec![Row::default().with_header(true).with_cells([header])];
                        for _ in 0..rows {
                            let line = |_| {
                                let note = noted.then(|| {
                                    footnote(document, (style, mark), 1, spacing(0.0, 0.0))
                                });
                                referencing(style, (0, 0), note.as_slice(), spacing(0.0, 0.0))
                            };
                            let text = (0..count).map(line).collect();
                            all.push(
                                Row::default()
                                    .with_cant_split(whole)
                                    .with_cells([shaded(text)]),
                            );
                        }
                        vec![table_with(all, 0.0).into()]
                    },
                );
                let pages = laid(&document, 100).0.expect("pages").pages;
                assert!(pages.len() > 2, "{rows} {count} {noted}");
                let drawn = |page: &Page| -> Vec<String> {
                    let of = |item: &DisplayItem| match item {
                        DisplayItem::Glyphs(run) if noted => format!("text at {:?}", run.origin),
                        item => format!("{item:?}"),
                    };
                    page.items.iter().map(of).collect()
                };
                assert_eq!(drawn(&pages[1]), drawn(&pages[0]), "{rows} {count} {noted}");
            }
        }
    }

    #[test]
    fn from_word_2013_the_line_below_repeated_header_rows_takes_the_room_of_the_row_s_own() {
        // Word's renders of `E-table-style-header-rows-3-on`, `-off` and `-14`: on page 2 the
        // line of 3 pt below the header rows stands under them again, but in mode 15 the row
        // after them starts where it would below a line of its own, here of 1 pt, and before
        // it where it does on page 1.
        use crate::ir::{Border, BorderSide, CellBorders};
        let drawn = |mode: CompatMode| {
            let document = with_notes_in(
                mode,
                setup(),
                crate::ir::NotePosition::PageBottom,
                Inline::separator,
                |_, style, _| {
                    let thick = BorderSide::Line(Border::default().with_width(Pt(3.0)));
                    let header = Cell::default()
                        .with_borders(CellBorders::default().with_bottom(thick))
                        .with_blocks([lines(style, 1, spacing(0.0, 0.0))]);
                    let mut rows = vec![Row::default().with_header(true).with_cells([header])];
                    rows.extend((0..12).map(|_| row_of(style, &[1], false)));
                    vec![table_with(rows, 1.0).into()]
                },
            );
            let pages = laid(&document, 10).0.expect("pages").pages;
            // The baselines of the first three rows, and the lines across between them.
            [0, 1].map(|page: usize| {
                let mut texts = Vec::new();
                let mut across = Vec::new();
                for item in &pages[page].items {
                    match item {
                        DisplayItem::Glyphs(run) => texts.push(run.origin.y.0),
                        DisplayItem::Line(line) if line.from.y == line.to.y => {
                            across.push((line.from.y.0, line.width.0));
                        }
                        _ => {}
                    }
                }
                texts.truncate(3);
                across.truncate(3);
                (texts, across)
            })
        };
        // From the body's top at 20: a line of 1 pt, a row of 20, the line of 3 pt, ...
        let first = (
            vec![37.0, 60.0, 81.0],
            vec![(20.5, 1.0), (42.5, 3.0), (64.5, 1.0)],
        );
        assert_eq!(drawn(CompatMode::Word2010), [first.clone(), first.clone()]);
        let second = (
            vec![37.0, 58.0, 79.0],
            vec![(20.5, 1.0), (42.5, 3.0), (62.5, 1.0)],
        );
        assert_eq!(drawn(CompatMode::Word2013), [first, second]);
    }

    /// The lines across at the top of page 2 of a table of one column in `mode`, each with its
    /// middle and width: a header row over `row(index)` for 12 rows, `below` the header row's
    /// bottom border.
    fn lines_under_repeated_header(
        mode: CompatMode,
        below: crate::ir::BorderSide,
        row: impl Fn(RunStyleId, usize) -> Row,
    ) -> Vec<(f64, f64)> {
        use crate::ir::CellBorders;
        let document = with_notes_in(
            mode,
            setup(),
            crate::ir::NotePosition::PageBottom,
            Inline::separator,
            |_, style, _| {
                let header = Cell::default()
                    .with_borders(CellBorders::default().with_bottom(below))
                    .with_blocks([lines(style, 1, spacing(0.0, 0.0))]);
                let mut rows = vec![Row::default().with_header(true).with_cells([header])];
                rows.extend((0..12).map(|index| row(style, index)));
                vec![table_with(rows, 0.0).into()]
            },
        );
        let pages = laid(&document, 10).0.expect("pages").pages;
        let across = pages[1].items.iter().filter_map(|item| match item {
            DisplayItem::Line(line) if line.from.y == line.to.y => {
                Some((line.from.y.0, line.width.0))
            }
            _ => None,
        });
        across.collect()
    }

    #[test]
    fn a_row_keeps_its_own_border_under_repeated_header_rows_that_have_none() {
        // Rows with a line of 1 pt above them, but for the first after the header row: below
        // the header row, which has no border, page 1 shows no line, but page 2 the one of the
        // row there. Of two lines the thicker stands there, as between any two rows.
        use crate::ir::{Border, BorderSide, CellBorders};
        let line = |width| BorderSide::Line(Border::default().with_width(Pt(width)));
        let row =
            |style, index| {
                let borders = if index == 0 {
                    CellBorders::default()
                } else {
                    CellBorders::default().with_top(line(1.0))
                };
                Row::default().with_cells([Cell::default()
                    .with_borders(borders)
                    .with_blocks([lines(style, 1, spacing(0.0, 0.0))])])
            };
        for mode in [CompatMode::Word2010, CompatMode::Word2013] {
            for (below, width) in [
                (BorderSide::Inherit, 1.0),
                (line(0.5), 1.0),
                (line(3.0), 3.0),
            ] {
                // The header row, of a line, is from 20 to 40.
                let first = lines_under_repeated_header(mode, below, row)[0];
                assert_eq!(first, (40.0 + width / 2.0, width), "{mode:?}");
            }
        }
    }

    #[test]
    fn a_row_of_exact_height_keeps_it_under_repeated_header_rows() {
        // Rows of exactly 20 pt with lines of 1 pt between them, below a header row with one
        // of 3 pt: the height runs from the top of the line above a row to the top of the next
        // line, also where the line above it is the header row's.
        use crate::ir::{Border, BorderSide, CellBorders, RowHeight};
        let line = |width| BorderSide::Line(Border::default().with_width(Pt(width)));
        let row = |style, _| {
            Row::default()
                .with_height(RowHeight::Exact(Pt(20.0)))
                .with_cells([Cell::default()
                    .with_borders(CellBorders::default().with_top(line(1.0)))
                    .with_blocks([lines(style, 1, spacing(0.0, 0.0))])])
        };
        for mode in [CompatMode::Word2010, CompatMode::Word2013] {
            let across = lines_under_repeated_header(mode, line(3.0), row);
            assert_eq!(
                across[..3],
                [(41.5, 3.0), (60.5, 1.0), (80.5, 1.0)],
                "{mode:?}"
            );
        }
    }

    #[test]
    fn a_cut_row_under_repeated_header_rows_is_drawn_as_one_right_below_them_in_the_table() {
        // A shaded row cut over pages, below header rows with a double border of 3 pt, its
        // own of 1 pt. Page 2 has the same lines and shading whether the row is right below
        // the header row in the table, where the double border is its own, or below another
        // row: also where it is drawn down to the page's bottom to fill its least height.
        use crate::ir::{Border, BorderSide, BorderStyle, CellBorders, ColorValue, Shading};
        let double = Border::default()
            .with_style(BorderStyle::Double)
            .with_width(Pt(3.0));
        let single = Border::default().with_width(Pt(1.0));
        let grey = ColorValue::Rgb(officewright_core::Color::rgb(200, 200, 200));
        let cell = |style, count, borders| {
            Cell::default()
                .with_shading(Some(Shading::default().with_fill(grey)))
                .with_borders(borders)
                .with_blocks([lines(style, count, spacing(0.0, 0.0))])
        };
        for (count, height) in [(30, RowHeight::Auto), (10, RowHeight::AtLeast(Pt(400.0)))] {
            let drawn = |between: bool| {
                let document = with_notes_in(
                    CompatMode::Word2010,
                    setup(),
                    crate::ir::NotePosition::PageBottom,
                    Inline::separator,
                    |_, style, _| {
                        let below = CellBorders::default().with_bottom(BorderSide::Line(double));
                        let own = CellBorders::default().with_top(BorderSide::Line(single));
                        let header = Row::default().with_header(true);
                        let mut rows = vec![header.with_cells([cell(style, 1, below)])];
                        if between {
                            rows.push(Row::default().with_cells([cell(style, 1, own)]));
                        }
                        let cut = Row::default().with_height(height);
                        rows.push(cut.with_cells([cell(style, count, own)]));
                        vec![table_with(rows, 0.0).into()]
                    },
                );
                let pages = laid(&document, 10).0.expect("pages").pages;
                let shapes = pages[1]
                    .items
                    .iter()
                    .filter(|item| matches!(item, DisplayItem::Line(_) | DisplayItem::Rect { .. }));
                shapes.map(|item| format!("{item:?}")).collect::<Vec<_>>()
            };
            let right_below = drawn(false);
            assert!(right_below.len() > 3, "{right_below:?}");
            assert_eq!(drawn(true), right_below, "{count}");
        }
    }

    #[test]
    fn the_line_below_header_rows_counts_in_the_room_they_leave_the_row_after_them() {
        // Rows that stay on one page, each 138 pt high between lines of 1 pt, below a header
        // row of 20 pt: on a page of 160 pt the header row stands above each with a line of
        // 1 pt below it, but with one of 3 pt they leave the row no room.
        use crate::ir::{Border, BorderSide, CellBorders};
        let line = |width| BorderSide::Line(Border::default().with_width(Pt(width)));
        for (width, copied) in [(1.0, 2), (3.0, 0)] {
            let document = with_notes_in(
                CompatMode::Word2010,
                setup(),
                crate::ir::NotePosition::PageBottom,
                Inline::separator,
                |_, style, _| {
                    let header = Cell::default()
                        .with_borders(CellBorders::default().with_bottom(line(width)))
                        .with_blocks([lines(style, 1, spacing(0.0, 0.0))]);
                    let own = CellBorders::default()
                        .with_top(line(1.0))
                        .with_bottom(line(1.0));
                    let row =
                        |_| {
                            Row::default()
                                .with_cant_split(true)
                                .with_cells([Cell::default()
                                    .with_borders(own)
                                    .with_blocks([lines(style, 6, spacing(0.0, 18.0))])])
                        };
                    let mut rows = vec![Row::default().with_header(true).with_cells([header])];
                    rows.extend((0..3).map(row));
                    vec![table_with(rows, 0.0).into()]
                },
            );
            let book = book(vec![minimal()]);
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            let laid = paginate_with(
                &document,
                &mut fonts,
                &mut shaper,
                100,
                (MAX_FRAME_DRAWN, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN),
                Vec::new,
            )
            .expect("pages");
            let noted = messages(&fonts.into_report())
                .iter()
                .any(|message| message.starts_with("table header rows are not repeated on a page"));
            assert_eq!(
                (laid.headers_copied, noted),
                (copied, copied == 0),
                "{width}"
            );
        }
    }

    #[test]
    fn the_line_below_repeated_header_rows_is_worked_out_once_a_page_within_the_budget() {
        // Header rows of ten empty cells, which draw nothing. Finding the line below them
        // goes through their cells, so that is done once for each page that repeats them,
        // also where the row below has many cells and is cut, and their cells count in what
        // table rows may draw again: past it nothing is worked out any more.
        let laid = |cut: bool, budget: usize| {
            let document = document(|style| {
                let mut rows = vec![row_of(style, &[0; 10], false).with_header(true)];
                rows.push(row_of(style, &[1], false));
                if cut {
                    rows.push(row_of(style, &[30; 10], false));
                } else {
                    rows.extend((0..30).map(|_| row_of(style, &[1], false)));
                }
                one_section(vec![table_with(rows, 0.0).into()])
            });
            let book = book(vec![minimal()]);
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            tables::HEADER_LINES.with(|lines| lines.set(0));
            let laid = paginate_with(
                &document,
                &mut fonts,
                &mut shaper,
                100,
                (MAX_FRAME_DRAWN, MAX_FRAME_LAID, budget),
                Vec::new,
            )
            .expect("pages");
            let noted = messages(&fonts.into_report())
                .iter()
                .any(|message| message.starts_with("table header rows are not repeated past"));
            let found = tables::HEADER_LINES.with(std::cell::Cell::get);
            (laid.sink.len(), laid.headers_copied, found, noted)
        };
        for cut in [false, true] {
            assert_eq!(
                laid(cut, tables::MAX_TABLE_REDRAWN),
                (5, 4, 4, false),
                "{cut}"
            );
        }
        // Two pages of ten cells each, also where the budget holds them exactly.
        for budget in [20, 29] {
            let (_, copied, found, noted) = laid(false, budget);
            assert_eq!((copied, found, noted), (2, 2, true), "{budget}");
        }
    }

    #[test]
    fn header_rows_that_leave_the_next_row_no_room_count_in_the_budget_too() {
        use crate::ir::RowHeight;
        // A header row of ten empty cells, 120 pt high, fits a page of 160 alone but not
        // with a row of 60 pt: it is repeated nowhere. Finding that goes through its cells
        // on every page, so they count in what table rows may draw again.
        let laid = |budget: usize| {
            let document = document(|style| {
                let header = row_of(style, &[0; 10], false)
                    .with_header(true)
                    .with_height(RowHeight::Exact(Pt(120.0)));
                let row = |_| row_of(style, &[1], false).with_height(RowHeight::Exact(Pt(60.0)));
                let mut rows = vec![header];
                rows.extend((0..12).map(row));
                one_section(vec![table_with(rows, 0.0).into()])
            });
            let book = book(vec![minimal()]);
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            tables::HEADER_LINES.with(|lines| lines.set(0));
            let laid = paginate_with(
                &document,
                &mut fonts,
                &mut shaper,
                100,
                (MAX_FRAME_DRAWN, MAX_FRAME_LAID, budget),
                Vec::new,
            )
            .expect("pages");
            let messages = messages(&fonts.into_report());
            let past = messages
                .iter()
                .any(|message| message.starts_with("table header rows are not repeated past"));
            let found = tables::HEADER_LINES.with(std::cell::Cell::get);
            (laid.sink.len(), laid.headers_copied, found, past)
        };
        assert_eq!(laid(tables::MAX_TABLE_REDRAWN), (7, 0, 5, false));
        // Two pages of ten cells each; on the first of them the row is the one under the
        // header row in the table, whose line is that of the two rows as they are.
        assert_eq!(laid(29), (7, 0, 1, true));
    }

    #[test]
    fn past_the_budget_no_later_table_repeats_its_header_rows() {
        // A table with a header row of ten cells, then one with a header row of one, which
        // what is left of a budget of 15 would still draw. Once a header row is left out,
        // nothing of the budget is left.
        let document = document(|style| {
            let table = |cells: usize| -> Block {
                let header = row_of(style, &vec![0; cells], false).with_header(true);
                let mut rows = vec![header];
                rows.extend((0..30).map(|_| row_of(style, &[1], false)));
                table_with(rows, 0.0).into()
            };
            one_section(vec![table(10), table(1)])
        });
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let laid = paginate_with(
            &document,
            &mut fonts,
            &mut shaper,
            100,
            (MAX_FRAME_DRAWN, MAX_FRAME_LAID, 15),
            Vec::new,
        )
        .expect("pages");
        assert_eq!(laid.headers_copied, 1);
    }

    #[test]
    fn the_room_below_two_header_rows_is_that_below_the_last() {
        // Header rows of 20 pt, the first with a line of 1 pt below it, over rows that stay
        // on one page and leave room for a line of 1 pt below the last header row, not for
        // one of 3 pt.
        use crate::ir::{Border, BorderSide, CellBorders};
        let line = |width| BorderSide::Line(Border::default().with_width(Pt(width)));
        for (width, copied) in [(1.0, 2), (3.0, 0)] {
            let document = document_in(CompatMode::Word2010, |style| {
                let cell = |borders, count, after| {
                    Cell::default().with_borders(borders).with_blocks([lines(
                        style,
                        count,
                        spacing(0.0, after),
                    )])
                };
                let below = |width| CellBorders::default().with_bottom(line(width));
                let own = CellBorders::default()
                    .with_top(line(1.0))
                    .with_bottom(line(1.0));
                let header = |width| {
                    Row::default()
                        .with_header(true)
                        .with_cells([cell(below(width), 1, 0.0)])
                };
                let row = |_| {
                    Row::default()
                        .with_cant_split(true)
                        .with_cells([cell(own, 5, 16.0)])
                };
                let mut rows = vec![header(1.0), header(width)];
                rows.extend((0..3).map(row));
                one_section(vec![table_with(rows, 0.0).into()])
            });
            let book = book(vec![minimal()]);
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            let laid = paginate_with(
                &document,
                &mut fonts,
                &mut shaper,
                100,
                (MAX_FRAME_DRAWN, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN),
                Vec::new,
            )
            .expect("pages");
            assert_eq!(laid.headers_copied, copied, "{width}");
        }
    }

    #[test]
    fn a_table_that_ends_without_its_header_rows_too_tall_for_a_page_ends_the_page() {
        // Word's render of `E-table-header-repeat-tall.docx`: the paragraph after a table
        // that ends on a page it went on to without its header rows, which alone take more
        // than a page, starts the next page, though the table leaves room. Each case: a
        // line, a table of `header` and `rows` rows of a line, and a line after it, or
        // none.
        let counts = |header: &dyn Fn(RunStyleId) -> Vec<Row>, rows: usize, after: bool| {
            let document = document(|style| {
                let mut table = header(style);
                table.extend((0..rows).map(|_| row_of(style, &[1], false)));
                let mut blocks = vec![
                    lines(style, 1, spacing(0.0, 0.0)),
                    table_with(table, 0.0).into(),
                ];
                if after {
                    blocks.push(lines(style, 1, spacing(0.0, 0.0)));
                }
                one_section(blocks)
            });
            pages(&document).iter().map(Vec::len).collect::<Vec<_>>()
        };
        let header = |lines: &'static [usize]| {
            move |style: RunStyleId| {
                lines
                    .iter()
                    .map(|&count| row_of(style, &[count], false).with_header(true))
                    .collect()
            }
        };
        // Two header rows of five lines: the first on page 2, the second and three rows on
        // page 3, six rows on page 4, and the line after the table on page 5.
        assert_eq!(counts(&header(&[5, 5]), 9, true), [1, 1, 4, 6, 1]);
        // At the end of the document that makes no page.
        assert_eq!(counts(&header(&[5, 5]), 9, false), [1, 1, 4, 6]);
        // The table ending on the page of its last header row, or on one where its header
        // row is repeated, is followed there (Word's renders of
        // `E-table-header-repeat-single-tall.docx` and `E-table-header-repeat.docx`).
        assert_eq!(counts(&header(&[5, 5]), 2, true), [1, 1, 4]);
        assert_eq!(counts(&header(&[10]), 3, true), [1, 1, 5]);
        assert_eq!(counts(&header(&[1]), 9, true), [8, 5]);
        // A header row cut over pages, the table going on to a page past it: so too
        // (hypothesis until a Word render).
        assert_eq!(counts(&header(&[10]), 9, true), [1, 1, 7, 3, 1]);
    }

    #[test]
    fn header_rows_too_tall_for_one_page_are_repeated_on_a_later_page_they_fit() {
        // Even pages, under a header of three 20 pt lines, have a body of 110 pt, odd
        // ones of 160 pt. A header row of six lines, 120 pt, is left off page 2 for its
        // height but repeated on page 3, where the table ends: the line after the table
        // follows it there.
        let mut document =
            Document::new(crate::ir::DocumentSettings::default().with_even_and_odd_headers(true));
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let mut rows = vec![row_of(style, &[6], false).with_header(true)];
        rows.extend((0..8).map(|_| row_of(style, &[1], false)));
        document.add_section(
            Section::new(close_frames())
                .with_headers(HeaderFooterSet::default().with_even(frame_of(style, 3)))
                .with_blocks(vec![
                    table_with(rows, 0.0).into(),
                    lines(style, 1, spacing(0.0, 0.0)),
                ]),
        );
        let counts = pages(&document).iter().map(Vec::len).collect::<Vec<_>>();
        assert_eq!(counts, [3, 5, 3]);
    }

    #[test]
    fn a_table_takes_the_space_of_the_paragraphs_around_it() {
        // Design 8.6: a table has no spacing of its own. Below a paragraph with 30 pt after
        // it, the table starts 30 pt lower; the paragraph after it, with 10 pt before it,
        // starts 10 pt below the table, not 30.
        let document = document(|style| {
            one_section(vec![
                lines(style, 1, spacing(0.0, 30.0)),
                table_of(style, 1, false),
                lines(style, 1, spacing(10.0, 0.0)),
            ])
        });
        assert_eq!(
            pages(&document),
            [vec![(0, 0..1, 20.0), (1, 0..1, 70.0), (2, 0..1, 100.0)]]
        );
    }

    #[test]
    fn a_header_s_table_takes_the_space_after_the_paragraph_above_it() {
        // A header of a paragraph with 10 pt after it, then a table: the table's text is
        // 30 pt below the paragraph's, its line and the space after it.
        let document = document(|style| {
            let paragraph = text_paragraph(style, "P", spacing(0.0, 10.0));
            let cell = Cell::default().with_blocks([text_paragraph(style, "T", spacing(0.0, 0.0))]);
            let table = Table::default()
                .with_grid([Pt(100.0)])
                .with_rows(vec![Row::default().with_cells(vec![cell])]);
            vec![
                Section::new(close_frames())
                    .with_headers(
                        HeaderFooterSet::default().with_primary([paragraph, table.into()]),
                    )
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        let (laid, _) = laid(&document, 100);
        let pages = laid.expect("pages").pages;
        let baseline = |text: &str| {
            pages[0].items.iter().find_map(|item| match item {
                DisplayItem::Glyphs(run)
                    if run
                        .clusters
                        .iter()
                        .map(|c| c.text.as_str())
                        .collect::<String>()
                        == text =>
                {
                    Some(run.origin.y.0)
                }
                _ => None,
            })
        };
        let (Some(p), Some(t)) = (baseline("P"), baseline("T")) else {
            panic!("{:?}", texts(&pages[0]));
        };
        assert!((t - p - 30.0).abs() < 1e-9, "{p} {t}");
    }

    /// The entries of `kind` in `report` whose message starts with `what`, as their locations.
    fn entries_at(report: &LayoutReport, kind: ReportKind, what: &str) -> Vec<String> {
        report
            .entries()
            .iter()
            .filter(|entry| entry.kind() == kind && entry.message().starts_with(what))
            .map(|entry| entry.location().to_string())
            .collect()
    }

    #[test]
    fn what_the_pdf_leaves_out_is_reported() {
        use crate::ir::{
            AnchoredObject, DocumentSettings, HorizontalAnchor, Hyphenation, ImageData,
            ImageFormat, ObjectContent, Picture, Size, VerticalAnchor,
        };

        // Issue #303: each feature left out has its entry, once, however often it occurs,
        // at the first place it occurs.
        let floating = "floating pictures are not drawn yet";
        let right_to_left = "right-to-left text is laid out from left to right";
        let hyphenation = "automatic hyphenation is not done";
        let all = [floating, right_to_left, hyphenation];
        let at = |report: &LayoutReport, what: &str| {
            entries_at(report, ReportKind::FeatureUnsupported, what)
        };
        let settings =
            DocumentSettings::default().with_hyphenation(Hyphenation::default().with_auto(true));
        let mut document = Document::new(settings);
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let rtl = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_rtl(true),
        );
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let anchored = || {
            Inline::anchored(AnchoredObject::new(
                ObjectContent::Picture(Picture::new(image)),
                Size::new(Pt(10.0), Pt(10.0)),
                HorizontalAnchor::default(),
                VerticalAnchor::default(),
            ))
        };
        let paragraph =
            |inlines: Vec<Inline>| -> Block { Paragraph::new(style).with_inlines(inlines).into() };
        let long = "A ".repeat(60);
        document.add_section(Section::new(setup()).with_blocks(vec![
            paragraph(vec![Inline::text(&long, style)]),
            paragraph(vec![anchored(), Inline::text("A", style)]),
            paragraph(vec![
                anchored(),
                Inline::text("\u{0645}\u{0631}\u{062D}\u{0628}\u{0627}", style),
            ]),
            paragraph(vec![Inline::text("Latin", rtl)]),
        ]));
        let (result, report) = laid(&document, 100);
        result.expect("pages");
        // Floating pictures are drawn: no entry says they are not.
        assert_eq!(at(&report, floating), [""; 0], "{:?}", messages(&report));
        for (what, place) in [
            (right_to_left, "sections[0].blocks[2]"),
            (hyphenation, "sections[0].blocks[0]"),
        ] {
            assert_eq!(
                at(&report, what),
                [place],
                "{what}: {:?}",
                messages(&report)
            );
        }
        // Right-to-left text is told by its characters, wherever they are in a run, and by
        // the run's `w:rtl` on its own; digits that keep their stored order are not.
        for (text, run_rtl, reported) in [
            ("\u{05E9}\u{05DC}\u{05D5}\u{05DD}", false, true),
            ("Hello \u{05E9}\u{05DC}\u{05D5}\u{05DD}", false, true),
            ("Latin", true, true),
            ("Latin", false, false),
            ("a\u{200F}b", false, true),
            ("a\u{202B}b", false, true),
            ("\u{202E}abc", false, true),
            ("a\u{2067}b", false, true),
            ("\u{061B}", false, true),
            ("\u{061F}", false, true),
            ("\u{0640}", false, true),
            ("\u{0661}\u{0662}\u{0663}", false, false),
            ("\u{06F1}\u{06F2}\u{06F3}", false, false),
            ("\u{0661}\u{066B}\u{0665}", false, false),
            ("\u{0665}\u{0660}\u{066A}", false, false),
            ("\u{0600}\u{0661}\u{0662}", false, false),
            ("1\u{FB29}2", false, false),
            ("\u{0601}", false, false),
            ("\u{0604}", false, false),
            ("\u{0609}", false, false),
            ("\u{060A}", false, false),
            ("\u{066C}", false, false),
            ("\u{0890}", false, false),
            ("\u{0891}", false, false),
            ("\u{10D30}\u{10D31}", false, false),
            ("\u{10D40}\u{10D41}", false, false),
            ("\u{0710}", false, true),
            ("\u{0780}", false, true),
            ("\u{07CA}", false, true),
            ("\u{10900}\u{10901}", false, true),
        ] {
            let mut only = Document::default();
            let style = only.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_rtl(run_rtl),
            );
            only.add_section(Section::new(setup()).with_blocks(vec![
                Paragraph::new(style)
                    .with_inlines([Inline::text(text, style)])
                    .into(),
            ]));
            let (_, report) = laid(&only, 100);
            assert_eq!(
                at(&report, right_to_left).len(),
                usize::from(reported),
                "{text:?}: {:?}",
                messages(&report)
            );
        }
        // Text from left to right, with nothing floating, no notes and no automatic
        // hyphenation, reports none of them.
        let plain = self::document(|style| {
            vec![Section::new(setup()).with_blocks(vec![lines(style, 2, spacing(0.0, 0.0))])]
        });
        let (_, report) = laid(&plain, 100);
        for what in all {
            assert_eq!(
                at(&report, what),
                [""; 0],
                "{what}: {:?}",
                messages(&report)
            );
        }
    }

    #[test]
    fn automatic_hyphenation_is_reported_only_where_a_line_wraps_in_a_paragraph_allowing_it() {
        use crate::ir::{DocumentSettings, Hyphenation};

        // Word hyphenates only where a line wraps, in a paragraph that does not suppress
        // hyphenation, in a document that turns it on (Part 1 §17.3.1.34, §17.15.1.10).
        // LibreOffice saves `w:autoHyphenation` on with `w:suppressAutoHyphens` in every
        // paragraph's defaults (poi/unicode-path.docx), and a paragraph that fits on its
        // line, or ends its lines with breaks, has nothing to hyphenate.
        let what = "automatic hyphenation is not done";
        let long = "A ".repeat(60);
        let laid_with = |auto: bool, paragraphs: [(&str, bool); 3]| {
            let settings = DocumentSettings::default()
                .with_hyphenation(Hyphenation::default().with_auto(auto));
            let mut document = Document::new(settings);
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0)),
            );
            let blocks: Vec<Block> = paragraphs
                .iter()
                .map(|&(text, suppress)| {
                    let props = spacing(0.0, 0.0).with_suppress_auto_hyphens(suppress);
                    if text.is_empty() {
                        lines(style, 3, props)
                    } else {
                        // A line break where the text has a newline.
                        let mut inlines = Vec::new();
                        for (n, part) in text.split('\n').enumerate() {
                            if n > 0 {
                                inlines.push(Inline::line_break(BreakClear::None, style));
                            }
                            inlines.push(Inline::text(part, style));
                        }
                        Paragraph::new(style)
                            .with_props(props)
                            .with_inlines(inlines)
                            .into()
                    }
                })
                .collect();
            document.add_section(Section::new(setup()).with_blocks(blocks));
            let (result, report) = laid(&document, 100);
            result.expect("pages");
            entries_at(&report, ReportKind::FeatureUnsupported, what)
        };
        let (wraps, fits, broken) = (long.as_str(), "A", "");
        // Only the lines in its middle wrap: a line break before them and after them.
        let middle = format!("A\n{long}\nA");
        assert_eq!(laid_with(true, [(wraps, true); 3]), [""; 0]);
        assert_eq!(
            laid_with(true, [(wraps, true), (wraps, false), (wraps, false)]),
            ["sections[0].blocks[1]"]
        );
        // A paragraph allowing it whose text fits on its line, or whose lines end with
        // line breaks, gets no entry; the first that wraps does.
        assert_eq!(
            laid_with(true, [(fits, false), (broken, false), (wraps, false)]),
            ["sections[0].blocks[2]"]
        );
        assert_eq!(
            laid_with(true, [(fits, false), (broken, false), (fits, false)]),
            [""; 0]
        );
        assert_eq!(
            laid_with(true, [(fits, false), (&middle, false), (fits, false)]),
            ["sections[0].blocks[1]"]
        );
        assert_eq!(laid_with(false, [(wraps, false); 3]), [""; 0]);
    }

    #[test]
    fn mirrored_margins_and_a_gutter_at_the_top_are_reported_where_they_move_a_page() {
        use crate::ir::DocumentSettings;

        // Issue #376: every page takes an odd page's margins with the gutter on its left.
        // Mirrored margins are reported for an even page whose margins they would move,
        // and a gutter at the top where there is one, at the section's location.
        let mirrored = "mirrored margins are not laid out";
        let at_top = "a gutter at the top of the page";
        let reported = |settings: DocumentSettings, margins: Margins, pages: usize| {
            let mut document = Document::new(settings);
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0)),
            );
            let mut inlines = vec![Inline::text("A", style)];
            for _ in 1..pages {
                inlines.push(Inline::page_break(style));
                inlines.push(Inline::text("A", style));
            }
            document.add_section(
                Section::new(setup().with_margins(margins))
                    .with_blocks(vec![Paragraph::new(style).with_inlines(inlines).into()]),
            );
            let (laid, report) = laid(&document, 100);
            assert_eq!(laid.expect("pages").pages.len(), pages);
            (
                entries_at(&report, ReportKind::FeatureUnsupported, mirrored),
                entries_at(&report, ReportKind::FeatureUnsupported, at_top),
            )
        };
        let mirror = DocumentSettings::default().with_mirror_margins(true);
        let top = DocumentSettings::default().with_gutter_at_top(true);
        let margins = setup().margins();
        let wide = margins.with_left(Pt(40.0));
        let gutter = margins.with_gutter(Pt(5.0));
        let none: Vec<String> = Vec::new();
        let section = vec!["sections[0]".to_owned()];
        // Margins that mirroring moves, on an even page: reported, by a margin or a gutter.
        assert_eq!(
            reported(mirror.clone(), wide, 2),
            (section.clone(), none.clone())
        );
        assert_eq!(
            reported(mirror.clone(), gutter, 2),
            (section.clone(), none.clone())
        );
        // No even page, or margins that mirror into themselves: nothing moves.
        assert_eq!(
            reported(mirror.clone(), wide, 1),
            (none.clone(), none.clone())
        );
        assert_eq!(reported(mirror, margins, 2), (none.clone(), none.clone()));
        // A gutter at the top, on any page; none without a gutter, nor with mirrored margins,
        // which put it at the side: on an odd page the left, as laid out.
        assert_eq!(
            reported(top.clone(), gutter, 1),
            (none.clone(), section.clone())
        );
        let both = top.clone().with_mirror_margins(true);
        assert_eq!(
            reported(both.clone(), gutter, 1),
            (none.clone(), none.clone())
        );
        assert_eq!(reported(both, gutter, 2), (section, none.clone()));
        assert_eq!(reported(top, margins, 1), (none.clone(), none.clone()));
        // Neither setting: nothing.
        assert_eq!(
            reported(DocumentSettings::default(), gutter, 2),
            (none.clone(), none.clone())
        );
        // A blank even page, which an odd start puts before the section's first page, shows
        // nothing that mirroring would move: nothing.
        let mut document = Document::new(DocumentSettings::default().with_mirror_margins(true));
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        for start in [SectionStart::NextPage, SectionStart::OddPage] {
            document.add_section(
                Section::new(setup().with_margins(wide))
                    .with_start(start)
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            );
        }
        let (laid, report) = laid(&document, 100);
        let numbers: Vec<u32> = laid
            .expect("pages")
            .pages
            .iter()
            .map(|p| p.number)
            .collect();
        assert_eq!(numbers, [1, 2, 3]);
        assert_eq!(
            entries_at(&report, ReportKind::FeatureUnsupported, mirrored),
            none
        );
    }

    #[test]
    fn a_page_s_box_has_its_section_s_margins_and_the_parity_of_its_number() {
        // setup(): 300 x 200 with margins of 20; a gutter widens the left one.
        let gutter = setup().with_margins(setup().margins().with_gutter(Pt(5.0)));
        let odd = page_box(&gutter, 3);
        assert_eq!(
            (odd.width, odd.height, odd.margins, odd.odd),
            (300.0, 200.0, [25.0, 20.0, 280.0, 180.0], true)
        );
        assert!(!page_box(&gutter, 4).odd);
    }

    #[test]
    fn floating_objects_are_drawn_where_they_are_anchored_behind_or_in_front_of_the_text() {
        use crate::ir::{
            AnchoredObject, HorizontalAnchor, HorizontalPlacement, HorizontalReference, ImageData,
            ImageFormat, ObjectContent, Picture, Size, VerticalAnchor, VerticalPlacement,
            VerticalReference, Wrap,
        };

        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let float = |across: HorizontalReference,
                     x: f64,
                     down: VerticalReference,
                     y: f64,
                     (behind, z_order): (bool, u32)| {
            Inline::anchored(
                AnchoredObject::new(
                    ObjectContent::Picture(Picture::new(image)),
                    Size::new(Pt(30.0), Pt(10.0)),
                    HorizontalAnchor::default()
                        .with_relative_to(across)
                        .with_placement(HorizontalPlacement::Offset(Pt(x))),
                    VerticalAnchor::default()
                        .with_relative_to(down)
                        .with_placement(VerticalPlacement::Offset(Pt(y))),
                )
                .with_behind_text(behind)
                .with_z_order(z_order)
                .with_wrap(if z_order == 5 {
                    Wrap::Square
                } else {
                    Wrap::None
                }),
            )
        };
        // A logo in the header, from the page's corner, in front.
        let logo = float(
            HorizontalReference::Page,
            10.0,
            VerticalReference::Page,
            5.0,
            (false, 3),
        );
        let header = Paragraph::new(style)
            .with_props(spacing(0.0, 0.0))
            .with_inlines([logo, Inline::text("H", style)]);
        // In the body: one behind the text at the margins' corner, one in front from the
        // line's top, 50 pt from the margin, which text would wrap around in Word.
        let body = Paragraph::new(style)
            .with_props(spacing(0.0, 0.0))
            .with_inlines([
                float(
                    HorizontalReference::Margin,
                    0.0,
                    VerticalReference::Margin,
                    0.0,
                    (true, 1),
                ),
                Inline::text("A", style),
                float(
                    HorizontalReference::Margin,
                    50.0,
                    VerticalReference::Line,
                    0.0,
                    (false, 5),
                ),
                Inline::page_break(style),
                Inline::text("B", style),
            ]);
        document.add_section(
            Section::new(close_frames())
                .with_headers(HeaderFooterSet::default().with_primary([header.into()]))
                .with_blocks(vec![body.into()]),
        );
        let (laid, report) = laid(&document, 100);
        let pages = laid.expect("pages").pages;
        let images = |page: &Page| -> Vec<(usize, f64, f64)> {
            page.items
                .iter()
                .enumerate()
                .filter_map(|(index, item)| match item {
                    DisplayItem::Image(image) => Some((index, image.at.x.0, image.at.y.0)),
                    _ => None,
                })
                .collect()
        };
        let first = images(&pages[0]);
        let frame = pages[0].frame_items;
        let last = pages[0].items.len() - 1;
        let line_top = pages[0].body.top.0;
        // The header's layer first: its text, then its logo in front of it. Then the
        // body's: the picture behind its text first, the one in front last.
        assert_eq!(frame, 2);
        assert_eq!(
            first,
            [
                (frame - 1, 10.0, 5.0),
                (frame, 20.0, 20.0),
                (last, 70.0, line_top)
            ]
        );
        // The header's logo is on every page, in front of the header's text and under
        // the body's.
        let frame = pages[1].frame_items;
        assert_eq!(images(&pages[1]), [(frame - 1, 10.0, 5.0)]);
        assert!(pages[1].items.len() > frame);
        // The body's line goes in the part left of the picture text wraps around, which
        // leaves room on both sides, as the picture is taken to be at the paragraph's first
        // line, which it is.
        let body_runs: Vec<f64> = pages[0].items[pages[0].frame_items..]
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Glyphs(run) => Some(run.origin.x.0),
                _ => None,
            })
            .collect();
        assert_eq!(body_runs, [20.0]);
        let messages = messages(&report);
        let reported = "the lines of a paragraph go around a floating object it positions from a \
                        line or a character as if it were positioned from its first line and the \
                        column's start";
        assert!(messages.iter().any(|m| m == reported), "{messages:?}");
        assert!(
            !messages.iter().any(|m| m.contains("does not wrap")),
            "{messages:?}"
        );
    }

    #[test]
    fn a_floating_object_moves_with_the_paragraph_that_anchors_it() {
        use crate::ir::{
            AnchoredObject, HorizontalAnchor, ImageData, ImageFormat, ObjectContent, Picture, Size,
            VerticalAnchor,
        };

        // Eight lines fill page 1; the first and the eighth anchor a picture each, the
        // eighth kept with the next paragraph. The next paragraph starts page 2, so the
        // chain moves there, and its picture goes with it: page 1 keeps the first picture
        // and no copy of the other.
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let picture = Inline::anchored(AnchoredObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(30.0), Pt(10.0)),
            HorizontalAnchor::default(),
            VerticalAnchor::default(),
        ));
        let mut blocks: Vec<Block> = vec![
            Paragraph::new(style)
                .with_props(spacing(0.0, 0.0))
                .with_inlines([picture.clone(), Inline::text("A", style)])
                .into(),
        ];
        blocks.extend((0..6).map(|_| lines(style, 1, spacing(0.0, 0.0))));
        blocks.push(
            Paragraph::new(style)
                .with_props(spacing(0.0, 0.0).with_keep_next(true))
                .with_inlines([picture, Inline::text("A", style)])
                .into(),
        );
        blocks.push(lines(style, 2, spacing(0.0, 0.0)));
        document.add_section(Section::new(setup()).with_blocks(blocks));
        let (laid, _) = laid(&document, 100);
        let pages = laid.expect("pages").pages;
        let images = |page: &Page| {
            page.items
                .iter()
                .filter(|item| matches!(item, DisplayItem::Image(_)))
                .count()
        };
        assert_eq!(texts(&pages[1]).len(), 3);
        assert_eq!(pages.iter().map(images).collect::<Vec<_>>(), [1, 1]);
    }

    /// A picture 30 x 10 of `document`, placed `across` and `down`, without wrapping.
    fn anchored_picture(
        document: &mut Document,
        across: (
            crate::ir::HorizontalReference,
            crate::ir::HorizontalPlacement,
        ),
        down: (crate::ir::VerticalReference, crate::ir::VerticalPlacement),
    ) -> Inline {
        use crate::ir::{
            AnchoredObject, HorizontalAnchor, ImageData, ImageFormat, ObjectContent, Picture, Size,
            VerticalAnchor,
        };
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        Inline::anchored(AnchoredObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(30.0), Pt(10.0)),
            HorizontalAnchor::default()
                .with_relative_to(across.0)
                .with_placement(across.1),
            VerticalAnchor::default()
                .with_relative_to(down.0)
                .with_placement(down.1),
        ))
    }

    #[test]
    fn a_note_s_reference_draws_its_number() {
        use crate::ir::{Note, NoteKind, VerticalPosition};
        // Two footnotes and an endnote: the references draw 1, 2 and i, in their own
        // style; one with a custom mark draws no number, the text after it being the mark.
        let mut document = Document::default();
        let style = document
            .add_run_style(RunStyle::default().with_fonts(RunFonts::new("Officewright Test")));
        let mark = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_vertical(VerticalPosition::Superscript),
        );
        let mut note = |kind| document.add_note(Note::new(kind, []));
        let (first, second, end, custom) = (
            note(NoteKind::Footnote),
            note(NoteKind::Footnote),
            note(NoteKind::Endnote),
            note(NoteKind::Footnote),
        );
        let inlines = vec![
            Inline::text("A", style),
            Inline::note_reference(first, false, mark),
            Inline::text("A", style),
            Inline::note_reference(second, false, mark),
            Inline::text("A", style),
            Inline::note_reference(end, false, mark),
            Inline::text("A", style),
            Inline::note_reference(custom, true, mark),
            Inline::text("Á", mark),
            // A custom mark draws no number even for a note another reference numbers.
            Inline::note_reference(first, true, mark),
        ];
        document.add_section(Section::new(setup()).with_blocks(vec![holding(style, inlines)]));
        let (laid, report) = laid(&document, 10);
        let page = &laid.expect("pages").pages[0];
        assert_eq!(texts(page), ["A", "1", "A", "2", "A", "i", "A", "Á"]);
        // A number is raised as its style says.
        let baseline = |text: &str| {
            page.items.iter().find_map(|item| match item {
                DisplayItem::Glyphs(run) if run.clusters.iter().any(|c| c.text == text) => {
                    Some(run.origin.y.0)
                }
                _ => None,
            })
        };
        let (number, text) = (baseline("1").expect("1"), baseline("A").expect("A"));
        assert!(number < text, "{number} {text}");
        // Nothing of the notes is left out.
        assert!(
            !report
                .entries()
                .iter()
                .any(|entry| entry.kind() == ReportKind::FeatureUnsupported),
            "{report:?}"
        );
    }

    #[test]
    fn note_numbers_written_otherwise_are_reported_and_references_in_headers_are_not() {
        use crate::ir::{
            InlineObject, Note, NoteKind, NoteProps, NoteRestart, NumberFormat, ObjectContent, Size,
        };
        const DECIMAL: &str =
            "note numbers in a format the layout does not write are written as decimal";
        // A section whose footnotes are numbered in a format the layout does not write and
        // start again on each page, with its one footnote referenced nowhere, in the
        // body, in a text box of the body, in a field's result in that box, in the header,
        // or in the header and the box.
        #[derive(Clone, Copy, PartialEq)]
        enum Place {
            Nowhere,
            Body,
            TextBox,
            TextBoxField,
            Header,
            HeaderAndTextBox,
        }
        let lay = |place: Place| {
            let mut document = Document::default();
            let style = document
                .add_run_style(RunStyle::default().with_fonts(RunFonts::new("Officewright Test")));
            let note = document.add_note(Note::new(NoteKind::Footnote, []));
            let reference = Inline::note_reference(note, false, style);
            let in_box = |inline| {
                Inline::Object(InlineObject::new(
                    ObjectContent::text_box(text_box(vec![holding(
                        style,
                        vec![Inline::text("B", style), inline],
                    )])),
                    Size::new(Pt(40.0), Pt(30.0)),
                ))
            };
            let mut body = vec![Inline::text("A", style)];
            let mut header = vec![Inline::text("Z", style)];
            match place {
                Place::Nowhere => {}
                Place::Body => body.push(reference),
                Place::TextBox => body.push(in_box(reference)),
                Place::TextBoxField => body.push(in_box(Inline::Field(
                    crate::ir::Field::new(crate::ir::FieldKind::Other("QUOTE".into()), style)
                        .with_result(vec![reference]),
                ))),
                Place::Header => header.push(reference),
                Place::HeaderAndTextBox => {
                    body.push(in_box(reference.clone()));
                    header.push(reference);
                }
            }
            let footnotes = NoteProps::footnotes()
                .with_format(NumberFormat::Other("hebrew1".into()))
                .with_restart(NoteRestart::EachPage);
            document.add_section(
                Section::new(close_frames())
                    .with_footnotes(footnotes)
                    .with_headers(HeaderFooterSet::default().with_primary([holding(style, header)]))
                    .with_blocks(vec![holding(style, body)]),
            );
            let (laid, report) = laid(&document, 10);
            let mut texts = texts(&laid.expect("pages").pages[0]);
            texts.sort();
            let unsupported: Vec<String> = report
                .iter()
                .filter(|entry| entry.kind() == ReportKind::FeatureUnsupported)
                .map(|entry| entry.message().to_owned())
                .collect();
            (texts, unsupported)
        };
        let none: Vec<String> = Vec::new();
        // Numbered in the body, in decimal, which is reported, from the start on its page;
        // the number in the text's style is one run with it.
        assert_eq!(
            lay(Place::Body),
            (vec!["A1".into(), "Z".into()], vec![DECIMAL.to_owned()])
        );
        // A footnote referenced nowhere numbers nothing, and nothing is reported; nor is
        // one in a text box, which Word ignores, even in a field's result there.
        assert_eq!(
            lay(Place::Nowhere),
            (vec!["A".into(), "Z".into()], none.clone())
        );
        for place in [Place::TextBox, Place::TextBoxField] {
            assert_eq!(
                lay(place),
                (vec!["A".into(), "B".into(), "Z".into()], none.clone())
            );
        }
        // One in the header shows no number and its note is left out, also when a text
        // box references the note too: as Word's render of `E-footnote-header.docx`
        // shows, so nothing is reported (#549).
        assert_eq!(
            lay(Place::Header),
            (vec!["A".into(), "Z".into()], none.clone())
        );
        assert_eq!(
            lay(Place::HeaderAndTextBox),
            (vec!["A".into(), "B".into(), "Z".into()], none)
        );
    }

    #[test]
    fn a_floating_object_takes_no_line_of_its_own() {
        use crate::ir::{
            HorizontalPlacement, HorizontalReference, VerticalPlacement, VerticalReference,
        };
        // Issue #476: a paragraph of `A`, `B`, `W` (40 `A`s, 240 pt), `X` (10 `A`s), `V`
        // (`AA`), `U` (5 `A`s) and `s` a space, `h` a soft hyphen, `b` a line break, `g` a
        // page break, `c` a column break and `p` a floating picture placed from the top of
        // its line, then a paragraph `Z`, in exact lines of 20 pt on pages with a body
        // 260 pt wide: lines at 20, 40 and 60 down, their baselines at 36, 56 and 76. A
        // picture at the end, or right after a break, adds no line, as Word adds none: the
        // line shape that ends "Sinceramente," in `form-cfpb-credit-form-c3-es`, and the
        // text box after a page break in `letter-dol-cobra-election-notice`, its heading
        // first on its page.
        type Texts<'a> = &'a [(usize, &'a str, f64)];
        type Pictures<'a> = &'a [(usize, f64)];
        let cases: [(&str, Texts<'_>, Pictures<'_>); 15] = [
            ("Ap", &[(0, "A", 36.0), (0, "Z", 56.0)], &[(0, 20.0)]),
            (
                "App",
                &[(0, "A", 36.0), (0, "Z", 56.0)],
                &[(0, 20.0), (0, 20.0)],
            ),
            (
                "AbpB",
                &[(0, "A", 36.0), (0, "B", 56.0), (0, "Z", 76.0)],
                &[(0, 40.0)],
            ),
            (
                "AbppB",
                &[(0, "A", 36.0), (0, "B", 56.0), (0, "Z", 76.0)],
                &[(0, 40.0), (0, 40.0)],
            ),
            (
                "AbBp",
                &[(0, "A", 36.0), (0, "B", 56.0), (0, "Z", 76.0)],
                &[(0, 40.0)],
            ),
            (
                "AgpB",
                &[(0, "A", 36.0), (1, "B", 36.0), (1, "Z", 56.0)],
                &[(1, 20.0)],
            ),
            // Only the paragraph's end after the page or column break: the picture stays
            // on the break's line, and the next paragraph starts the next page.
            ("Agp", &[(0, "A", 36.0), (1, "Z", 36.0)], &[(0, 20.0)]),
            ("Acp", &[(0, "A", 36.0), (1, "Z", 36.0)], &[(0, 20.0)]),
            // After a line break the paragraph's mark has a line of its own, and the picture
            // at the end goes on it.
            ("Abp", &[(0, "A", 36.0), (0, "Z", 76.0)], &[(0, 40.0)]),
            ("pA", &[(0, "A", 36.0), (0, "Z", 56.0)], &[(0, 20.0)]),
            (
                "ApB",
                &[(0, "A", 36.0), (0, "B", 36.0), (0, "Z", 56.0)],
                &[(0, 20.0)],
            ),
            // Where a line wraps, at a space or a soft hyphen, the picture stays at the end
            // of the line before, and the soft hyphen draws its hyphen.
            ("WspX", WRAPPED, &[(0, 20.0)]),
            ("WhpX", HYPHENATED, &[(0, 20.0)]),
            // A soft hyphen whose hyphen does not fit, then a picture: the line wraps at the
            // spaces before, as it does with no picture, and `AA` goes to line 2 with it.
            ("WssVhpX", AT_THE_SPACES, &[(0, 40.0)]),
            // A wrap at a space, then a picture inside the next word: the word is not broken
            // at the picture, and the picture goes to line 2 with it.
            ("WsVpU", IN_A_WORD, &[(0, 40.0)]),
        ];
        const WRAPPED: &[(usize, &str, f64)] = &[
            (0, "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", 36.0),
            (0, " ", 36.0),
            (0, "AAAAAAAAAA", 56.0),
            (0, "Z", 76.0),
        ];
        // The soft hyphen itself is not drawn, as in Word's PDF, and the hyphen drawn for
        // it stands for a hyphen-minus.
        const HYPHENATED: &[(usize, &str, f64)] = &[
            (0, "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", 36.0),
            (0, "-", 36.0),
            (0, "AAAAAAAAAA", 56.0),
            (0, "Z", 76.0),
        ];
        const AT_THE_SPACES: &[(usize, &str, f64)] = &[
            (0, "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", 36.0),
            (0, "  ", 36.0),
            (0, "AA", 56.0),
            (0, "AAAAAAAAAA", 56.0),
            (0, "Z", 76.0),
        ];
        const IN_A_WORD: &[(usize, &str, f64)] = &[
            (0, "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", 36.0),
            (0, " ", 36.0),
            (0, "AA", 56.0),
            (0, "AAAAA", 56.0),
            (0, "Z", 76.0),
        ];
        for (paragraph, texts, pictures) in cases {
            let mut document = Document::default();
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0)),
            );
            let mut inlines = Vec::new();
            for code in paragraph.chars() {
                inlines.push(match code {
                    'b' => Inline::line_break(BreakClear::None, style),
                    'g' => Inline::page_break(style),
                    'c' => Inline::column_break(style),
                    'p' => anchored_picture(
                        &mut document,
                        (
                            HorizontalReference::Page,
                            HorizontalPlacement::Offset(Pt(200.0)),
                        ),
                        (VerticalReference::Line, VerticalPlacement::Offset(Pt(0.0))),
                    ),
                    'W' => Inline::text("A".repeat(40), style),
                    'X' => Inline::text("A".repeat(10), style),
                    'V' => Inline::text("AA", style),
                    'U' => Inline::text("AAAAA", style),
                    's' => Inline::text(" ", style),
                    'h' => Inline::soft_hyphen(style),
                    text => Inline::text(text.to_string(), style),
                });
            }
            document.add_section(Section::new(setup()).with_blocks(vec![
                holding(style, inlines),
                text_paragraph(style, "Z", spacing(0.0, 0.0)),
            ]));
            let (laid, _) = laid(&document, 10);
            let pages = laid.expect("pages").pages;
            let drawn: Vec<(usize, String, f64)> = pages
                .iter()
                .enumerate()
                .flat_map(|(number, page)| {
                    drawing(page).into_iter().filter_map(move |item| {
                        // `text TEXT X Y`, the text perhaps a space.
                        let rest = item.strip_prefix("text ")?;
                        let mut words = rest.rsplitn(3, ' ');
                        let y = words.next().and_then(|y| y.parse().ok())?;
                        let _x = words.next()?;
                        Some((number, words.next().unwrap_or_default().to_owned(), y))
                    })
                })
                .collect();
            let placed: Vec<(usize, f64)> = pages
                .iter()
                .enumerate()
                .flat_map(|(number, page)| {
                    picture_places(page)
                        .into_iter()
                        .map(move |(_, y)| (number, y))
                })
                .collect();
            let texts: Vec<(usize, String, f64)> = texts
                .iter()
                .map(|(page, text, y)| (*page, (*text).to_owned(), *y))
                .collect();
            assert_eq!(drawn, texts, "{paragraph}");
            assert_eq!(placed, pictures, "{paragraph}");
        }
    }

    /// Where the pictures `page` draws are, in drawing order.
    fn picture_places(page: &Page) -> Vec<(f64, f64)> {
        page.items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Image(image) => Some((image.at.x.0, image.at.y.0)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_floating_picture_is_placed_from_where_its_paragraph_line_and_character_are() {
        use crate::ir::{HorizontalPlacement, HorizontalReference, VerticalPlacement};
        use crate::ir::{VerticalReference as Y, Wrap};

        // A paragraph of two exact 20 pt lines at the body's top (20): on its second line,
        // after "A", one picture 5 pt right of its character and at its line's top (40),
        // another at the margin and at its paragraph's top (20), a third, 10 pt high, at
        // the bottom of its line (60, so at 50). None asks for wrapping, so the report says
        // nothing of it.
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let at_line = anchored_picture(
            &mut document,
            (
                HorizontalReference::Character,
                HorizontalPlacement::Offset(Pt(5.0)),
            ),
            (Y::Line, VerticalPlacement::Offset(Pt(0.0))),
        );
        let at_paragraph = anchored_picture(
            &mut document,
            (
                HorizontalReference::Margin,
                HorizontalPlacement::Offset(Pt(0.0)),
            ),
            (Y::Paragraph, VerticalPlacement::Offset(Pt(0.0))),
        );
        let at_line_bottom = anchored_picture(
            &mut document,
            (
                HorizontalReference::Margin,
                HorizontalPlacement::Offset(Pt(0.0)),
            ),
            (
                Y::Line,
                VerticalPlacement::Align(crate::ir::AnchorVerticalAlign::Bottom),
            ),
        );
        assert!(matches!(&at_line, Inline::Anchored(object) if object.wrap() == Wrap::None));
        let paragraph = Paragraph::new(style)
            .with_props(spacing(0.0, 0.0))
            .with_inlines([
                Inline::text("W", style),
                Inline::line_break(BreakClear::None, style),
                Inline::text("A", style),
                at_line,
                at_paragraph,
                at_line_bottom,
                Inline::text("B", style),
            ]);
        document.add_section(Section::new(setup()).with_blocks(vec![paragraph.into()]));
        let (laid, report) = laid(&document, 100);
        let pages = laid.expect("pages").pages;
        // The character before the pictures' anchors, "A", starts the second line at the
        // margin: the picture from its character is 5 pt right of there.
        assert_eq!(
            picture_places(&pages[0]),
            [(25.0, 40.0), (20.0, 20.0), (20.0, 50.0)]
        );
        assert!(
            !messages(&report)
                .iter()
                .any(|message| message.contains("does not wrap")),
            "{report:?}"
        );
    }

    #[test]
    fn a_picture_from_its_character_is_placed_at_the_left_of_the_character_before_its_anchor() {
        use crate::ir::VerticalReference as Y;
        use crate::ir::{HorizontalPlacement, HorizontalReference, VerticalPlacement};
        // Word's references of `E-anchor-character-letter` (cases 01 to 07) and
        // `E-anchor-column-character` (cases 01 to 05): at the left of the one character
        // before the anchor, a letter or a space, and at the anchor with none before it.
        // With a line break after the anchor, at the anchor (`E-vml-anchor-relative` case
        // 02). The margin is at 20 pt, "A" is 6 pt wide and a space 2.5 pt.
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let at = |document: &mut Document, across: (HorizontalReference, f64)| {
            anchored_picture(
                document,
                (across.0, HorizontalPlacement::Offset(Pt(across.1))),
                (Y::Paragraph, VerticalPlacement::Offset(Pt(0.0))),
            )
        };
        let character = (HorizontalReference::Character, 0.0);
        let page = (HorizontalReference::Page, 250.0);
        let text = |text: &str| Inline::text(text, style);
        let paragraphs = [
            // After a letter.
            vec![text("AA"), at(&mut document, character), text("A")],
            // After a space, and after the second of two, in runs of their own.
            vec![text("AA "), at(&mut document, character), text("A")],
            vec![
                text("AA "),
                text(" "),
                at(&mut document, character),
                text("A"),
            ],
            // First in its paragraph.
            vec![at(&mut document, character), text("A")],
            // After a tab.
            vec![
                text("A"),
                Inline::tab(style),
                at(&mut document, character),
                text("A"),
            ],
            // Past another anchor, and two anchors at one place.
            vec![
                text("AA"),
                at(&mut document, page),
                at(&mut document, character),
                at(&mut document, character),
                text("A"),
            ],
            // With a line break after the anchors, and with none at the paragraph's end.
            vec![
                text("AA"),
                at(&mut document, character),
                at(&mut document, character),
                Inline::line_break(BreakClear::None, style),
                text("A"),
            ],
            vec![text("AA"), at(&mut document, character)],
        ];
        let expected = [
            vec![26.0],
            vec![32.0],
            vec![34.5],
            vec![20.0],
            vec![26.0],
            vec![26.0, 26.0],
            vec![32.0, 32.0],
            vec![26.0],
        ];
        for (inlines, expected) in paragraphs.into_iter().zip(expected) {
            let mut document = document.clone();
            document.add_section(Section::new(setup()).with_blocks(vec![holding(style, inlines)]));
            let (laid, _) = laid(&document, 10);
            let pages = laid.expect("pages").pages;
            let places: Vec<f64> = picture_places(&pages[0])
                .into_iter()
                .map(|place| place.0)
                .filter(|&x| (x - 250.0).abs() > 0.01)
                .collect();
            assert_eq!(places, expected);
        }
    }

    #[test]
    fn a_picture_from_its_character_takes_the_character_as_it_is_laid_out() {
        use crate::ir::VerticalReference as Y;
        use crate::ir::{HorizontalPlacement, HorizontalReference, VerticalPlacement};
        // Hypotheses, as no reference shows them. With no character before it, an anchor
        // is where its line starts, here 10 pt past the margin at 20 pt. A letter with a
        // combining mark the font lacks, drawn after it, is one character, whose left is the
        // letter's. A note reference
        // that shows no number, as in a header, is passed over.
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let anchor = anchored_picture(
            &mut document,
            (
                HorizontalReference::Character,
                HorizontalPlacement::Offset(Pt(0.0)),
            ),
            (Y::Paragraph, VerticalPlacement::Offset(Pt(0.0))),
        );
        let note = document.add_note(crate::ir::Note::new(
            crate::ir::NoteKind::Footnote,
            vec![lines(style, 1, spacing(0.0, 0.0))],
        ));
        let text = |text: &str| Inline::text(text, style);
        let indented =
            spacing(0.0, 0.0).with_indent(crate::ir::Indent::default().with_first_line(Pt(10.0)));
        let paragraph = |props, inlines: Vec<Inline>| {
            Block::from(
                Paragraph::new(style)
                    .with_props(props)
                    .with_inlines(inlines),
            )
        };
        let first = paragraph(indented, vec![anchor.clone(), text("A")]);
        let marked = paragraph(
            spacing(0.0, 0.0),
            vec![text("AA\u{302}"), anchor.clone(), text("A")],
        );
        let reference = paragraph(
            spacing(0.0, 0.0),
            vec![
                text("AA"),
                Inline::note_reference(note, false, style),
                anchor,
                text("A"),
            ],
        );
        let body = document.clone();
        let header = HeaderFooterSet::default().with_primary(vec![reference]);
        for (blocks, headers, expected) in [
            (vec![first], HeaderFooterSet::default(), 30.0),
            (vec![marked], HeaderFooterSet::default(), 26.0),
            (vec![lines(style, 1, spacing(0.0, 0.0))], header, 26.0),
        ] {
            let mut document = body.clone();
            document.add_section(
                Section::new(setup())
                    .with_headers(headers)
                    .with_blocks(blocks),
            );
            let fonts = book(vec![minimal()]);
            let mut fonts = Fonts::new(&fonts);
            let laid = paginate(&document, &mut fonts, &mut Shaper::new(), 10).expect("pages");
            let places: Vec<f64> = picture_places(&laid.pages[0])
                .into_iter()
                .map(|place| place.0)
                .collect();
            assert_eq!(places, [expected]);
        }
    }

    #[test]
    fn a_picture_from_its_character_does_not_take_a_list_label_for_it() {
        use crate::ir::VerticalReference as Y;
        use crate::ir::{
            HorizontalPlacement, HorizontalReference, Indent, Level, LevelTextPart, ListDefinition,
            ListInstance, ListItem, Suffix, VerticalPlacement,
        };
        // A list item whose first piece is the anchor: the picture is where the item's text
        // starts, past the label "a" (5 pt from the margin at 20 pt, 40 pt before the text's
        // indent) and its tab, space (2.5 pt) or nothing, as no character of the paragraph
        // comes before it. After a letter it is at that letter as in any paragraph.
        for (suffix, text) in [
            (Suffix::Tab, 60.0),
            (Suffix::Space, 27.5),
            (Suffix::Nothing, 25.0),
        ] {
            let mut document = Document::default();
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0)),
            );
            let level = Level::default()
                .with_text([LevelTextPart::Literal("a".into())])
                .with_suffix(suffix);
            let list = document.add_list(ListDefinition::default().with_levels([level]));
            let instance = document.add_list_instance(ListInstance::new(list));
            let anchor = anchored_picture(
                &mut document,
                (
                    HorizontalReference::Character,
                    HorizontalPlacement::Offset(Pt(0.0)),
                ),
                (Y::Paragraph, VerticalPlacement::Offset(Pt(0.0))),
            );
            let indent = Indent::default()
                .with_start(Pt(40.0))
                .with_first_line(Pt(-40.0));
            let item = |inlines: Vec<Inline>| {
                Block::from(
                    Paragraph::new(style)
                        .with_props(spacing(0.0, 0.0).with_indent(indent))
                        .with_list(Some(ListItem::new(instance, 0, style)))
                        .with_inlines(inlines),
                )
            };
            let letter = || Inline::text("A", style);
            let blocks = vec![
                item(vec![anchor.clone(), letter()]),
                item(vec![letter(), anchor, letter()]),
            ];
            document.add_section(Section::new(setup()).with_blocks(blocks));
            let fonts = book(vec![minimal()]);
            let mut fonts = Fonts::new(&fonts);
            let laid = paginate(&document, &mut fonts, &mut Shaper::new(), 10).expect("pages");
            let places: Vec<f64> = picture_places(&laid.pages[0])
                .into_iter()
                .map(|place| place.0)
                .collect();
            assert_eq!(places, [text, text], "{suffix:?}");
        }
    }

    #[test]
    fn many_anchors_on_a_line_take_time_in_proportion() {
        use crate::ir::VerticalReference as Y;
        use crate::ir::{HorizontalPlacement, HorizontalReference, VerticalPlacement};
        // "A", then 20,000 pictures 0 pt from their character: laid out in a few seconds in
        // a debug build, where finding the character of each anchor by going back over the
        // anchors before it took minutes. Each is at the left of "A".
        const COUNT: usize = 20_000;
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let mut inlines = vec![Inline::text("A", style)];
        for _ in 0..COUNT {
            inlines.push(anchored_picture(
                &mut document,
                (
                    HorizontalReference::Character,
                    HorizontalPlacement::Offset(Pt(0.0)),
                ),
                (Y::Paragraph, VerticalPlacement::Offset(Pt(0.0))),
            ));
        }
        document.add_section(Section::new(setup()).with_blocks(vec![holding(style, inlines)]));
        let started = std::time::Instant::now();
        let (laid, _) = laid(&document, 10);
        let elapsed = started.elapsed();
        let pages = laid.expect("pages").pages;
        let places = picture_places(&pages[0]);
        assert_eq!(places.len(), COUNT);
        assert!(
            places.iter().all(|place| place.0 == places[0].0),
            "{:?}",
            places[0]
        );
        assert!(
            elapsed < LINEAR_NOTES,
            "{COUNT} anchors on a line took {elapsed:?}: placing them is no longer linear"
        );
    }

    #[test]
    fn a_picture_from_a_paragraph_s_first_line_is_measured_from_above_its_space_before() {
        use crate::ir::VerticalReference as Y;
        use crate::ir::{HorizontalPlacement, HorizontalReference, VerticalPlacement};
        // Word's references of `E-anchor-paragraph-line` (case 09) and
        // `E-anchor-paragraph-header-note` (cases 01 and 02): a picture 0 pt down from the
        // line of a paragraph's first line is level with one 0 pt down from the paragraph,
        // above the paragraph's space before, in the body and in a header; one from a later
        // line is at that line's top. In the body, under a paragraph of one exact 20 pt line,
        // a paragraph with 12 pt before holds pictures from itself (x 100) and from its
        // first line (140), and on its second line one from that line (180); in the header,
        // under such a paragraph, one with 5 pt before holds pictures from itself (200) and
        // from its line (240).
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let at = |document: &mut Document, x: f64, down: Y| {
            anchored_picture(
                document,
                (
                    HorizontalReference::Page,
                    HorizontalPlacement::Offset(Pt(x)),
                ),
                (down, VerticalPlacement::Offset(Pt(0.0))),
            )
        };
        let body = Paragraph::new(style)
            .with_props(spacing(12.0, 0.0))
            .with_inlines([
                at(&mut document, 100.0, Y::Paragraph),
                at(&mut document, 140.0, Y::Line),
                Inline::text("A", style),
                Inline::line_break(BreakClear::None, style),
                Inline::text("B", style),
                at(&mut document, 180.0, Y::Line),
            ]);
        let header = Paragraph::new(style)
            .with_props(spacing(5.0, 0.0))
            .with_inlines([
                at(&mut document, 200.0, Y::Paragraph),
                at(&mut document, 240.0, Y::Line),
                Inline::text("H", style),
            ]);
        document.add_section(
            Section::new(close_frames())
                .with_headers(
                    HeaderFooterSet::default().with_primary([
                        text_paragraph(style, "H", spacing(0.0, 0.0)),
                        header.into(),
                    ]),
                )
                .with_blocks(vec![
                    text_paragraph(style, "W", spacing(0.0, 0.0)),
                    body.into(),
                ]),
        );
        let (laid, _) = laid(&document, 10);
        let pages = laid.expect("pages").pages;
        let places = picture_places(&pages[0]);
        let y = |x: f64| {
            places
                .iter()
                .find(|place| (place.0 - x).abs() < 0.01)
                .map(|place| place.1)
                .expect("a picture")
        };
        assert_eq!(y(140.0), y(100.0), "{places:?}");
        assert_eq!(y(180.0), y(100.0) + 12.0 + 20.0, "{places:?}");
        assert_eq!(y(240.0), y(200.0), "{places:?}");
    }

    #[test]
    fn the_lines_of_a_paragraph_go_around_a_picture_from_its_first_line_where_it_is_drawn() {
        use crate::ir::{
            AnchoredObject, HorizontalAnchor, HorizontalPlacement, HorizontalReference, ImageData,
            ImageFormat, ObjectContent, Picture, Size, VerticalAnchor, VerticalPlacement,
            VerticalReference, Wrap,
        };
        // Under a paragraph of one exact 20 pt line at the body's top (20), a paragraph with
        // 12 pt before anchors a picture 30 x 10, wrapped square, at the margin and 0 pt down
        // from its first line: at the paragraph's top (40), within its space before, where
        // its lines are laid out as they go around it. Its line, from 52, meets it nowhere
        // and starts at the margin, and the report says nothing of a guess.
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let picture = Inline::anchored(
            AnchoredObject::new(
                ObjectContent::Picture(Picture::new(image)),
                Size::new(Pt(30.0), Pt(10.0)),
                HorizontalAnchor::default()
                    .with_relative_to(HorizontalReference::Margin)
                    .with_placement(HorizontalPlacement::Offset(Pt(0.0))),
                VerticalAnchor::default()
                    .with_relative_to(VerticalReference::Line)
                    .with_placement(VerticalPlacement::Offset(Pt(0.0))),
            )
            .with_wrap(Wrap::Square),
        );
        let anchoring = Paragraph::new(style)
            .with_props(spacing(12.0, 0.0))
            .with_inlines([picture, Inline::text("B", style)]);
        document.add_section(Section::new(setup()).with_blocks(vec![
            text_paragraph(style, "W", spacing(0.0, 0.0)),
            anchoring.into(),
        ]));
        let (laid, report) = laid(&document, 10);
        let pages = laid.expect("pages").pages;
        assert_eq!(picture_places(&pages[0]), [(20.0, 40.0)]);
        let b = pages[0]
            .items
            .iter()
            .find_map(|item| match item {
                DisplayItem::Glyphs(run)
                    if run.clusters.iter().any(|cluster| cluster.text == "B") =>
                {
                    Some(run.origin.x.0)
                }
                _ => None,
            })
            .expect("the run of B");
        assert_eq!(b, 20.0);
        let messages = messages(&report);
        assert!(
            !messages
                .iter()
                .any(|m| m.contains("as if it were positioned")),
            "{messages:?}"
        );
    }

    /// Two pictures for case `n`, in a paragraph of one exact 20 pt line: one 0 pt down
    /// from its paragraph, at x `100 + 10 n` on the page, and one aligned to the bottom of
    /// its line, at `105 + 10 n`, which, 10 pt high, has its top 10 pt below the line's.
    fn from_paragraph_and_line(document: &mut Document, n: u32) -> [Inline; 2] {
        use crate::ir::VerticalReference as Y;
        use crate::ir::{
            AnchorVerticalAlign, HorizontalPlacement, HorizontalReference, VerticalPlacement,
        };
        let mut at = |x: f64, down: (Y, VerticalPlacement)| {
            anchored_picture(
                document,
                (
                    HorizontalReference::Page,
                    HorizontalPlacement::Offset(Pt(x)),
                ),
                down,
            )
        };
        let x = 100.0 + 10.0 * f64::from(n);
        [
            at(x, (Y::Paragraph, VerticalPlacement::Offset(Pt(0.0)))),
            at(
                x + 5.0,
                (
                    Y::Line,
                    VerticalPlacement::Align(AnchorVerticalAlign::Bottom),
                ),
            ),
        ]
    }

    /// The top of the line of the picture aligned to its bottom of
    /// [`from_paragraph_and_line`], drawn at `y`.
    fn line_top_of(y: f64) -> f64 {
        y - 10.0
    }

    /// How far above its line's top the picture from its paragraph of each case of
    /// [`from_paragraph_and_line`] is drawn on `pages`, by case.
    fn paragraph_tops_above_lines(pages: &[Page]) -> Vec<(u32, f64)> {
        let places: Vec<(f64, f64)> = pages.iter().flat_map(picture_places).collect();
        let y = |x: f64| {
            places
                .iter()
                .find(|place| (place.0 - x).abs() < 0.01)
                .map(|place| place.1)
        };
        let mut above: Vec<(u32, f64)> = (1..20)
            .filter_map(|n| {
                let x = 100.0 + 10.0 * f64::from(n);
                Some((n, line_top_of(y(x + 5.0)?) - y(x)?))
            })
            .collect();
        above.sort_by_key(|&(n, _)| n);
        above
    }

    #[test]
    fn an_object_raised_by_its_paragraph_s_space_before_is_drawn_above_it_on_its_first_line() {
        use crate::ir::{ImageData, ImageFormat, InlineObject, ObjectContent, Picture, Size};
        // Word's render of `E-textbox-vml-inline` (#521): an inline VML text box in a
        // paragraph with 12 pt before is drawn from the paragraph's top, above that space,
        // while its line keeps it. Each line holds a raised picture and then one that is
        // not; exact 20 pt lines, the body's top at 20:
        // - 1: "A", nothing before;
        // - 2: 12 pt before: the line's top at 52, the raised picture 12 pt higher;
        // - 3: 12 pt before, the pictures on its second line, which has no space above;
        // - 4: 12 pt before, at the top of the next page after a page break, which drops
        //   the space in mode 15, the mode of Word's render.
        let mut document = Document::new(
            crate::ir::DocumentSettings::default().with_compat_mode(CompatMode::Word2013),
        );
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let picture = |raised: bool| {
            Inline::Object(
                InlineObject::new(
                    ObjectContent::Picture(Picture::new(image)),
                    Size::new(Pt(30.0), Pt(10.0)),
                )
                .with_raised_by_space_before(raised),
            )
        };
        let pair = || [picture(true), picture(false)];
        let paragraph = |props: ParagraphProps, inlines: Vec<Inline>| -> Block {
            Paragraph::new(style)
                .with_props(props)
                .with_inlines(inlines)
                .into()
        };
        let [r2, n2] = pair();
        let [r3, n3] = pair();
        let [r4, n4] = pair();
        let blocks = vec![
            lines(style, 1, spacing(0.0, 0.0)),
            paragraph(spacing(12.0, 0.0), vec![Inline::text("B", style), r2, n2]),
            paragraph(
                spacing(12.0, 0.0),
                vec![
                    Inline::text("C", style),
                    Inline::line_break(BreakClear::None, style),
                    r3,
                    n3,
                ],
            ),
            paragraph(
                spacing(12.0, 0.0).with_page_break_before(true),
                vec![r4, n4],
            ),
        ];
        document.add_section(Section::new(setup()).with_blocks(blocks));
        let (result, _) = laid(&document, 10);
        let pages = result.expect("pages").pages;
        assert_eq!(pages.len(), 2);
        // How far above the picture that is not raised each raised one is drawn, by line.
        let raised: Vec<f64> = pages
            .iter()
            .flat_map(|page| {
                picture_places(page)
                    .chunks(2)
                    .map(|pair| match pair {
                        [raised, other] => other.1 - raised.1,
                        _ => f64::NAN,
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(raised, [12.0, 0.0, 0.0]);
        // The line keeps its space: its pictures are where they are without the flag.
        let tops: Vec<f64> = pages
            .iter()
            .flat_map(|page| picture_places(page).into_iter().skip(1).step_by(2))
            .map(|place| place.1)
            .collect();
        assert_eq!(tops.len(), 3);
        assert!(tops[0] > 52.0 && tops[0] < 72.0, "{tops:?}");
    }

    #[test]
    fn a_floating_object_from_its_paragraph_is_placed_below_the_space_after_above_it() {
        use crate::ir::{Note, NoteKind, NotePosition};
        // Word's renders of `E-textbox-from-paragraph`, `E-textbox-vml` and
        // `letter-cfpb-validation-notice` (#541): an object placed from its paragraph is
        // measured from the paragraph's top, where the space after of the paragraph above it
        // ends. Each paragraph anchors one picture from itself and one from its line: the
        // first is higher by the space between the paragraph's top and its first line.
        // In the text, all of one style:
        // - 1: 4 pt before at the start of the document, and 10 after;
        // - 2: 6 pt before, under 10 pt after, which make 10 pt between the lines, and 2 after;
        // - 9: 4 pt before under those 2 pt, which make 4 pt between the lines;
        // - then a paragraph with 6 pt after and contextual spacing, which leaves it out;
        // - 3: 4 pt before under it;
        // - 8: 6 pt before, dropped at the top of the next page, after a page break.
        // In a note: 4, 4 pt before under the separator; 5, 6 pt before and after, both left
        // out by contextual spacing; 11, 6 pt before under it, and 6 after; 14, 4 pt before
        // under those 6 pt, and 6 after. In a second note: 15, 4 pt before under those 6 pt.
        let page = setup().with_size(PageSize::new(Pt(300.0), Pt(400.0)));
        let document = with_notes(
            page,
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let [p4, l4] = from_paragraph_and_line(document, 4);
                let [p5, l5] = from_paragraph_and_line(document, 5);
                let [p11, l11] = from_paragraph_and_line(document, 11);
                let [p14, l14] = from_paragraph_and_line(document, 14);
                let [p15, l15] = from_paragraph_and_line(document, 15);
                let note = [
                    Paragraph::new(style)
                        .with_props(spacing(4.0, 0.0))
                        .with_inlines([Inline::note_number(mark), p4, l4, Inline::text("N", style)])
                        .into(),
                    Paragraph::new(style)
                        .with_props(spacing(6.0, 6.0).with_contextual_spacing(true))
                        .with_inlines([p5, l5, Inline::text("N", style)])
                        .into(),
                    Paragraph::new(style)
                        .with_props(spacing(6.0, 6.0))
                        .with_inlines([p11, l11, Inline::text("N", style)])
                        .into(),
                    Paragraph::new(style)
                        .with_props(spacing(4.0, 6.0))
                        .with_inlines([p14, l14, Inline::text("N", style)])
                        .into(),
                ];
                let note = document.add_note(Note::new(NoteKind::Footnote, note));
                let second = Paragraph::new(style)
                    .with_props(spacing(4.0, 0.0))
                    .with_inlines([
                        Inline::note_number(mark),
                        p15,
                        l15,
                        Inline::text("N", style),
                    ]);
                let second = document.add_note(Note::new(NoteKind::Footnote, [second.into()]));
                let [p1, l1] = from_paragraph_and_line(document, 1);
                let [p2, l2] = from_paragraph_and_line(document, 2);
                let [p9, l9] = from_paragraph_and_line(document, 9);
                let [p3, l3] = from_paragraph_and_line(document, 3);
                let [p8, l8] = from_paragraph_and_line(document, 8);
                let reference = Inline::note_reference(note, false, style);
                let second = Inline::note_reference(second, false, style);
                let paragraph = |props: ParagraphProps, inlines: Vec<Inline>| -> Block {
                    Paragraph::new(style)
                        .with_props(props)
                        .with_inlines(inlines)
                        .into()
                };
                let a = || Inline::text("A", style);
                vec![
                    paragraph(spacing(4.0, 10.0), vec![p1, l1, a(), reference, second]),
                    paragraph(spacing(6.0, 2.0), vec![p2, l2, a()]),
                    paragraph(spacing(4.0, 0.0), vec![p9, l9, a()]),
                    paragraph(spacing(0.0, 6.0).with_contextual_spacing(true), vec![a()]),
                    paragraph(spacing(4.0, 0.0), vec![p3, l3, a()]),
                    paragraph(
                        spacing(6.0, 0.0).with_page_break_before(true),
                        vec![p8, l8, a()],
                    ),
                ]
            },
        );
        let (result, _) = laid(&document, 10);
        let pages = result.expect("pages").pages;
        assert_eq!(pages.len(), 2);
        assert_eq!(
            paragraph_tops_above_lines(&pages),
            [
                (1, 4.0),
                (2, 0.0),
                (3, 4.0),
                (4, 4.0),
                (5, 0.0),
                (8, 0.0),
                (9, 2.0),
                (11, 6.0),
                (14, 0.0),
                (15, 0.0)
            ]
        );

        // In a header: 6, 3 pt before at its top; 7, 5 pt before and 6 after, both left out
        // by contextual spacing; 12, 5 pt before under it, and 6 after; 13, 4 pt before
        // under those 6 pt.
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let [p6, l6] = from_paragraph_and_line(&mut document, 6);
        let [p7, l7] = from_paragraph_and_line(&mut document, 7);
        let [p12, l12] = from_paragraph_and_line(&mut document, 12);
        let [p13, l13] = from_paragraph_and_line(&mut document, 13);
        let header = [
            Paragraph::new(style)
                .with_props(spacing(3.0, 0.0))
                .with_inlines([p6, l6, Inline::text("H", style)])
                .into(),
            Paragraph::new(style)
                .with_props(spacing(5.0, 6.0).with_contextual_spacing(true))
                .with_inlines([p7, l7, Inline::text("H", style)])
                .into(),
            Paragraph::new(style)
                .with_props(spacing(5.0, 6.0))
                .with_inlines([p12, l12, Inline::text("H", style)])
                .into(),
            Paragraph::new(style)
                .with_props(spacing(4.0, 0.0))
                .with_inlines([p13, l13, Inline::text("H", style)])
                .into(),
        ];
        document.add_section(
            Section::new(close_frames())
                .with_headers(HeaderFooterSet::default().with_primary(header))
                .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
        );
        let (result, _) = laid(&document, 10);
        let pages = result.expect("pages").pages;
        assert_eq!(
            paragraph_tops_above_lines(&pages),
            [(6, 3.0), (7, 0.0), (12, 5.0), (13, 0.0)]
        );
    }

    #[test]
    fn the_continuation_notice_s_floating_objects_are_placed_from_its_own_space_before() {
        use crate::ir::{Note, NoteKind, NotePosition, NoteSeparators};
        // As in `the_continuation_notice_goes_under_the_part_of_a_footnote_cut`, but the note
        // is two paragraphs, the first of three lines with 6 pt after, which alone goes on
        // the first page. The notice, with 10 pt before, follows it with that space only:
        // its picture from its paragraph is 10 pt above its line, case 13.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let [p13, l13] = from_paragraph_and_line(document, 13);
                let line = |inline: Inline| [holding(style, vec![inline])];
                document.set_note_separators(
                    NoteKind::Footnote,
                    NoteSeparators::default()
                        .with_separator(line(Inline::separator(style)))
                        .with_continuation_separator(line(Inline::continuation_separator(style)))
                        .with_continuation_notice([Paragraph::new(style)
                            .with_props(spacing(10.0, 0.0))
                            .with_inlines([p13, l13, Inline::text("C", style)])
                            .into()]),
                );
                let lines_of = |count: usize, first: Option<Inline>| {
                    let mut inlines: Vec<Inline> = first.into_iter().collect();
                    for n in 0..count {
                        if n > 0 {
                            inlines.push(Inline::line_break(BreakClear::None, style));
                        }
                        inlines.push(Inline::text("N", style));
                    }
                    inlines
                };
                let note = document.add_note(Note::new(
                    NoteKind::Footnote,
                    [
                        Paragraph::new(style)
                            .with_props(spacing(0.0, 6.0))
                            .with_inlines(lines_of(3, Some(Inline::note_number(mark))))
                            .into(),
                        Paragraph::new(style)
                            .with_props(spacing(0.0, 0.0))
                            .with_inlines(lines_of(6, None))
                            .into(),
                    ],
                ));
                vec![
                    lines(style, 1, spacing(0.0, 0.0)),
                    referencing(style, (0, 0), &[note], spacing(0.0, 0.0)),
                ]
            },
        );
        let (result, _) = laid(&document, 10);
        let pages = result.expect("pages").pages;
        assert_eq!(pages.len(), 2);
        assert_eq!(paragraph_tops_above_lines(&pages[..1]), [(13, 10.0)]);
        // The notice's line is at the bottom of the first page.
        let line = picture_places(&pages[0])
            .into_iter()
            .find(|place| (place.0 - 235.0).abs() < 0.01)
            .map(|place| line_top_of(place.1));
        assert_eq!(line, Some(160.0));
    }

    #[test]
    fn floating_pictures_take_the_inside_margin_of_their_page_s_parity() {
        use crate::ir::{
            AnchorHorizontalAlign, HorizontalPlacement, HorizontalReference, VerticalPlacement,
            VerticalReference,
        };

        // At the left of the inside margin: the left margin area of odd pages (from 0),
        // the right one of even pages (from 280), in the header and the body alike.
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let inside = |document: &mut Document| {
            anchored_picture(
                document,
                (
                    HorizontalReference::InsideMargin,
                    HorizontalPlacement::Align(AnchorHorizontalAlign::Left),
                ),
                (VerticalReference::Page, VerticalPlacement::Offset(Pt(0.0))),
            )
        };
        let header = Paragraph::new(style)
            .with_props(spacing(0.0, 0.0))
            .with_inlines([inside(&mut document), Inline::text("H", style)]);
        let page = |document: &mut Document, break_before: bool| -> Block {
            Paragraph::new(style)
                .with_props(spacing(0.0, 0.0).with_page_break_before(break_before))
                .with_inlines([inside(document), Inline::text("A", style)])
                .into()
        };
        let blocks = vec![page(&mut document, false), page(&mut document, true)];
        document.add_section(
            Section::new(close_frames())
                .with_headers(HeaderFooterSet::default().with_primary([header.into()]))
                .with_blocks(blocks),
        );
        let (laid, _) = laid(&document, 100);
        let pages = laid.expect("pages").pages;
        let across = |page: &Page| -> Vec<f64> {
            picture_places(page).into_iter().map(|(x, _)| x).collect()
        };
        assert_eq!(across(&pages[0]), [0.0, 0.0]);
        assert_eq!(across(&pages[1]), [280.0, 280.0]);
    }

    #[test]
    fn a_header_part_the_budget_cuts_leaves_out_its_pictures_too() {
        // A header of a logo and "H" costs 3 (the picture, and a run and a glyph): with a
        // budget of 4 it is drawn on page 1; on page 2 the 1 left does not draw it, its
        // logo included.
        use crate::ir::VerticalReference;
        use crate::ir::{HorizontalPlacement, HorizontalReference, VerticalPlacement};

        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let logo = anchored_picture(
            &mut document,
            (
                HorizontalReference::Page,
                HorizontalPlacement::Offset(Pt(10.0)),
            ),
            (VerticalReference::Page, VerticalPlacement::Offset(Pt(5.0))),
        );
        let header = Paragraph::new(style)
            .with_props(spacing(0.0, 0.0))
            .with_inlines([logo, Inline::text("H", style)]);
        let blocks: Vec<Block> = (0..4)
            .map(|n| lines(style, 1, spacing(0.0, 0.0).with_page_break_before(n > 0)))
            .collect();
        document.add_section(
            Section::new(close_frames())
                .with_headers(HeaderFooterSet::default().with_primary([header.into()]))
                .with_blocks(blocks),
        );
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let laid = paginate_with(
            &document,
            &mut fonts,
            &mut shaper,
            100,
            (4, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN),
            Vec::new,
        )
        .expect("pages");
        let drawn: Vec<usize> = laid
            .sink
            .iter()
            .map(|page| picture_places(page).len())
            .collect();
        assert_eq!(drawn, [1, 0, 0, 0]);
    }

    #[test]
    fn a_header_s_pictures_count_towards_what_headers_draw_in_all() {
        // A header holding only a picture, drawn with a budget of 3: on three of eight
        // pages, then left out and reported.
        use crate::ir::VerticalReference;
        use crate::ir::{HorizontalPlacement, HorizontalReference, VerticalPlacement};

        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let logo = anchored_picture(
            &mut document,
            (
                HorizontalReference::Page,
                HorizontalPlacement::Offset(Pt(10.0)),
            ),
            (VerticalReference::Page, VerticalPlacement::Offset(Pt(5.0))),
        );
        let header = Paragraph::new(style)
            .with_props(spacing(0.0, 0.0))
            .with_inlines([logo]);
        let blocks: Vec<Block> = (0..8)
            .map(|n| lines(style, 1, spacing(0.0, 0.0).with_page_break_before(n > 0)))
            .collect();
        document.add_section(
            Section::new(close_frames())
                .with_headers(HeaderFooterSet::default().with_primary([header.into()]))
                .with_blocks(blocks),
        );
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let laid = paginate_with(
            &document,
            &mut fonts,
            &mut shaper,
            100,
            (3, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN),
            Vec::new,
        )
        .expect("pages");
        let drawn: Vec<usize> = laid
            .sink
            .iter()
            .map(|page| picture_places(page).len())
            .collect();
        assert_eq!(drawn, [1, 1, 1, 0, 0, 0, 0, 0]);
        let report = fonts.into_report();
        assert!(
            messages(&report)
                .iter()
                .any(|m| m.contains("left out past")),
            "{report:?}"
        );
    }

    /// The tops and bottoms of the lines `page` draws.
    fn drawn_lines(page: &Page) -> Vec<(f64, f64)> {
        page.items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Line(line) => Some((line.from.y.0, line.to.y.0)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn bar_tabs_run_through_the_paragraph_s_space_before_and_after() {
        use crate::ir::{TabKind, TabStop};

        // 12 pt before and after, as in E-bar-tab case 04, but between paragraphs without a
        // bar, which no reference shows (there every paragraph has the bar): the bar reaches
        // through the paragraph's own spacing only. Its line is at 52 to 72, 12 pt under the
        // line above it, and the paragraph after it starts 12 pt lower: from 40 to 84.
        let bar = TabStop::default()
            .with_position(Pt(30.0))
            .with_kind(TabKind::Bar);
        let between = document(|style| {
            one_section(vec![
                lines(style, 1, spacing(0.0, 0.0)),
                lines(style, 1, spacing(12.0, 12.0).with_tabs([bar])),
                lines(style, 1, spacing(0.0, 0.0)),
            ])
        });
        let (between, _) = laid(&between, 100);
        assert_eq!(
            drawn_lines(&between.expect("pages").pages[0]),
            [(40.0, 84.0)]
        );
        // Split over two pages, the first part reaches through the space before, kept at
        // the top of the document (from 20, its first line at 32, seven lines to 172), the
        // second through the space after (three lines from 20 to 80, then 12 pt).
        let split = document(|style| {
            one_section(vec![lines(style, 10, spacing(12.0, 12.0).with_tabs([bar]))])
        });
        let (split, _) = laid(&split, 100);
        let split = split.expect("pages");
        assert_eq!(drawn_lines(&split.pages[0]), [(20.0, 172.0)]);
        assert_eq!(drawn_lines(&split.pages[1]), [(20.0, 92.0)]);
        // At the top of a page the space before is dropped, and the bar with it; at the
        // bottom of the body the space after is cut, and the bar with it.
        let at_top = document(|style| {
            one_section(vec![
                lines(style, 8, spacing(0.0, 0.0)),
                lines(style, 1, spacing(12.0, 12.0).with_tabs([bar])),
            ])
        });
        let (at_top, _) = laid(&at_top, 100);
        assert_eq!(
            drawn_lines(&at_top.expect("pages").pages[1]),
            [(20.0, 52.0)]
        );
        let at_bottom = document(|style| {
            one_section(vec![lines(style, 7, spacing(12.0, 12.0).with_tabs([bar]))])
        });
        let (at_bottom, _) = laid(&at_bottom, 100);
        assert_eq!(
            drawn_lines(&at_bottom.expect("pages").pages[0]),
            [(20.0, 180.0)]
        );
        // Where contextual spacing leaves the paragraph's own space out next to one of the
        // same style, the bar does not reach through it: not into the next paragraph's
        // line after a space after left out (the first line at 32 to 52, under its space
        // before kept at the top of the document, and the next at 52 to 72), nor through a
        // space before left out under a paragraph whose own 20 pt after stays (its line at
        // 60 to 80, then its own 12 pt after).
        let contextual = spacing(12.0, 12.0).with_contextual_spacing(true);
        let after_left_out = document(|style| {
            one_section(vec![
                lines(style, 1, contextual.clone().with_tabs([bar])),
                lines(style, 1, spacing(0.0, 0.0).with_contextual_spacing(true)),
            ])
        });
        let (after_left_out, _) = laid(&after_left_out, 100);
        assert_eq!(
            drawn_lines(&after_left_out.expect("pages").pages[0]),
            [(20.0, 52.0)]
        );
        let before_left_out = document(|style| {
            one_section(vec![
                lines(style, 1, spacing(0.0, 20.0)),
                lines(style, 1, contextual.clone().with_tabs([bar])),
            ])
        });
        let (before_left_out, _) = laid(&before_left_out, 100);
        assert_eq!(
            drawn_lines(&before_left_out.expect("pages").pages[0]),
            [(60.0, 92.0)]
        );
        // Under a gap larger than its own space before, the bar reaches through its own 6 pt
        // only: the gap is the 24 pt after of the paragraph above, its line at 64 to 84.
        let larger_gap = document(|style| {
            one_section(vec![
                lines(style, 1, spacing(0.0, 24.0)),
                lines(style, 1, spacing(6.0, 0.0).with_tabs([bar])),
            ])
        });
        let (larger_gap, _) = laid(&larger_gap, 100);
        assert_eq!(
            drawn_lines(&larger_gap.expect("pages").pages[0]),
            [(58.0, 84.0)]
        );
    }

    #[test]
    fn a_bar_tab_over_unshaded_spacing_takes_the_colour_on_the_page() {
        use crate::ir::{ColorValue, Shading, TabKind, TabStop};
        use officewright_core::Color;

        // A paragraph shaded black, with 12 pt before and after: its shading covers its
        // line only, so the bar is white over the line (52 to 72) and black over the
        // spacing above and below it.
        let bar = TabStop::default()
            .with_position(Pt(30.0))
            .with_kind(TabKind::Bar);
        let shaded = spacing(12.0, 12.0).with_tabs([bar]).with_shading(Some(
            Shading::default().with_fill(ColorValue::Rgb(Color::BLACK)),
        ));
        let document = document(|style| {
            one_section(vec![
                lines(style, 1, spacing(0.0, 0.0)),
                lines(style, 1, shaded.clone()),
                lines(style, 1, spacing(0.0, 0.0)),
            ])
        });
        let (laid, _) = laid(&document, 100);
        let laid = laid.expect("pages");
        let segments: Vec<(f64, f64, Color)> = laid.pages[0]
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Line(line) => Some((line.from.y.0, line.to.y.0, line.color)),
                _ => None,
            })
            .collect();
        assert_eq!(
            segments,
            [
                (40.0, 52.0, Color::BLACK),
                (52.0, 72.0, Color::WHITE),
                (72.0, 84.0, Color::BLACK),
            ]
        );
    }

    /// Every page as the paragraphs, lines and tops of its fragments.
    fn pages(document: &Document) -> Vec<Vec<(usize, Range<usize>, f64)>> {
        let (laid, _) = laid(document, 100);
        laid.expect("pages")
            .pages
            .iter()
            .map(|page| {
                page.fragments
                    .iter()
                    .map(|f| (f.paragraph, f.lines.clone(), f.top.0))
                    .collect()
            })
            .collect()
    }

    fn one_section(blocks: Vec<Block>) -> Vec<Section> {
        vec![Section::new(setup()).with_blocks(blocks)]
    }

    #[test]
    fn paragraphs_flow_onto_pages_and_pages_are_numbered() {
        let document = document(|style| {
            one_section(
                (0..20)
                    .map(|_| lines(style, 1, spacing(0.0, 0.0)))
                    .collect(),
            )
        });
        let (laid, report) = laid(&document, 100);
        let laid = laid.expect("pages");
        assert!(report.is_empty(), "{report:?}");
        let counts: Vec<usize> = laid.pages.iter().map(|p| p.fragments.len()).collect();
        assert_eq!(counts, [8, 8, 4]);
        let numbers: Vec<u32> = laid.pages.iter().map(|p| p.number).collect();
        assert_eq!(numbers, [1, 2, 3]);
        let tops: Vec<f64> = laid.pages[1].fragments.iter().map(|f| f.top.0).collect();
        assert_eq!(tops, [20.0, 40.0, 60.0, 80.0, 100.0, 120.0, 140.0, 160.0]);
        let page = &laid.pages[0];
        assert_eq!((page.width, page.height), (Pt(300.0), Pt(200.0)));
        assert_eq!(
            page.body,
            Body {
                left: Pt(20.0),
                top: Pt(20.0),
                width: Pt(260.0),
                bottom: Pt(180.0)
            }
        );
        // What the lines draw is on their page.
        assert!(
            page.items
                .iter()
                .any(|item| matches!(item, DisplayItem::Glyphs(_)))
        );
    }

    #[test]
    fn space_between_paragraphs_is_the_larger_and_falls_off_at_the_bottom() {
        // 10 below and 15 above make 15. The eighth paragraph's line ends at the body's
        // bottom without the space below it, which may fall off the page.
        let document = document(|style| {
            one_section(vec![
                lines(style, 1, spacing(0.0, 10.0)),
                lines(style, 1, spacing(15.0, 0.0)),
            ])
        });
        assert_eq!(pages(&document), [vec![(0, 0..1, 20.0), (1, 0..1, 55.0)]]);
        let document = document_with_bottom_space();
        let laid = pages(&document);
        assert_eq!(laid.len(), 2);
        assert_eq!(laid[0].len(), 8);
        assert_eq!(laid[1], [(8, 0..1, 20.0)]);
    }

    fn document_with_bottom_space() -> Document {
        document(|style| {
            one_section(
                (0..9)
                    .map(|_| lines(style, 1, spacing(0.0, 0.0)))
                    .enumerate()
                    .map(|(i, block)| {
                        if i == 7 {
                            lines(style, 1, spacing(0.0, 30.0))
                        } else {
                            block
                        }
                    })
                    .collect(),
            )
        })
    }

    #[test]
    fn space_above_at_the_top_of_a_page_is_kept_by_the_mode_and_what_starts_the_page() {
        // Word's renders of `E-space-before-top.docx` in modes 11, 12, 14 and 15: kept at the
        // start of the document and of a section on a new page; dropped after flowing and
        // after a page break, and for a page break before in mode 15. Before mode 15 it is
        // kept for a page break before that starts a new page, here after a table as in
        // `E-table-vmerge-heights-14.docx` (#714), and dropped for one that makes no new page
        // after a page break.
        let sections = |style| {
            let mut first = vec![lines(style, 1, spacing(24.0, 0.0))];
            first.extend((0..7).map(|_| lines(style, 1, spacing(0.0, 0.0))));
            // Flows to page 2, with a table after it.
            first.push(lines(style, 1, spacing(24.0, 0.0)));
            first.push(table_with(vec![row_of(style, &[1], false)], 0.0).into());
            // A page break before.
            first.push(lines(
                style,
                1,
                spacing(24.0, 0.0).with_page_break_before(true),
            ));
            // After a paragraph that ends in a page break.
            first.push(
                Paragraph::new(style)
                    .with_props(spacing(0.0, 0.0))
                    .with_inlines([Inline::text("A", style), Inline::page_break(style)])
                    .into(),
            );
            // A page break before on the paragraph that the page break puts at the top of a
            // page, and on the first paragraph of the next section: neither makes a page.
            first.push(lines(
                style,
                1,
                spacing(24.0, 0.0).with_page_break_before(true),
            ));
            vec![
                Section::new(setup()).with_blocks(first),
                Section::new(setup()).with_blocks(vec![lines(
                    style,
                    1,
                    spacing(24.0, 0.0).with_page_break_before(true),
                )]),
            ]
        };
        for (mode, break_top) in [
            (CompatMode::Word2003, 44.0),
            (CompatMode::Word2007, 44.0),
            (CompatMode::Word2010, 44.0),
            (CompatMode::Word2013, 20.0),
        ] {
            let mut document =
                Document::new(crate::ir::DocumentSettings::default().with_compat_mode(mode));
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0)),
            );
            for section in sections(style) {
                document.add_section(section);
            }
            let laid = pages(&document);
            let tops: Vec<f64> = laid.iter().map(|page| page[0].2).collect();
            assert_eq!(
                tops,
                [44.0, 20.0, break_top, 20.0, 44.0],
                "{mode:?}: {laid:?}"
            );
            // The paragraph that ends in a page break shares page 3 with the one before it.
            assert_eq!(laid[2].iter().map(|f| f.0).collect::<Vec<_>>(), [10, 11]);
        }
    }

    #[test]
    fn before_mode_15_the_space_above_a_page_takes_off_the_space_below_the_page_before() {
        // #804: before mode 15 the space above a paragraph that starts a page by a page break
        // before or by its section is what its space before has more than the space after of
        // the paragraph before it: none of 6 pt after 6 (contract-ec-data-processing-clauses,
        // mode 14) and of 12 after 12 (`E-wrap-parts-tab-12` case 03), 24 after none
        // (`E-space-before-top-14`); 14 of 24 after 10, and none of 10 after 24. In mode 15 a
        // section's first paragraph keeps all of it, and a page break before drops it.
        let tops = |mode, after: f64, before: f64| {
            let mut document =
                Document::new(crate::ir::DocumentSettings::default().with_compat_mode(mode));
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0)),
            );
            let broken = spacing(before, after).with_page_break_before(true);
            document.add_section(Section::new(setup()).with_blocks(vec![
                lines(style, 1, spacing(0.0, after)),
                lines(style, 1, broken),
            ]));
            document.add_section(Section::new(setup()).with_blocks(vec![lines(
                style,
                1,
                spacing(before, 0.0),
            )]));
            let laid = pages(&document);
            assert_eq!(laid.len(), 3, "{laid:?}");
            [laid[1][0].2, laid[2][0].2]
        };
        for (after, before, space) in [
            (6.0, 6.0, 0.0),
            (0.0, 24.0, 24.0),
            (10.0, 24.0, 14.0),
            (24.0, 10.0, 0.0),
        ] {
            for mode in [
                CompatMode::Word2003,
                CompatMode::Word2007,
                CompatMode::Word2010,
            ] {
                let top = 20.0 + space;
                assert_eq!(
                    tops(mode, after, before),
                    [top; 2],
                    "{mode:?} {after} {before}"
                );
            }
            let kept = [20.0, 20.0 + before];
            assert_eq!(
                tops(CompatMode::Word2013, after, before),
                kept,
                "{after} {before}"
            );
        }
    }

    #[test]
    fn before_mode_15_contextual_spacing_counts_for_the_space_above_a_page() {
        // A hypothesis until a Word render (#804): contextual spacing leaves the space
        // between two paragraphs of one style out, at a page break before too. 12 pt
        // before after 20 pt after: with both contextual nothing stands above the second;
        // with only the first, its own 12 pt do, as between the two on one page, less the
        // 0 the first keeps below it.
        for (second_contextual, top) in [(true, 20.0), (false, 32.0)] {
            let mut document = Document::new(
                crate::ir::DocumentSettings::default().with_compat_mode(CompatMode::Word2010),
            );
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0)),
            );
            let first = spacing(0.0, 20.0).with_contextual_spacing(true);
            let second = spacing(12.0, 0.0)
                .with_page_break_before(true)
                .with_contextual_spacing(second_contextual);
            document.add_section(
                Section::new(setup())
                    .with_blocks(vec![lines(style, 1, first), lines(style, 1, second)]),
            );
            let laid = pages(&document);
            assert_eq!(laid.len(), 2, "{laid:?}");
            assert_eq!(laid[1][0].2, top, "{second_contextual}");
        }
    }

    #[test]
    fn no_automatic_space_stands_above_the_document_s_first_paragraph() {
        // Word's render of `business/letter-cfo-controller-alert` (mode 14, #833): its first
        // paragraph, with automatic spacing over 5 pt before, starts at the top margin. The
        // paragraph after it has its automatic space, 14 pt, and so has the first of a
        // section on a new page. Where the document turns automatic spacing off, the 5 pt
        // stand.
        let tops = |mode, flags: Vec<crate::ir::CompatFlag>| {
            let settings = crate::ir::DocumentSettings::default()
                .with_compat_mode(mode)
                .with_compat_flags(flags);
            let mut document = Document::new(settings);
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0)),
            );
            let auto = Spacing::default()
                .with_before(Pt(5.0))
                .with_before_auto(true)
                .with_line(LineSpacing::Exact(Pt(20.0)));
            let line = || lines(style, 1, ParagraphProps::default().with_spacing(auto));
            document.add_section(Section::new(setup()).with_blocks(vec![line(), line()]));
            document.add_section(Section::new(setup()).with_blocks(vec![line()]));
            let tops = pages(&document).concat().into_iter().map(|f| f.2);
            tops.collect::<Vec<f64>>()
        };
        let off = vec![crate::ir::CompatFlag::DoNotUseHTMLParagraphAutoSpacing];
        assert_eq!(tops(CompatMode::Word2010, vec![]), [20.0, 54.0, 34.0]);
        assert_eq!(tops(CompatMode::Word2013, vec![]), [20.0, 54.0, 34.0]);
        assert_eq!(tops(CompatMode::Word2013, off), [25.0, 50.0, 25.0]);
    }

    #[test]
    fn widow_control_keeps_two_lines_on_each_side_of_a_page_break() {
        let place = |singles: usize, widow_control: bool| {
            let document = document(|style| {
                let mut blocks: Vec<Block> = (0..singles)
                    .map(|_| lines(style, 1, spacing(0.0, 0.0)))
                    .collect();
                blocks.push(lines(
                    style,
                    5,
                    spacing(0.0, 0.0).with_widow_control(widow_control),
                ));
                one_section(blocks)
            });
            pages(&document)
                .iter()
                .map(|page| {
                    page.iter()
                        .filter(|f| f.0 == singles)
                        .map(|f| f.1.len())
                        .sum()
                })
                .collect::<Vec<usize>>()
        };
        // Room for 3 of 5: 3 and 2.
        assert_eq!(place(5, true), [3, 2]);
        // Room for 4 of 5: one would be alone at the top of the next page, so 3 and 2.
        assert_eq!(place(4, true), [3, 2]);
        assert_eq!(place(4, false), [4, 1]);
        // Room for 1 of 5: one would be alone at the bottom, so all five move.
        assert_eq!(place(7, true), [0, 5]);
        assert_eq!(place(7, false), [1, 4]);
    }

    #[test]
    fn keep_lines_moves_a_paragraph_and_splits_one_taller_than_a_page() {
        let document = document(|style| {
            let mut blocks: Vec<Block> =
                (0..6).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            blocks.push(lines(style, 3, spacing(0.0, 0.0).with_keep_lines(true)));
            blocks.push(lines(style, 10, spacing(0.0, 0.0).with_keep_lines(true)));
            one_section(blocks)
        });
        let laid = pages(&document);
        // The three lines go to page 2; the ten lines, taller than a page, start on a new
        // page and are split there.
        assert_eq!(laid[1], [(6, 0..3, 20.0)]);
        assert_eq!(laid[2], [(7, 0..8, 20.0)]);
        assert_eq!(laid[3], [(7, 8..10, 20.0)]);
    }

    #[test]
    fn keep_with_next_moves_the_chain_to_the_page_of_the_next_paragraph() {
        let document = document(|style| {
            let mut blocks: Vec<Block> =
                (0..6).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            // Two headings kept with what follows, which does not fit.
            blocks.push(lines(style, 1, spacing(0.0, 0.0).with_keep_next(true)));
            blocks.push(lines(style, 1, spacing(0.0, 0.0).with_keep_next(true)));
            blocks.push(lines(style, 3, spacing(0.0, 0.0).with_keep_lines(true)));
            one_section(blocks)
        });
        let laid = pages(&document);
        assert_eq!(laid[0].len(), 6);
        assert_eq!(
            laid[1].iter().map(|f| f.0).collect::<Vec<_>>(),
            [6, 7, 8],
            "{laid:?}"
        );
    }

    #[test]
    fn a_chain_kept_with_the_next_that_fits_no_page_is_split_and_reported() {
        let document = document(|style| {
            let mut blocks: Vec<Block> = vec![lines(style, 1, spacing(0.0, 0.0))];
            blocks.extend((0..12).map(|_| lines(style, 1, spacing(0.0, 0.0).with_keep_next(true))));
            blocks.push(lines(style, 1, spacing(0.0, 0.0)));
            one_section(blocks)
        });
        let (laid, report) = laid(&document, 100);
        let laid = laid.expect("pages");
        // Moved once to a page of its own, then split there.
        assert_eq!(laid.pages[0].fragments.len(), 1);
        assert_eq!(laid.pages[1].fragments.len(), 8);
        assert_eq!(laid.pages.len(), 3);
        assert!(
            report
                .entries()
                .iter()
                .any(|entry| entry.kind() == ReportKind::Overflow),
            "{report:?}"
        );
    }

    #[test]
    fn a_chain_kept_with_the_next_that_moves_reports_nothing() {
        let document = document(|style| {
            let mut blocks: Vec<Block> =
                (0..6).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            blocks.push(lines(style, 1, spacing(0.0, 0.0).with_keep_next(true)));
            blocks.push(lines(style, 3, spacing(0.0, 0.0).with_keep_lines(true)));
            one_section(blocks)
        });
        let (laid, report) = laid(&document, 100);
        let laid = laid.expect("pages");
        assert_eq!(laid.pages[1].fragments.len(), 2);
        assert!(report.is_empty(), "{report:?}");
    }

    #[test]
    fn a_chain_kept_with_the_next_ends_at_a_section_start_or_a_page_break() {
        // Moving a chain never undoes the page a section starts on, its blank page, its
        // numbering or a page break: keeping with the next does not reach past them.
        let chain = |style, start: SectionStart, break_before: bool, restart: Option<u32>| {
            let mut first: Vec<Block> =
                (0..6).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            first.push(lines(style, 1, spacing(0.0, 0.0).with_keep_next(true)));
            let mut second = vec![lines(
                style,
                6,
                spacing(0.0, 0.0)
                    .with_keep_next(true)
                    .with_page_break_before(break_before),
            )];
            second.push(lines(style, 3, spacing(0.0, 0.0).with_keep_lines(true)));
            let numbering = crate::ir::PageNumbering::default().with_start(restart);
            if break_before {
                first.extend(second);
                return vec![Section::new(setup()).with_blocks(first)];
            }
            vec![
                Section::new(setup()).with_blocks(first),
                Section::new(setup())
                    .with_start(start)
                    .with_page_numbering(numbering)
                    .with_blocks(second),
            ]
        };
        let summary = |start: SectionStart, break_before: bool, restart: Option<u32>| {
            let chained = document(|style| chain(style, start, break_before, restart));
            let (laid, _) = laid(&chained, 100);
            laid.expect("pages")
                .pages
                .iter()
                .map(|page| {
                    let paragraphs = page.fragments.iter().map(|f| f.paragraph).collect();
                    (page.section, page.number, paragraphs)
                })
                .collect::<Vec<(usize, u32, Vec<usize>)>>()
        };
        // A section on the next page: it starts page 2, numbered 10; the last two lines
        // of the chain's first paragraph go on to page 3 with the three kept together, as
        // in Word's render of `E-keepnext-last-lines-section.docx`, case 02.
        assert_eq!(
            summary(SectionStart::NextPage, false, Some(10)),
            [
                (0, 1, vec![0, 1, 2, 3, 4, 5, 6]),
                (1, 10, vec![7]),
                (1, 11, vec![7, 8])
            ]
        );
        // On an odd page, numbered from 10: 10 is even, so the section starts page 2
        // numbered 11, with no blank page, since it starts its numbering again (#301).
        assert_eq!(
            summary(SectionStart::OddPage, false, Some(10)),
            [
                (0, 1, vec![0, 1, 2, 3, 4, 5, 6]),
                (1, 11, vec![7]),
                (1, 12, vec![7, 8])
            ]
        );
        // On an odd page, continuing the numbering: page 2 is blank, and the chain starts
        // page 3.
        assert_eq!(
            summary(SectionStart::OddPage, false, None),
            [
                (0, 1, vec![0, 1, 2, 3, 4, 5, 6]),
                (1, 2, vec![]),
                (1, 3, vec![7]),
                (1, 4, vec![7, 8])
            ]
        );
        // A continuous section that numbers its pages from 10: its next page is 10.
        let continuous = summary(SectionStart::Continuous, false, Some(10));
        assert!(continuous.iter().any(|page| page.1 == 10), "{continuous:?}");
        // A page break before: three pages, not four, and the break stays where it is.
        let broken = summary(SectionStart::NextPage, true, Some(10));
        assert_eq!(broken.len(), 3, "{broken:?}");
        assert_eq!(broken[1].2, [7]);
    }

    #[test]
    fn a_page_break_inside_a_chain_s_paragraph_makes_no_extra_page() {
        // P5, kept with the next, holds "A", a page break and six lines: its last lines
        // start page 2 whatever happens, so moving it would only push "A" onto a page of
        // its own. The three lines kept together that follow do not fit there and go to
        // page 3, and the last two of P5 with them.
        let with_break = |style, before: usize, after: usize| -> Block {
            let mut inlines = Vec::new();
            for _ in 0..before {
                inlines.push(Inline::text("A", style));
            }
            inlines.push(Inline::page_break(style));
            for line in 0..after {
                if line > 0 {
                    inlines.push(Inline::line_break(BreakClear::None, style));
                }
                inlines.push(Inline::text("A", style));
            }
            Paragraph::new(style)
                .with_props(spacing(0.0, 0.0).with_keep_next(true))
                .with_inlines(inlines)
                .into()
        };
        let inner = document(|style| {
            let mut blocks: Vec<Block> =
                (0..5).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            blocks.push(with_break(style, 1, 6));
            blocks.push(lines(style, 3, spacing(0.0, 0.0).with_keep_lines(true)));
            one_section(blocks)
        });
        let laid = pages(&inner);
        assert_eq!(laid.len(), 3);
        assert_eq!(laid[0].last().map(|f| f.0), Some(5));
        assert_eq!(laid[2], [(5, 5..7, 20.0), (6, 0..3, 60.0)], "{laid:?}");
        // A heading that starts with a page break, kept with ten lines kept together:
        // four pages, as without keeping with the next.
        let leading = document(|style| {
            let mut blocks: Vec<Block> =
                (0..3).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            blocks.push(with_break(style, 0, 1));
            blocks.push(lines(style, 10, spacing(0.0, 0.0).with_keep_lines(true)));
            one_section(blocks)
        });
        assert_eq!(pages(&leading).len(), 4);
        // A column break after two lines, in one column a page break: three pages again.
        let column = document(|style| {
            let mut blocks: Vec<Block> =
                (0..5).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            let mut inlines = vec![
                Inline::text("A", style),
                Inline::line_break(BreakClear::None, style),
                Inline::text("A", style),
                Inline::column_break(style),
            ];
            for line in 0..6 {
                if line > 0 {
                    inlines.push(Inline::line_break(BreakClear::None, style));
                }
                inlines.push(Inline::text("A", style));
            }
            blocks.push(
                Paragraph::new(style)
                    .with_props(spacing(0.0, 0.0).with_keep_next(true))
                    .with_inlines(inlines)
                    .into(),
            );
            blocks.push(lines(style, 3, spacing(0.0, 0.0).with_keep_lines(true)));
            one_section(blocks)
        });
        let laid = pages(&column);
        assert_eq!(laid.len(), 3, "{laid:?}");
        assert_eq!(laid[0].last(), Some(&(5, 0..2, 120.0)));
    }

    #[test]
    fn a_chain_that_cannot_move_takes_the_last_lines_of_its_paragraph_along() {
        // Word's render of `E-keepnext-break.docx`, case 02, without widow control: a
        // paragraph kept with the next holds "A", a page break and six lines, and the
        // lines kept together after it do not fit on page 2 with the six. Its last line
        // goes on to page 3 with them, and nothing is split.
        let case = |widow_control: bool, together: usize| {
            document(|style| {
                let props = || spacing(0.0, 0.0).with_widow_control(widow_control);
                let mut blocks: Vec<Block> = (0..5).map(|_| lines(style, 1, props())).collect();
                let mut inlines = vec![Inline::text("A", style), Inline::page_break(style)];
                for line in 0..6 {
                    if line > 0 {
                        inlines.push(Inline::line_break(BreakClear::None, style));
                    }
                    inlines.push(Inline::text("A", style));
                }
                blocks.push(
                    Paragraph::new(style)
                        .with_props(props().with_keep_next(true))
                        .with_inlines(inlines)
                        .into(),
                );
                blocks.push(lines(style, together, props().with_keep_lines(true)));
                one_section(blocks)
            })
        };
        let split = |document: &Document| {
            let (_, report) = laid(document, 100);
            messages(&report)
                .iter()
                .any(|message| message.starts_with("paragraphs kept with the next one"))
        };
        let word = case(false, 3);
        let laid = pages(&word);
        assert_eq!(laid.len(), 3, "{laid:?}");
        assert_eq!(laid[1], [(5, 1..6, 20.0)], "{laid:?}");
        assert_eq!(laid[2], [(5, 6..7, 20.0), (6, 0..3, 40.0)], "{laid:?}");
        assert!(!split(&word));
        // With widow control, the last two (`E-keepnext-last-lines.docx`, case 01).
        let widows = pages(&case(true, 3));
        assert_eq!(widows[1], [(5, 1..5, 20.0)], "{widows:?}");
        assert_eq!(widows[2], [(5, 5..7, 20.0), (6, 0..3, 60.0)], "{widows:?}");
        // Eight lines kept together fill a page alone, and below the last line they go on
        // to page 4 all the same. The line stays alone on page 3, as Word leaves it
        // (`E-keepnext-last-lines.docx`, case 05), and the split is reported.
        let full = case(false, 8);
        let laid = pages(&full);
        assert_eq!(laid.len(), 4, "{laid:?}");
        assert_eq!(laid[1], [(5, 1..6, 20.0)], "{laid:?}");
        assert_eq!(laid[2], [(5, 6..7, 20.0)], "{laid:?}");
        assert_eq!(laid[3], [(6, 0..8, 20.0)], "{laid:?}");
        assert!(split(&full));
    }

    #[test]
    fn a_chain_at_the_top_of_a_page_leaves_its_paragraph_what_its_keep_rules_ask() {
        // A chain that cannot move as it starts the document (see `Pager::run`): a
        // paragraph kept with the next, with widow control, and lines kept together after
        // it, more than the body's eight lines in all. Word's render of
        // `E-keepnext-last-lines-section.docx`, case 02, shows the first; the other two are
        // hypotheses until a Word render.
        let case = |kept: usize, keep_lines: bool, together: usize| {
            document(|style| {
                let props = || spacing(0.0, 0.0).with_widow_control(true);
                one_section(vec![
                    lines(
                        style,
                        kept,
                        props().with_keep_next(true).with_keep_lines(keep_lines),
                    ),
                    lines(style, together, props().with_keep_lines(true)),
                ])
            })
        };
        let split = |document: &Document| {
            let (_, report) = laid(document, 100);
            messages(&report)
                .iter()
                .any(|message| message.starts_with("paragraphs kept with the next one"))
        };
        // Four lines: the last two go on with the five kept together, and two stay.
        let four = case(4, false, 5);
        let laid = pages(&four);
        assert_eq!(laid[0], [(0, 0..2, 20.0)], "{laid:?}");
        assert_eq!(laid[1], [(0, 2..4, 20.0), (1, 0..5, 60.0)], "{laid:?}");
        assert!(!split(&four));
        // Three lines: the paragraph starts on the page, so two must stay, and two cannot
        // go with them; all three stay, and the chain is reported split.
        let three = case(3, false, 6);
        let laid = pages(&three);
        assert_eq!(laid[0], [(0, 0..3, 20.0)], "{laid:?}");
        assert_eq!(laid[1], [(1, 0..6, 20.0)], "{laid:?}");
        assert!(split(&three));
        // Kept together, the paragraph stays whole, and the chain is reported split.
        let whole = case(4, true, 5);
        let laid = pages(&whole);
        assert_eq!(laid[0], [(0, 0..4, 20.0)], "{laid:?}");
        assert_eq!(laid[1], [(1, 0..5, 20.0)], "{laid:?}");
        assert!(split(&whole));
    }

    /// Every page as the paragraphs and lines of its fragments, without their tops.
    fn page_lines(document: &Document) -> Vec<Vec<(usize, Range<usize>)>> {
        pages(document)
            .into_iter()
            .map(|page| page.into_iter().map(|(p, lines, _)| (p, lines)).collect())
            .collect()
    }

    /// Whether laying out `document` reports a chain kept with the next one split.
    fn reports_split_chain(document: &Document) -> bool {
        let (_, report) = laid(document, 100);
        messages(&report)
            .iter()
            .any(|message| message.starts_with("paragraphs kept with the next one"))
    }

    #[test]
    fn a_paragraph_kept_with_the_next_moves_only_its_last_lines() {
        // Word's renders of `E-keepnext-last-lines.docx`, cases 02 and 03: a paragraph kept
        // with the next that starts mid-page, followed by lines kept together that do not
        // fit below it, leaves all its lines but the last one, or two with widow control,
        // on its page. Here `before` one-line paragraphs, the kept paragraph of `kept`
        // lines and three lines kept together: eight lines to a page.
        let case = |before: usize, kept: usize, widow: bool| {
            document(|style| {
                let props = || spacing(0.0, 0.0).with_widow_control(widow);
                let mut blocks: Vec<Block> =
                    (0..before).map(|_| lines(style, 1, props())).collect();
                blocks.push(lines(style, kept, props().with_keep_next(true)));
                blocks.push(lines(style, 3, props().with_keep_lines(true)));
                one_section(blocks)
            })
        };
        let off = case(3, 4, false);
        let laid = pages(&off);
        assert_eq!(laid.len(), 2, "{laid:?}");
        assert_eq!(laid[0].last(), Some(&(3, 0..3, 80.0)), "{laid:?}");
        assert_eq!(laid[1], [(3, 3..4, 20.0), (4, 0..3, 40.0)], "{laid:?}");
        assert!(!reports_split_chain(&off));
        let on = case(3, 4, true);
        let laid = pages(&on);
        assert_eq!(laid[0].last(), Some(&(3, 0..2, 80.0)), "{laid:?}");
        assert_eq!(laid[1], [(3, 2..4, 20.0), (4, 0..3, 60.0)], "{laid:?}");
        assert!(!reports_split_chain(&on));
        // Two lines without widow control: the first stays. A hypothesis until a Word
        // render.
        let laid = page_lines(&case(4, 2, false));
        assert_eq!(laid[0].last(), Some(&(4, 0..1)), "{laid:?}");
        assert_eq!(laid[1], [(4, 1..2), (5, 0..3)], "{laid:?}");
        // Three lines with widow control: two would have to stay and two go, so the
        // paragraph moves whole with the three. A hypothesis until a Word render.
        let laid = page_lines(&case(3, 3, true));
        assert_eq!(laid[0], [(0, 0..1), (1, 0..1), (2, 0..1)], "{laid:?}");
        assert_eq!(laid[1], [(3, 0..3), (4, 0..3)], "{laid:?}");
        // A chain before the kept paragraph ends at its first line, which stays: the
        // one-line paragraph kept with it stays on page 1 too.
        let before = document(|style| {
            let props = || spacing(0.0, 0.0).with_widow_control(false);
            let mut blocks: Vec<Block> = (0..2).map(|_| lines(style, 1, props())).collect();
            blocks.push(lines(style, 1, props().with_keep_next(true)));
            blocks.push(lines(style, 4, props().with_keep_next(true)));
            blocks.push(lines(style, 3, props().with_keep_lines(true)));
            one_section(blocks)
        });
        let laid = page_lines(&before);
        assert_eq!(
            laid[0],
            [(0, 0..1), (1, 0..1), (2, 0..1), (3, 0..3)],
            "{laid:?}"
        );
        assert_eq!(laid[1], [(3, 3..4), (4, 0..3)], "{laid:?}");
    }

    #[test]
    fn a_chain_of_one_line_paragraphs_goes_on_from_the_last_lines_before_it() {
        // Word's render of `E-keepnext-last-lines.docx`, case 07: from the top of a page, a
        // paragraph of 10 lines kept with the next, then 54 one-line paragraphs kept with
        // the next and one more; 9 lines stay, and the last goes on with the 55. Here 4
        // lines, 5 one-line paragraphs kept with the next and two more: the fifth does not
        // fit on page 1, so the last of the 4 lines goes on to page 2 with all of them.
        let document = document(|style| {
            let props = || spacing(0.0, 0.0).with_widow_control(false);
            let mut blocks = vec![lines(style, 4, props().with_keep_next(true))];
            blocks.extend((0..5).map(|_| lines(style, 1, props().with_keep_next(true))));
            blocks.extend((0..2).map(|_| lines(style, 1, props())));
            one_section(blocks)
        });
        let laid = page_lines(&document);
        assert_eq!(laid.len(), 2, "{laid:?}");
        assert_eq!(laid[0], [(0, 0..3)], "{laid:?}");
        let rest: Vec<_> = (1..8).map(|p| (p, 0..1)).collect();
        assert_eq!(laid[1].first(), Some(&(0, 3..4)), "{laid:?}");
        assert_eq!(laid[1].get(1..), Some(&rest[..]), "{laid:?}");
        assert!(!reports_split_chain(&document));
    }

    #[test]
    fn last_lines_do_not_go_on_past_a_later_paragraph_of_the_chain_that_split() {
        // From the review of #745: three one-line paragraphs, A of 3 lines kept with the
        // next, B of 3 lines kept with the next, which splits over pages 1 and 2 with no
        // last lines of its own (its last piece is one line), C of 1 line kept with the
        // next, and 8 lines kept together that do not fit after C. A stays whole on page 1:
        // moving its last lines could not help the next paragraph start on C's page.
        let document = document(|style| {
            let props = || spacing(0.0, 0.0).with_widow_control(false);
            let mut blocks: Vec<Block> = (0..3).map(|_| lines(style, 1, props())).collect();
            blocks.push(lines(style, 3, props().with_keep_next(true)));
            blocks.push(lines(style, 3, props().with_keep_next(true)));
            blocks.push(lines(style, 1, props().with_keep_next(true)));
            blocks.push(lines(style, 8, props().with_keep_lines(true)));
            one_section(blocks)
        });
        let laid = page_lines(&document);
        assert_eq!(laid.len(), 3, "{laid:?}");
        assert_eq!(
            laid[0].get(3..),
            Some(&[(3, 0..3), (4, 0..2)][..]),
            "{laid:?}"
        );
        assert_eq!(laid[1], [(4, 2..3), (5, 0..1)], "{laid:?}");
        assert_eq!(laid[2], [(6, 0..8)], "{laid:?}");
    }

    #[test]
    fn a_chain_that_starts_at_a_paragraph_split_without_last_lines_stays() {
        // From the re-check of #745: six one-line paragraphs, B kept with the next, which
        // splits over pages 1 and 2 with two lines on page 1 and no last lines of its own
        // (3 lines without widow control, its last piece one line; 4 with it, its last
        // piece two), C of 1 line kept with the next, and 8 lines kept together that do
        // not fit after C. The chain stays where it starts, as a chain at the top of a
        // page: moving it whole would only move B's last lines again from the top of the
        // next page, leaving its first lines alone there.
        for (widow, count) in [(false, 3), (true, 4)] {
            let document = document(|style| {
                let props = || spacing(0.0, 0.0).with_widow_control(widow);
                let mut blocks: Vec<Block> = (0..6).map(|_| lines(style, 1, props())).collect();
                blocks.push(lines(style, count, props().with_keep_next(true)));
                blocks.push(lines(style, 1, props().with_keep_next(true)));
                blocks.push(lines(style, 8, props().with_keep_lines(true)));
                one_section(blocks)
            });
            let laid = page_lines(&document);
            assert_eq!(laid.len(), 3, "widow {widow}: {laid:?}");
            assert_eq!(laid[0].last(), Some(&(6, 0..2)), "widow {widow}: {laid:?}");
            assert_eq!(
                laid[1],
                [(6, 2..count), (7, 0..1)],
                "widow {widow}: {laid:?}"
            );
            assert_eq!(laid[2], [(8, 0..8)], "widow {widow}: {laid:?}");
        }
    }

    #[test]
    fn a_chain_that_starts_a_continuous_section_at_a_split_paragraph_stays() {
        // From the re-check of #745: as
        // `a_chain_that_starts_at_a_paragraph_split_without_last_lines_stays`, B starting a
        // continuous section after the six one-line paragraphs: the chain stays where it
        // starts all the same, 3 pages.
        let document = document(|style| {
            let props = || spacing(0.0, 0.0).with_widow_control(false);
            let first: Vec<Block> = (0..6).map(|_| lines(style, 1, props())).collect();
            let second = vec![
                lines(style, 3, props().with_keep_next(true)),
                lines(style, 1, props().with_keep_next(true)),
                lines(style, 8, props().with_keep_lines(true)),
            ];
            vec![
                Section::new(setup()).with_blocks(first),
                Section::new(setup())
                    .with_start(SectionStart::Continuous)
                    .with_blocks(second),
            ]
        });
        let laid = page_lines(&document);
        assert_eq!(laid.len(), 3, "{laid:?}");
        assert_eq!(laid[0].last(), Some(&(6, 0..2)), "{laid:?}");
        assert_eq!(laid[1], [(6, 2..3), (7, 0..1)], "{laid:?}");
        assert_eq!(laid[2], [(8, 0..8)], "{laid:?}");
    }

    #[test]
    fn a_chain_that_starts_at_a_split_paragraph_with_a_page_field_moves_whole() {
        // As `a_chain_that_starts_at_a_paragraph_split_without_last_lines_stays`, B holding a
        // `PAGE` field in its last line: laid out for the page it starts on, it moves whole,
        // so the chain moves to page 2 and the 8 lines to page 3.
        let document = document(|style| {
            let props = || spacing(0.0, 0.0).with_widow_control(false);
            let mut blocks: Vec<Block> = (0..6).map(|_| lines(style, 1, props())).collect();
            let mut inlines = Vec::new();
            for _ in 0..2 {
                inlines.push(Inline::text("A", style));
                inlines.push(Inline::line_break(BreakClear::None, style));
            }
            inlines.push(Inline::Field(crate::ir::Field::new(
                crate::ir::FieldKind::Page,
                style,
            )));
            blocks.push(
                Paragraph::new(style)
                    .with_props(props().with_keep_next(true))
                    .with_inlines(inlines)
                    .into(),
            );
            blocks.push(lines(style, 1, props().with_keep_next(true)));
            blocks.push(lines(style, 8, props().with_keep_lines(true)));
            one_section(blocks)
        });
        let laid = page_lines(&document);
        assert_eq!(laid.len(), 3, "{laid:?}");
        assert_eq!(laid[0].last(), Some(&(5, 0..1)), "{laid:?}");
        assert_eq!(laid[1], [(6, 0..3), (7, 0..1)], "{laid:?}");
        assert_eq!(laid[2], [(8, 0..8)], "{laid:?}");
    }

    #[test]
    fn a_later_piece_with_widow_control_keeps_one_line_and_moves_two() {
        // A paragraph of 6 lines kept with the next, with widow control, split 3 and 3 over
        // pages 1 and 2, then 6 lines kept together that do not fit below it: of its last
        // piece, one line stays on page 2 and the last two go on to page 3 with the 6
        // (a hypothesis until a Word render: the renders show a first piece only).
        let document = document(|style| {
            let props = || spacing(0.0, 0.0).with_widow_control(true);
            one_section(vec![
                lines(style, 5, props()),
                lines(style, 6, props().with_keep_next(true)),
                lines(style, 6, props().with_keep_lines(true)),
            ])
        });
        let laid = page_lines(&document);
        assert_eq!(
            laid,
            [
                vec![(0, 0..5), (1, 0..3)],
                vec![(1, 3..4)],
                vec![(1, 4..6), (2, 0..6)]
            ],
            "{laid:?}"
        );
    }

    #[test]
    fn a_paragraph_kept_with_the_next_with_a_page_field_moves_whole() {
        // A paragraph laid out for the page it starts on, by its `PAGE` field, leaves no
        // lines behind (ours, not Word's): two one-line paragraphs, then 4 lines kept with
        // the next whose last holds a `PAGE` field, then 8 lines kept together. The 4 lines
        // go to page 2 whole, and the 8 to page 3.
        let document = document(|style| {
            let props = || spacing(0.0, 0.0).with_widow_control(false);
            let mut blocks: Vec<Block> = (0..2).map(|_| lines(style, 1, props())).collect();
            let mut inlines = Vec::new();
            for _ in 0..3 {
                inlines.push(Inline::text("A", style));
                inlines.push(Inline::line_break(BreakClear::None, style));
            }
            inlines.push(Inline::Field(crate::ir::Field::new(
                crate::ir::FieldKind::Page,
                style,
            )));
            blocks.push(
                Paragraph::new(style)
                    .with_props(props().with_keep_next(true))
                    .with_inlines(inlines)
                    .into(),
            );
            blocks.push(lines(style, 8, props().with_keep_lines(true)));
            one_section(blocks)
        });
        let laid = page_lines(&document);
        assert_eq!(
            laid,
            [vec![(0, 0..1), (1, 0..1)], vec![(2, 0..4)], vec![(3, 0..8)]],
            "{laid:?}"
        );
    }

    #[test]
    fn last_lines_kept_with_the_next_stay_where_they_went() {
        // Word's render of `E-keepnext-last-lines.docx`, case 05: the last line of a
        // paragraph kept with the next goes on to the next page, and stays there alone
        // when the 58 lines kept together after it, a page's worth, do not fit below it
        // either. Here eight lines kept together, from the top of the document and from
        // mid-page.
        let case = |before: usize| {
            document(|style| {
                let props = || spacing(0.0, 0.0).with_widow_control(false);
                let mut blocks: Vec<Block> =
                    (0..before).map(|_| lines(style, 1, props())).collect();
                blocks.push(lines(style, 4, props().with_keep_next(true)));
                blocks.push(lines(style, 8, props().with_keep_lines(true)));
                one_section(blocks)
            })
        };
        let top = case(0);
        assert_eq!(
            page_lines(&top),
            [vec![(0, 0..3)], vec![(0, 3..4)], vec![(1, 0..8)]]
        );
        assert!(reports_split_chain(&top));
        let mid = case(2);
        let laid = page_lines(&mid);
        assert_eq!(laid.len(), 3, "{laid:?}");
        assert_eq!(laid[0].last(), Some(&(2, 0..3)), "{laid:?}");
        assert_eq!(laid[1], [(2, 3..4)], "{laid:?}");
        assert_eq!(laid[2], [(3, 0..8)], "{laid:?}");
        assert!(reports_split_chain(&mid));
    }

    #[test]
    fn last_lines_kept_with_the_next_do_not_reach_past_a_page_break() {
        // A chain ends at a page break before a paragraph, and at one inside it, after
        // which its lines start a page whatever comes before them: the last lines of the
        // paragraph kept with the next before the break stay where they are. Four lines
        // kept with the next, a one-line paragraph kept with the next after a page break
        // before, or "A", a page break and "A", and eight lines kept together that do not
        // fit below it.
        let case = |inner: bool| {
            document(|style| {
                let props = || spacing(0.0, 0.0).with_widow_control(false);
                let broken: Block = if inner {
                    Paragraph::new(style)
                        .with_props(props().with_keep_next(true))
                        .with_inlines([
                            Inline::text("A", style),
                            Inline::page_break(style),
                            Inline::text("A", style),
                        ])
                        .into()
                } else {
                    lines(
                        style,
                        1,
                        props().with_keep_next(true).with_page_break_before(true),
                    )
                };
                one_section(vec![
                    lines(style, 4, props().with_keep_next(true)),
                    broken,
                    lines(style, 8, props().with_keep_lines(true)),
                ])
            })
        };
        assert_eq!(
            page_lines(&case(false)),
            [vec![(0, 0..4)], vec![(1, 0..1)], vec![(2, 0..8)]]
        );
        assert_eq!(
            page_lines(&case(true)),
            [vec![(0, 0..4), (1, 0..1)], vec![(1, 1..2)], vec![(2, 0..8)]]
        );
    }

    #[test]
    fn last_lines_kept_with_a_table_go_on_to_its_first_row_s_page() {
        // Word's render of `E-keepnext-last-lines.docx`, case 06: 56 lines kept with the
        // next from the top of a page, then a table whose first row of 3 lines may not
        // split; the last line goes on to the page of the row. Here 7 lines and a row of
        // 2 lines, its one piece, without and with widow control (a hypothesis until a
        // Word render).
        let case = |widow: bool| {
            document(|style| {
                let props = || spacing(0.0, 0.0).with_widow_control(widow);
                let cell = Cell::default().with_blocks([lines(style, 2, props())]);
                one_section(vec![
                    lines(style, 7, props().with_keep_next(true)),
                    Table::default()
                        .with_grid([Pt(100.0)])
                        .with_rows(vec![
                            Row::default().with_cant_split(true).with_cells(vec![cell]),
                        ])
                        .into(),
                    lines(style, 1, props()),
                ])
            })
        };
        let off = case(false);
        let laid = page_lines(&off);
        assert_eq!(laid.len(), 2, "{laid:?}");
        assert_eq!(laid[0], [(0, 0..6)], "{laid:?}");
        assert_eq!(laid[1], [(0, 6..7), (1, 0..1), (2, 0..1)], "{laid:?}");
        assert!(!reports_split_chain(&off));
        let laid = page_lines(&case(true));
        assert_eq!(laid[0], [(0, 0..5)], "{laid:?}");
        assert_eq!(laid[1], [(0, 5..7), (1, 0..1), (2, 0..1)], "{laid:?}");
    }

    #[test]
    fn keeping_with_the_next_waits_in_table_cells() {
        // A cell's paragraph kept with the next stays on page 1 when the paragraph after
        // the table goes to page 2.
        let document = document(|style| {
            let mut blocks: Vec<Block> =
                (0..6).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            let cell = Cell::default().with_blocks([lines(
                style,
                1,
                spacing(0.0, 0.0).with_keep_next(true),
            )]);
            blocks.push(
                Table::default()
                    .with_rows(vec![Row::default().with_cells(vec![cell])])
                    .into(),
            );
            blocks.push(lines(style, 3, spacing(0.0, 0.0).with_keep_lines(true)));
            one_section(blocks)
        });
        let laid = pages(&document);
        assert_eq!(laid[0].last(), Some(&(6, 0..1, 140.0)));
        assert_eq!(laid[1], [(7, 0..3, 20.0)]);
    }

    #[test]
    fn space_above_that_does_not_fit_below_text_moves_its_paragraph() {
        // Under three lines, 200 pt above a paragraph do not fit: it moves to page 2,
        // where the space is dropped at the top, rather than being squeezed in.
        let document = document(|style| {
            let mut blocks: Vec<Block> =
                (0..3).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            blocks.push(lines(style, 1, spacing(200.0, 0.0)));
            one_section(blocks)
        });
        assert_eq!(pages(&document)[1], [(3, 0..1, 20.0)]);
    }

    /// One row of a cell of `count` lines of `A` for each of `cells`, with widow
    /// control as `widow` says.
    fn row_of(style: RunStyleId, cells: &[usize], widow: bool) -> Row {
        Row::default().with_cells(
            cells
                .iter()
                .map(|&count| {
                    Cell::default().with_blocks([lines(
                        style,
                        count,
                        spacing(0.0, 0.0).with_widow_control(widow),
                    )])
                })
                .collect::<Vec<_>>(),
        )
    }

    /// A table of fixed layout of `rows`, its columns 100 pt wide, with borders `border`
    /// pt wide around and between its cells, or none for 0.
    fn table_with(rows: Vec<Row>, border: f64) -> Table {
        use crate::ir::{Border, BorderSide, TableBorders, TableLayout, TableProps};

        let columns = rows.iter().map(|row| row.cells().len()).max().unwrap_or(1);
        let line = BorderSide::Line(Border::default().with_width(Pt(border)));
        let borders = if border > 0.0 {
            TableBorders::default()
                .with_top(line)
                .with_start(line)
                .with_bottom(line)
                .with_end(line)
                .with_inside_horizontal(line)
                .with_inside_vertical(line)
        } else {
            TableBorders::default()
        };
        Table::default()
            .with_grid(vec![Pt(100.0); columns])
            .with_props(
                TableProps::default()
                    .with_layout(TableLayout::Fixed)
                    .with_borders(borders),
            )
            .with_rows(rows)
    }

    #[test]
    fn a_tab_leader_stands_on_the_page_s_grid_wherever_a_table_puts_it() {
        use crate::ir::{Indent, TabKind, TabLeader, TabStop};
        use crate::testing::{renamed, with_period};

        // Word's references of generated/contract-ru, -uk and -de: the glyphs of a leader in
        // a table cell stand at whole multiples of their pitch from the page's left edge
        // (#789). The cell starts at 20 pt and the period is 6 pt wide at 10 pt. A tab 45 pt
        // wide at the cell's start holds the six cells of the page's grid from 24 to 60, where
        // a grid from the cell's edge has seven from 20. One 7 pt into the cell holds seven
        // from 30, where a grid from the cell's edge has six from 32.
        let leaders = |start: f64, nested: bool, in_header: bool| {
            let document = document(|style| {
                let line = || {
                    let stop = TabStop::default()
                        .with_position(Pt(start + 45.0))
                        .with_kind(TabKind::Start)
                        .with_leader(TabLeader::Dot);
                    let props = spacing(0.0, 0.0)
                        .with_indent(Indent::default().with_start(Pt(start)))
                        .with_tabs([stop]);
                    Block::from(
                        Paragraph::new(style)
                            .with_props(props)
                            .with_inlines([Inline::tab(style), Inline::text("A", style)]),
                    )
                };
                let table = |block: Block, header: bool| {
                    let cell =
                        Cell::default().with_blocks([block, lines(style, 1, spacing(0.0, 0.0))]);
                    let mut rows = vec![Row::default().with_header(header).with_cells(vec![cell])];
                    if header {
                        // They take the table over the pages after.
                        rows.extend((0..30).map(|_| row_of(style, &[1], false)));
                    }
                    table_with(rows, 0.0)
                };
                let inner = if nested {
                    let row =
                        Row::default().with_cells(vec![Cell::default().with_blocks([line()])]);
                    table_with(vec![row], 0.0).into()
                } else {
                    line()
                };
                let table = table(inner, !in_header);
                if in_header {
                    vec![
                        Section::new(setup())
                            .with_headers(HeaderFooterSet::default().with_primary([table.into()]))
                            .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
                    ]
                } else {
                    one_section(vec![table.into()])
                }
            });
            let book = book(vec![
                minimal(),
                renamed(with_period(minimal()), "Officewright Dots"),
            ]);
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            let laid = paginate(&document, &mut fonts, &mut shaper, 100).expect("pages");
            laid.pages
                .iter()
                .flat_map(|page| &page.items)
                .filter_map(|item| match item {
                    DisplayItem::Leader(leader) => leader.glyphs(),
                    _ => None,
                })
                .map(|run| (run.origin.x.0, run.clusters.len()))
                .collect::<Vec<_>>()
        };
        // The text of a nested table's cell starts a cell margin, 5.4 pt, farther in, since no
        // mode pulls a nested table out by that margin: six cells from 30, and from 36.
        let cases = [
            (false, [(0.0, (24.0, 6)), (7.0, (30.0, 7))]),
            (true, [(0.0, (30.0, 6)), (7.0, (36.0, 6))]),
        ];
        for (nested, places) in cases {
            for (start, expected) in places {
                assert_eq!(leaders(start, nested, true), [expected], "nested: {nested}");
                // In a header row, which is drawn again on each page the table goes on to.
                let repeated = leaders(start, nested, false);
                assert!(repeated.len() > 2, "{repeated:?}");
                assert!(repeated.iter().all(|at| *at == expected), "{repeated:?}");
            }
        }
    }

    #[test]
    fn a_floating_picture_in_a_link_takes_the_link_over_its_frame() {
        use crate::ir::{HorizontalPlacement, HorizontalReference, LinkTarget};
        use crate::ir::{VerticalPlacement, VerticalReference};
        // A picture 30 by 10 pt placed 50 pt from the page's left edge and 70 pt down, in a
        // link between two letters: the link takes the picture's frame, and nothing on the
        // line, where the picture takes no room.
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let picture = anchored_picture(
            &mut document,
            (
                HorizontalReference::Page,
                HorizontalPlacement::Offset(Pt(50.0)),
            ),
            (VerticalReference::Page, VerticalPlacement::Offset(Pt(70.0))),
        );
        let paragraph = Paragraph::new(style).with_inlines([
            Inline::text("A", style),
            Inline::link_start(LinkTarget::Uri("https://example.com/".into())),
            picture,
            Inline::link_end(),
            Inline::text("A", style),
        ]);
        document.add_section(Section::new(setup()).with_blocks([paragraph.into()]));
        let (laid, _) = laid(&document, 10);
        let pages = laid.expect("pages").pages;
        let boxes: Vec<String> = pages[0]
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Image(image) => Some(format!(
                    "image {} {} {} {}",
                    image.at.x.0, image.at.y.0, image.width.0, image.height.0
                )),
                DisplayItem::Link {
                    at, width, height, ..
                } => Some(format!(
                    "link {} {} {} {}",
                    at.x.0, at.y.0, width.0, height.0
                )),
                _ => None,
            })
            .collect();
        // The link first, before what the object draws, so that a text box's own links
        // come after it, over it.
        assert_eq!(boxes, ["link 50 70 30 10", "image 50 70 30 10"]);
    }

    #[test]
    fn links_that_a_row_of_exact_height_cuts_off_are_reported() {
        use crate::ir::{Alignment, CellMargins, Indent, LinkTarget, RowHeight};
        const CUT: &str =
            "links of text and pictures that a table row of exact height cuts off are left out";
        // A row of an exact `height` holding two 20 pt lines, the link over `linked`, spaced
        // by `letters`, between two `A` on line `on`, its paragraph with `props`: reported
        // where the row leaves none of the link, below it or beside it, as an overflow; not
        // where it is inside the row, nor where the row cuts it only in part, nor where the
        // link is too small to be one anywhere. `margined` gives its cell a bottom margin
        // `bottom` pt, `reported` none.
        let margined = |(height, bottom), on: usize, props: ParagraphProps, (linked, letters)| {
            let mut document = Document::default();
            let font = RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0));
            let style = document.add_run_style(font.clone());
            let spaced = document.add_run_style(font.with_letter_spacing(Pt(letters)));
            let link = [
                Inline::link_start(LinkTarget::Uri("u".into())),
                Inline::text(linked, spaced),
                Inline::link_end(),
            ];
            let mut inlines = Vec::new();
            for line in 1..=2 {
                if line > 1 {
                    inlines.push(Inline::line_break(BreakClear::None, style));
                }
                if line == on {
                    inlines.push(Inline::text("A", style));
                    inlines.extend(link.clone());
                }
                inlines.push(Inline::text("A", style));
            }
            let row = Row::default()
                .with_height(RowHeight::Exact(Pt(height)))
                .with_cells([Cell::default()
                    .with_margins(Some(CellMargins::default().with_bottom(Pt(bottom))))
                    .with_blocks([Paragraph::new(style)
                        .with_props(props)
                        .with_inlines(inlines)
                        .into()])]);
            document.add_section(
                Section::new(setup()).with_blocks(vec![table_with(vec![row], 0.0).into()]),
            );
            let (laid, report) = laid(&document, 10);
            laid.expect("pages");
            report
                .entries()
                .iter()
                .find(|entry| entry.message() == CUT)
                .map(crate::report::ReportEntry::kind)
        };
        let reported =
            |height: f64, on: usize, props: ParagraphProps, linked: (&'static str, f64)| {
                margined((height, 0.0), on, props, linked)
            };
        let plain = || spacing(0.0, 0.0);
        let a = ("A", 0.0);
        assert_eq!(reported(20.0, 2, plain(), a), Some(ReportKind::Overflow));
        assert_eq!(reported(20.0, 1, plain(), a), None);
        // Line 2, from 20 to 40, in a row of 20 whose cell's bottom margin of 20 pt makes it
        // 40 pt tall: in the margin, where the row cuts the text off (Word's renders of
        // `E-table-row-exact-margins.docx`).
        assert_eq!(
            margined((20.0, 20.0), 2, plain(), a),
            Some(ReportKind::Overflow)
        );
        assert_eq!(margined((20.0, 20.0), 1, plain(), a), None);
        // Line 2, from 20 to 40, in a row of 30: cut in part, and kept as far as the row.
        assert_eq!(reported(30.0, 2, plain(), a), None);
        // Line 1 inside a row of 30, but 60 pt left of the cell, which the row clips to,
        // or right of it.
        let left = plain().with_indent(Indent::default().with_start(Pt(-60.0)));
        assert_eq!(reported(30.0, 1, left, a), Some(ReportKind::Overflow));
        let right = plain()
            .with_alignment(Alignment::End)
            .with_indent(Indent::default().with_end(Pt(-60.0)));
        assert_eq!(reported(30.0, 1, right, a), Some(ReportKind::Overflow));
        // Line 2 in a row of 20.005 pt: 0.005 pt of it inside the row, less than a link may
        // be, so the painter leaves the link out.
        assert_eq!(reported(20.005, 2, plain(), a), Some(ReportKind::Overflow));
        // Inside the row, a link over a character of no width, and one over an `A` of
        // 0.005 pt, its letters spaced by -5.995 pt: too small for a link on any page.
        assert_eq!(reported(30.0, 1, plain(), ("\u{200B}", 0.0)), None);
        assert_eq!(reported(30.0, 1, plain(), ("A", -5.995)), None);
        // And one on a line of 0.0004 of a single line of 11.5 pt, too low for a link on
        // any page, in a row of an exact 30 pt that cuts off the three lines of 20 pt of
        // the paragraph after it.
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let low = Paragraph::new(style)
            .with_props(
                ParagraphProps::default()
                    .with_spacing(Spacing::default().with_line(LineSpacing::Multiple(0.0004))),
            )
            .with_inlines([
                Inline::link_start(LinkTarget::Uri("u".into())),
                Inline::text("A", style),
                Inline::link_end(),
            ]);
        let row = Row::default()
            .with_height(RowHeight::Exact(Pt(30.0)))
            .with_cells([
                Cell::default().with_blocks([low.into(), lines(style, 3, spacing(0.0, 0.0))])
            ]);
        document.add_section(
            Section::new(setup()).with_blocks(vec![table_with(vec![row], 0.0).into()]),
        );
        let (laid, report) = laid(&document, 10);
        laid.expect("pages");
        let messages = messages(&report);
        assert!(
            messages
                .iter()
                .any(|message| message.contains("exact height")),
            "{messages:?}"
        );
        assert!(
            !messages.iter().any(|message| message == CUT),
            "{messages:?}"
        );
    }

    #[test]
    fn links_and_bookmarks_in_headers_and_table_cells_are_where_their_text_is() {
        use crate::ir::LinkTarget;

        let link = |style: RunStyleId, uri: &str| {
            vec![
                Inline::link_start(LinkTarget::Uri(uri.to_owned())),
                Inline::text("A", style),
                Inline::link_end(),
            ]
        };
        let document = document(|style| {
            let header = Paragraph::new(style).with_inlines(link(style, "header"));
            let mut linked = vec![Inline::bookmark("cell")];
            linked.extend(link(style, "cell"));
            let row = Row::default().with_cells([
                Cell::default().with_blocks([lines(style, 1, ParagraphProps::default())]),
                Cell::default().with_blocks([Paragraph::new(style).with_inlines(linked).into()]),
            ]);
            vec![
                Section::new(setup())
                    .with_headers(HeaderFooterSet::default().with_primary([header.into()]))
                    .with_blocks(vec![
                        table_with(vec![row], 0.0).into(),
                        Paragraph::new(style)
                            .with_inlines([Inline::page_break(style), Inline::text("B", style)])
                            .into(),
                    ]),
            ]
        });
        let (laid, _) = laid(&document, 100);
        let pages = laid.expect("pages").pages;
        assert_eq!(pages.len(), 2);
        // Each link starts where its glyphs do, and its line's box holds their baseline.
        let marks = |page: &Page| -> Vec<String> {
            let runs: Vec<(f64, f64)> = page
                .items
                .iter()
                .filter_map(|item| match item {
                    DisplayItem::Glyphs(run) => Some((run.origin.x.0, run.origin.y.0)),
                    _ => None,
                })
                .collect();
            page.items
                .iter()
                .filter_map(|item| match item {
                    DisplayItem::Link {
                        at, height, target, ..
                    } => {
                        let over = runs.iter().any(|&(x, baseline)| {
                            x == at.x.0 && (at.y.0..at.y.0 + height.0).contains(&baseline)
                        });
                        Some(format!("{target:?} at {} over its text: {over}", at.x.0))
                    }
                    DisplayItem::Destination { at, name } => {
                        let over = runs.iter().any(|&(x, _)| x == at.x.0);
                        Some(format!("{name} at {} by its text: {over}", at.x.0))
                    }
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            marks(&pages[0]),
            [
                "Uri(\"header\") at 20 over its text: true",
                "cell at 120 by its text: true",
                "Uri(\"cell\") at 120 over its text: true",
            ]
        );
        assert_eq!(
            marks(&pages[1]),
            ["Uri(\"header\") at 20 over its text: true"]
        );
    }

    #[test]
    fn a_link_covers_the_space_before_its_paragraph_on_the_page() {
        // #821: in the body and in a header a link on the first line of a paragraph starts at
        // the 12 pt before it, and ends at the line's bottom, 20 pt below the space.
        use crate::ir::LinkTarget;
        let document = document(|style| {
            let linked = |uri: &str| {
                vec![
                    lines(style, 1, spacing(0.0, 0.0)),
                    Paragraph::new(style)
                        .with_props(spacing(12.0, 0.0))
                        .with_inlines([
                            Inline::link_start(LinkTarget::Uri(uri.to_owned())),
                            Inline::text("A", style),
                            Inline::link_end(),
                        ])
                        .into(),
                ]
            };
            let headers = HeaderFooterSet::default().with_primary(linked("header"));
            vec![
                Section::new(setup())
                    .with_headers(headers)
                    .with_blocks(linked("body")),
            ]
        });
        let (laid, _) = laid(&document, 100);
        let pages = laid.expect("pages").pages;
        let mut boxes = Vec::new();
        let mut baselines = Vec::new();
        for item in &pages[0].items {
            match item {
                DisplayItem::Link { at, height, .. } => boxes.push((at.y.0, height.0)),
                DisplayItem::Glyphs(run) => baselines.push(run.origin.y.0),
                _ => {}
            }
        }
        assert_eq!((boxes.len(), baselines.len()), (2, 4), "{boxes:?}");
        // Each link's paragraph is the second of its story, a line of 20 pt below the first.
        for (link, lines) in boxes.iter().zip(baselines.chunks(2)) {
            assert!((link.1 - 32.0).abs() < 1e-9, "{boxes:?}");
            assert!((lines[1] - lines[0] - 32.0).abs() < 1e-9, "{baselines:?}");
            assert!(link.0 > lines[0] && link.0 + 12.0 < lines[1], "{boxes:?}");
        }
    }

    /// The baselines of the glyphs of `page` left of `x`, and of those right of it.
    fn baselines(page: &Page, x: f64) -> (Vec<f64>, Vec<f64>) {
        let mut sides = (Vec::new(), Vec::new());
        for item in &page.items {
            if let DisplayItem::Glyphs(run) = item {
                if run.origin.x.0 < x {
                    sides.0.push(run.origin.y.0);
                } else {
                    sides.1.push(run.origin.y.0);
                }
            }
        }
        sides
    }

    #[test]
    fn a_bordered_paragraph_of_a_cut_row_has_its_top_border_on_the_first_page_and_its_bottom_on_the_last()
     {
        use crate::ir::{BorderStyle, ParagraphBorders};
        // #597: after five lines, a row of one cell whose paragraph of five lines has a top and
        // a bottom border: two of its lines on page 1, below its top border, and three on
        // page 2, above its bottom border; each page draws one of them.
        let red = officewright_core::Color::rgb(255, 0, 0);
        let border = red_border(BorderStyle::Single);
        let document = document(|style| {
            let mut blocks: Vec<Block> =
                (0..5).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            let cell = Cell::default().with_blocks([lines(
                style,
                5,
                spacing(0.0, 0.0).with_borders(
                    ParagraphBorders::default()
                        .with_top(Some(border))
                        .with_bottom(Some(border)),
                ),
            )]);
            blocks.push(table_with(vec![Row::default().with_cells([cell])], 0.0).into());
            one_section(blocks)
        });
        let (laid, _) = laid(&document, 100);
        let laid = laid.expect("pages");
        assert_eq!(laid.pages.len(), 2);
        let bands = |page: &Page| -> Vec<f64> {
            rects_of(page, red)
                .iter()
                .filter(|r| (r.3 - 0.48).abs() < 1e-9)
                .map(|r| r.1)
                .collect()
        };
        let (first, second) = (bands(&laid.pages[0]), bands(&laid.pages[1]));
        assert_eq!((first.len(), second.len()), (1, 1), "{first:?} {second:?}");
        // The top border below the five lines' 100 pt, from the body's top at 20 pt; the
        // bottom border 0.96 pt below the three lines at the top of page 2.
        assert!((first[0] - 120.0).abs() < 1e-9, "{first:?}");
        assert!(
            (second[0] - (20.0 + 60.0 + 0.96)).abs() < 1e-9,
            "{second:?}"
        );
    }

    /// The baselines of the glyph runs of the first page of `document`, from the top,
    /// each once, in order.
    fn baselines_of(document: &Document) -> Vec<f64> {
        let (laid, _) = laid(document, 10);
        let laid = laid.expect("pages");
        let mut ys: Vec<f64> = Vec::new();
        for item in &laid.pages.first().expect("a page").items {
            if let DisplayItem::Glyphs(run) = item {
                let y = run.origin.y.0;
                if !ys.iter().any(|seen| (seen - y).abs() < 1e-6) {
                    ys.push(y);
                }
            }
        }
        ys.sort_by(f64::total_cmp);
        ys
    }

    #[test]
    fn paragraphs_of_one_box_in_a_cell_share_it() {
        use crate::ir::{BorderStyle, ParagraphBorders};
        // Review of #756: two paragraphs with the same top and bottom borders in a table
        // cell share one box, as in the body: a top border above the first and a bottom
        // border below the second, two bands, not four.
        let red = officewright_core::Color::rgb(255, 0, 0);
        let border = red_border(BorderStyle::Single);
        let borders = ParagraphBorders::default()
            .with_top(Some(border))
            .with_bottom(Some(border));
        let document = document(|style| {
            let cell = Cell::default().with_blocks([
                lines(style, 1, spacing(0.0, 0.0).with_borders(borders)),
                lines(style, 1, spacing(0.0, 0.0).with_borders(borders)),
            ]);
            one_section(vec![
                table_with(vec![Row::default().with_cells([cell])], 0.0).into(),
            ])
        });
        let (laid, _) = laid(&document, 10);
        let laid = laid.expect("pages");
        let bands: Vec<f64> = rects_of(laid.pages.first().expect("a page"), red)
            .iter()
            .filter(|r| r.2 > 1.0)
            .map(|r| r.1)
            .collect();
        assert_eq!(bands.len(), 2, "{bands:?}");
    }

    #[test]
    fn a_bottom_border_in_a_header_or_a_text_box_moves_the_next_paragraph_down() {
        use crate::ir::{BorderStyle, ParagraphBorders};
        // Review of #756: in a header and in a text box, a paragraph of one exact line of
        // 20 pt with a bottom border of 0.5 pt 1 pt from its text keeps its room: the
        // next paragraph's baseline is 20 + 0.48 + 0.96 pt below the first's.
        let borders =
            ParagraphBorders::default().with_bottom(Some(red_border(BorderStyle::Single)));
        let two = |style| {
            vec![
                lines(style, 1, spacing(0.0, 0.0).with_borders(borders)),
                lines(style, 1, spacing(0.0, 0.0)),
            ]
        };
        let in_header = document(|style| {
            vec![
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary(two(style)))
                    .with_blocks(vec![]),
            ]
        });
        let in_box = document(|style| {
            let in_box = text_box(two(style));
            vec![Section::new(setup()).with_blocks(vec![holding(
                style,
                vec![floating_box(in_box, (100.0, 100.0), (150.0, 80.0))],
            )])]
        });
        for document in [in_header, in_box] {
            let ys = baselines_of(&document);
            assert!(ys.len() >= 2, "{ys:?}");
            let gaps: Vec<f64> = ys.windows(2).map(|w| w[1] - w[0]).collect();
            assert!(
                gaps.iter().any(|gap| (gap - (20.0 + 1.44)).abs() < 1e-9),
                "{ys:?}"
            );
        }
    }

    #[test]
    fn a_bordered_line_of_a_cell_that_fits_only_without_its_room_goes_to_the_next_page() {
        use crate::ir::{BorderStyle, ParagraphBorders};
        // Re-check of #756: after seven lines (to 160 pt of a body ending at 180), a cell of
        // a line with a bottom border and two plain lines. The line and its border's room,
        // 20 + 1.44 pt, do not fit in the 20 pt left, so the row goes to page 2, its border
        // there at 20 + 20 + 0.96 pt; no border is drawn below the body's bottom.
        let red = officewright_core::Color::rgb(255, 0, 0);
        let document = document(|style| {
            let mut blocks: Vec<Block> =
                (0..7).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            let cell = Cell::default().with_blocks([
                lines(
                    style,
                    1,
                    spacing(0.0, 0.0).with_borders(
                        ParagraphBorders::default()
                            .with_bottom(Some(red_border(BorderStyle::Single))),
                    ),
                ),
                lines(style, 2, spacing(0.0, 0.0)),
            ]);
            blocks.push(table_with(vec![Row::default().with_cells([cell])], 0.0).into());
            one_section(blocks)
        });
        let (laid, _) = laid(&document, 100);
        let laid = laid.expect("pages");
        let rects: Vec<Vec<(f64, f64, f64, f64)>> =
            laid.pages.iter().map(|page| rects_of(page, red)).collect();
        assert!(
            rects.iter().flatten().all(|r| r.1 + r.3 <= 180.0 + 1e-9),
            "{rects:?}"
        );
        assert_eq!(rects.get(1).map(Vec::len), Some(1), "{rects:?}");
        assert!((rects[1][0].1 - 40.96).abs() < 1e-9, "{rects:?}");
    }

    #[test]
    fn a_top_border_in_a_header_or_a_text_box_moves_its_first_line_down_by_its_room() {
        use crate::ir::{BorderStyle, ParagraphBorders};
        // Re-check of #756: in a header and in a text box, a top border of 0.5 pt 1 pt from
        // the text moves the first line 0.48 + 0.96 pt down from where it is without one.
        let first = |bordered: bool, in_box: bool| -> f64 {
            let props = if bordered {
                spacing(0.0, 0.0).with_borders(
                    ParagraphBorders::default().with_top(Some(red_border(BorderStyle::Single))),
                )
            } else {
                spacing(0.0, 0.0)
            };
            let document = document(|style| {
                let paragraph = lines(style, 1, props.clone());
                if in_box {
                    let in_box = text_box(vec![paragraph]);
                    vec![Section::new(setup()).with_blocks(vec![holding(
                        style,
                        vec![floating_box(in_box, (100.0, 100.0), (150.0, 40.0))],
                    )])]
                } else {
                    vec![
                        Section::new(close_frames())
                            .with_headers(HeaderFooterSet::default().with_primary(vec![paragraph]))
                            .with_blocks(vec![]),
                    ]
                }
            });
            baselines_of(&document).first().copied().unwrap_or(f64::NAN)
        };
        for in_box in [false, true] {
            let moved = first(true, in_box) - first(false, in_box);
            assert!(
                (moved - 1.44).abs() < 1e-9,
                "in a box: {in_box}, moved {moved}"
            );
        }
    }

    #[test]
    fn a_border_beside_a_paragraph_is_reported_in_cells_headers_and_text_boxes() {
        use crate::ir::{BorderStyle, ParagraphBorders};
        // Review of #756: a border beside a paragraph (`w:bar`) is not drawn yet, in a table
        // cell, a header and a text box as in the body, and is reported there too.
        let barred = |style| {
            lines(
                style,
                1,
                spacing(0.0, 0.0).with_borders(
                    ParagraphBorders::default().with_bar(Some(red_border(BorderStyle::Single))),
                ),
            )
        };
        let in_cell = document(|style| {
            let cell = Cell::default().with_blocks([barred(style)]);
            one_section(vec![
                table_with(vec![Row::default().with_cells([cell])], 0.0).into(),
            ])
        });
        let in_header = document(|style| {
            vec![
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary(vec![barred(style)]))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        let in_box = document(|style| {
            let in_box = text_box(vec![barred(style)]);
            vec![Section::new(setup()).with_blocks(vec![holding(
                style,
                vec![floating_box(in_box, (100.0, 100.0), (150.0, 40.0))],
            )])]
        });
        for document in [in_cell, in_header, in_box] {
            let (_, report) = laid(&document, 10);
            let messages = messages(&report);
            assert!(
                messages.contains(
                    &"paragraph borders are not drawn yet beside the paragraph (w:bar)".to_owned()
                ),
                "{messages:?}"
            );
        }
    }

    #[test]
    fn a_row_cut_between_two_bordered_paragraphs_keeps_their_borders_on_their_pages() {
        use crate::ir::{BorderStyle, ParagraphBorders};
        // Review of #756: after five lines, a cell of a paragraph A of two lines and a
        // paragraph B of three, cut between them, B going whole to page 2.
        // - A with a bottom border, B with a top one: A's border below its lines on page 1,
        //   B's at the top of page 2's body (20 pt), its room above B's first line.
        // - A and B in one box with a left border, 10 pt apart: B's side border on page 2
        //   starts at the body's top, not up through the space left on page 1.
        let red = officewright_core::Color::rgb(255, 0, 0);
        let border = red_border(BorderStyle::Single);
        let cut = |a: ParagraphBorders, b: ParagraphBorders| {
            let document = document(|style| {
                let mut blocks: Vec<Block> =
                    (0..5).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
                let cell = Cell::default().with_blocks([
                    lines(style, 2, spacing(0.0, 10.0).with_borders(a)),
                    lines(style, 3, spacing(0.0, 0.0).with_borders(b)),
                ]);
                blocks.push(table_with(vec![Row::default().with_cells([cell])], 0.0).into());
                one_section(blocks)
            });
            let (laid, _) = laid(&document, 100);
            let laid = laid.expect("pages");
            assert_eq!(laid.pages.len(), 2);
            (rects_of(&laid.pages[0], red), rects_of(&laid.pages[1], red))
        };
        let (first, second) = cut(
            ParagraphBorders::default().with_bottom(Some(border)),
            ParagraphBorders::default().with_top(Some(border)),
        );
        assert_eq!((first.len(), second.len()), (1, 1), "{first:?} {second:?}");
        assert!(
            (first[0].1 - (120.0 + 40.0 + 0.96)).abs() < 1e-9,
            "{first:?}"
        );
        assert!((second[0].1 - 20.0).abs() < 1e-9, "{second:?}");
        let side = ParagraphBorders::default().with_start(Some(border));
        let (_, second) = cut(side, side);
        assert_eq!(second.len(), 1, "{second:?}");
        assert!((second[0].1 - 20.0).abs() < 1e-9, "{second:?}");
    }

    #[test]
    fn a_row_is_cut_between_the_lines_of_its_cells_where_a_page_ends() {
        // Word's render of `E-table-row-split.docx`: a row that does not fit is split
        // between lines, each cell where its own lines end; the rest goes on at the top
        // of the next page. After six lines, a row of a cell of five lines and one of one
        // line: two lines of the first and the second's line on page 1, three lines on
        // page 2.
        let split = document(|style| {
            let mut blocks: Vec<Block> =
                (0..6).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            blocks.push(table_with(vec![row_of(style, &[5, 1], false)], 0.0).into());
            one_section(blocks)
        });
        let (on_pages, report) = laid(&split, 100);
        let on_pages = on_pages.expect("pages");
        let tops = |page: &Page| -> Vec<(usize, Range<usize>, f64, f64)> {
            page.fragments
                .iter()
                .map(|f| (f.paragraph, f.lines.clone(), f.top.0, f.height.0))
                .collect()
        };
        assert_eq!(
            tops(&on_pages.pages[0]).last(),
            Some(&(6, 0..1, 140.0, 40.0))
        );
        assert_eq!(tops(&on_pages.pages[1]), [(6, 1..2, 20.0, 60.0)]);
        let first = baselines(&on_pages.pages[0], 120.0);
        let second = baselines(&on_pages.pages[1], 120.0);
        assert_eq!((first.0.len() - 6, first.1.len()), (2, 1));
        assert_eq!((second.0.len(), second.1.len()), (3, 0));
        assert!(messages(&report).is_empty(), "{report:?}");
        // Widow control keeps two lines on each side of the page's end in Word 2013's mode,
        // as in the body (Word moves a row of two lines whole, `E-table-autofit-15.docx`
        // case 11): a cell of three lines with two lines of room goes whole to page 2, and so
        // does one of two lines with one line of room. In earlier modes Word cuts both: its
        // reference of `business/contract-hhs-teaming-agreement`, in mode 14, has the first
        // line of a cell's paragraph of two at the foot of page 3 and the second on page 4.
        let kept = |mode: CompatMode, above: usize, count: usize| {
            let document = document_in(mode, |style| {
                let mut blocks: Vec<Block> = (0..above)
                    .map(|_| lines(style, 1, spacing(0.0, 0.0)))
                    .collect();
                blocks.push(table_with(vec![row_of(style, &[count], true)], 0.0).into());
                one_section(blocks)
            });
            let (on_pages, _) = laid(&document, 100);
            let on_pages = on_pages.expect("pages").pages;
            on_pages
                .iter()
                .map(|page| baselines(page, 300.0).0.len())
                .collect::<Vec<_>>()
        };
        assert_eq!(kept(CompatMode::Word2013, 6, 3), [6, 3]);
        assert_eq!(kept(CompatMode::Word2013, 7, 2), [7, 2]);
        for mode in [
            CompatMode::Word2003,
            CompatMode::Word2007,
            CompatMode::Word2010,
        ] {
            assert_eq!(kept(mode, 6, 3), [8, 1], "{mode:?}");
            assert_eq!(kept(mode, 7, 2), [8, 1], "{mode:?}");
        }
        // A row taller than a page is cut on every page it reaches, without a report;
        // its least height is filled by its last piece.
        let tall = document(|style| {
            let row = row_of(style, &[20], false).with_height(RowHeight::AtLeast(Pt(450.0)));
            one_section(vec![
                lines(style, 1, spacing(0.0, 0.0)),
                table_with(vec![row], 0.0).into(),
            ])
        });
        let (on_pages, report) = laid(&tall, 100);
        let heights: Vec<Vec<f64>> = on_pages
            .expect("pages")
            .pages
            .iter()
            .map(|page| page.fragments.iter().map(|f| f.height.0).collect())
            .collect();
        assert_eq!(heights, [vec![20.0, 140.0], vec![160.0], vec![150.0]]);
        assert!(messages(&report).is_empty(), "{report:?}");
        // A line taller than a page is put all the same, and reported.
        let huge = document(|style| {
            let cell = Cell::default().with_blocks([Paragraph::new(style)
                .with_props(
                    ParagraphProps::default()
                        .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(300.0)))),
                )
                .with_inlines([Inline::text("A", style)])
                .into()]);
            one_section(vec![
                table_with(vec![Row::default().with_cells(vec![cell])], 0.0).into(),
            ])
        });
        let (laid, report) = laid(&huge, 100);
        assert_eq!(laid.expect("pages").pages.len(), 1);
        assert!(
            report
                .entries()
                .iter()
                .any(|entry| entry.kind() == ReportKind::Overflow
                    && entry.message().contains("table rows")),
            "{report:?}"
        );
    }

    #[test]
    fn a_row_that_stays_on_one_page_moves_whole_and_splits_only_on_a_page_of_its_own() {
        // Word's renders of `E-table-row-cant-split.docx` and
        // `E-table-row-cant-split-tall.docx`: a `w:cantSplit` row that does not fit goes
        // whole to the next page; one taller than a page goes to the next page all the
        // same, and splits there like any row.
        let row = |style, count| row_of(style, &[count], false).with_cant_split(true);
        let moved = document(|style| {
            let mut blocks: Vec<Block> =
                (0..6).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            blocks.push(table_with(vec![row(style, 3)], 0.0).into());
            one_section(blocks)
        });
        assert_eq!(pages(&moved)[1], [(6, 0..1, 20.0)]);
        let tall = document(|style| {
            one_section(vec![
                lines(style, 1, spacing(0.0, 0.0)),
                table_with(vec![row(style, 10)], 0.0).into(),
            ])
        });
        assert_eq!(
            pages(&tall),
            [
                vec![(0, 0..1, 20.0)],
                vec![(1, 0..1, 20.0)],
                vec![(1, 1..2, 20.0)]
            ]
        );
    }

    #[test]
    fn a_page_a_table_leaves_is_closed_by_a_border_that_must_fit_too() {
        // Word's renders of `E-table-header-repeat.docx` and `E-table-row-split.docx`:
        // the border below a row counts when fitting it, the page the table leaves is
        // closed by a horizontal border, and the next starts with one. 6 pt borders, rows
        // of one 20 pt line, 26 pt with the border above: five rows and the border below
        // the fifth fit in the 160 pt body, a sixth would fit only without it.
        let rows = document(|style| {
            let rows = (0..8).map(|_| row_of(style, &[1], false)).collect();
            one_section(vec![table_with(rows, 6.0).into()])
        });
        let (on_pages, _) = laid(&rows, 100);
        let on_pages = on_pages.expect("pages");
        let horizontal = |page: &Page| -> Vec<f64> {
            page.items
                .iter()
                .filter_map(|item| match item {
                    DisplayItem::Line(line) if line.from.y == line.to.y => Some(line.from.y.0),
                    _ => None,
                })
                .collect()
        };
        let lowest = |page: &Page| -> f64 {
            page.items
                .iter()
                .filter_map(|item| match item {
                    DisplayItem::Line(line) if line.from.x == line.to.x => Some(line.to.y.0),
                    _ => None,
                })
                .fold(0.0, f64::max)
        };
        assert_eq!(on_pages.pages[0].fragments.len(), 5);
        assert_eq!(
            horizontal(&on_pages.pages[0]),
            [23.0, 49.0, 75.0, 101.0, 127.0, 153.0]
        );
        assert_eq!(lowest(&on_pages.pages[0]), 156.0);
        assert_eq!(horizontal(&on_pages.pages[1]), [23.0, 49.0, 75.0, 101.0]);
        // A row cut over two pages, before the table's last row: the border below it
        // closes page 1 after seven of its ten lines, the vertical borders running through
        // it, and the rest starts below the border above it, on page 2, then the last row.
        let split = document(|style| {
            let rows = vec![row_of(style, &[10], false), row_of(style, &[1], false)];
            one_section(vec![table_with(rows, 6.0).into()])
        });
        let (on_pages, _) = laid(&split, 100);
        let on_pages = on_pages.expect("pages");
        assert_eq!(horizontal(&on_pages.pages[0]), [23.0, 169.0]);
        assert_eq!(lowest(&on_pages.pages[0]), 172.0);
        assert_eq!(horizontal(&on_pages.pages[1]), [23.0, 89.0, 115.0]);
        assert_eq!(baselines(&on_pages.pages[0], 1000.0).0.len(), 7);
    }

    #[test]
    fn a_page_break_before_the_first_paragraph_of_a_page_makes_no_page() {
        let document = document(|style| {
            one_section(vec![lines(
                style,
                1,
                spacing(0.0, 0.0).with_page_break_before(true),
            )])
        });
        assert_eq!(pages(&document), [vec![(0, 0..1, 20.0)]]);
    }

    #[test]
    fn a_next_column_section_starts_a_new_page_in_one_column() {
        let document = document(|style| {
            vec![
                Section::new(setup()).with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
                Section::new(setup())
                    .with_start(SectionStart::NextColumn)
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        assert_eq!(pages(&document).len(), 2);
    }

    #[test]
    fn space_above_never_pushes_a_first_line_off_its_page() {
        // 500 pt above the first paragraph of the document, on a body 160 pt high.
        let document = document(|style| one_section(vec![lines(style, 1, spacing(500.0, 0.0))]));
        let (laid, report) = laid(&document, 100);
        assert_eq!(laid.expect("pages").pages[0].fragments[0].top, Pt(160.0));
        assert!(report.is_empty(), "{report:?}");
    }

    #[test]
    fn vertical_alignment_and_a_page_break_s_mark_are_reported() {
        use crate::ir::{CompatFlag, DocumentSettings, PageVerticalAlign};
        let kinds = |settings: DocumentSettings| {
            let mut document = Document::new(settings);
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0)),
            );
            let ending_in_break = Paragraph::new(style)
                .with_inlines([Inline::text("A", style), Inline::page_break(style)]);
            document.add_section(
                Section::new(setup())
                    .with_vertical_align(PageVerticalAlign::Center)
                    .with_blocks(vec![
                        ending_in_break.into(),
                        lines(style, 1, spacing(0.0, 0.0)),
                    ]),
            );
            let (_, report) = laid(&document, 100);
            report
                .entries()
                .iter()
                .map(|entry| entry.message().to_owned())
                .collect::<Vec<_>>()
        };
        let older = kinds(DocumentSettings::default());
        for expected in ["vertical alignment", "paragraph mark"] {
            assert!(
                older.iter().any(|message| message.contains(expected)),
                "{older:?}"
            );
        }
        // Word 2013 and later, and documents with `splitPgBreakAndParaMark`, keep the mark
        // with the break themselves.
        let newer = kinds(DocumentSettings::default().with_compat_mode(CompatMode::Word2013));
        assert!(
            !newer
                .iter()
                .any(|message| message.contains("paragraph mark"))
        );
        let flagged = kinds(
            DocumentSettings::default().with_compat_flags([CompatFlag::SplitPgBreakAndParaMark]),
        );
        assert!(
            !flagged
                .iter()
                .any(|message| message.contains("paragraph mark"))
        );
    }

    #[test]
    fn tables_nest_as_deep_as_the_ir_allows() {
        let nested = |depth: usize| {
            document(move |style| {
                // A cell ends with a paragraph, and a table has a grid, as the IR wants.
                let mut block = lines(style, 1, spacing(0.0, 0.0));
                for _ in 0..depth {
                    let blocks = vec![block, lines(style, 1, spacing(0.0, 0.0))];
                    let cell = Cell::default().with_blocks(blocks);
                    block = Table::default()
                        .with_grid([Pt(10.0)])
                        .with_rows(vec![Row::default().with_cells(vec![cell])])
                        .into();
                }
                one_section(vec![block])
            })
        };
        let deepest = nested(MAX_TABLE_DEPTH);
        assert!(deepest.validate().is_ok());
        assert!(laid(&deepest, 100).0.is_ok());
        assert!(matches!(
            laid(&nested(MAX_TABLE_DEPTH + 1), 100).0,
            Err(Error::NestingTooDeep { .. })
        ));
    }

    #[test]
    fn too_many_pages_is_a_limit_exceeded() {
        let core = officewright_core::Error::from(Error::TooManyPages { limit: 7 });
        assert!(
            matches!(&core, officewright_core::Error::LimitExceeded(message) if message.contains('7')),
            "{core:?}"
        );
    }

    #[test]
    fn page_breaks_inside_a_paragraph_continue_it_on_the_next_page() {
        let document = document(|style| {
            one_section(vec![
                Paragraph::new(style)
                    .with_props(spacing(0.0, 0.0))
                    .with_inlines([
                        Inline::text("A", style),
                        Inline::page_break(style),
                        Inline::text("A", style),
                        Inline::column_break(style),
                        Inline::text("A", style),
                    ])
                    .into(),
            ])
        });
        assert_eq!(
            pages(&document),
            [
                vec![(0, 0..1, 20.0)],
                vec![(0, 1..2, 20.0)],
                vec![(0, 2..3, 20.0)]
            ]
        );
    }

    #[test]
    fn a_paragraph_that_begins_with_a_page_break_starts_with_the_text_after_it() {
        use crate::ir::{Indent, Level, LevelTextPart, ListDefinition, ListInstance, ListItem};
        // Six lines and 10 pt below them leave 30 pt of the page: room for the break's
        // line, but not with the 24 pt above the paragraph.
        let texts_after = |after: f64, mode: CompatMode, inlines: fn(RunStyleId) -> Vec<Inline>| {
            let mut document =
                Document::new(crate::ir::DocumentSettings::default().with_compat_mode(mode));
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0)),
            );
            let level = Level::default().with_text([LevelTextPart::Literal("Á".into())]);
            let list = document.add_list(ListDefinition::default().with_levels([level]));
            let instance = document.add_list_instance(ListInstance::new(list));
            let heading = Paragraph::new(style)
                .with_props(
                    spacing(24.0, 0.0).with_indent(Indent::default().with_first_line(Pt(30.0))),
                )
                .with_list(Some(ListItem::new(instance, 0, style)))
                .with_inlines(inlines(style));
            document.add_section(
                Section::new(setup())
                    .with_blocks(vec![lines(style, 6, spacing(0.0, after)), heading.into()]),
            );
            let (laid, _) = laid(&document, 10);
            laid.expect("pages")
                .pages
                .iter()
                .map(|page| {
                    let tops = page.fragments.iter().map(|f| f.top.0).collect();
                    let mut texts = drawing(page);
                    // The six lines of the paragraph above.
                    if page.number == 1 {
                        texts.drain(..6);
                    }
                    (tops, texts)
                })
                .collect::<Vec<(Vec<f64>, Vec<String>)>>()
        };
        let texts = |mode, inlines| texts_after(10.0, mode, inlines);
        let heading = |style| {
            vec![
                Inline::page_break(style),
                Inline::text("A", style),
                Inline::line_break(BreakClear::None, style),
                Inline::text("A", style),
            ]
        };
        // The break stays on the first page, which shows no label; the label, the tab after
        // it and the first-line indent are on the next, at its top from Word 2013 on, and 24
        // pt below it before.
        for (mode, down) in [
            (CompatMode::Word2013, 0.0),
            (CompatMode::Word2010, 24.0),
            (CompatMode::Word2007, 24.0),
            (CompatMode::Word2003, 24.0),
        ] {
            // The baseline of a line of exactly 20 pt is 16 pt below its top.
            let (first, second) = (36.0 + down, 56.0 + down);
            assert_eq!(
                texts(mode, heading),
                [
                    (vec![20.0, 150.0], vec![]),
                    (
                        vec![20.0 + down],
                        vec![
                            format!("text Á 50 {first}"),
                            format!("text A 92 {first}"),
                            format!("text A 20 {second}"),
                        ]
                    )
                ],
                "{mode:?}"
            );
        }
        // Two breaks: an empty page, and the text on the one after it.
        let twice = texts(CompatMode::Word2010, |style| {
            vec![
                Inline::page_break(style),
                Inline::page_break(style),
                Inline::text("A", style),
            ]
        });
        assert_eq!(
            twice,
            [
                (vec![20.0, 150.0], vec![]),
                (vec![20.0], vec![]),
                (
                    vec![44.0],
                    vec!["text Á 50 60".to_owned(), "text A 92 60".to_owned()]
                )
            ]
        );
        // At the top of a page the break's line has nothing above it: the six lines leave it
        // no room on the first page once the space of the paragraph above, 100 pt, is there.
        // That the break then takes a page of its own is a hypothesis until a Word render.
        let top = texts_after(100.0, CompatMode::Word2013, |style| {
            vec![Inline::page_break(style), Inline::text("A", style)]
        });
        let tops: Vec<&[f64]> = top.iter().map(|(tops, _)| tops.as_slice()).collect();
        assert_eq!(tops, [&[20.0][..], &[20.0], &[20.0]]);
        // A break alone keeps the space above it, which leaves it no room on the first page,
        // where that of a paragraph with text after it stays: a hypothesis too. It shows no
        // label from Word 2013 on, and before it shows it on the line of the break.
        let alone = |mode| texts(mode, |style| vec![Inline::page_break(style)]);
        assert_eq!(
            alone(CompatMode::Word2013),
            [(vec![20.0], vec![]), (vec![20.0], vec![])]
        );
        for mode in [
            CompatMode::Word2010,
            CompatMode::Word2007,
            CompatMode::Word2003,
        ] {
            assert_eq!(
                alone(mode),
                [
                    (vec![20.0], vec![]),
                    (vec![20.0], vec!["text Á 50 36".to_owned()])
                ],
                "{mode:?}"
            );
        }
    }

    #[test]
    fn a_page_break_a_paragraph_begins_with_walks_its_own_page_only() {
        // Twice the breaks start twice the pages and walk about twice the lines: each page
        // looks at its own line and the one before it, not at those of all pages before.
        let walked = |breaks: usize| {
            let document = document(|style| {
                let mut inlines = vec![Inline::page_break(style); breaks];
                inlines.push(Inline::text("A", style));
                let paragraph = Paragraph::new(style).with_inlines(inlines);
                vec![Section::new(setup()).with_blocks(vec![paragraph.into()])]
            });
            WRAP_WALKED.with(|walked| walked.set(0));
            let (laid, _) = laid(&document, 1000);
            assert_eq!(laid.expect("pages").pages.len(), breaks + 1);
            WRAP_WALKED.with(std::cell::Cell::get)
        };
        let (short, long) = (walked(200), walked(400));
        assert!(long <= short * 5 / 2, "{short} {long}");
    }

    #[test]
    fn sections_start_on_a_new_page_on_the_same_one_or_after_a_blank_page() {
        let document = document(|style| {
            let other = setup().with_size(PageSize::new(Pt(400.0), Pt(200.0)));
            vec![
                Section::new(setup()).with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
                // Continuous with the same setup: on the same page.
                Section::new(setup())
                    .with_start(SectionStart::Continuous)
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
                // On an odd page: page 2 is even, so a blank page comes first.
                Section::new(setup())
                    .with_start(SectionStart::OddPage)
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
                // Continuous with another size: on a new page, reported.
                Section::new(other)
                    .with_start(SectionStart::Continuous)
                    .with_page_numbering(crate::ir::PageNumbering::default().with_start(Some(10)))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        let (laid, report) = laid(&document, 100);
        let laid = laid.expect("pages");
        let summary: Vec<(usize, u32, usize, f64)> = laid
            .pages
            .iter()
            .map(|p| (p.section, p.number, p.fragments.len(), p.width.0))
            .collect();
        // The first page keeps the section it started in, though the continuous section
        // 1 starts on it.
        assert_eq!(
            summary,
            [
                (0, 1, 2, 300.0),
                (2, 2, 0, 300.0),
                (2, 3, 1, 300.0),
                (3, 10, 1, 400.0)
            ]
        );
        assert!(
            report
                .entries()
                .iter()
                .any(|entry| entry.kind() == ReportKind::FeatureUnsupported
                    && entry.message().contains("continuous")),
            "{report:?}"
        );
    }

    #[test]
    fn odd_and_even_starts_add_a_blank_page_only_where_the_numbering_continues() {
        // Word's renders of E-section-odd and E-section-odd-first (#301).
        let section = |style, start, restart| {
            Section::new(setup())
                .with_start(start)
                .with_page_numbering(crate::ir::PageNumbering::default().with_start(restart))
                .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))])
        };
        let summary = |document: &Document| -> Vec<(usize, u32, bool)> {
            let (laid, _) = laid(document, 100);
            laid.expect("pages")
                .pages
                .iter()
                .map(|page| (page.section, page.number, page.blank))
                .collect()
        };
        let continuing = document(|style| {
            vec![
                section(style, SectionStart::NextPage, None),
                // Continuing: page 2 would be even, so it is a blank page.
                section(style, SectionStart::OddPage, None),
                // Continuing at 4, even: no blank page.
                section(style, SectionStart::EvenPage, None),
                // Starting again at 1, odd: no blank page.
                section(style, SectionStart::OddPage, Some(1)),
                // Starting again at 1, which is odd: numbered 2, with no blank page.
                section(style, SectionStart::EvenPage, Some(1)),
                // Starting again at 2, which is even: numbered 3, with no blank page.
                section(style, SectionStart::OddPage, Some(2)),
            ]
        });
        assert_eq!(
            summary(&continuing),
            [
                (0, 1, false),
                (1, 2, true),
                (1, 3, false),
                (2, 4, false),
                (3, 1, false),
                (4, 2, false),
                (5, 3, false)
            ]
        );
        // A first section that starts on an even page: its first page is numbered 2, and
        // the numbering goes on from there.
        let first = document(|style| {
            vec![
                section(style, SectionStart::EvenPage, None),
                section(style, SectionStart::NextPage, None),
            ]
        });
        assert_eq!(summary(&first), [(0, 2, false), (1, 3, false)]);
        // A first section that starts on an odd page is on page 1; numbered from 2, it is
        // numbered 3.
        for (restart, number) in [(None, 1), (Some(2), 3)] {
            let odd = document(|style| vec![section(style, SectionStart::OddPage, restart)]);
            assert_eq!(summary(&odd), [(0, number, false)], "{restart:?}");
        }
        // Numbering that starts again at 0 is raised like any other, with no blank page
        // (E-section-restart-parity).
        let zero = document(|style| {
            vec![
                section(style, SectionStart::OddPage, Some(0)),
                section(style, SectionStart::OddPage, Some(0)),
            ]
        });
        assert_eq!(summary(&zero), [(0, 1, false), (1, 1, false)]);
    }

    #[test]
    fn a_blank_page_counts_in_the_document_s_pages_and_in_no_section_s() {
        use crate::ir::FieldKind;
        // E-section-restart-parity: "page PAGE of NUMPAGES, SECTIONPAGES in this section"
        // after a section restarted at 5 on an even page, then one that continues the
        // numbering on an even page, behind a blank page.
        let document = document(|style| {
            let section = |start, restart, pages: usize| {
                let footer = vec![fields(
                    style,
                    vec![
                        FieldKind::Page,
                        FieldKind::NumPages,
                        FieldKind::SectionPages,
                    ],
                )];
                let blocks = (0..pages)
                    .map(|_| lines(style, 1, spacing(0.0, 0.0).with_page_break_before(true)));
                Section::new(close_frames())
                    .with_start(start)
                    .with_page_numbering(crate::ir::PageNumbering::default().with_start(restart))
                    .with_footers(HeaderFooterSet::default().with_primary(footer))
                    .with_blocks(blocks.collect::<Vec<_>>())
            };
            vec![
                section(SectionStart::NextPage, None, 1),
                section(SectionStart::EvenPage, Some(5), 1),
                section(SectionStart::EvenPage, None, 2),
            ]
        });
        let (laid, _) = laid(&document, 100);
        let footers: Vec<String> = laid
            .expect("pages")
            .pages
            .iter()
            .map(|page| texts(page).first().cloned().unwrap_or_default())
            .collect();
        assert_eq!(footers, ["151", "651", "", "852", "952"]);
    }

    #[test]
    fn a_page_break_at_the_end_of_a_paragraph_makes_a_page_only_for_what_follows() {
        let ending_in_break = |style| -> Block {
            Paragraph::new(style)
                .with_props(spacing(0.0, 0.0))
                .with_inlines([Inline::text("A", style), Inline::page_break(style)])
                .into()
        };
        // Before a section that starts on a new page: no empty page between. At the end of
        // the document: no empty page after. Before a continuous section, here of another
        // page size: its paragraph starts the new page, of the section's size, and the
        // space above it is dropped there, as after any page break; nothing is reported.
        let document = document(|style| {
            vec![
                Section::new(setup()).with_blocks(vec![ending_in_break(style)]),
                Section::new(setup()).with_blocks(vec![ending_in_break(style)]),
                Section::new(setup().with_size(PageSize::new(Pt(400.0), Pt(200.0))))
                    .with_start(SectionStart::Continuous)
                    .with_blocks(vec![
                        lines(style, 1, spacing(24.0, 0.0)),
                        ending_in_break(style),
                    ]),
            ]
        });
        let (laid, report) = laid(&document, 100);
        let laid = laid.expect("pages");
        assert!(
            !report
                .entries()
                .iter()
                .any(|entry| entry.message().contains("continuous")),
            "{report:?}"
        );
        assert_eq!(laid.pages.last().map(|page| page.width), Some(Pt(400.0)));
        assert_eq!(
            pages(&document),
            [
                vec![(0, 0..1, 20.0)],
                vec![(1, 0..1, 20.0)],
                vec![(2, 0..1, 20.0), (3, 0..1, 40.0)]
            ]
        );
    }

    #[test]
    fn a_line_taller_than_the_body_takes_a_page_of_its_own_and_is_reported() {
        let short =
            setup().with_margins(Margins::default().with_top(Pt(95.0)).with_bottom(Pt(95.0)));
        let document = document(|style| {
            vec![Section::new(short).with_blocks(vec![lines(style, 3, spacing(0.0, 0.0))])]
        });
        let (laid, report) = laid(&document, 100);
        let laid = laid.expect("pages");
        assert_eq!(laid.pages.len(), 3);
        assert!(laid.pages.iter().all(|page| page.fragments.len() == 1));
        // The line, not footnotes, which the document has none of.
        let overflows: Vec<&str> = report
            .entries()
            .iter()
            .filter(|entry| entry.kind() == ReportKind::Overflow)
            .map(|entry| entry.message())
            .collect();
        assert_eq!(
            overflows,
            ["a line is taller than the body of its page"],
            "{report:?}"
        );
    }

    #[test]
    fn more_pages_than_allowed_is_an_error() {
        let document = document(|style| {
            one_section(
                (0..20)
                    .map(|_| lines(style, 1, spacing(0.0, 0.0)))
                    .collect(),
            )
        });
        let (two, _) = laid(&document, 2);
        assert!(
            matches!(two, Err(Error::TooManyPages { limit: 2 })),
            "{two:?}"
        );
        assert!(laid(&document, 3).0.is_ok());
    }

    #[test]
    fn tables_go_on_pages_band_by_band() {
        // Two rows of cells of one and two lines: rows 40 pt high. A cell merged over the
        // second and third rows ties them into one band; the paragraph after the table
        // comes below it.
        let document = document(|style| {
            let cell =
                |count| Cell::default().with_blocks([lines(style, count, spacing(0.0, 0.0))]);
            let row = |cells| Row::default().with_cells(cells);
            let merged = |merge| cell(1).with_vertical_merge(merge);
            let table = Table::default()
                .with_grid([Pt(50.0), Pt(50.0)])
                .with_rows(vec![
                    row(vec![cell(1), cell(2)]),
                    row(vec![merged(VerticalMerge::Restart), cell(1)]),
                    row(vec![merged(VerticalMerge::Continue), cell(1)]),
                ]);
            one_section(vec![table.into(), lines(style, 1, spacing(0.0, 0.0))])
        });
        let (laid, report) = laid(&document, 100);
        let laid = laid.expect("pages");
        assert_eq!(laid.lines, [2, 1]);
        let fragments: Vec<(usize, Range<usize>, f64, f64)> = laid.pages[0]
            .fragments
            .iter()
            .map(|f| (f.paragraph, f.lines.clone(), f.top.0, f.height.0))
            .collect();
        assert_eq!(
            fragments,
            [
                (0, 0..1, 20.0, 40.0),
                (0, 1..2, 60.0, 40.0),
                (1, 0..1, 100.0, 20.0)
            ]
        );
        assert!(
            report
                .entries()
                .iter()
                .all(|entry| !entry.message().contains("not laid out")),
            "{report:?}"
        );
    }

    #[test]
    fn paragraph_borders_are_drawn_around_the_lines_with_their_room() {
        use crate::ir::{Border, ColorValue, ParagraphBorders};
        // #597: a top and a bottom border, single 0.5 pt, 1 pt from the text, around a
        // paragraph of two lines of 20 pt at the top of the body (20 pt down, 20 pt in, 260
        // pt wide): drawn as filled rectangles 0.48 pt high, 1.5 pt past the column on each
        // side, the top one at the top of the body and the first line 1.44 pt below it, the
        // bottom one 0.96 pt below the last line; the next paragraph starts 1.44 pt below
        // the last line.
        let red = officewright_core::Color::rgb(255, 0, 0);
        let border = Border::default()
            .with_width(Pt(0.5))
            .with_space(Pt(1.0))
            .with_color(ColorValue::Rgb(red));
        let document = document(|style| {
            let bordered = spacing(0.0, 0.0).with_borders(
                ParagraphBorders::default()
                    .with_top(Some(border))
                    .with_bottom(Some(border)),
            );
            one_section(vec![
                lines(style, 2, bordered),
                lines(style, 1, spacing(0.0, 0.0)),
            ])
        });
        let (laid, report) = laid(&document, 10);
        let laid = laid.expect("pages");
        let page = laid.pages.first().expect("a page");
        let rects: Vec<(Point, Pt, Pt)> = page
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Rect {
                    at,
                    width,
                    height,
                    color,
                } if *color == red => Some((*at, *width, *height)),
                _ => None,
            })
            .collect();
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        let [(top, top_width, top_height), (bottom, _, bottom_height)] = rects[..] else {
            panic!("{rects:?}");
        };
        assert!(
            close(top.x.0, 18.5) && close(top_width.0, 263.0),
            "{rects:?}"
        );
        assert!(
            close(top.y.0, 20.0) && close(top_height.0, 0.48),
            "{rects:?}"
        );
        assert!(close(bottom.y.0, 20.0 + 1.44 + 40.0 + 0.96), "{rects:?}");
        assert!(close(bottom_height.0, 0.48), "{rects:?}");
        let tops: Vec<f64> = page.fragments.iter().map(|f| f.top.0).collect();
        assert!(
            close(tops[0], 21.44) && close(tops[1], 21.44 + 40.0 + 1.44),
            "{tops:?}"
        );
        assert!(
            !report
                .entries()
                .iter()
                .any(|entry| entry.message().contains("borders")),
            "{report:?}"
        );
    }

    /// The rectangles of `color` on `page`: where, how wide and how high.
    fn rects_of(page: &Page, color: officewright_core::Color) -> Vec<(f64, f64, f64, f64)> {
        page.items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Rect {
                    at,
                    width,
                    height,
                    color: drawn,
                } if *drawn == color => Some((at.x.0, at.y.0, width.0, height.0)),
                _ => None,
            })
            .collect()
    }

    /// A red single border of 0.5 pt, 1 pt from the text, of `style`.
    fn red_border(style: crate::ir::BorderStyle) -> crate::ir::Border {
        crate::ir::Border::default()
            .with_style(style)
            .with_width(Pt(0.5))
            .with_space(Pt(1.0))
            .with_color(crate::ir::ColorValue::Rgb(officewright_core::Color::rgb(
                255, 0, 0,
            )))
    }

    #[test]
    fn paragraphs_with_the_same_borders_share_one_box() {
        use crate::ir::{BorderStyle, ParagraphBorders};
        // Review of #673: two paragraphs of one line with the same borders, all sides and the
        // border between them, 6 pt apart: the top border above the first only, the border
        // between them below the first, the bottom border below the second, and the side
        // borders, 1.5 + 0.96 + 0.48 pt outside the column, reaching through the 6 pt between
        // them; the top and bottom borders reach the side borders' outer edges.
        let red = officewright_core::Color::rgb(255, 0, 0);
        let border = red_border(BorderStyle::Single);
        let borders = ParagraphBorders::default()
            .with_top(Some(border))
            .with_bottom(Some(border))
            .with_between(Some(border))
            .with_start(Some(border))
            .with_end(Some(border));
        let document = document(|style| {
            one_section(vec![
                lines(style, 1, spacing(0.0, 6.0).with_borders(borders)),
                lines(style, 1, spacing(0.0, 0.0).with_borders(borders)),
            ])
        });
        let (laid, _) = laid(&document, 10);
        let laid = laid.expect("pages");
        let page = laid.pages.first().expect("a page");
        let tops: Vec<f64> = page.fragments.iter().map(|f| f.top.0).collect();
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert!(
            close(tops[0], 21.44) && close(tops[1], 21.44 + 20.0 + 1.44 + 6.0),
            "{tops:?}"
        );
        let rects = rects_of(page, red);
        let (left, right) = (20.0 - 1.5 - 1.44, 20.0 + 260.0 + 1.5 + 1.44);
        let mut bands: Vec<(f64, f64, f64, f64)> =
            rects.iter().copied().filter(|r| r.2 > 100.0).collect();
        bands.sort_by(|a, b| a.1.total_cmp(&b.1));
        let ys: Vec<f64> = bands.iter().map(|r| r.1).collect();
        assert_eq!(ys.len(), 3, "{rects:?}");
        for (y, want) in ys.iter().zip([20.0, 42.4, 48.88 + 20.0 + 0.96]) {
            assert!(close(*y, want), "{ys:?}");
        }
        for band in &bands {
            assert!(
                close(band.0, left) && close(band.0 + band.2, right),
                "{band:?}"
            );
        }
        let mut sides: Vec<(f64, f64, f64, f64)> = rects
            .iter()
            .copied()
            .filter(|r| r.2 < 1.0 && close(r.0, left))
            .collect();
        sides.sort_by(|a, b| a.1.total_cmp(&b.1));
        let spans: Vec<(f64, f64)> = sides.iter().map(|r| (r.1, r.1 + r.3)).collect();
        assert_eq!(spans.len(), 2, "{rects:?}");
        assert!(
            close(spans[0].0, 20.0) && close(spans[0].1, 42.88),
            "{spans:?}"
        );
        assert!(
            close(spans[1].0, 42.88) && close(spans[1].1, 70.32),
            "{spans:?}"
        );
    }

    /// The tops of the fragments of the first page of `document`, and the bands (rectangles
    /// wider than 100 pt) it draws in `color`, as (y, height) from the top.
    fn tops_and_bands(
        document: &Document,
        color: officewright_core::Color,
    ) -> (Vec<f64>, Vec<(f64, f64)>) {
        let (laid, _) = laid(document, 10);
        let laid = laid.expect("pages");
        let page = laid.pages.first().expect("a page");
        let tops = page.fragments.iter().map(|f| f.top.0).collect();
        let mut bands: Vec<(f64, f64)> = rects_of(page, color)
            .iter()
            .filter(|r| r.2 > 100.0)
            .map(|r| (r.1, r.3))
            .collect();
        bands.sort_by(|a, b| a.0.total_cmp(&b.0));
        (tops, bands)
    }

    fn all_close(got: &[f64], want: &[f64]) -> bool {
        got.len() == want.len() && got.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-9)
    }

    /// The rectangles of the first page of a document of one paragraph of one exact line of
    /// 20 pt, shaded grey, with `borders`, in `color`, as (x, y, width, height).
    fn shaded_with(
        borders: crate::ir::ParagraphBorders,
        color: officewright_core::Color,
    ) -> Vec<(f64, f64, f64, f64)> {
        use crate::ir::{ColorValue, Shading};
        let grey = officewright_core::Color::rgb(200, 200, 200);
        let document = document(|style| {
            one_section(vec![lines(
                style,
                1,
                spacing(0.0, 0.0)
                    .with_borders(borders)
                    .with_shading(Some(Shading::default().with_fill(ColorValue::Rgb(grey)))),
            )])
        });
        let (laid, _) = laid(&document, 10);
        let laid = laid.expect("pages");
        rects_of(laid.pages.first().expect("a page"), color)
    }

    #[test]
    fn the_fill_reaches_side_borders_only_where_a_paragraph_has_both() {
        use crate::ir::{BorderStyle, ParagraphBorders};
        // Review of #673: Word's fill reaches the side borders of a paragraph with left and
        // right borders (`E-para-shading-borders-sides` case 01) and keeps its extent without
        // borders beside a left border alone (`E-para-shading-borders` case 03). Borders of
        // 0.5 pt 4 pt from the text in a column from 20 to 280 pt.
        let grey = officewright_core::Color::rgb(200, 200, 200);
        let border = red_border(BorderStyle::Single).with_space(Pt(4.0));
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        let left = shaded_with(ParagraphBorders::default().with_start(Some(border)), grey);
        assert_eq!(left.len(), 1, "{left:?}");
        assert!(
            close(left[0].0, 18.5) && close(left[0].0 + left[0].2, 281.5),
            "{left:?}"
        );
        let both = shaded_with(
            ParagraphBorders::default()
                .with_start(Some(border))
                .with_end(Some(border)),
            grey,
        );
        assert_eq!(both.len(), 1, "{both:?}");
        assert!(
            close(both[0].0, 18.5 - 3.96) && close(both[0].0 + both[0].2, 281.5 + 3.96),
            "{both:?}"
        );
    }

    #[test]
    fn the_fill_reaches_through_the_spaces_of_the_top_and_bottom_borders() {
        use crate::ir::{BorderStyle, ParagraphBorders};
        // Review of #673: with a top and a bottom border 4 pt from the text the fill runs from
        // just under the top border to the bottom one (`E-para-shading-borders-sides` case
        // 02): the line's top at 20 + 0.48 + 3.96, the fill 3.96 pt above it and below it.
        let grey = officewright_core::Color::rgb(200, 200, 200);
        let border = red_border(BorderStyle::Single).with_space(Pt(4.0));
        let fill = shaded_with(
            ParagraphBorders::default()
                .with_top(Some(border))
                .with_bottom(Some(border)),
            grey,
        );
        assert_eq!(fill.len(), 1, "{fill:?}");
        assert!((fill[0].1 - 20.48).abs() < 1e-9, "{fill:?}");
        assert!((fill[0].3 - (3.96 + 20.0 + 3.96)).abs() < 1e-9, "{fill:?}");
    }

    #[test]
    fn the_space_between_shaded_paragraphs_of_one_box_is_filled() {
        use crate::ir::{ColorValue, Indent, Shading};
        // Word's renders of `E-autospacing`, `E-autospacing-nohtml` and `E-paragraph-units`
        // (#823): the space between two shaded paragraphs takes the colour of the one whose
        // space it is, the upper one's where both ask for the same, and stays white where
        // their indents differ. Exact lines of 20 pt from the top margin at 20 pt; each
        // paragraph with its space before and after and its fill.
        let (dark, light) = (
            officewright_core::Color::rgb(191, 191, 191),
            officewright_core::Color::rgb(217, 217, 217),
        );
        type Shaded = (f64, f64, Option<officewright_core::Color>, f64);
        let bands = |paragraphs: &[Shaded]| {
            let document = document(|style| {
                let shaded = |&(before, after, fill, indent): &Shaded| {
                    let shading =
                        fill.map(|fill| Shading::default().with_fill(ColorValue::Rgb(fill)));
                    let props = spacing(before, after)
                        .with_indent(Indent::default().with_start(Pt(indent)))
                        .with_shading(shading);
                    lines(style, 1, props)
                };
                one_section(paragraphs.iter().map(shaded).collect())
            });
            [dark, light].map(|color| tops_and_bands(&document, color).1)
        };
        let (dark_fill, light_fill) = (Some(dark), Some(light));
        // The lower paragraph's space before, in its colour.
        let lower = bands(&[(0.0, 0.0, light_fill, 0.0), (14.0, 0.0, dark_fill, 0.0)]);
        assert_eq!(
            lower,
            [vec![(40.0, 14.0), (54.0, 20.0)], vec![(20.0, 20.0)]]
        );
        // The upper paragraph's space after.
        let upper = bands(&[(0.0, 14.0, light_fill, 0.0), (6.0, 0.0, dark_fill, 0.0)]);
        assert_eq!(
            upper,
            [vec![(54.0, 20.0)], vec![(20.0, 20.0), (40.0, 14.0)]]
        );
        // Both ask for the same: the upper one's.
        let same = bands(&[(0.0, 14.0, light_fill, 0.0), (14.0, 0.0, dark_fill, 0.0)]);
        assert_eq!(same, upper);
        // Other indents, and a paragraph without a fill above or below: white.
        let indented = bands(&[(0.0, 12.0, dark_fill, 0.0), (0.0, 0.0, dark_fill, 18.0)]);
        assert_eq!(indented[0], [(20.0, 20.0), (52.0, 20.0)]);
        let plain = bands(&[
            (0.0, 12.0, None, 0.0),
            (0.0, 12.0, dark_fill, 0.0),
            (0.0, 0.0, None, 0.0),
        ]);
        assert_eq!(plain[0], [(52.0, 20.0)]);
    }

    #[test]
    fn the_space_between_shaded_paragraphs_is_filled_in_every_story() {
        use crate::ir::{ColorValue, Note, NoteKind, NotePosition};
        // A hypothesis, as Word's renders show it in the body only (#823): in a table cell, a
        // note, a text box and a header the 14 pt after the upper paragraph take its colour, and
        // those before a third one with another indent stay white.
        let (dark, light) = (
            officewright_core::Color::rgb(191, 191, 191),
            officewright_core::Color::rgb(217, 217, 217),
        );
        let pair = |style: RunStyleId| {
            let shaded = |after: f64, indent: f64, fill| {
                let shading = crate::ir::Shading::default().with_fill(ColorValue::Rgb(fill));
                let props = spacing(0.0, after)
                    .with_indent(crate::ir::Indent::default().with_start(Pt(indent)))
                    .with_shading(Some(shading));
                lines(style, 1, props)
            };
            vec![
                shaded(14.0, 0.0, light),
                shaded(14.0, 0.0, dark),
                shaded(0.0, 6.0, dark),
            ]
        };
        let cell = document(|style| {
            let cell = Cell::default().with_blocks(pair(style));
            one_section(vec![
                table_with(vec![Row::default().with_cells([cell])], 0.0).into(),
            ])
        });
        let in_box = document(|style| {
            let inline = floating_box(text_box(pair(style)), (200.0, 120.0), (20.0, 20.0));
            one_section(vec![Paragraph::new(style).with_inlines([inline]).into()])
        });
        let header = document(|style| {
            let headers = HeaderFooterSet::default().with_primary(pair(style));
            vec![
                Section::new(close_frames())
                    .with_headers(headers)
                    .with_blocks([lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        let page = setup().with_size(PageSize::new(Pt(300.0), Pt(400.0)));
        let note = with_notes(
            page,
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, _| {
                let note = document.add_note(Note::new(NoteKind::Footnote, pair(style)));
                let reference = Inline::note_reference(note, false, style);
                let text = Paragraph::new(style).with_inlines([reference]);
                vec![text.into()]
            },
        );
        for (story, document) in [
            ("cell", cell),
            ("text box", in_box),
            ("header", header),
            ("note", note),
        ] {
            let (laid, _) = laid(&document, 10);
            let laid = laid.expect("pages");
            let bands = [dark, light].map(|color| {
                let rects = rects_of(&laid.pages[0], color);
                let mut bands: Vec<_> = rects.iter().map(|r| (r.1, r.3)).collect();
                bands.sort_by(|a, b| a.0.total_cmp(&b.0));
                bands
            });
            let [[(below, 20.0), (last, 20.0)], [(first, 20.0), (gap, 14.0)]] =
                [&bands[0][..], &bands[1][..]]
            else {
                panic!("{story}: {bands:?}");
            };
            // The fill of the space lies behind what the upper paragraph draws.
            let order = |of: &dyn Fn(&DisplayItem) -> bool| {
                laid.pages[0].items.iter().position(of).expect("an item")
            };
            let filled = |height: f64| {
                order(&|item| {
                    matches!(item, DisplayItem::Rect { height: h, color, .. }
                        if *color == light && (h.0 - height).abs() < 1e-9)
                })
            };
            assert!(filled(14.0) < filled(20.0), "{story}");
            assert!((first + 20.0 - gap).abs() < 1e-9, "{story}: {bands:?}");
            assert!((gap + 14.0 - below).abs() < 1e-9, "{story}: {bands:?}");
            assert!((below + 34.0 - last).abs() < 1e-9, "{story}: {bands:?}");
        }
    }

    #[test]
    fn the_fill_between_shaded_paragraphs_covers_no_bar_of_the_one_above() {
        use crate::ir::{ColorValue, Shading, TabKind, TabStop};
        // Word's render of `E-bar-tab` case 04 draws a bar unbroken through the space after,
        // and the space between shaded paragraphs of one box is filled (#823): the fill of
        // the space lies behind all that the paragraph above draws, its bar tab included,
        // whether it takes that paragraph's colour or, the space before being larger, the
        // lower one's.
        let fill = officewright_core::Color::rgb(217, 217, 217);
        for before in [0.0, 14.0] {
            let document = document(|style| {
                let paragraph = || {
                    let shading = Shading::default().with_fill(ColorValue::Rgb(fill));
                    let props = spacing(before, 12.0)
                        .with_tabs(vec![
                            TabStop::default()
                                .with_position(Pt(144.0))
                                .with_kind(TabKind::Bar),
                        ])
                        .with_shading(Some(shading));
                    lines(style, 1, props)
                };
                one_section(vec![paragraph(), paragraph(), paragraph()])
            });
            let (laid, _) = laid(&document, 10);
            let items = &laid.expect("pages").pages[0].items;
            let gap = if before > 12.0 { before } else { 12.0 };
            let at = |height: f64| {
                items
                    .iter()
                    .enumerate()
                    .filter_map(|(index, item)| match item {
                        DisplayItem::Rect {
                            at,
                            height: h,
                            color,
                            ..
                        } if *color == fill && (h.0 - height).abs() < 1e-9 => Some((index, at.y.0)),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            let (gaps, fills) = (at(gap), at(20.0));
            assert_eq!((gaps.len(), fills.len()), (2, 3), "{items:?}");
            // Each gap lies before the fill of the paragraph above it, which that
            // paragraph draws first.
            for (above, (index, top)) in fills.iter().zip(&gaps) {
                assert!(*index < above.0, "{items:?}");
                assert!((above.1 + 20.0 - top).abs() < 1e-9, "{items:?}");
            }
        }
    }

    #[test]
    fn a_note_that_goes_on_at_a_paragraph_fills_no_space_above_it() {
        use crate::ir::{ColorValue, Note, NoteKind, NotePosition, Shading};
        // Twelve shaded paragraphs of one line, 12 pt after each, in a note cut over pages:
        // on the page it goes on, the space above its first paragraph there is not laid
        // out, so nothing fills it; the spaces between those that follow are filled.
        let fill = officewright_core::Color::rgb(217, 217, 217);
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, _| {
                let paragraphs: Vec<Block> = (0..12)
                    .map(|_| {
                        let shading = Shading::default().with_fill(ColorValue::Rgb(fill));
                        lines(style, 1, spacing(0.0, 12.0).with_shading(Some(shading)))
                    })
                    .collect();
                let note = document.add_note(Note::new(NoteKind::Footnote, paragraphs));
                let reference = Inline::note_reference(note, false, style);
                vec![Paragraph::new(style).with_inlines([reference]).into()]
            },
        );
        let (laid, _) = laid(&document, 10);
        let pages = laid.expect("pages").pages;
        assert!(pages.len() > 1, "{}", pages.len());
        let mut rects = rects_of(&pages[1], fill);
        rects.sort_by(|a, b| a.1.total_cmp(&b.1));
        let heights: Vec<f64> = rects.iter().map(|rect| rect.3).collect();
        assert!(heights.len() > 2, "{rects:?}");
        assert_eq!((heights[0], heights[1]), (20.0, 12.0), "{rects:?}");
    }

    #[test]
    fn contextual_spacing_decides_whose_colour_the_space_between_shaded_paragraphs_takes() {
        use crate::ir::{ColorValue, Shading};
        // The space takes the lower paragraph's colour where its space before is the larger
        // of the two as laid out, which contextual spacing between paragraphs of one style
        // leaves out. A hypothesis, as no render has both.
        let (dark, light) = (
            officewright_core::Color::rgb(191, 191, 191),
            officewright_core::Color::rgb(217, 217, 217),
        );
        let bands = |upper: ParagraphProps, lower: ParagraphProps| {
            let document = document(|style| {
                let shaded = |props: &ParagraphProps, fill| {
                    let shading = Shading::default().with_fill(ColorValue::Rgb(fill));
                    lines(style, 1, props.clone().with_shading(Some(shading)))
                };
                one_section(vec![shaded(&upper, light), shaded(&lower, dark)])
            });
            [dark, light].map(|color| tops_and_bands(&document, color).1)
        };
        // The upper paragraph's 14 pt after are left out: the 6 pt are the lower one's.
        let upper_contextual = bands(
            spacing(0.0, 14.0).with_contextual_spacing(true),
            spacing(6.0, 0.0),
        );
        assert_eq!(
            upper_contextual,
            [vec![(40.0, 6.0), (46.0, 20.0)], vec![(20.0, 20.0)]]
        );
        // The lower paragraph's 14 pt before are left out: the 6 pt are the upper one's.
        let lower_contextual = bands(
            spacing(0.0, 6.0),
            spacing(14.0, 0.0).with_contextual_spacing(true),
        );
        assert_eq!(
            lower_contextual,
            [vec![(46.0, 20.0)], vec![(20.0, 20.0), (40.0, 6.0)]]
        );
    }

    #[test]
    fn shaded_paragraphs_draw_no_rectangle_of_no_room() {
        use crate::ir::{ColorValue, Indent, Shading};
        // Two shaded paragraphs with no space between them draw their two fills only, and
        // two whose indents leave them no width draw none.
        let fill = officewright_core::Color::rgb(217, 217, 217);
        for (indent, expected) in [(0.0, 2), (200.0, 0)] {
            let document = document(|style| {
                let paragraph = || {
                    let shading = Shading::default().with_fill(ColorValue::Rgb(fill));
                    let props = spacing(0.0, 0.0)
                        .with_indent(
                            Indent::default()
                                .with_start(Pt(indent))
                                .with_end(Pt(indent)),
                        )
                        .with_shading(Some(shading));
                    lines(style, 1, props)
                };
                one_section(vec![paragraph(), paragraph()])
            });
            let (laid, _) = laid(&document, 10);
            let rects = rects_of(&laid.expect("pages").pages[0], fill);
            assert_eq!(rects.len(), expected, "{rects:?}");
        }
    }

    #[test]
    fn a_double_side_border_draws_both_its_lines_outside_the_box() {
        use crate::ir::{BorderStyle, ParagraphBorders};
        // Review of #673: a double border of 0.5 pt 1 pt from the text on both sides takes
        // three widths and its space outside the box: at the start its lines from
        // 20 - 1.5 - 0.96 - 1.44 = 16.10 pt and 0.96 pt further in, the inner one ending at
        // 17.54, its space short of the box; at the end from 280 + 1.5 + 0.96 = 282.46 pt and
        // 0.96 pt further out.
        let red = officewright_core::Color::rgb(255, 0, 0);
        let border = red_border(BorderStyle::Double);
        let rects = shaded_with(
            ParagraphBorders::default()
                .with_start(Some(border))
                .with_end(Some(border)),
            red,
        );
        let mut xs: Vec<f64> = rects.iter().map(|r| r.0).collect();
        xs.sort_by(f64::total_cmp);
        assert_eq!(xs.len(), 4, "{rects:?}");
        for (x, want) in xs.iter().zip([16.1, 17.06, 282.46, 283.42]) {
            assert!((x - want).abs() < 1e-9, "{xs:?}");
        }
        assert!(rects.iter().all(|r| (r.2 - 0.48).abs() < 1e-9), "{rects:?}");
    }

    #[test]
    fn the_border_between_paragraphs_of_one_box_is_drawn_and_takes_room_as_its_own() {
        use crate::ir::{BorderStyle, ParagraphBorders};
        // Review of #673: two paragraphs of one line, 6 pt apart, with red top and bottom
        // borders of 0.5 pt and a blue thick border of 1.5 pt between them, each 1 pt from the
        // text. The border between is drawn below the first, 1.44 pt high, and keeps its own
        // room, 1.44 + 0.96 pt; the top and bottom borders are red and 0.48 pt high.
        let (red, blue) = (
            officewright_core::Color::rgb(255, 0, 0),
            officewright_core::Color::rgb(0, 0, 255),
        );
        let between = red_border(BorderStyle::Thick)
            .with_width(Pt(1.5))
            .with_color(crate::ir::ColorValue::Rgb(blue));
        let borders = ParagraphBorders::default()
            .with_top(Some(red_border(BorderStyle::Single)))
            .with_bottom(Some(red_border(BorderStyle::Single)))
            .with_between(Some(between));
        let document = document(|style| {
            one_section(vec![
                lines(style, 1, spacing(0.0, 6.0).with_borders(borders)),
                lines(style, 1, spacing(0.0, 0.0).with_borders(borders)),
            ])
        });
        let (tops, reds) = tops_and_bands(&document, red);
        let second = 21.44 + 20.0 + 2.40 + 6.0;
        assert!(all_close(&tops, &[21.44, second]), "{tops:?}");
        let (_, blues) = tops_and_bands(&document, blue);
        assert_eq!(blues.len(), 1, "{blues:?}");
        assert!(
            all_close(&[blues[0].0, blues[0].1], &[42.40, 1.44]),
            "{blues:?}"
        );
        let reds: Vec<f64> = reds.iter().map(|band| band.0).collect();
        assert!(all_close(&reds, &[20.0, second + 20.0 + 0.96]), "{reds:?}");
    }

    #[test]
    fn paragraphs_of_one_box_without_a_border_between_keep_no_room_between() {
        use crate::ir::{BorderStyle, ParagraphBorders};
        // Review of #673: the same two paragraphs with a top and a bottom border and none
        // between: one box, its top border above the first and its bottom border below the
        // second, and nothing between them but the 6 pt of spacing.
        let red = officewright_core::Color::rgb(255, 0, 0);
        let borders = ParagraphBorders::default()
            .with_top(Some(red_border(BorderStyle::Single)))
            .with_bottom(Some(red_border(BorderStyle::Single)));
        let document = document(|style| {
            one_section(vec![
                lines(style, 1, spacing(0.0, 6.0).with_borders(borders)),
                lines(style, 1, spacing(0.0, 0.0).with_borders(borders)),
            ])
        });
        let (tops, bands) = tops_and_bands(&document, red);
        let second = 21.44 + 20.0 + 6.0;
        assert!(all_close(&tops, &[21.44, second]), "{tops:?}");
        let ys: Vec<f64> = bands.iter().map(|band| band.0).collect();
        assert!(all_close(&ys, &[20.0, second + 20.0 + 0.96]), "{ys:?}");
    }

    #[test]
    fn paragraphs_with_the_same_borders_and_other_indents_have_a_box_each() {
        use crate::ir::{BorderStyle, Indent, ParagraphBorders};
        // Review of #673: the same two paragraphs, the second indented 10 pt: two boxes, each
        // with its top and its bottom border and their room.
        let red = officewright_core::Color::rgb(255, 0, 0);
        let borders = ParagraphBorders::default()
            .with_top(Some(red_border(BorderStyle::Single)))
            .with_bottom(Some(red_border(BorderStyle::Single)));
        let document = document(|style| {
            one_section(vec![
                lines(style, 1, spacing(0.0, 6.0).with_borders(borders)),
                lines(
                    style,
                    1,
                    spacing(0.0, 0.0)
                        .with_borders(borders)
                        .with_indent(Indent::default().with_start(Pt(10.0))),
                ),
            ])
        });
        let (tops, bands) = tops_and_bands(&document, red);
        let second = 21.44 + 20.0 + 1.44 + 6.0 + 1.44;
        assert!(all_close(&tops, &[21.44, second]), "{tops:?}");
        let ys: Vec<f64> = bands.iter().map(|band| band.0).collect();
        assert!(
            all_close(&ys, &[20.0, 42.40, second - 1.44, second + 20.0 + 0.96]),
            "{ys:?}"
        );
    }

    #[test]
    fn a_floating_object_of_a_bordered_paragraph_is_drawn_where_the_text_goes_around_it() {
        use crate::ir::{
            AnchoredObject, BorderStyle, HorizontalAnchor, HorizontalPlacement,
            HorizontalReference, ImageData, ImageFormat, Inline, ObjectContent, ParagraphBorders,
            Picture, Size, VerticalAnchor, VerticalPlacement, VerticalReference, Wrap,
        };
        // Review of #673: a picture 50 by 40 pt, square wrapped, at the top of a paragraph
        // whose top border is 31 pt from its text: drawn from the paragraph's top, 20 pt, to
        // 60 pt; the first line, below the border's room at 52.4 pt, goes beside it, and the
        // second, from 63.9 pt, at the column's start. The paragraph's top is above the
        // border's room in laying out the lines as in drawing the picture.
        let border = red_border(BorderStyle::Single).with_space(Pt(31.0));
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let float = Inline::anchored(
            AnchoredObject::new(
                ObjectContent::Picture(Picture::new(image)),
                Size::new(Pt(50.0), Pt(40.0)),
                HorizontalAnchor::default()
                    .with_relative_to(HorizontalReference::Margin)
                    .with_placement(HorizontalPlacement::Offset(Pt(0.0))),
                VerticalAnchor::default()
                    .with_relative_to(VerticalReference::Paragraph)
                    .with_placement(VerticalPlacement::Offset(Pt(0.0))),
            )
            .with_wrap(Wrap::Square),
        );
        let paragraph = Paragraph::new(style)
            .with_props(
                spacing(0.0, 0.0).with_borders(ParagraphBorders::default().with_top(Some(border))),
            )
            .with_inlines([float, Inline::text("A ".repeat(80), style)]);
        document.add_section(Section::new(setup()).with_blocks([Block::from(paragraph)]));
        let (laid, _) = laid(&document, 10);
        let laid = laid.expect("pages");
        let page = laid.pages.first().expect("a page");
        let drawn = page
            .items
            .iter()
            .find_map(|item| match item {
                DisplayItem::Image(image) => Some(image.at.y.0),
                _ => None,
            })
            .expect("the picture");
        assert!((drawn - 20.0).abs() < 1e-9, "{drawn}");
        // Where each line starts: the start of its first run, by its baseline.
        let mut starts: Vec<(f64, f64)> = Vec::new();
        for item in &page.items {
            if let DisplayItem::Glyphs(run) = item {
                let (x, y) = (run.origin.x.0, run.origin.y.0);
                match starts
                    .iter_mut()
                    .find(|(_, baseline)| (baseline - y).abs() < 1e-6)
                {
                    Some(start) => start.0 = start.0.min(x),
                    None => starts.push((x, y)),
                }
            }
        }
        starts.sort_by(|a, b| a.1.total_cmp(&b.1));
        assert!(starts.len() >= 3, "{starts:?}");
        assert!(starts[0].0 >= 70.0 - 1e-9, "{starts:?}");
        assert!((starts[1].0 - 20.0).abs() < 1e-9, "{starts:?}");
    }

    #[test]
    fn a_double_border_takes_three_widths_and_draws_two_lines() {
        use crate::ir::{BorderStyle, ParagraphBorders};
        // Review of #673: a double top border of 0.5 pt, 1 pt from the text: two rectangles
        // 0.48 pt high, 0.48 pt apart, and the first line 0.48 * 3 + 0.96 pt below the top.
        let red = officewright_core::Color::rgb(255, 0, 0);
        let borders = ParagraphBorders::default().with_top(Some(red_border(BorderStyle::Double)));
        let document = document(|style| {
            one_section(vec![lines(
                style,
                1,
                spacing(0.0, 0.0).with_borders(borders),
            )])
        });
        let (laid, _) = laid(&document, 10);
        let laid = laid.expect("pages");
        let page = laid.pages.first().expect("a page");
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        let rects = rects_of(page, red);
        let ys: Vec<(f64, f64)> = rects.iter().map(|r| (r.1, r.3)).collect();
        assert_eq!(ys.len(), 2, "{rects:?}");
        assert!(close(ys[0].0, 20.0) && close(ys[1].0, 20.96), "{ys:?}");
        assert!(ys.iter().all(|(_, height)| close(*height, 0.48)), "{ys:?}");
        let top = page.fragments.first().expect("a fragment").top.0;
        assert!(close(top, 22.4), "{top}");
    }

    #[test]
    fn a_box_cut_over_pages_has_its_top_border_on_the_first_and_its_bottom_on_the_last() {
        use crate::ir::{BorderStyle, ParagraphBorders};
        // Review of #673: a paragraph of 12 lines of 20 pt with a top and a bottom border, on
        // pages whose body holds 8 lines: the top border and its room on the first page,
        // which then holds 7 lines; the bottom border below the last line on the second.
        let red = officewright_core::Color::rgb(255, 0, 0);
        let border = red_border(BorderStyle::Single);
        let borders = ParagraphBorders::default()
            .with_top(Some(border))
            .with_bottom(Some(border));
        let document = document(|style| {
            one_section(vec![lines(
                style,
                12,
                spacing(0.0, 0.0)
                    .with_widow_control(false)
                    .with_borders(borders),
            )])
        });
        let (laid, _) = laid(&document, 10);
        let laid = laid.expect("pages");
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        let [first, second] = &laid.pages[..] else {
            panic!("{} pages", laid.pages.len());
        };
        let on_first: Vec<f64> = rects_of(first, red).iter().map(|r| r.1).collect();
        let on_second: Vec<f64> = rects_of(second, red).iter().map(|r| r.1).collect();
        assert!(
            on_first.len() == 1 && close(on_first[0], 20.0),
            "{on_first:?}"
        );
        let fragment = first.fragments.first().expect("a fragment");
        assert_eq!(fragment.lines.len(), 7);
        let last = second.fragments.first().expect("a fragment");
        assert!(close(last.top.0, 20.0), "{}", last.top.0);
        let bottom = 20.0 + 5.0 * 20.0 + 0.96;
        assert!(
            on_second.len() == 1 && close(on_second[0], bottom),
            "{on_second:?}"
        );
    }

    #[test]
    fn a_border_of_another_style_is_drawn_as_a_line_and_reported() {
        use crate::ir::{BorderStyle, ParagraphBorders};
        // Review of #673: a dashed top border is stroked, 0.48 pt wide, and reported.
        let borders = ParagraphBorders::default().with_top(Some(red_border(BorderStyle::Dashed)));
        let document = document(|style| {
            one_section(vec![lines(
                style,
                1,
                spacing(0.0, 0.0).with_borders(borders),
            )])
        });
        let (laid, report) = laid(&document, 10);
        let laid = laid.expect("pages");
        let page = laid.pages.first().expect("a page");
        let widths: Vec<f64> = page
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Line(line) => Some(line.width.0),
                _ => None,
            })
            .collect();
        assert_eq!(widths, [0.48]);
        assert!(
            report
                .entries()
                .iter()
                .any(|entry| entry.message().contains("drawn as a plain line")),
            "{report:?}"
        );
    }

    #[test]
    fn paragraph_shading_is_behind_each_page_s_lines_from_the_outermost_indent() {
        use crate::ir::{Border, ColorValue, Indent, ParagraphBorders, Shading};
        let grey = officewright_core::Color::rgb(200, 200, 200);
        let document = document(|style| {
            let mut blocks: Vec<Block> =
                (0..6).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            let shaded = spacing(0.0, 0.0)
                .with_widow_control(false)
                .with_indent(
                    Indent::default()
                        .with_start(Pt(10.0))
                        .with_end(Pt(30.0))
                        .with_first_line(Pt(-15.0)),
                )
                .with_shading(Some(Shading::default().with_fill(ColorValue::Rgb(grey))))
                .with_borders(ParagraphBorders::default().with_top(Some(Border::default())));
            blocks.push(lines(style, 4, shaded));
            one_section(blocks)
        });
        let (laid, report) = laid(&document, 100);
        let laid = laid.expect("pages");
        let boxes: Vec<Vec<(Point, Pt, Pt)>> = laid
            .pages
            .iter()
            .map(|page| {
                page.items
                    .iter()
                    .filter_map(|item| match item {
                        DisplayItem::Rect {
                            at,
                            width,
                            height,
                            color,
                        } if *color == grey => Some((*at, *width, *height)),
                        _ => None,
                    })
                    .collect()
            })
            .collect();
        // Two lines on each page; from 5 pt into the margin side of the start indent
        // (10 - 15) to 30 pt before the end of the 260 pt column, and 1.5 pt further on
        // each side, as Word shades (E-para-shading).
        let left = Pt(20.0 - 5.0 - 1.5);
        let width = Pt(260.0 - 30.0 + 5.0 + 3.0);
        assert_eq!(
            boxes,
            [
                vec![(
                    Point {
                        x: left,
                        y: Pt(140.0)
                    },
                    width,
                    Pt(40.0)
                )],
                vec![(
                    Point {
                        x: left,
                        y: Pt(20.0)
                    },
                    width,
                    Pt(40.0)
                )]
            ]
        );
        // Its top border, of no width and no space, takes no room and draws nothing, and is
        // not reported (#597).
        assert!(
            !report
                .entries()
                .iter()
                .any(|entry| entry.message().contains("borders")),
            "{report:?}"
        );
    }

    /// A header or footer of `count` lines of 20 pt.
    fn frame_of(style: RunStyleId, count: usize) -> Vec<Block> {
        vec![lines(style, count, spacing(0.0, 0.0))]
    }

    /// The setup of [`setup`] with a header and footer distance of 10 pt.
    fn close_frames() -> PageSetup {
        setup().with_margins(
            Margins::default()
                .with_top(Pt(20.0))
                .with_bottom(Pt(20.0))
                .with_left(Pt(20.0))
                .with_right(Pt(20.0))
                .with_header(Pt(10.0))
                .with_footer(Pt(10.0)),
        )
    }

    /// The texts the glyph runs of `page` stand for, top to bottom.
    fn texts(page: &Page) -> Vec<String> {
        page.items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Glyphs(run) => {
                    Some(run.clusters.iter().map(|c| c.text.as_str()).collect())
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn headers_push_the_body_down_and_footers_up_unless_the_margin_is_fixed() {
        let document = |top: f64| {
            document(|style| {
                let margins = close_frames().margins().with_top(Pt(top));
                vec![
                    Section::new(close_frames().with_margins(margins))
                        .with_headers(HeaderFooterSet::default().with_primary(frame_of(style, 3)))
                        .with_footers(HeaderFooterSet::default().with_primary(frame_of(style, 2)))
                        .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
                ]
            })
        };
        let (first, _) = laid(&document(20.0), 100);
        let page = &first.expect("pages").pages[0];
        // The header's 60 pt from 10 pt reach 70, past the top margin; the footer's 40 pt
        // end 10 pt above the page's bottom at 190, so it starts at 150.
        assert_eq!((page.body.top, page.body.bottom), (Pt(70.0), Pt(150.0)));
        assert_eq!(page.fragments[0].top, Pt(70.0));
        // A negative top margin is fixed: the body starts 20 pt down, under the header.
        let (fixed, _) = laid(&document(-20.0), 100);
        assert_eq!(fixed.expect("pages").pages[0].body.top, Pt(20.0));
    }

    /// The baselines of the glyph runs of `page`, top to bottom.
    fn run_baselines(page: &Page) -> Vec<Pt> {
        let mut baselines: Vec<Pt> = page
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Glyphs(run) => Some(run.origin.y),
                _ => None,
            })
            .collect();
        baselines.sort_by(|a, b| a.0.total_cmp(&b.0));
        baselines
    }

    #[test]
    fn a_header_and_footer_that_leave_the_body_no_room_are_drawn_down_to_a_share_of_the_page() {
        // Issue #496: 6 lines of 20 pt each from 10 pt of the edges of a page 200 pt high:
        // the header reaches 130 and the footer starts at 70. Word draws each down to 0.4
        // of the page's height in whole lines, 4 here, the footer's first 4 ending at its
        // distance (`E-header-no-room.docx`); the body stays under the whole header.
        let document = document(|style| {
            vec![
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary(frame_of(style, 6)))
                    .with_footers(HeaderFooterSet::default().with_primary(frame_of(style, 6)))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        let (laid, report) = laid(&document, 100);
        let page = &laid.expect("pages").pages[0];
        assert_eq!(page.body.top, Pt(130.0));
        assert_eq!(page.fragments[0].top, Pt(130.0));
        // The header's lines from 10 to 90, the footer's from 110 to 190, the body's line
        // from 130 among them.
        let baselines = run_baselines(page);
        let within = |top: f64, bottom: f64| {
            baselines
                .iter()
                .filter(|y| y.0 > top && y.0 < bottom)
                .count()
        };
        assert_eq!(baselines.len(), 9, "{baselines:?}");
        assert_eq!(within(10.0, 90.0), 4, "{baselines:?}");
        assert_eq!(within(90.0, 110.0), 0, "{baselines:?}");
        assert_eq!(within(110.0, 190.0), 5, "{baselines:?}");
        assert!(
            report.iter().any(|entry| entry.message()
                == "a header or footer that leaves the body of its page little room is \
                    drawn down to 0.4 of the page's height, as Word draws it"),
            "{:?}",
            report.entries()
        );
    }

    #[test]
    fn a_header_is_cut_only_where_it_leaves_the_body_little_room() {
        // From 10 pt, 7 lines of 20 pt end at 150 and leave the body 30 pt down to 180:
        // drawn whole. 8 end at 170 and leave 10 pt: cut to 4 lines, as Word cut a header
        // that left 7.9 pt (case 5 of `E-header-cut.docx`) but not one that left 204 pt.
        // In paragraphs of 3 lines, the cut keeps the first paragraph and a line of the
        // second; in paragraphs of 2, the first two.
        let drawn = |count: usize, each: usize| {
            let document = document(|style| {
                let header: Vec<Block> = (0..count / each)
                    .map(|_| lines(style, each, spacing(0.0, 0.0)))
                    .collect();
                vec![
                    Section::new(close_frames())
                        .with_headers(HeaderFooterSet::default().with_primary(header))
                        .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
                ]
            });
            let (laid, _) = laid(&document, 100);
            let page = &laid.expect("pages").pages[0];
            run_baselines(page).len() - 1
        };
        assert_eq!(drawn(7, 7), 7);
        assert_eq!(drawn(8, 8), 4);
        assert_eq!(drawn(9, 3), 4);
        assert_eq!(drawn(8, 2), 4);
    }

    /// Exact lines of `height`.
    fn exact(height: f64) -> ParagraphProps {
        ParagraphProps::default()
            .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(height))))
    }

    #[test]
    fn a_header_that_leaves_the_body_19_pt_is_cut_and_one_that_leaves_20_is_not() {
        // Issue #723: from 10 pt, 10 lines of exact 15.1 pt end at 161 and leave the body
        // 19 pt down to 180: cut to the 5 lines within 80 pt, as Word cut the headers that
        // left 19 pt (cases 05, 10, 15, 20, 25 and 30 of `E-header-cut-room.docx`). Lines of
        // exact 15.01 pt end at 160.1 and leave 19.9 pt: drawn whole, as Word drew a header
        // that left 19.9 pt (case 16 of `E-header-cut-threshold.docx`).
        let drawn = |height: f64| {
            runs_drawn(|style| {
                vec![
                    Section::new(close_frames())
                        .with_headers(HeaderFooterSet::default().with_primary(vec![lines(
                            style,
                            10,
                            exact(height),
                        )]))
                        .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
                ]
            }) - 1
        };
        assert_eq!(drawn(15.1), 5);
        assert_eq!(drawn(15.01), 10);
    }

    #[test]
    fn a_header_is_not_cut_where_the_margins_alone_leave_the_body_little_room() {
        // Issue #725: a header of 5 lines of 20 pt from 10 pt ends at 110 and is taller
        // than the 80 pt a cut keeps of the 200 pt page.
        let drawn = |top: f64, bottom: f64| {
            let setup = setup().with_margins(
                Margins::default()
                    .with_top(Pt(top))
                    .with_bottom(Pt(bottom))
                    .with_left(Pt(20.0))
                    .with_right(Pt(20.0))
                    .with_header(Pt(10.0))
                    .with_footer(Pt(10.0)),
            );
            runs_drawn(|style| {
                vec![
                    Section::new(setup)
                        .with_headers(HeaderFooterSet::default().with_primary(frame_of(style, 5)))
                        .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
                ]
            }) - 1
        };
        // Fixed margins put the body from 120 to 130, 10 pt below the header: drawn
        // whole, as Word drew a header of 30 lines above fixed margins that left the body
        // 6.9 pt (case 01 of `E-header-cut-margins.docx`).
        assert_eq!(drawn(-120.0, -70.0), 5);
        // Positive margins that leave the body as little, which it does not reach past,
        // do not cut it either (hypothesis).
        assert_eq!(drawn(120.0, 70.0), 5);
        // Past a top margin of 100 it leaves the body 15 pt, down to 125: cut to 4 lines.
        assert_eq!(drawn(100.0, 75.0), 4);
    }

    /// The number of glyph runs of the first page of `sections`.
    fn runs_drawn(sections: impl Fn(RunStyleId) -> Vec<Section>) -> usize {
        let (laid, _) = laid(&document(sections), 100);
        run_baselines(&laid.expect("pages").pages[0]).len()
    }

    #[test]
    fn a_cut_frame_is_drawn_in_whole_lines_down_to_0_4_of_the_page() {
        // Six lines of 18 pt in a header and a footer leave no room: 0.4 of the 200 pt
        // page is 80 pt, four lines of each, where 0.45 would take five.
        let frame = |style| vec![lines(style, 6, exact(18.0))];
        let drawn = runs_drawn(|style| {
            vec![
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary(frame(style)))
                    .with_footers(HeaderFooterSet::default().with_primary(frame(style)))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        assert_eq!(drawn, 4 + 4 + 1);
    }

    #[test]
    fn a_table_of_a_cut_frame_keeps_its_rows_within_the_cut() {
        // Headers of 160 pt from 10 pt leave the body 10 pt: each is drawn down to 80 pt.
        let header = |style: RunStyleId, blocks: Vec<Block>| {
            vec![
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary(blocks))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        };
        let table = |style, cell: usize| -> Block {
            table_with(vec![row_of(style, &[cell], false)], 0.0).into()
        };
        // Two lines, a table of one line from 40 to 60, a line to 80: all drawn; of the
        // four lines after, none.
        let within = runs_drawn(|style| {
            header(
                style,
                vec![
                    lines(style, 2, spacing(0.0, 0.0)),
                    table(style, 1),
                    lines(style, 1, spacing(0.0, 0.0)),
                    lines(style, 4, spacing(0.0, 0.0)),
                ],
            )
        });
        assert_eq!(within, 2 + 1 + 1 + 1);
        // Three lines, then a table of a row of two lines from 60 to 100, which crosses 80:
        // left out, with what follows it, as a row is not cut between its lines.
        let crossing = runs_drawn(|style| {
            header(
                style,
                vec![
                    lines(style, 3, spacing(0.0, 0.0)),
                    table(style, 2),
                    lines(style, 3, spacing(0.0, 0.0)),
                ],
            )
        });
        assert_eq!(crossing, 3 + 1);
        // Issue #724: two lines, then a table of three rows of a line, from 40 to 60, 60
        // to 80 and 80 to 100, then 4 lines: its first two rows are drawn, and nothing
        // after them, as Word drew 18 of 30 rows (`E-header-cut-table.docx`).
        let rows = runs_drawn(|style| {
            header(
                style,
                vec![
                    lines(style, 2, spacing(0.0, 0.0)),
                    table_with((0..3).map(|_| row_of(style, &[1], false)).collect(), 0.0).into(),
                    lines(style, 4, spacing(0.0, 0.0)),
                ],
            )
        });
        assert_eq!(rows, 2 + 2 + 1);
    }

    #[test]
    fn a_table_cut_in_a_frame_is_closed_by_the_border_below_its_last_row() {
        // Issue #724: a header and a footer each of a table of 4 rows of a line and 6 pt
        // borders, 26 pt a row with the border above, 110 pt in all, leave no room. Of each,
        // two rows and the border below them, 58 pt, are within 80 pt, where three would
        // be only without that border: the header's from 10, its borders at 13, 39 and 65,
        // the footer's ending with that border at its distance, at 190, from 132.
        let document = document(|style| {
            let table = || -> Vec<Block> {
                vec![table_with((0..4).map(|_| row_of(style, &[1], false)).collect(), 6.0).into()]
            };
            vec![
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary(table()))
                    .with_footers(HeaderFooterSet::default().with_primary(table()))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        let (laid, _) = laid(&document, 100);
        let page = &laid.expect("pages").pages[0];
        let mut horizontal: Vec<f64> = page
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Line(line) if line.from.y == line.to.y => Some(line.from.y.0),
                _ => None,
            })
            .collect();
        horizontal.sort_by(f64::total_cmp);
        assert_eq!(horizontal, [13.0, 39.0, 65.0, 135.0, 161.0, 187.0]);
        // Two rows of each, and the body's line.
        assert_eq!(run_baselines(page).len(), 2 + 2 + 1);
    }

    #[test]
    fn a_cut_footer_ends_at_its_distance_where_it_is_cut_between_paragraphs() {
        // One-line paragraphs of 20 pt with 30 pt after each: from its top, the footer's
        // second ends at 70 pt and its third would start at 100, past 80. Its first two
        // are drawn, the second ending at the footer's distance at 190.
        let document = document(|style| {
            let footer: Vec<Block> = (0..4)
                .map(|_| lines(style, 1, spacing(0.0, 30.0)))
                .collect();
            vec![
                Section::new(close_frames())
                    .with_footers(HeaderFooterSet::default().with_primary(footer))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        let (laid, _) = laid(&document, 100);
        let baselines = run_baselines(&laid.expect("pages").pages[0]);
        // The body's line from 20, the footer's from 120 to 140 and from 170 to 190.
        assert_eq!(baselines.len(), 3, "{baselines:?}");
        assert!(
            baselines[1].0 > 120.0 && baselines[1].0 < 140.0,
            "{baselines:?}"
        );
        assert!(
            baselines[2].0 > 170.0 && baselines[2].0 < 190.0,
            "{baselines:?}"
        );
    }

    #[test]
    fn a_cut_frame_keeps_its_first_line_however_tall() {
        // A header and a footer of a line of 100 pt and a line of 20 pt each leave no
        // room, and their first lines pass 80 pt alone: those are still drawn, and
        // nothing after them.
        let frame = |style| {
            vec![
                lines(style, 1, exact(100.0)),
                lines(style, 1, spacing(0.0, 0.0)),
            ]
        };
        let drawn = runs_drawn(|style| {
            vec![
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary(frame(style)))
                    .with_footers(HeaderFooterSet::default().with_primary(frame(style)))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        assert_eq!(drawn, 3);
    }

    #[test]
    fn a_cut_frame_keeps_the_first_row_of_its_first_table_however_tall() {
        // A header of a table of a row of one cell of 5 lines, from 0 to 100 past 80, and
        // a row of a line, then 4 lines, leaves the body no room: the first row is kept
        // whole, nothing after it, as Word kept a row of exact 400 pt alone (case 02 of
        // `E-header-cut-first-line.docx`, #724).
        let drawn = runs_drawn(|style| {
            vec![
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary(vec![
                        table_with(
                            vec![row_of(style, &[5], false), row_of(style, &[1], false)],
                            0.0,
                        )
                        .into(),
                        lines(style, 4, spacing(0.0, 0.0)),
                    ]))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        assert_eq!(drawn, 5 + 1);
    }

    #[test]
    fn a_cut_frame_keeps_only_the_first_line_of_its_first_paragraph_past_the_limit() {
        // A first paragraph of two lines of 70 pt, then 4 lines: its first line passes
        // nothing yet and is kept; its second ends at 140, past 80, and is not.
        let drawn = runs_drawn(|style| {
            vec![
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary(vec![
                        lines(style, 2, exact(70.0)),
                        lines(style, 4, spacing(0.0, 0.0)),
                    ]))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        assert_eq!(drawn, 1 + 1);
    }

    #[test]
    fn a_cut_footer_ends_at_its_distance_where_it_is_cut_after_a_table() {
        // A footer of 2 lines, a table of one cell of 2 lines from 40 to 80, and 5 lines:
        // the cut falls after the table, at 80, so the footer is drawn from 110 to 190.
        let document = document(|style| {
            vec![
                Section::new(close_frames())
                    .with_footers(HeaderFooterSet::default().with_primary(vec![
                        lines(style, 2, spacing(0.0, 0.0)),
                        table_with(vec![row_of(style, &[2], false)], 0.0).into(),
                        lines(style, 5, spacing(0.0, 0.0)),
                    ]))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        let (laid, _) = laid(&document, 100);
        let baselines = run_baselines(&laid.expect("pages").pages[0]);
        // The body's line from 20, then the footer's four.
        assert_eq!(baselines.len(), 5, "{baselines:?}");
        assert!(
            baselines[1..].iter().all(|y| y.0 > 110.0 && y.0 < 190.0),
            "{baselines:?}"
        );
    }

    #[test]
    fn a_frame_is_cut_once_for_all_the_pages_it_is_drawn_on() {
        // A header of 50,000 lines of 0.0001 pt, all within the cut, on each of 2,000
        // pages whose margins leave the body 10 pt: where it is cut is worked out once
        // with its layout, not on every page, which cost lines times pages.
        let setup = PageSetup::new(PageSize::new(Pt(300.0), Pt(200.0))).with_margins(
            Margins::default()
                .with_top(Pt(95.0))
                .with_bottom(Pt(95.0))
                .with_left(Pt(20.0))
                .with_right(Pt(20.0))
                .with_header(Pt(10.0)),
        );
        let document = document(|style| {
            vec![
                Section::new(setup)
                    .with_headers(HeaderFooterSet::default().with_primary(vec![lines(
                        style,
                        50_000,
                        exact(0.0001),
                    )]))
                    .with_blocks(
                        (0..2_000)
                            .map(|_| lines(style, 1, spacing(0.0, 0.0)))
                            .collect::<Vec<Block>>(),
                    ),
            ]
        });
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let bounds = (MAX_FRAME_DRAWN, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN);
        let laid = paginate_with(&document, &mut fonts, &mut shaper, 3_000, bounds, Vec::new)
            .expect("pages");
        assert_eq!(laid.sink.len(), 2_000);
        // The header and the empty footer, laid out once each.
        assert_eq!(laid.frames_laid, 2);
        assert_eq!(laid.frames_cut, laid.frames_laid);
    }

    #[test]
    fn a_header_s_height_takes_the_space_around_its_paragraphs() {
        // A header line of 20 pt, 3 pt above it and 5 pt below, from 10 pt: the body
        // starts at 38 (hypothesis, `E-header-space-after.docx`).
        let document = document(|style| {
            vec![
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary(vec![lines(
                        style,
                        1,
                        spacing(3.0, 5.0),
                    )]))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        let (laid, _) = laid(&document, 100);
        assert_eq!(laid.expect("pages").pages[0].body.top, Pt(38.0));
    }

    #[test]
    fn pages_take_the_first_even_or_primary_header_and_blank_pages_none() {
        // Headers of 1, 2 and 3 lines of 20 pt at 10 pt put the body at 30, 50 and 70.
        let tops = |title_page: bool, even_and_odd: bool| {
            let mut document = Document::new(
                crate::ir::DocumentSettings::default().with_even_and_odd_headers(even_and_odd),
            );
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0)),
            );
            let headers = HeaderFooterSet::default()
                .with_first(frame_of(style, 1))
                .with_even(frame_of(style, 2))
                .with_primary(frame_of(style, 3));
            let blocks: Vec<Block> = (0..3)
                .map(|_| lines(style, 1, spacing(0.0, 0.0).with_page_break_before(true)))
                .collect();
            document.add_section(
                Section::new(close_frames())
                    .with_title_page(title_page)
                    .with_headers(headers.clone())
                    .with_blocks(blocks),
            );
            // An odd-page section after page 3: page 4 is blank, and page 5 is the first
            // of the section.
            document.add_section(
                Section::new(close_frames())
                    .with_start(SectionStart::OddPage)
                    .with_title_page(title_page)
                    .with_headers(headers)
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            );
            let (laid, _) = laid(&document, 100);
            laid.expect("pages")
                .pages
                .iter()
                .map(|page| (page.body.top.0, page.blank))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            tops(false, false),
            [
                (70.0, false),
                (70.0, false),
                (70.0, false),
                (20.0, true),
                (70.0, false)
            ]
        );
        assert_eq!(
            tops(true, true),
            [
                (30.0, false),
                (50.0, false),
                (70.0, false),
                (20.0, true),
                (30.0, false)
            ]
        );
    }

    #[test]
    fn page_fields_show_the_page_the_pages_and_the_section_s_pages() {
        use crate::ir::{Field, FieldKind, NumberFormat, PageNumbering};
        let field = |kind, style, format: Option<NumberFormat>| {
            Inline::Field(Field::new(kind, style).with_format(format))
        };
        let document = document(|style| {
            let footer = |format| {
                vec![
                    Paragraph::new(style)
                        .with_props(spacing(0.0, 0.0))
                        .with_inlines([
                            field(FieldKind::Page, style, format),
                            Inline::text(" ", style),
                            field(FieldKind::NumPages, style, None),
                            Inline::text(" ", style),
                            field(FieldKind::SectionPages, style, None),
                        ])
                        .into(),
                ]
            };
            let pages = |count: usize| -> Vec<Block> {
                (0..count)
                    .map(|_| lines(style, 1, spacing(0.0, 0.0).with_page_break_before(true)))
                    .collect()
            };
            vec![
                Section::new(close_frames())
                    .with_footers(HeaderFooterSet::default().with_primary(footer(None)))
                    .with_page_numbering(
                        PageNumbering::default().with_format(NumberFormat::UpperRoman),
                    )
                    .with_blocks(pages(2)),
                Section::new(close_frames())
                    .with_footers(
                        HeaderFooterSet::default()
                            .with_primary(footer(Some(NumberFormat::LowerLetter))),
                    )
                    .with_blocks(pages(3)),
            ]
        });
        let (laid, _) = laid(&document, 100);
        let laid = laid.expect("pages");
        let footers: Vec<String> = laid
            .pages
            .iter()
            .map(|page| texts(page).first().cloned().unwrap_or_default())
            .collect();
        // Section 1 numbers its pages in capital Roman numerals; section 2 continues the
        // numbers, and its field writes them as letters.
        assert_eq!(footers, ["I 5 2", "II 5 2", "c 5 3", "d 5 3", "e 5 3"]);
    }

    #[test]
    fn a_continuous_section_s_first_page_is_the_one_it_starts_on() {
        use crate::ir::{Field, FieldKind};
        // E-section-continuous-title.docx: a continuous section with a title page starts
        // on page 1, below the section before, and goes on to pages 2 and 3. Page 1 keeps
        // the header and footer of the section before; Word gives page 2 the section's
        // default ones, not its title page's, and counts page 1 in its SECTIONPAGES too.
        let document = document(|style| {
            let text = |text: &str| text_paragraph(style, text, spacing(0.0, 0.0));
            let counted = |text: &str| -> Vec<Block> {
                vec![
                    Paragraph::new(style)
                        .with_props(spacing(0.0, 0.0))
                        .with_inlines([
                            Inline::text(text, style),
                            Inline::Field(Field::new(FieldKind::SectionPages, style)),
                        ])
                        .into(),
                ]
            };
            let next_page = || lines(style, 1, spacing(0.0, 0.0).with_page_break_before(true));
            vec![
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary(vec![text("HA")]))
                    .with_footers(HeaderFooterSet::default().with_primary(counted("FA ")))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
                Section::new(close_frames())
                    .with_start(SectionStart::Continuous)
                    .with_title_page(true)
                    .with_headers(
                        HeaderFooterSet::default()
                            .with_first(vec![text("HF")])
                            .with_primary(vec![text("HB")]),
                    )
                    .with_footers(
                        HeaderFooterSet::default()
                            .with_first(counted("FF "))
                            .with_primary(counted("FB ")),
                    )
                    .with_blocks(vec![
                        lines(style, 1, spacing(0.0, 0.0)),
                        next_page(),
                        next_page(),
                    ]),
            ]
        });
        let (laid, _) = laid(&document, 100);
        let frames: Vec<Vec<String>> = laid
            .expect("pages")
            .pages
            .iter()
            .map(|page| texts(page).into_iter().take(2).collect())
            .collect();
        assert_eq!(
            frames,
            [["HA", "FA 1"], ["HB", "FB 3"], ["HB", "FB 3"]].map(|frames| frames.map(String::from))
        );
    }

    #[test]
    fn labels_and_notes_report_each_way_their_numbers_depart_from_the_format() {
        use crate::numbers::Departures;
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut counters = Counters::default();
        counters.unsupported_format = Some(Location::default());
        counters.unrepresentable = Some(Location::default());
        counters.other_language = Some(Location::default());
        report_list_formats(&counters, &mut fonts);
        let mut notes = NoteNumbers::default();
        notes.departures = Departures {
            unsupported: true,
            unrepresentable: true,
            language: true,
        };
        report_note_numbers(&notes, &mut fonts);
        assert_eq!(
            messages(&fonts.into_report()),
            [
                "list numbers in a format the layout does not write are written in decimal",
                "list numbers that their format cannot represent are written in decimal",
                "list numbers in words and ordinals in languages other than English and German \
                 are written in English",
                "note numbers in a format the layout does not write are written as decimal",
                "note numbers that their format cannot represent are written as decimal",
                "note numbers in words and ordinals in languages other than English and German \
                 are written in English",
            ]
        );
        // Nothing departs: nothing is reported.
        let mut fonts = Fonts::new(&book);
        report_list_formats(&Counters::default(), &mut fonts);
        report_note_numbers(&NoteNumbers::default(), &mut fonts);
        assert!(messages(&fonts.into_report()).is_empty());
        // Each way a note's number departs gives its own message, and only that.
        let none = Departures::default();
        let each = [
            (
                Departures {
                    unsupported: true,
                    ..none
                },
                "note numbers in a format the layout does not write are written as decimal",
            ),
            (
                Departures {
                    unrepresentable: true,
                    ..none
                },
                "note numbers that their format cannot represent are written as decimal",
            ),
            (
                Departures {
                    language: true,
                    ..none
                },
                "note numbers in words and ordinals in languages other than English and German \
                 are written in English",
            ),
        ];
        for (departures, message) in each {
            let mut fonts = Fonts::new(&book);
            let mut notes = NoteNumbers::default();
            notes.departures = departures;
            report_note_numbers(&notes, &mut fonts);
            assert_eq!(messages(&fonts.into_report()), [message]);
        }
    }

    #[test]
    fn note_numbers_and_fields_in_a_format_the_layout_does_not_write_are_reported_apart() {
        use crate::ir::{Field, FieldKind, NoteKind, NoteProps, NumberFormat};
        const NOTES: &str =
            "note numbers in a format the layout does not write are written as decimal";
        const FIELDS: &str = "numbers in a format the layout does not write are written as decimal";
        // A paragraph with a footnote's reference, a PAGE field, or both, in a section that
        // numbers its footnotes, and a field that writes the page number, in Hebrew letters
        // (`hebrew1`), which the layout writes in decimal (#556).
        let report = |note: bool, field: bool| {
            let mut document = Document::default();
            let style = document
                .add_run_style(RunStyle::default().with_fonts(RunFonts::new("Officewright Test")));
            let hebrew = || NumberFormat::Other("hebrew1".into());
            let mut inlines = vec![Inline::text("A", style)];
            if note {
                let note = document.add_note(crate::ir::Note::new(NoteKind::Footnote, []));
                inlines.push(Inline::note_reference(note, false, style));
            }
            if field {
                inlines.push(Inline::Field(
                    Field::new(FieldKind::Page, style).with_format(Some(hebrew())),
                ));
            }
            let paragraph = Paragraph::new(style).with_inlines(inlines);
            document.add_section(
                Section::new(setup())
                    .with_footnotes(NoteProps::footnotes().with_format(hebrew()))
                    .with_blocks([paragraph.into()]),
            );
            let (_, report) = laid(&document, 10);
            let mut decimal = messages(&report);
            decimal.retain(|message| message.contains("decimal"));
            decimal
        };
        // Each gets its own entry, which names notes for the notes.
        assert_eq!(report(true, true), [NOTES, FIELDS]);
        assert_eq!(report(true, false), [NOTES]);
        assert_eq!(report(false, true), [FIELDS]);
        assert!(report(false, false).is_empty());
    }

    #[test]
    fn page_fields_write_their_value_in_the_case_their_switch_gives() {
        use crate::ir::{Field, FieldCase, FieldKind, Language, NumberFormat, PageNumbering};
        // #700: Word writes "Twenty-Seven" for `PAGE \* CardText \* Caps` and
        // "TWENTY-SEVENTH" for `PAGE \* OrdText \* Upper`
        // (word-rules/E-number-formats-limits.docx, page 16).
        let mut document = Document::default();
        let english = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0))
                .with_language(Language::default().with_latin(Some("en-US".into()))),
        );
        let field = |kind, format, case| -> Block {
            let field = Field::new(kind, english);
            Paragraph::new(english)
                .with_props(spacing(0.0, 0.0))
                .with_inlines([Inline::Field(field.with_format(format).with_case(case))])
                .into()
        };
        let paragraph = |format, case| field(FieldKind::Page, Some(format), case);
        document.add_section(
            Section::new(setup())
                .with_page_numbering(PageNumbering::default().with_start(Some(27)))
                .with_blocks(vec![
                    paragraph(NumberFormat::CardinalText, FieldCase::Caps),
                    paragraph(NumberFormat::OrdinalText, FieldCase::Upper),
                    paragraph(NumberFormat::CardinalText, FieldCase::FirstCap),
                    paragraph(NumberFormat::UpperLetter, FieldCase::Lower),
                    paragraph(NumberFormat::OrdinalText, FieldCase::AsWritten),
                ]),
        );
        // Word's error text for a number the format cannot represent keeps its own case.
        document.add_section(
            Section::new(setup())
                .with_page_numbering(PageNumbering::default().with_start(Some(781)))
                .with_blocks(vec![paragraph(NumberFormat::UpperLetter, FieldCase::Lower)]),
        );
        // The other counts, and a page number in the section's own format.
        let words = Some(NumberFormat::CardinalText);
        document.add_section(
            Section::new(setup())
                .with_page_numbering(
                    PageNumbering::default()
                        .with_start(Some(27))
                        .with_format(NumberFormat::CardinalText),
                )
                .with_blocks(vec![
                    field(FieldKind::NumPages, words.clone(), FieldCase::Upper),
                    field(FieldKind::SectionPages, words, FieldCase::Caps),
                    field(FieldKind::Page, None, FieldCase::Upper),
                ]),
        );
        let (result, _) = laid(&document, 100);
        let paginated = result.expect("pages");
        let text: Vec<String> = paginated
            .pages
            .iter()
            .map(|page| texts(page).concat())
            .collect();
        assert_eq!(
            text,
            [
                "Twenty-SevenTWENTY-SEVENTHTwenty-sevenaatwenty-seventh",
                "Error! Number cannot be represented in specified format.",
                "THREEOneTWENTY-SEVEN",
            ]
        );
    }

    #[test]
    fn page_fields_write_numbers_in_words_dashes_and_the_language_of_their_style() {
        use crate::ir::{Field, FieldKind, Language, NumberFormat, PageNumbering};
        // Each field a paragraph of its own: in English, German and French, and a number
        // too large for letters, as E-number-formats has them.
        let in_language = |tag: &str| {
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0))
                .with_language(Language::default().with_latin(Some(tag.into())))
        };
        let mut document = Document::default();
        let english = document.add_run_style(in_language("en-US"));
        let german = document.add_run_style(in_language("de-DE"));
        let french = document.add_run_style(in_language("fr-FR"));
        let paragraph = |style, kind, format| -> Block {
            Paragraph::new(style)
                .with_props(spacing(0.0, 0.0))
                .with_inlines([Inline::Field(
                    Field::new(kind, style).with_format(Some(format)),
                )])
                .into()
        };
        document.add_section(
            Section::new(setup())
                .with_page_numbering(PageNumbering::default().with_start(Some(27)))
                .with_blocks(vec![
                    paragraph(english, FieldKind::Page, NumberFormat::OrdinalText),
                    paragraph(german, FieldKind::Page, NumberFormat::CardinalText),
                    paragraph(german, FieldKind::Page, NumberFormat::Ordinal),
                    paragraph(english, FieldKind::Page, NumberFormat::NumberInDash),
                    paragraph(english, FieldKind::NumPages, NumberFormat::Hex),
                ]),
        );
        document.add_section(
            Section::new(setup())
                .with_page_numbering(PageNumbering::default().with_start(Some(781)))
                .with_blocks(vec![
                    paragraph(english, FieldKind::Page, NumberFormat::UpperLetter),
                    paragraph(french, FieldKind::Page, NumberFormat::CardinalText),
                ]),
        );
        let (result, report) = laid(&document, 100);
        let paginated = result.expect("pages");
        let pages: Vec<String> = paginated
            .pages
            .iter()
            .map(|page| texts(page).concat().replace(' ', ""))
            .collect();
        assert_eq!(
            pages,
            [
                "twenty-seventhSiebenundzwanzig27.-27-2",
                "Error!Numbercannotberepresentedinspecifiedformat.sevenhundredeighty-one",
            ]
        );
        // Word writes its error text in bold, which the test font draws by stroking; the
        // numbers keep the field's own formatting.
        let bold: Vec<(String, bool)> = paginated
            .pages
            .iter()
            .flat_map(|page| &page.items)
            .filter_map(|item| match item {
                DisplayItem::Glyphs(run) => Some((
                    run.clusters.iter().map(|c| c.text.as_str()).collect(),
                    run.synthetic_bold,
                )),
                _ => None,
            })
            .filter(|(text, _): &(String, bool)| !text.trim().is_empty())
            .map(|(text, bold)| (text.trim().to_owned(), bold))
            .collect();
        let runs: Vec<(&str, bool)> = bold.iter().map(|(t, b)| (t.as_str(), *b)).collect();
        assert_eq!(
            runs,
            [
                ("twenty-seventh", false),
                ("Siebenundzwanzig", false),
                ("27.", false),
                ("- 27 -", false),
                ("2", false),
                ("Error! Number cannot be represented in specified", true),
                ("format.", true),
                ("seven hundred eighty-one", false),
            ]
        );
        // The test font has no glyph for most of these characters, which is reported too.
        let languages: Vec<String> = messages(&report)
            .into_iter()
            .filter(|message| message.contains("language"))
            .collect();
        assert_eq!(
            languages,
            [
                "numbers in words and ordinals in languages other than English and German are \
              written in English"
            ]
        );
        // In a run of complex script, the error text is bold in its complex script slot.
        let mut document = Document::default();
        let complex = document.add_run_style(in_language("en-US").with_complex_script(true));
        document.add_section(
            Section::new(setup())
                .with_page_numbering(PageNumbering::default().with_start(Some(781)))
                .with_blocks(vec![paragraph(
                    complex,
                    FieldKind::Page,
                    NumberFormat::UpperLetter,
                )]),
        );
        let (result, _) = laid(&document, 100);
        let runs: Vec<bool> = result.expect("pages").pages[0]
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Glyphs(run) => Some(run.synthetic_bold),
                _ => None,
            })
            .collect();
        assert!(
            !runs.is_empty() && runs.iter().all(|&bold| bold),
            "{runs:?}"
        );
        // A format without words has no language to report.
        let mut document = Document::default();
        let french = document.add_run_style(in_language("fr-FR"));
        document.add_section(Section::new(setup()).with_blocks(vec![paragraph(
            french,
            FieldKind::Page,
            NumberFormat::Hex,
        )]));
        let (_, report) = laid(&document, 100);
        assert!(
            !messages(&report).iter().any(|m| m.contains("language")),
            "{report:?}"
        );
        // Hex past 65535 is Word's error text too (E-number-formats-limits, #707), which is
        // what Word writes, so the report says nothing of it.
        let mut document = Document::default();
        let english = document.add_run_style(in_language("en-US"));
        document.add_section(
            Section::new(setup())
                .with_page_numbering(PageNumbering::default().with_start(Some(65536)))
                .with_blocks(vec![paragraph(english, FieldKind::Page, NumberFormat::Hex)]),
        );
        let (result, report) = laid(&document, 100);
        let pages: Vec<String> = result
            .expect("pages")
            .pages
            .iter()
            .map(|page| texts(page).concat().replace(' ', ""))
            .collect();
        assert_eq!(pages, ["Error!Numbercannotberepresentedinspecifiedformat."]);
        assert!(
            !messages(&report).iter().any(|m| m.contains("represent")),
            "{report:?}"
        );
    }

    /// A paragraph of the fields `kinds`, in the test font.
    fn fields(style: RunStyleId, kinds: Vec<crate::ir::FieldKind>) -> Block {
        Paragraph::new(style)
            .with_props(spacing(0.0, 0.0))
            .with_inlines(
                kinds
                    .into_iter()
                    .map(|kind| Inline::Field(crate::ir::Field::new(kind, style))),
            )
            .into()
    }

    /// The messages of `report`.
    fn messages(report: &LayoutReport) -> Vec<String> {
        report
            .entries()
            .iter()
            .map(|entry| entry.message().to_owned())
            .collect()
    }

    #[test]
    fn headers_and_footers_are_drawn_where_their_distances_put_them() {
        // One exact 20 pt line each: the header's from 10 pt down, its baseline at 26;
        // the footer's ending 10 pt above the bottom of the 200 pt page, its baseline at
        // 186.
        let document = document(|style| {
            vec![
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary(frame_of(style, 1)))
                    .with_footers(HeaderFooterSet::default().with_primary(frame_of(style, 1)))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        let (laid, _) = laid(&document, 100);
        let page = &laid.expect("pages").pages[0];
        let baselines: Vec<f64> = page
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Glyphs(run) => Some(run.origin.y.0),
                _ => None,
            })
            .collect();
        assert_eq!(
            baselines.get(..2),
            Some(&[26.0, 186.0][..]),
            "{baselines:?}"
        );
    }

    #[test]
    fn a_negative_bottom_margin_is_fixed_whatever_the_footer() {
        let document = document(|style| {
            let margins = close_frames().margins().with_bottom(Pt(-20.0));
            vec![
                Section::new(close_frames().with_margins(margins))
                    .with_footers(HeaderFooterSet::default().with_primary(frame_of(style, 3)))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        let (laid, _) = laid(&document, 100);
        assert_eq!(laid.expect("pages").pages[0].body.bottom, Pt(180.0));
    }

    #[test]
    fn a_frame_s_paragraphs_have_the_space_between_them() {
        // 5 pt below the first and 8 above the second make 8: 20 + 8 + 20 from 10 pt.
        let document = document(|style| {
            let header = vec![
                lines(style, 1, spacing(0.0, 5.0)),
                lines(style, 1, spacing(8.0, 0.0)),
            ];
            vec![
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary(header))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        let (laid, _) = laid(&document, 100);
        assert_eq!(laid.expect("pages").pages[0].body.top, Pt(58.0));
    }

    #[test]
    fn a_page_field_in_the_body_shows_the_page_its_paragraph_lands_on() {
        use crate::ir::FieldKind;
        // Eight lines fill page 1: the paragraph of the field lands on page 2, laid out
        // for page 1 first.
        let document = document(|style| {
            let mut blocks: Vec<Block> =
                (0..8).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            blocks.push(fields(style, vec![FieldKind::Page]));
            one_section(blocks)
        });
        let (laid, report) = laid(&document, 100);
        let laid = laid.expect("pages");
        assert_eq!(texts(&laid.pages[1]), ["2"]);
        assert!(
            !messages(&report).iter().any(|m| m.contains("PAGE")),
            "{report:?}"
        );
    }

    #[test]
    fn page_counts_are_found_wherever_their_fields_are() {
        use crate::ir::FieldKind;
        // NUMPAGES only in a first-page header, only in the body, and only in a table:
        // each shows the pages: three, and four where the field's paragraph is on a page
        // before the three.
        let three = |style| -> Vec<Block> {
            (0..3)
                .map(|_| lines(style, 1, spacing(0.0, 0.0).with_page_break_before(true)))
                .collect()
        };
        let in_header = document(|style| {
            vec![
                Section::new(close_frames())
                    .with_title_page(true)
                    .with_headers(
                        HeaderFooterSet::default()
                            .with_first(vec![fields(style, vec![FieldKind::NumPages])]),
                    )
                    .with_blocks(three(style)),
            ]
        });
        let (header_laid, _) = laid(&in_header, 100);
        assert_eq!(
            texts(&header_laid.expect("pages").pages[0])
                .first()
                .map(String::as_str),
            Some("3")
        );
        let in_body = document(|style| {
            let mut blocks = vec![fields(style, vec![FieldKind::NumPages])];
            blocks.extend(three(style));
            one_section(blocks)
        });
        let (body_laid, _) = laid(&in_body, 100);
        assert_eq!(
            texts(&body_laid.expect("pages").pages[0])
                .first()
                .map(String::as_str),
            Some("4")
        );
        let in_table = document(|style| {
            let cell = Cell::default().with_blocks([fields(style, vec![FieldKind::NumPages])]);
            let mut blocks: Vec<Block> = vec![
                Table::default()
                    .with_rows(vec![Row::default().with_cells(vec![cell])])
                    .into(),
            ];
            blocks.extend(three(style));
            one_section(blocks)
        });
        let (table_laid, _) = laid(&in_table, 100);
        assert_eq!(
            texts(&table_laid.expect("pages").pages[0])
                .first()
                .map(String::as_str),
            Some("4")
        );
    }

    #[test]
    fn page_counts_that_keep_changing_are_reported() {
        use crate::ir::{FieldKind, NumberFormat};
        // A body 12 pt wide and 20 pt high: one line a page. "III" wraps, "IV" does not, so
        // the count goes 1, 3, 4, 3 and never settles.
        let document = document(|style| {
            let narrow = PageSetup::new(PageSize::new(Pt(52.0), Pt(60.0))).with_margins(
                Margins::default()
                    .with_top(Pt(20.0))
                    .with_bottom(Pt(20.0))
                    .with_left(Pt(20.0))
                    .with_right(Pt(20.0)),
            );
            let roman = Paragraph::new(style).with_inlines([Inline::Field(
                crate::ir::Field::new(FieldKind::NumPages, style)
                    .with_format(Some(NumberFormat::UpperRoman)),
            )]);
            vec![Section::new(narrow).with_blocks(vec![
                Paragraph::new(style).with_inlines([Inline::text("A", style)]).into(),
                Paragraph::new(style).with_inlines([Inline::text("A", style)]).into(),
                roman.into(),
            ])]
        });
        // On a thread of its own, so that passes that never end fail the test.
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || sender.send(laid(&document, 100)));
        let (laid, report) = receiver
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("the passes end");
        assert!(laid.is_ok());
        assert!(
            report
                .entries()
                .iter()
                .any(|entry| entry.kind() == ReportKind::FieldCached
                    && entry.message().contains("changed")),
            "{report:?}"
        );
    }

    #[test]
    fn a_header_s_paragraph_draws_its_borders_and_keeps_their_room() {
        use crate::ir::{BorderStyle, ParagraphBorders};
        // #597: a header paragraph of one line of 20 pt with a top and a bottom border of
        // 0.5 pt, 1 pt from its text: two rectangles 0.48 pt high, the bottom one 1.44 + 20 +
        // 0.96 pt below the top one, and nothing reported.
        let red = officewright_core::Color::rgb(255, 0, 0);
        let border = red_border(BorderStyle::Single);
        let document = document(|style| {
            let bordered = lines(
                style,
                1,
                spacing(0.0, 0.0).with_borders(
                    ParagraphBorders::default()
                        .with_top(Some(border))
                        .with_bottom(Some(border)),
                ),
            );
            vec![
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary(vec![bordered]))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        let (laid, report) = laid(&document, 10);
        let laid = laid.expect("pages");
        let page = laid.pages.first().expect("a page");
        let mut ys: Vec<(f64, f64)> = rects_of(page, red).iter().map(|r| (r.1, r.3)).collect();
        ys.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert_eq!(ys.len(), 2, "{ys:?}");
        assert!(
            (ys[1].0 - ys[0].0 - (1.44 + 20.0 + 0.96)).abs() < 1e-9,
            "{ys:?}"
        );
        assert!(ys.iter().all(|(_, h)| (h - 0.48).abs() < 1e-9), "{ys:?}");
        assert!(
            !messages(&report).iter().any(|m| m.contains("borders")),
            "{report:?}"
        );
    }

    #[test]
    fn what_frames_and_page_numbers_leave_out_is_reported() {
        use crate::ir::{Border, FieldKind, NumberFormat, PageNumbering, ParagraphBorders};
        let document = document(|style| {
            let bordered = lines(
                style,
                1,
                spacing(0.0, 0.0)
                    .with_borders(ParagraphBorders::default().with_bottom(Some(Border::default()))),
            );
            let cell = Cell::default().with_blocks([lines(style, 1, spacing(0.0, 0.0))]);
            // A table in a header reports what it lays out otherwise than Word, here the
            // spacing between its cells.
            let table: Block = Table::default()
                .with_props(crate::ir::TableProps::default().with_cell_spacing(Pt(2.0)))
                .with_rows(vec![Row::default().with_cells(vec![cell])])
                .into();
            let hebrew = Paragraph::new(style).with_inlines([Inline::Field(
                crate::ir::Field::new(FieldKind::Page, style)
                    .with_format(Some(NumberFormat::Other("hebrew1".into()))),
            )]);
            vec![
                Section::new(close_frames())
                    .with_page_numbering(PageNumbering::default().with_chapter_style(Some(1)))
                    .with_headers(HeaderFooterSet::default().with_primary(vec![bordered, table]))
                    .with_footers(HeaderFooterSet::default().with_primary(vec![hebrew.into()]))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        let (_, report) = laid(&document, 100);
        let all = messages(&report);
        for expected in ["table cells", "decimal", "chapter"] {
            assert!(
                all.iter().any(|m| m.contains(expected)),
                "{expected}: {all:?}"
            );
        }
        // The header's paragraph borders are drawn, and not reported (#597).
        assert!(!all.iter().any(|m| m.contains("borders")), "{all:?}");
    }

    #[test]
    fn a_header_taller_than_its_page_is_cut_and_reported() {
        // Thirty lines of 20 pt on a page 200 pt high: what fits is laid out, and the
        // body has no room.
        let document = document(|style| {
            vec![
                Section::new(close_frames())
                    .with_headers(
                        HeaderFooterSet::default().with_primary(
                            (0..30)
                                .map(|_| lines(style, 1, spacing(0.0, 0.0)))
                                .collect::<Vec<Block>>(),
                        ),
                    )
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        let (laid, report) = laid(&document, 100);
        let page = &laid.expect("pages").pages[0];
        let header_lines = texts(page).len() - 1;
        assert!(header_lines <= 10, "{header_lines}");
        let all = messages(&report);
        assert!(all.iter().any(|m| m.contains("cut")), "{all:?}");
        assert!(all.iter().any(|m| m.contains("no room")), "{all:?}");
    }

    /// A paragraph of `text` in exact 20 pt lines, with `props`.
    fn text_paragraph(style: RunStyleId, text: &str, props: ParagraphProps) -> Block {
        Paragraph::new(style)
            .with_props(props)
            .with_inlines([Inline::text(text, style)])
            .into()
    }

    #[test]
    fn a_page_field_moved_with_its_keep_chain_shows_the_page_it_lands_on() {
        use crate::ir::FieldKind;
        // Seven lines, the field's paragraph kept with the next, and one more line: the
        // chain moves to page 2, after the field's paragraph was laid out for page 1. In
        // the middle of a chain too.
        for chain in [1, 2] {
            let document = document(|style| {
                let mut blocks: Vec<Block> = (0..8 - chain)
                    .map(|_| lines(style, 1, spacing(0.0, 0.0)))
                    .collect();
                if chain == 2 {
                    blocks.push(lines(style, 1, spacing(0.0, 0.0).with_keep_next(true)));
                }
                let Block::Paragraph(field) = fields(style, vec![FieldKind::Page]) else {
                    unreachable!()
                };
                let props = field.props().clone().with_keep_next(true);
                blocks.push(field.with_props(props).into());
                blocks.push(lines(style, 1, spacing(0.0, 0.0)));
                one_section(blocks)
            });
            let (laid, report) = laid(&document, 100);
            let page = &laid.expect("pages").pages[1];
            let expected: &[&str] = if chain == 1 {
                &["2", "A"]
            } else {
                &["A", "2", "A"]
            };
            assert_eq!(texts(page), expected, "chain of {chain}");
            assert!(
                !messages(&report).iter().any(|m| m.contains("PAGE")),
                "{report:?}"
            );
        }
    }

    #[test]
    fn a_page_field_of_a_paragraph_split_over_pages_is_reported() {
        use crate::ir::FieldKind;
        // Seven lines, then a paragraph of lines without widow control, split after its
        // first line, with a `PAGE` field at its end or its start: only the field on page
        // 2, which shows page 1's number, is reported.
        let split = |count: usize, at_start: bool| {
            document(|style| {
                let mut blocks: Vec<Block> =
                    (0..7).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
                let props = spacing(0.0, 0.0).with_widow_control(false);
                let Block::Paragraph(split) = lines(style, count, props) else {
                    unreachable!()
                };
                let mut inlines = split.inlines().to_vec();
                let field = Inline::Field(crate::ir::Field::new(FieldKind::Page, style));
                if at_start {
                    inlines.insert(0, field);
                } else {
                    inlines.push(field);
                }
                blocks.push(split.with_inlines(inlines).into());
                one_section(blocks)
            })
        };
        let reported = |document: &Document| {
            let (laid, report) = laid(document, 100);
            assert_eq!(laid.expect("pages").pages.len(), 2);
            messages(&report)
                .iter()
                .any(|m| m.contains("split over pages"))
        };
        assert!(reported(&split(2, false)));
        assert!(!reported(&split(3, true)));
    }

    #[test]
    fn a_page_field_that_moves_again_when_laid_out_for_its_page_is_reported() {
        use crate::ir::{FieldKind, NumberFormat};
        // A body 12 pt wide and two lines high, where "III" takes two lines and "IV" one.
        // The field's paragraph, kept together, does not fit the last line of page 3 laid
        // out for it; laid out for page 4, it does, and goes back to page 3.
        let document = document(|style| {
            let narrow = PageSetup::new(PageSize::new(Pt(52.0), Pt(80.0))).with_margins(
                Margins::default()
                    .with_top(Pt(20.0))
                    .with_bottom(Pt(20.0))
                    .with_left(Pt(20.0))
                    .with_right(Pt(20.0)),
            );
            let mut blocks: Vec<Block> = (0..5)
                .map(|_| text_paragraph(style, "A", spacing(0.0, 0.0)))
                .collect();
            let roman = Paragraph::new(style)
                .with_props(spacing(0.0, 0.0).with_keep_lines(true))
                .with_inlines([Inline::Field(
                    crate::ir::Field::new(FieldKind::Page, style)
                        .with_format(Some(NumberFormat::UpperRoman)),
                )]);
            blocks.push(roman.into());
            vec![Section::new(narrow).with_blocks(blocks)]
        });
        let (laid, report) = laid(&document, 100);
        assert_eq!(texts(&laid.expect("pages").pages[2]), ["A", "IV"]);
        assert!(
            messages(&report)
                .iter()
                .any(|m| m.contains("next to the one")),
            "{report:?}"
        );
    }

    #[test]
    fn each_section_has_its_own_headers() {
        // A header of one line in the first section, of three in the second: the body of
        // the second section's page starts below its own.
        let document = document(|style| {
            let section = |header: usize| {
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary(frame_of(style, header)))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))])
            };
            vec![section(1), section(3)]
        });
        let (laid, _) = laid(&document, 100);
        let tops: Vec<Pt> = laid
            .expect("pages")
            .pages
            .iter()
            .map(|page| page.body.top)
            .collect();
        assert_eq!(tops, [Pt(30.0), Pt(70.0)]);
    }

    #[test]
    fn a_page_field_in_a_footer_table_shows_each_page() {
        use crate::ir::FieldKind;
        let document = document(|style| {
            let cell = Cell::default().with_blocks([fields(style, vec![FieldKind::Page])]);
            let table: Block = Table::default()
                .with_rows(vec![Row::default().with_cells(vec![cell])])
                .into();
            let blocks: Vec<Block> = (0..3)
                .map(|_| lines(style, 1, spacing(0.0, 0.0).with_page_break_before(true)))
                .collect();
            vec![
                Section::new(close_frames())
                    .with_footers(HeaderFooterSet::default().with_primary(vec![table]))
                    .with_blocks(blocks),
            ]
        });
        let (laid, _) = laid(&document, 100);
        let numbers: Vec<String> = laid
            .expect("pages")
            .pages
            .iter()
            .filter_map(|page| texts(page).first().cloned())
            .collect();
        assert_eq!(numbers, ["1", "2", "3"]);
    }

    #[test]
    fn a_footer_taller_than_its_page_keeps_its_first_lines() {
        // Thirty paragraphs of 20 pt on a page 200 pt high leave the body no room: the
        // footer is drawn down to 80 pt, its first four paragraphs, as Word leaves out the
        // last lines of a footer it cuts (`E-header-no-room.docx`).
        let document = document(|style| {
            let footer = (0..30)
                .map(|n| text_paragraph(style, &format!("F{n}"), spacing(0.0, 0.0)))
                .collect::<Vec<Block>>();
            vec![
                Section::new(close_frames())
                    .with_footers(HeaderFooterSet::default().with_primary(footer))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        let (laid, _) = laid(&document, 100);
        let drawn = texts(&laid.expect("pages").pages[0]);
        assert_eq!(drawn, ["F0", "F1", "F2", "F3", "A"]);
    }

    #[test]
    fn a_frame_of_too_many_paragraphs_is_cut() {
        // Exact lines of 0.1 pt: three hundred paragraphs fit the page, the first 256 are
        // drawn, of a header and of a footer.
        let frame = |style| {
            let tiny = ParagraphProps::default()
                .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(0.1))));
            (0..300)
                .map(|n| text_paragraph(style, &format!("F{n}"), tiny.clone()))
                .collect::<Vec<Block>>()
        };
        for header in [true, false] {
            let document = document(|style| {
                let set = HeaderFooterSet::default().with_primary(frame(style));
                let section = Section::new(close_frames());
                let section = if header {
                    section.with_headers(set)
                } else {
                    section.with_footers(set)
                };
                vec![section.with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))])]
            });
            let (laid, report) = laid(&document, 100);
            let drawn = texts(&laid.expect("pages").pages[0]);
            assert_eq!(drawn.len(), MAX_FRAME_WORK + 1);
            assert!(drawn.iter().any(|text| text == "F255"), "{drawn:?}");
            assert!(!drawn.iter().any(|text| text == "F256"), "{drawn:?}");
            assert!(
                messages(&report).iter().any(|m| m.contains("cut")),
                "{report:?}"
            );
        }
    }

    #[test]
    fn a_frame_s_tables_count_their_paragraphs_rows_cells_and_columns_towards_its_bound() {
        // A table is laid out again on every page where a field in it changes, so each of
        // its paragraphs, rows, cells and grid columns counts. Exact lines of 0.1 pt, so
        // that all fit.
        let tiny = ParagraphProps::default()
            .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(0.1))));
        // Rows of one cell of one paragraph, over one column: 3 for each row, and 1.
        let table = |style, rows: usize| -> Block {
            let rows = (0..rows)
                .map(|n| {
                    let text = text_paragraph(style, &format!("T{n}"), tiny.clone());
                    Row::default().with_cells(vec![Cell::default().with_blocks([text])])
                })
                .collect::<Vec<Row>>();
            Table::default()
                .with_grid([Pt(100.0)])
                .with_rows(rows)
                .into()
        };
        let drawn = |header: &dyn Fn(RunStyleId) -> Vec<Block>| {
            let document = document(|style| {
                vec![
                    Section::new(close_frames())
                        .with_headers(HeaderFooterSet::default().with_primary(header(style)))
                        .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
                ]
            });
            let (laid, report) = laid(&document, 100);
            (texts(&laid.expect("pages").pages[0]), messages(&report))
        };
        let has = |texts: &[String], text: &str| texts.iter().any(|drawn| drawn == text);
        let cut = |report: &[String]| report.iter().any(|m| m.contains("is cut"));
        // A table of 84 rows (253) and three paragraphs: 256, all drawn; the next is cut.
        let (texts, report) = drawn(&|style| {
            vec![
                table(style, 84),
                text_paragraph(style, "in", tiny.clone()),
                text_paragraph(style, "in", tiny.clone()),
                text_paragraph(style, "in", tiny.clone()),
                text_paragraph(style, "out", tiny.clone()),
            ]
        });
        assert!(has(&texts, "T0") && has(&texts, "T83") && has(&texts, "in"));
        assert!(!has(&texts, "out"), "{texts:?}");
        assert!(cut(&report), "{report:?}");
        // One paragraph, then a table of 85 rows (256): the table is cut.
        let (texts, _) = drawn(&|style| {
            vec![
                text_paragraph(style, "first", tiny.clone()),
                table(style, 85),
            ]
        });
        assert!(has(&texts, "first"));
        assert!(
            !texts.iter().any(|drawn| drawn.starts_with('T')),
            "{texts:?}"
        );
        // Whatever its paragraphs: one cell over a grid of 300 columns, or a row of 300
        // cells without content, is cut too.
        let (texts, report) = drawn(&|style| {
            vec![
                Table::default()
                    .with_grid(vec![Pt(0.1); 300])
                    .with_rows(vec![Row::default().with_cells(vec![
                        Cell::default().with_blocks([text_paragraph(style, "W", tiny.clone())]),
                    ])])
                    .into(),
            ]
        });
        assert!(!has(&texts, "W") && cut(&report), "{texts:?} {report:?}");
        // A nested table counts the same: inside a cell of a table of one column.
        let (texts, report) = drawn(&|style| {
            let nested = Table::default()
                .with_grid(vec![Pt(0.1); 300])
                .with_rows(vec![Row::default().with_cells(vec![
                    Cell::default().with_blocks([text_paragraph(style, "N", tiny.clone())]),
                ])]);
            vec![
                Table::default()
                    .with_grid([Pt(100.0)])
                    .with_rows(vec![
                        Row::default()
                            .with_cells(vec![Cell::default().with_blocks([nested.into()])]),
                    ])
                    .into(),
            ]
        });
        assert!(!has(&texts, "N") && cut(&report), "{texts:?} {report:?}");
        let (_, report) = drawn(&|_| {
            vec![
                Table::default()
                    .with_grid([Pt(100.0)])
                    .with_rows(vec![Row::default().with_cells(vec![Cell::default(); 300])])
                    .into(),
            ]
        });
        assert!(cut(&report), "{report:?}");
    }

    #[test]
    fn no_header_is_laid_out_past_the_budget_of_what_headers_draw() {
        use crate::ir::FieldKind;

        // Issue #374: a header with a `PAGE` field is laid out again for each page, but
        // past the budget of what headers and footers draw nothing more of it is drawn, so
        // it is not laid out either. A budget of 11 draws the page number on a few of 100
        // pages; the rest keep the room the header takes and lay out none.
        let section = |style, pages: usize| {
            let blocks: Vec<Block> = (0..pages)
                .map(|n| lines(style, 1, spacing(0.0, 0.0).with_page_break_before(n > 0)))
                .collect();
            Section::new(close_frames())
                .with_headers(
                    HeaderFooterSet::default().with_primary([fields(style, vec![FieldKind::Page])]),
                )
                .with_blocks(blocks)
        };
        let lay = |document: &Document| {
            let book = book(vec![minimal()]);
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            let laid = paginate_with(
                document,
                &mut fonts,
                &mut shaper,
                1000,
                (11, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN),
                Vec::new,
            )
            .expect("pages");
            (laid, messages(&fonts.into_report()))
        };
        // The pages whose header is drawn: the body's text is "A", the header's a number.
        let numbered = |page: &Page| texts(page).iter().any(|text| text != "A");
        let (laid, report) = lay(&document(|style| vec![section(style, 100)]));
        assert_eq!(laid.sink.len(), 100);
        let drawn = laid.sink.iter().filter(|page| numbered(page)).count();
        assert!(drawn > 0 && drawn < 10, "{drawn}");
        // Laid out: the header of each page that draws it, of the next, whose drawing
        // spends the budget, and the empty footer once.
        assert_eq!(laid.frames_laid, drawn + 2, "{drawn}");
        let tops: Vec<f64> = laid.sink.iter().map(|page| page.body.top.0).collect();
        assert!(tops.iter().all(|&top| top == tops[0]), "{tops:?}");
        assert!(
            report.iter().any(|m| m.contains("left out past")),
            "{report:?}"
        );
        // A section whose header was never laid out before the budget was spent lays out
        // none of its own either.
        let (two, _) = lay(&document(|style| {
            vec![section(style, 50), section(style, 50)]
        }));
        assert_eq!(two.sink.len(), 100);
        assert_eq!(two.frames_laid, laid.frames_laid);
        assert!(!two.sink[50..].iter().any(numbered));
    }

    /// `document` laid out with budgets of `bounds` for what headers and footers draw and
    /// lay out, and the messages of the report.
    fn laid_within(
        document: &Document,
        bounds: (usize, usize, usize),
    ) -> (Laid<Vec<Page>>, Vec<String>) {
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let laid = paginate_with(document, &mut fonts, &mut shaper, 1000, bounds, Vec::new)
            .expect("pages");
        (laid, messages(&fonts.into_report()))
    }

    #[test]
    fn a_header_never_laid_out_past_the_budget_is_reported() {
        // Review of #379: section 1 of 5 pages with a header costing 2 a page; a budget of
        // 10 is spent by its headers exactly. A section 2 with a header and a footer of its
        // own has neither laid out nor drawn, and that is reported; one with neither leaves
        // nothing out, and nothing is reported.
        let document = |frames: bool| {
            document(|style| {
                let frame = |text: &str| [text_paragraph(style, text, spacing(0.0, 0.0))];
                let pages = |count: usize| -> Vec<Block> {
                    (0..count)
                        .map(|n| lines(style, 1, spacing(0.0, 0.0).with_page_break_before(n > 0)))
                        .collect()
                };
                let first = Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary(frame("H")))
                    .with_blocks(pages(5));
                let second = Section::new(close_frames()).with_blocks(pages(3));
                let second = if frames {
                    second
                        .with_headers(HeaderFooterSet::default().with_primary(frame("S")))
                        .with_footers(HeaderFooterSet::default().with_primary(frame("T")))
                } else {
                    second
                };
                vec![first, second]
            })
        };
        let left_out = |report: &[String]| report.iter().any(|m| m.contains("left out past"));
        let (laid, report) = laid_within(
            &document(true),
            (10, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN),
        );
        let framed = laid
            .sink
            .iter()
            .filter(|page| texts(page).iter().any(|text| text != "A"))
            .count();
        assert_eq!(framed, 5);
        assert!(left_out(&report), "{report:?}");
        let (_, report) = laid_within(
            &document(false),
            (10, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN),
        );
        assert!(!left_out(&report), "{report:?}");
    }

    #[test]
    fn a_header_field_whose_result_lays_out_much_is_bounded_too() {
        use crate::ir::{Field, FieldKind};

        // Re-check of #379: a header of a `PAGE` field and a `DATE` field whose stored
        // result is 1,000 tabs: with 5,000 to lay out, it is laid out and drawn on five
        // pages, then reported.
        let document = document(|style| {
            let date = Field::new(FieldKind::Other("DATE".into()), style)
                .with_result((0..1000).map(|_| Inline::tab(style)).collect::<Vec<_>>());
            let header = Paragraph::new(style)
                .with_props(spacing(0.0, 0.0))
                .with_inlines(vec![
                    Inline::Field(Field::new(FieldKind::Page, style)),
                    Inline::Field(date),
                ]);
            let blocks: Vec<Block> = (0..100)
                .map(|n| lines(style, 1, spacing(0.0, 0.0).with_page_break_before(n > 0)))
                .collect();
            vec![
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary([header.into()]))
                    .with_blocks(blocks),
            ]
        });
        let (laid, report) = laid_within(
            &document,
            (MAX_FRAME_DRAWN, 5000, tables::MAX_TABLE_REDRAWN),
        );
        let numbered = laid
            .sink
            .iter()
            .filter(|page| texts(page).iter().any(|text| text != "A"))
            .count();
        assert_eq!(numbered, 5);
        assert!(
            report.iter().any(|m| m.contains("left out past")),
            "{report:?}"
        );
    }

    #[test]
    fn what_a_header_does_not_lay_out_costs_it_nothing_of_the_bound() {
        use crate::ir::{Field, FieldKind};

        // Second re-check of #379: a header's `PAGE` field shows the page's number, not
        // its stored result, and hidden text is not laid out, so neither counts towards
        // what headers lay out. A stored result of 1,000 tabs, or 10,000 hidden
        // characters, beside the field, with 5,000 to lay out: drawn on all 100 pages.
        let numbered = |hidden_text: bool| {
            let mut document = Document::default();
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0)),
            );
            let hidden = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0))
                    .with_hidden(true),
            );
            let inlines = if hidden_text {
                vec![
                    Inline::Field(Field::new(FieldKind::Page, style)),
                    Inline::text("x".repeat(10_000), hidden),
                ]
            } else {
                vec![Inline::Field(
                    Field::new(FieldKind::Page, style)
                        .with_result((0..1000).map(|_| Inline::tab(style)).collect::<Vec<_>>()),
                )]
            };
            let header = Paragraph::new(style)
                .with_props(spacing(0.0, 0.0))
                .with_inlines(inlines);
            let blocks: Vec<Block> = (0..100)
                .map(|n| lines(style, 1, spacing(0.0, 0.0).with_page_break_before(n > 0)))
                .collect();
            document.add_section(
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary([header.into()]))
                    .with_blocks(blocks),
            );
            let (laid, report) = laid_within(
                &document,
                (MAX_FRAME_DRAWN, 5000, tables::MAX_TABLE_REDRAWN),
            );
            assert!(
                !report.iter().any(|m| m.contains("left out past")),
                "{report:?}"
            );
            laid.sink
                .iter()
                .filter(|page| texts(page).iter().any(|text| text != "A"))
                .count()
        };
        assert_eq!(numbered(false), 100);
        assert_eq!(numbered(true), 100);
    }

    #[test]
    fn results_a_header_does_not_lay_out_cost_it_nothing_of_the_bound() {
        use crate::ir::{Field, FieldKind};

        // Third re-check of #379. Beside a header's `PAGE` field: a `NUMPAGES` or `SECTIONPAGES` field whose stored
        // result is 1,000 tabs, or a `DATE` field whose stored result is 10,000 hidden
        // characters. None of them is laid out, so with 5,000 to lay out the header is drawn
        // on all 100 pages, and nothing is reported.
        let numbered = |case: u8| {
            let mut document = Document::default();
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0)),
            );
            let hidden = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0))
                    .with_hidden(true),
            );
            let tabs = || (0..1000).map(|_| Inline::tab(style)).collect::<Vec<_>>();
            let other = match case {
                0 => Field::new(FieldKind::NumPages, style).with_result(tabs()),
                1 => Field::new(FieldKind::SectionPages, style).with_result(tabs()),
                _ => Field::new(FieldKind::Other("DATE".into()), style)
                    .with_result([Inline::text("x".repeat(10_000), hidden)]),
            };
            let header = Paragraph::new(style)
                .with_props(spacing(0.0, 0.0))
                .with_inlines(vec![
                    Inline::Field(Field::new(FieldKind::Page, style)),
                    Inline::Field(other),
                ]);
            let blocks: Vec<Block> = (0..100)
                .map(|n| lines(style, 1, spacing(0.0, 0.0).with_page_break_before(n > 0)))
                .collect();
            document.add_section(
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary([header.into()]))
                    .with_blocks(blocks),
            );
            let (laid, report) = laid_within(
                &document,
                (MAX_FRAME_DRAWN, 5000, tables::MAX_TABLE_REDRAWN),
            );
            let count = laid
                .sink
                .iter()
                .filter(|page| texts(page).iter().any(|text| text != "A"))
                .count();
            (count, report.iter().any(|m| m.contains("left out past")))
        };
        assert_eq!(numbered(0), (100, false));
        assert_eq!(numbered(1), (100, false));
        assert_eq!(numbered(2), (100, false));
    }

    #[test]
    fn a_header_table_that_lays_out_much_and_draws_little_is_bounded_too() {
        use crate::ir::FieldKind;

        // Re-check of #379: a header table of a `PAGE` field in one cell and 1,000 tabs in
        // the other costs 1,008 (cells 3 and 1,002, a row, two columns): with 5,000 to lay
        // out, it is laid out and drawn on five pages, then left out and reported.
        let document = document(|style| {
            let tabs = Paragraph::new(style)
                .with_props(spacing(0.0, 0.0))
                .with_inlines((0..1000).map(|_| Inline::tab(style)).collect::<Vec<_>>());
            let table: Block = Table::default()
                .with_grid([Pt(100.0), Pt(100.0)])
                .with_rows(vec![Row::default().with_cells(vec![
                    Cell::default().with_blocks([fields(style, vec![FieldKind::Page])]),
                    Cell::default().with_blocks([tabs.into()]),
                ])])
                .into();
            let blocks: Vec<Block> = (0..100)
                .map(|n| lines(style, 1, spacing(0.0, 0.0).with_page_break_before(n > 0)))
                .collect();
            vec![
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary([table]))
                    .with_blocks(blocks),
            ]
        });
        let (laid, report) = laid_within(
            &document,
            (MAX_FRAME_DRAWN, 5000, tables::MAX_TABLE_REDRAWN),
        );
        let numbered = laid
            .sink
            .iter()
            .filter(|page| texts(page).iter().any(|text| text != "A"))
            .count();
        assert_eq!(numbered, 5);
        assert!(
            report.iter().any(|m| m.contains("left out past")),
            "{report:?}"
        );
    }

    #[test]
    fn a_frame_left_out_past_the_layout_bound_is_laid_out_on_a_page_made_again() {
        use crate::ir::FieldKind;

        // Re-check of #379: even and odd headers of a `PAGE` field, footers "F" and "E",
        // and 6 to lay out. Page 1 spends 4. A paragraph of a `PAGE` field laid out for
        // page 1 lands on page 2: placing it first, page 2's header spends the last 2, so
        // its footer, never laid out, gets an empty stand-in. Page 2 made again gets 2 back
        // and lays out its footer.
        let mut document =
            Document::new(crate::ir::DocumentSettings::default().with_even_and_odd_headers(true));
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let mut blocks: Vec<Block> = (0..7).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
        let mut inlines = vec![Inline::Field(crate::ir::Field::new(FieldKind::Page, style))];
        for _ in 0..14 {
            inlines.push(Inline::line_break(BreakClear::None, style));
            inlines.push(Inline::text("A", style));
        }
        blocks.push(
            Paragraph::new(style)
                .with_props(spacing(0.0, 0.0))
                .with_inlines(inlines)
                .into(),
        );
        let page = || [fields(style, vec![FieldKind::Page])];
        document.add_section(
            Section::new(close_frames())
                .with_headers(
                    HeaderFooterSet::default()
                        .with_primary(page())
                        .with_even(page()),
                )
                .with_footers(
                    HeaderFooterSet::default()
                        .with_primary([text_paragraph(style, "F", spacing(0.0, 0.0))])
                        .with_even([text_paragraph(style, "E", spacing(0.0, 0.0))]),
                )
                .with_blocks(blocks),
        );
        let (laid, _) = laid_within(&document, (MAX_FRAME_DRAWN, 6, tables::MAX_TABLE_REDRAWN));
        assert!(texts(&laid.sink[1]).iter().any(|text| text == "E"));
    }

    #[test]
    fn a_header_that_lays_out_much_and_draws_little_is_bounded_too() {
        use crate::ir::FieldKind;

        // Review of #379: a header of a `PAGE` field and 1,000 tabs draws one number but
        // lays out a thousand tabs on every page. With 5,000 to lay out, it is laid out for
        // five pages; after that neither laid out nor drawn, and reported.
        let document = document(|style| {
            let mut inlines = vec![Inline::Field(crate::ir::Field::new(FieldKind::Page, style))];
            inlines.extend((0..1000).map(|_| Inline::tab(style)));
            let header = Paragraph::new(style)
                .with_props(spacing(0.0, 0.0))
                .with_inlines(inlines);
            let blocks: Vec<Block> = (0..100)
                .map(|n| lines(style, 1, spacing(0.0, 0.0).with_page_break_before(n > 0)))
                .collect();
            vec![
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary([header.into()]))
                    .with_blocks(blocks),
            ]
        });
        let (laid, report) = laid_within(
            &document,
            (MAX_FRAME_DRAWN, 5000, tables::MAX_TABLE_REDRAWN),
        );
        assert_eq!(laid.sink.len(), 100);
        let numbered = laid
            .sink
            .iter()
            .filter(|page| texts(page).iter().any(|text| text != "A"))
            .count();
        assert_eq!(numbered, 5);
        // The five headers, and the empty footer once.
        assert_eq!(laid.frames_laid, 6);
        assert!(
            report.iter().any(|m| m.contains("left out past")),
            "{report:?}"
        );
    }

    #[test]
    fn a_page_laid_out_again_lays_out_its_header_again() {
        use crate::ir::FieldKind;

        // Review of #379: a header of a `PAGE` field, with a budget of 6 (three headers).
        // Seven lines fill page 1 under it; a paragraph of a `PAGE` field and 14 more lines,
        // laid out for page 1, lands on page 2, so pages 2 to 4 are made again: each shows
        // its own number in its header, and page 4, past the budget, none.
        let document = document(|style| {
            let mut blocks: Vec<Block> =
                (0..7).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            let mut inlines = vec![Inline::Field(crate::ir::Field::new(FieldKind::Page, style))];
            for _ in 0..14 {
                inlines.push(Inline::line_break(BreakClear::None, style));
                inlines.push(Inline::text("A", style));
            }
            blocks.push(
                Paragraph::new(style)
                    .with_props(spacing(0.0, 0.0))
                    .with_inlines(inlines)
                    .into(),
            );
            vec![
                Section::new(close_frames())
                    .with_headers(
                        HeaderFooterSet::default()
                            .with_primary([fields(style, vec![FieldKind::Page])]),
                    )
                    .with_blocks(blocks),
            ]
        });
        let first = |bounds| -> Vec<String> {
            let (laid, _) = laid_within(&document, bounds);
            laid.sink
                .iter()
                .filter_map(|page| texts(page).first().cloned())
                .collect()
        };
        assert_eq!(
            first((6, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN)),
            ["1", "2", "3", "A"]
        );
        // The same with what headers may lay out as the bound: three layouts of the
        // header's paragraph and field (2 each). The page made again gets that back too.
        assert_eq!(
            first((MAX_FRAME_DRAWN, 6, tables::MAX_TABLE_REDRAWN)),
            ["1", "2", "3", "A"]
        );
    }

    #[test]
    fn a_header_that_paints_much_and_draws_little_is_bounded() {
        // Issue #384: a header without fields is laid out once, but painted on every page.
        // With 5,000 to paint, each header below is painted on a few of 100 pages, then left
        // out and reported, and painting walks no more once that is spent.
        let painted = |header: &dyn Fn(RunStyleId) -> Vec<Block>| {
            let document = document(|style| {
                let blocks: Vec<Block> = (0..100)
                    .map(|n| lines(style, 1, spacing(0.0, 0.0).with_page_break_before(n > 0)))
                    .collect();
                vec![
                    Section::new(close_frames())
                        .with_headers(HeaderFooterSet::default().with_primary(header(style)))
                        .with_blocks(blocks),
                ]
            });
            let (laid, report) =
                laid_within(&document, (5000, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN));
            assert_eq!(laid.sink.len(), 100);
            assert!(
                report.iter().any(|m| m.contains("left out past")),
                "{report:?}"
            );
            let headed = laid
                .sink
                .iter()
                .filter(|page| texts(page).iter().any(|text| text == "H"))
                .count();
            (headed, laid.frames_walked)
        };
        let tiny = || {
            ParagraphProps::default()
                .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(0.1))))
        };
        // "H" and 1,000 tabs on one line draw a run and a glyph, while painting walks
        // 1,001 pieces: four pages, and no more walked than the budget and one header.
        let (headed, walked) = painted(&|style| {
            let mut inlines = vec![Inline::text("H", style)];
            inlines.extend((0..1000).map(|_| Inline::tab(style)));
            vec![
                Paragraph::new(style)
                    .with_props(tiny())
                    .with_inlines(inlines)
                    .into(),
            ]
        });
        assert_eq!(headed, 4);
        assert!(walked <= 5000 + 1001, "{walked}");
        // "H" and 1,000 line breaks: 1,001 lines of one piece each, the same.
        let (headed, _) = painted(&|style| {
            let mut inlines = vec![Inline::text("H", style)];
            for _ in 0..1000 {
                inlines.push(Inline::line_break(BreakClear::None, style));
            }
            vec![
                Paragraph::new(style)
                    .with_props(tiny())
                    .with_inlines(inlines)
                    .into(),
            ]
        });
        assert_eq!(headed, 4);
        // "H", then 200 empty paragraphs, a line each with no piece, each of which counts
        // one: 202 a page, so "H" is painted on 25 pages (on all 100 if they counted none).
        let (headed, _) = painted(&|style| {
            let mut blocks = vec![text_paragraph(style, "H", tiny())];
            blocks.extend((0..200).map(|_| Paragraph::new(style).with_props(tiny()).into()));
            blocks
        });
        assert_eq!(headed, 25);
    }

    #[test]
    fn a_glyph_costs_the_characters_it_stands_for() {
        // Review of #392: painting copies the text a glyph stands for into the PDF on every
        // page, so a cluster costs its characters where those are more than its glyphs. A
        // run of one glyph standing for 1,000 characters costs 1,001.
        let face = book(vec![minimal()])
            .faces()
            .next()
            .map(|(id, _)| id)
            .expect("the test font");
        let glyphs = |text: String, glyphs: usize| crate::display::GlyphItem {
            face,
            size: Pt(10.0),
            color: officewright_core::Color::BLACK,
            h_scale: 1.0,
            synthetic_bold: false,
            synthetic_italic: false,
            typographic_ascent: false,
            origin: Point {
                x: Pt(0.0),
                y: Pt(0.0),
            },
            clusters: vec![crate::display::Cluster {
                text,
                glyphs: vec![
                    crate::display::DrawnGlyph {
                        glyph: officewright_font::GlyphId::new(1),
                        x: Pt(0.0),
                        y: Pt(0.0),
                    };
                    glyphs
                ],
            }],
        };
        let run = |text: String, count: usize| DisplayItem::Glyphs(glyphs(text, count));
        assert_eq!(drawn(&run("\u{200b}".repeat(1000), 1)), 1001);
        assert_eq!(drawn(&run("fi".to_owned(), 1)), 3);
        assert_eq!(drawn(&run("A".to_owned(), 3)), 4);
        // A leader costs its glyphs, each of which stands for one character.
        let leader = DisplayItem::Leader(crate::display::LeaderItem {
            run: glyphs(String::new(), 0),
            width: Pt(40.0),
            character: '.',
            glyph: officewright_font::GlyphId::new(1),
            space: None,
            pitch: 6.0,
        });
        assert_eq!(drawn(&leader), 7);
        let DisplayItem::Leader(mut spaced) = leader else {
            unreachable!("a leader");
        };
        spaced.space = Some(officewright_font::GlyphId::new(2));
        assert_eq!(drawn(&DisplayItem::Leader(spaced)), 11);
    }

    #[test]
    fn what_headers_and_footers_draw_in_all_is_bounded() {
        // A budget of 11 glyphs and shapes: a header of one "A" (a run and a glyph, 2)
        // is drawn on five pages; the 1 left does not draw the sixth, nor the rest, which
        // is reported.
        let pages_of_breaks = document(|style| {
            let blocks: Vec<Block> = (0..8)
                .map(|_| lines(style, 1, spacing(0.0, 0.0).with_page_break_before(true)))
                .collect();
            vec![
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary(frame_of(style, 1)))
                    .with_blocks(blocks),
            ]
        });
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let laid = paginate_with(
            &pages_of_breaks,
            &mut fonts,
            &mut shaper,
            100,
            (11, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN),
            Vec::new,
        )
        .expect("pages");
        let counts: Vec<usize> = laid.sink.iter().map(|page| texts(page).len()).collect();
        assert_eq!(counts, [2, 2, 2, 2, 2, 1, 1, 1]);
        let report = fonts.into_report();
        assert!(
            messages(&report)
                .iter()
                .any(|m| m.contains("left out past")),
            "{report:?}"
        );
        // A page laid out again gives back what its header drew: seven lines fill page 1
        // under its header, and the page of a field laid out for page 1 and landed on page
        // 2 is made twice. A budget of two headers still draws both.
        let moved = document(|style| {
            let mut blocks: Vec<Block> =
                (0..7).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
            blocks.push(fields(style, vec![crate::ir::FieldKind::Page]));
            vec![
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary(frame_of(style, 1)))
                    .with_blocks(blocks),
            ]
        });
        let mut fonts = Fonts::new(&book);
        let laid = paginate_with(
            &moved,
            &mut fonts,
            &mut shaper,
            100,
            (4, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN),
            Vec::new,
        )
        .expect("pages");
        let headers: Vec<String> = laid
            .sink
            .iter()
            .filter_map(|page| texts(page).first().cloned())
            .collect();
        assert_eq!(headers, ["A", "A"]);
        assert_eq!(texts(&laid.sink[1]), ["A", "2"]);
    }

    #[test]
    fn chapter_numbers_are_reported_only_with_page_fields() {
        use crate::ir::PageNumbering;
        let document = document(|style| {
            vec![
                Section::new(close_frames())
                    .with_page_numbering(PageNumbering::default().with_chapter_style(Some(1)))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        let (_, report) = laid(&document, 100);
        assert!(
            !messages(&report).iter().any(|m| m.contains("chapter")),
            "{report:?}"
        );
    }

    #[test]
    fn a_footer_keeps_its_paragraphs_in_order_when_laid_out_again() {
        use crate::ir::FieldKind;
        // "X", the page number and "Y": laid out again on every page for its number, with
        // "X" and "Y" kept from the page before.
        let document = document(|style| {
            let footer = vec![
                text_paragraph(style, "X", spacing(0.0, 0.0)),
                fields(style, vec![FieldKind::Page]),
                text_paragraph(style, "Y", spacing(0.0, 0.0)),
            ];
            let blocks: Vec<Block> = (0..3)
                .map(|_| lines(style, 1, spacing(0.0, 0.0).with_page_break_before(true)))
                .collect();
            vec![
                Section::new(close_frames())
                    .with_footers(HeaderFooterSet::default().with_primary(footer))
                    .with_blocks(blocks),
            ]
        });
        let (laid, _) = laid(&document, 100);
        let footers: Vec<Vec<String>> = laid
            .expect("pages")
            .pages
            .iter()
            .map(|page| texts(page).into_iter().take(3).collect())
            .collect();
        assert_eq!(footers, [["X", "1", "Y"], ["X", "2", "Y"], ["X", "3", "Y"]]);
    }

    #[test]
    fn a_section_page_count_alone_is_counted() {
        use crate::ir::FieldKind;
        let document = document(|style| {
            let blocks: Vec<Block> = (0..3)
                .map(|_| lines(style, 1, spacing(0.0, 0.0).with_page_break_before(true)))
                .collect();
            vec![
                Section::new(close_frames())
                    .with_footers(
                        HeaderFooterSet::default()
                            .with_primary(vec![fields(style, vec![FieldKind::SectionPages])]),
                    )
                    .with_blocks(blocks),
            ]
        });
        let (laid, _) = laid(&document, 100);
        let counts: Vec<String> = laid
            .expect("pages")
            .pages
            .iter()
            .filter_map(|page| texts(page).first().cloned())
            .collect();
        assert_eq!(counts, ["3", "3", "3"]);
    }

    #[test]
    fn the_cut_at_the_page_s_height_counts_the_space_between_paragraphs() {
        // Twenty one-line paragraphs of 20 pt with 100 pt before each, on a page 200 pt
        // high: the second would start 220 pt down, and is not laid out. A header keeps
        // its first ones.
        let document = document(|style| {
            let header = (0..20)
                .map(|n| text_paragraph(style, &format!("H{n}"), spacing(100.0, 0.0)))
                .collect::<Vec<Block>>();
            vec![
                Section::new(close_frames())
                    .with_headers(HeaderFooterSet::default().with_primary(header))
                    .with_blocks(vec![text_paragraph(style, "B", spacing(0.0, 0.0))]),
            ]
        });
        let (laid, report) = laid(&document, 100);
        let drawn = texts(&laid.expect("pages").pages[0]);
        assert_eq!(drawn, ["H0", "B"]);
        assert!(
            messages(&report).iter().any(|m| m.contains("cut")),
            "{report:?}"
        );
    }

    #[test]
    fn a_page_field_is_reported_only_where_it_shows_the_wrong_page() {
        use crate::ir::{FieldKind, NumberFormat, PageNumbering};
        // A paragraph without widow control after `before` lines, of lines "A" and a
        // `PAGE` field as `pieces` says, with line breaks between.
        let split = |before: usize, pieces: &[bool], numbering: PageNumbering| {
            document(|style| {
                let mut blocks: Vec<Block> = (0..before)
                    .map(|_| lines(style, 1, spacing(0.0, 0.0)))
                    .collect();
                let mut inlines = Vec::new();
                for (at, field) in pieces.iter().enumerate() {
                    if at > 0 {
                        inlines.push(Inline::line_break(BreakClear::None, style));
                    }
                    inlines.push(if *field {
                        Inline::Field(crate::ir::Field::new(FieldKind::Page, style))
                    } else {
                        Inline::text("A", style)
                    });
                }
                blocks.push(
                    Paragraph::new(style)
                        .with_props(spacing(0.0, 0.0).with_widow_control(false))
                        .with_inlines(inlines)
                        .into(),
                );
                vec![
                    Section::new(setup())
                        .with_page_numbering(numbering.clone())
                        .with_blocks(blocks),
                ]
            })
        };
        let reported = |document: &Document| {
            let (laid, report) = laid(document, 100);
            assert_eq!(laid.expect("pages").pages.len(), 2);
            messages(&report)
                .iter()
                .any(|m| m.contains("split over pages"))
        };
        let decimal = PageNumbering::default();
        // The field starts page 2's text, right after a line break.
        assert!(reported(&split(7, &[false, true], decimal.clone())));
        // The field is on the second of the paragraph's two lines on page 1.
        assert!(!reported(&split(6, &[false, true, false, false], decimal)));
        // On page 2 the field shows nothing: the format writes no number.
        let none = PageNumbering::default().with_format(NumberFormat::None);
        assert!(!reported(&split(7, &[false, true], none)));
    }

    #[test]
    fn a_cut_footer_paints_each_paragraph_with_its_own_properties() {
        use crate::ir::{ColorValue, Shading};
        use officewright_core::Color;
        // Thirty footer paragraphs of 20 pt on a page 200 pt high, only the second shaded:
        // the first four are drawn, and one shading with them.
        let document = document(|style| {
            let shaded = spacing(0.0, 0.0).with_shading(Some(
                Shading::default().with_fill(ColorValue::Rgb(Color::rgb(0, 0, 255))),
            ));
            let footer = (0..30)
                .map(|n| {
                    let props = if n == 1 {
                        shaded.clone()
                    } else {
                        spacing(0.0, 0.0)
                    };
                    text_paragraph(style, &format!("F{n}"), props)
                })
                .collect::<Vec<Block>>();
            vec![
                Section::new(close_frames())
                    .with_footers(HeaderFooterSet::default().with_primary(footer))
                    .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
            ]
        });
        let (laid, _) = laid(&document, 100);
        let page = &laid.expect("pages").pages[0];
        let shading = page
            .items
            .iter()
            .filter(|item| matches!(item, DisplayItem::Rect { color, .. } if *color == Color::rgb(0, 0, 255)))
            .count();
        assert_eq!(shading, 1);
        assert_eq!(texts(page), ["F0", "F1", "F2", "F3", "A"]);
    }

    #[test]
    fn the_cut_counts_the_spacing_on_each_side_of_a_paragraph() {
        // One-line paragraphs of 20 pt on a page 200 pt high, with 80 pt after every
        // other one; what a frame keeps depends on which space lies between which. The
        // margins are fixed, so that the frames leave the body its room and are not cut
        // to a share of the page.
        let fixed = || {
            let margins = close_frames()
                .margins()
                .with_top(Pt(-20.0))
                .with_bottom(Pt(-20.0));
            close_frames().with_margins(margins)
        };
        let frame = |style, last_after: f64| {
            (0..10)
                .map(|n| {
                    let after = if n == 9 {
                        last_after
                    } else if n % 2 == 0 {
                        80.0
                    } else {
                        0.0
                    };
                    text_paragraph(style, &format!("P{n}"), spacing(0.0, after))
                })
                .collect::<Vec<Block>>()
        };
        // A header: P0 to 20 pt, P1 after P0's 80 to 120, P2 to 140; P3 would start at
        // 220.
        let header = document(|style| {
            vec![
                Section::new(fixed())
                    .with_headers(HeaderFooterSet::default().with_primary(frame(style, 0.0)))
                    .with_blocks(vec![text_paragraph(style, "B", spacing(0.0, 0.0))]),
            ]
        });
        let (header_laid, _) = laid(&header, 100);
        assert_eq!(
            texts(&header_laid.expect("pages").pages[0]),
            ["P0", "P1", "P2", "B"]
        );
        // A footer the same, from its first paragraph: P0 to P2, and P2's 80 pt after it,
        // so that it starts 220 pt above its distance at 190 and P2 ends at 110.
        let footer = document(|style| {
            vec![
                Section::new(fixed())
                    .with_footers(HeaderFooterSet::default().with_primary(frame(style, 90.0)))
                    .with_blocks(vec![text_paragraph(style, "B", spacing(0.0, 0.0))]),
            ]
        });
        let (footer_laid, _) = laid(&footer, 100);
        let page = &footer_laid.expect("pages").pages[0];
        assert_eq!(texts(page), ["P0", "P1", "P2", "B"]);
        let lowest = run_baselines(page).last().copied().unwrap_or(Pt(0.0));
        assert!(lowest.0 > 90.0 && lowest.0 < 110.0, "{lowest:?}");
    }

    #[test]
    fn numpages_leaves_out_a_title_page_numbered_0() {
        use crate::ir::{Field, FieldKind, PageNumbering};
        let pages = |start: SectionStart| {
            let document = document(|style| {
                let footer = vec![
                    Paragraph::new(style)
                        .with_inlines([Inline::Field(Field::new(FieldKind::NumPages, style))])
                        .into(),
                ];
                vec![
                    Section::new(close_frames())
                        .with_start(start)
                        .with_title_page(true)
                        .with_page_numbering(PageNumbering::default().with_start(Some(0)))
                        .with_footers(
                            HeaderFooterSet::default()
                                .with_first(footer.clone())
                                .with_primary(footer),
                        )
                        .with_blocks(
                            (0..3)
                                .map(|_| {
                                    lines(style, 1, spacing(0.0, 0.0).with_page_break_before(true))
                                })
                                .collect::<Vec<Block>>(),
                        ),
                ]
            });
            let (laid, _) = laid(&document, 100);
            let shown = |page: &Page| (page.number, texts(page).first().cloned());
            laid.expect("pages")
                .pages
                .iter()
                .map(shown)
                .collect::<Vec<_>>()
        };
        let of = |numbers: [u32; 3], total: &str| numbers.map(|n| (n, Some(total.to_owned())));
        assert_eq!(pages(SectionStart::NextPage), of([0, 1, 2], "2"));
        assert_eq!(pages(SectionStart::EvenPage), of([0, 1, 2], "2"));
        // An odd start numbers the title page 1, so it counts, and no number is past the total.
        assert_eq!(pages(SectionStart::OddPage), of([1, 2, 3], "3"));
    }

    #[test]
    fn other_fields_show_their_stored_result_and_are_reported() {
        use crate::ir::{Field, FieldKind};
        let document = document(|style| {
            let date = Field::new(FieldKind::Other("DATE".into()), style)
                .with_result([Inline::text("A A", style)]);
            one_section(vec![
                Paragraph::new(style)
                    .with_inlines([Inline::Field(date)])
                    .into(),
            ])
        });
        let (laid, report) = laid(&document, 100);
        let laid = laid.expect("pages");
        assert_eq!(texts(&laid.pages[0]).concat(), "A A");
        assert!(
            report
                .entries()
                .iter()
                .any(|entry| entry.kind() == ReportKind::FieldCached),
            "{report:?}"
        );
    }

    #[test]
    fn a_document_without_sections_has_one_empty_page() {
        let (laid, _) = laid(&Document::default(), 100);
        let laid = laid.expect("pages");
        assert_eq!(laid.pages.len(), 1);
        assert!(laid.pages[0].fragments.is_empty());
    }

    #[test]
    fn lists_count_on_through_the_body_and_afresh_in_each_header() {
        use crate::ir::{
            Level, LevelTextPart, ListDefinition, ListInstance, ListItem, NumberFormat,
        };

        let mut document = Document::default();
        let style = document
            .add_run_style(RunStyle::default().with_fonts(RunFonts::new("Officewright Test")));
        let level = Level::default()
            .with_text([
                LevelTextPart::Placeholder(0),
                LevelTextPart::Literal(".".into()),
            ])
            .with_start(1);
        let other = Level::default()
            .with_text([LevelTextPart::Placeholder(0)])
            .with_format(NumberFormat::Other("hebrew1".into()));
        let list = document.add_list(ListDefinition::default().with_levels([level]));
        let hebrew = document.add_list(ListDefinition::default().with_levels([other]));
        let instance = document.add_list_instance(ListInstance::new(list));
        let hebrew = document.add_list_instance(ListInstance::new(hebrew));
        let item = |instance| -> Block {
            Paragraph::new(style)
                .with_list(Some(ListItem::new(instance, 0, style)))
                .with_inlines([Inline::text("A", style)])
                .into()
        };
        let header = HeaderFooterSet::default().with_primary(vec![item(instance)]);
        document.add_section(
            Section::new(close_frames())
                .with_headers(header.clone())
                .with_blocks(vec![item(instance), item(instance)]),
        );
        document.add_section(
            Section::new(close_frames())
                .with_headers(header)
                .with_blocks(vec![item(instance), item(hebrew)]),
        );
        let (laid, report) = laid(&document, 10);
        let labels: Vec<Vec<String>> = laid
            .expect("pages")
            .pages
            .iter()
            .map(|page| texts(page).into_iter().filter(|text| text != "A").collect())
            .collect();
        // The header of each page counts from its start; the body counts on from section
        // to section; a format the layout does not write is decimal, and reported.
        assert_eq!(labels, [vec!["1.", "1.", "2."], vec!["1.", "3.", "0"]]);
        // The report names the first paragraph whose label it wrote in decimal.
        let places: Vec<String> = report
            .iter()
            .filter(|entry| {
                entry.kind() == ReportKind::FeatureUnsupported
                    && entry.message().contains("list numbers")
            })
            .map(|entry| entry.location().to_string())
            .collect();
        assert_eq!(places, ["sections[1].blocks[1]"], "{report:?}");
        // A header's list in such a format is reported too, at the header's paragraph.
        let mut in_header = Document::default();
        let style = in_header
            .add_run_style(RunStyle::default().with_fonts(RunFonts::new("Officewright Test")));
        let other = Level::default()
            .with_text([LevelTextPart::Placeholder(0)])
            .with_format(NumberFormat::Other("hebrew1".into()));
        let hebrew = in_header.add_list(ListDefinition::default().with_levels([other]));
        let hebrew = in_header.add_list_instance(ListInstance::new(hebrew));
        let header = HeaderFooterSet::default().with_primary(vec![
            Paragraph::new(style)
                .with_list(Some(ListItem::new(hebrew, 0, style)))
                .with_inlines([Inline::text("A", style)])
                .into(),
        ]);
        in_header.add_section(
            Section::new(close_frames())
                .with_headers(header)
                .with_blocks(vec![Paragraph::new(style).into()]),
        );
        let (_, report) = self::laid(&in_header, 10);
        let places: Vec<String> = report
            .iter()
            .filter(|entry| entry.message().contains("list numbers"))
            .map(|entry| entry.location().to_string())
            .collect();
        assert_eq!(places.len(), 1, "{report:?}");
        assert!(places[0].contains("headers"), "{places:?}");
    }

    #[test]
    fn a_cut_label_is_reported_once_at_the_first_paragraph_it_is_cut_in() {
        use crate::ir::{Level, LevelTextPart, ListDefinition, ListInstance, ListItem};

        let mut document = Document::default();
        let style = document
            .add_run_style(RunStyle::default().with_fonts(RunFonts::new("Officewright Test")));
        let level = |text: String| {
            Level::default()
                .with_text([LevelTextPart::Literal(text), LevelTextPart::Placeholder(0)])
        };
        let short = document.add_list(ListDefinition::default().with_levels([level("a".into())]));
        let long = document.add_list(
            ListDefinition::default()
                .with_levels([level("a".repeat(crate::lists::MAX_LABEL_CHARS + 1))]),
        );
        let short = document.add_list_instance(ListInstance::new(short));
        let long = document.add_list_instance(ListInstance::new(long));
        let item = |instance| -> Block {
            Paragraph::new(style)
                .with_list(Some(ListItem::new(instance, 0, style)))
                .into()
        };
        document.add_section(Section::new(close_frames()).with_blocks(vec![
            item(short),
            item(long),
            item(long),
        ]));
        let (_, report) = laid(&document, 100);
        let places: Vec<String> = report
            .iter()
            .filter(|entry| {
                entry.kind() == ReportKind::ValueClamped
                    && entry.message()
                        == "list labels longer than 31 characters are cut to that length, and the \
                            templates they are written from are read up to 256 characters"
            })
            .map(|entry| entry.location().to_string())
            .collect();
        assert_eq!(places, ["sections[0].blocks[1]"], "{report:?}");
    }

    /// A box of `blocks` with insets of 10 pt across and 5 pt down.
    fn text_box(blocks: Vec<Block>) -> crate::ir::TextBox {
        crate::ir::TextBox::new().with_blocks(blocks).with_insets(
            crate::ir::Insets::default()
                .with_left(Pt(10.0))
                .with_top(Pt(5.0))
                .with_right(Pt(10.0))
                .with_bottom(Pt(5.0)),
        )
    }

    /// An object floating in front of the text that shows `text_box` in a frame of `size`,
    /// its top left corner `at` that of the page.
    fn floating_box(text_box: crate::ir::TextBox, size: (f64, f64), at: (f64, f64)) -> Inline {
        use crate::ir::{
            AnchoredObject, HorizontalAnchor, HorizontalPlacement, HorizontalReference,
            ObjectContent, Size, VerticalAnchor, VerticalPlacement, VerticalReference,
        };
        Inline::anchored(AnchoredObject::new(
            ObjectContent::text_box(text_box),
            Size::new(Pt(size.0), Pt(size.1)),
            HorizontalAnchor::default()
                .with_relative_to(HorizontalReference::Page)
                .with_placement(HorizontalPlacement::Offset(Pt(at.0))),
            VerticalAnchor::default()
                .with_relative_to(VerticalReference::Page)
                .with_placement(VerticalPlacement::Offset(Pt(at.1))),
        ))
    }

    /// A paragraph of exact 20 pt lines holding `inlines`.
    fn holding(style: RunStyleId, inlines: Vec<Inline>) -> Block {
        Paragraph::new(style)
            .with_props(spacing(0.0, 0.0))
            .with_inlines(inlines)
            .into()
    }

    /// What `page` draws, in drawing order: rectangles and lines by their corners and
    /// widths, glyph runs by their text and the start of their baseline, pictures by their
    /// corner.
    fn drawing(page: &Page) -> Vec<String> {
        page.items
            .iter()
            .map(|item| match item {
                DisplayItem::Rect {
                    at, width, height, ..
                } => format!("rect {} {} {} {}", at.x.0, at.y.0, width.0, height.0),
                DisplayItem::Glyphs(run) => {
                    let text: String = run.clusters.iter().map(|c| c.text.as_str()).collect();
                    format!("text {text} {} {}", run.origin.x.0, run.origin.y.0)
                }
                DisplayItem::Leader(leader) => {
                    let at = leader.run.origin;
                    format!("leader {} {} {}", at.x.0, at.y.0, leader.width.0)
                }
                DisplayItem::Line(line) => format!(
                    "line {} {} {} {} {}",
                    line.from.x.0, line.from.y.0, line.to.x.0, line.to.y.0, line.width.0
                ),
                DisplayItem::Image(image) => format!("image {} {}", image.at.x.0, image.at.y.0),
                DisplayItem::PushClip {
                    at, width, height, ..
                } => format!("clip {} {} {} {}", at.x.0, at.y.0, width.0, height.0),
                DisplayItem::PopClip => "end clip".to_owned(),
                DisplayItem::Link {
                    at, width, height, ..
                } => format!("link {} {} {} {}", at.x.0, at.y.0, width.0, height.0),
                DisplayItem::Destination { at, name } => {
                    format!("destination {name} {} {}", at.x.0, at.y.0)
                }
            })
            .collect()
    }

    #[test]
    fn a_floating_text_box_draws_its_fill_its_text_inside_its_insets_and_its_outline() {
        use officewright_core::Color;

        use crate::ir::Border;
        // A box 100 x 60 at 50, 40 of the page, filled and outlined in 1 pt: its exact 20 pt
        // line of `Á` starts 10 pt in and has its baseline 5 + 16 pt down, in front of the
        // fill and behind the outline, whose lines across close the corners.
        let outlined = document(|style| {
            let text_box = text_box(vec![text_paragraph(style, "Á", spacing(0.0, 0.0))])
                .with_fill(Some(Color::rgb(200, 200, 200)))
                .with_outline(Some(Border::default().with_width(Pt(1.0))));
            one_section(vec![holding(
                style,
                vec![
                    floating_box(text_box, (100.0, 60.0), (50.0, 40.0)),
                    Inline::text("A", style),
                ],
            )])
        });
        let (pages, report) = laid(&outlined, 10);
        let pages = pages.expect("pages").pages;
        assert!(report.is_empty(), "{report:?}");
        assert_eq!(
            drawing(&pages[0]),
            [
                "text A 20 36",
                "rect 50 40 100 60",
                "text Á 60 61",
                "line 49.5 40 150.5 40 1",
                "line 49.5 100 150.5 100 1",
                "line 50 40 50 100 1",
                "line 150 40 150 100 1",
            ]
        );
        // A double outline is as wide as all its strokes together, and drawn as one line.
        let doubled = document(|style| {
            let outline = Border::default()
                .with_style(crate::ir::BorderStyle::Double)
                .with_width(Pt(6.0));
            let text_box = text_box(Vec::new()).with_outline(Some(outline));
            one_section(vec![holding(
                style,
                vec![floating_box(text_box, (100.0, 60.0), (50.0, 40.0))],
            )])
        });
        let (pages, _) = laid(&doubled, 10);
        assert_eq!(
            drawing(&pages.expect("pages").pages[0]),
            [
                "line 47 40 153 40 6",
                "line 47 100 153 100 6",
                "line 50 40 50 100 6",
                "line 150 40 150 100 6",
            ]
        );
        // Automatic text is white on a dark fill, as on dark shading.
        let dark = document(|style| {
            let text_box = text_box(vec![text_paragraph(style, "Á", spacing(0.0, 0.0))])
                .with_fill(Some(Color::rgb(0, 0, 80)));
            one_section(vec![holding(
                style,
                vec![floating_box(text_box, (100.0, 60.0), (50.0, 40.0))],
            )])
        });
        let (pages, _) = laid(&dark, 10);
        let colors: Vec<Color> = pages.expect("pages").pages[0]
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
    fn a_text_box_s_anchor_puts_its_text_at_the_top_middle_or_bottom_unless_it_overflows() {
        use crate::ir::TextBoxAnchor;
        // The box is 60 pt high, 50 inside its insets: a line of 20 pt leaves 30 free, so
        // its baseline is 61 at the top, 15 lower centred and 30 lower at the bottom. Three
        // lines overflow the box and start at its top whatever the anchor. The paragraph's
        // space before and after is part of the text: 4 pt before and 6 after leave 20 free.
        let cases = [
            (TextBoxAnchor::Top, 1, (0.0, 0.0), 61.0),
            (TextBoxAnchor::Center, 1, (0.0, 0.0), 76.0),
            (TextBoxAnchor::Bottom, 1, (0.0, 0.0), 91.0),
            (TextBoxAnchor::Center, 3, (0.0, 0.0), 61.0),
            (TextBoxAnchor::Bottom, 3, (0.0, 0.0), 61.0),
            (TextBoxAnchor::Top, 1, (4.0, 6.0), 65.0),
            (TextBoxAnchor::Bottom, 1, (4.0, 6.0), 85.0),
        ];
        for (anchor, count, (before, after), baseline) in cases {
            let document = document(|style| {
                let text_box =
                    text_box(vec![lines(style, count, spacing(before, after))]).with_anchor(anchor);
                one_section(vec![holding(
                    style,
                    vec![floating_box(text_box, (100.0, 60.0), (50.0, 40.0))],
                )])
            });
            let (laid, _) = laid(&document, 10);
            let drawn = drawing(&laid.expect("pages").pages[0]);
            assert_eq!(
                drawn.first().map(String::as_str),
                Some(format!("text A 60 {baseline}").as_str()),
                "{anchor:?}, {count} lines: {drawn:?}"
            );
            assert_eq!(drawn.len(), count, "{drawn:?}");
        }
    }

    #[test]
    fn a_text_box_s_paragraphs_keep_the_space_between_them_and_draw_their_shading() {
        use crate::ir::{ColorValue, Shading};
        use officewright_core::Color;
        // Two paragraphs, 6 pt after the first: the second's baseline is 20 + 6 below the
        // first's (61). The second is shaded behind its line, from `SHADING_OUTSET` (1.5 pt)
        // before the box's left inset to as far past its right one, as in the body.
        let shaded = spacing(0.0, 0.0).with_shading(Some(
            Shading::default().with_fill(ColorValue::Rgb(Color::rgb(0, 0, 200))),
        ));
        let document = document(|style| {
            let text_box = text_box(vec![
                lines(style, 1, spacing(0.0, 6.0)),
                text_paragraph(style, "Á", shaded.clone()),
            ]);
            one_section(vec![holding(
                style,
                vec![floating_box(text_box, (100.0, 60.0), (50.0, 40.0))],
            )])
        });
        let (laid, _) = laid(&document, 10);
        let drawn = drawing(&laid.expect("pages").pages[0]);
        assert_eq!(
            drawn,
            ["text A 60 61", "rect 58.5 71 83 20", "text Á 60 87"],
            "{drawn:?}"
        );
    }

    #[test]
    fn a_list_label_a_text_box_cannot_write_is_reported() {
        use crate::ir::{
            Level, LevelTextPart, ListDefinition, ListInstance, ListItem, NumberFormat,
        };
        // A list only the box holds, in a format the layout does not write.
        let mut document = Document::default();
        let style = document
            .add_run_style(RunStyle::default().with_fonts(RunFonts::new("Officewright Test")));
        let level = Level::default()
            .with_format(NumberFormat::Other("hebrew1".into()))
            .with_text([LevelTextPart::Placeholder(0)])
            .with_start(1);
        let list = document.add_list(ListDefinition::default().with_levels([level]));
        let instance = document.add_list_instance(ListInstance::new(list));
        let item: Block = Paragraph::new(style)
            .with_list(Some(ListItem::new(instance, 0, style)))
            .with_inlines([Inline::text("A", style)])
            .into();
        document.add_section(Section::new(setup()).with_blocks(vec![holding(
            style,
            vec![floating_box(
                text_box(vec![item]),
                (100.0, 100.0),
                (150.0, 20.0),
            )],
        )]));
        let (_, report) = laid(&document, 10);
        let messages = messages(&report);
        assert!(
            messages
                .iter()
                .any(|m| m.starts_with("list numbers in a format")),
            "{messages:?}"
        );
    }

    #[test]
    fn a_text_box_s_text_wraps_inside_its_insets() {
        // A box 40 pt wide is 20 pt wide inside its insets: `A A` (14.5 pt) fits on a line,
        // with the space after it, and `A A A` does not.
        let document = document(|style| {
            let text_box = text_box(vec![text_paragraph(style, "A A A", spacing(0.0, 0.0))]);
            one_section(vec![holding(
                style,
                vec![floating_box(text_box, (40.0, 60.0), (50.0, 40.0))],
            )])
        });
        let (laid, _) = laid(&document, 10);
        assert_eq!(
            drawing(&laid.expect("pages").pages[0]),
            ["text A A 60 61", "text   74.5 61", "text A 60 81"]
        );
    }

    #[test]
    fn an_inline_text_box_draws_its_text_in_its_frame_on_the_line() {
        use officewright_core::Color;

        use crate::ir::{InlineObject, ObjectContent, Size};
        // A box 40 x 30 on the baseline of an exact 20 pt line, before `A`: its text is
        // inside its insets, and `A` follows its frame.
        let document = document(|style| {
            let text_box = text_box(vec![text_paragraph(style, "Á", spacing(0.0, 0.0))])
                .with_fill(Some(Color::rgb(200, 200, 200)));
            let object = InlineObject::new(
                ObjectContent::text_box(text_box),
                Size::new(Pt(40.0), Pt(30.0)),
            );
            one_section(vec![holding(
                style,
                vec![Inline::Object(object), Inline::text("A", style)],
            )])
        });
        let (laid, report) = laid(&document, 10);
        assert!(report.is_empty(), "{report:?}");
        // The line's baseline is at 36: the frame's top is 30 pt above it.
        assert_eq!(
            drawing(&laid.expect("pages").pages[0]),
            ["rect 20 6 40 30", "text Á 30 27", "text A 60 36"]
        );
    }

    #[test]
    fn a_page_field_in_a_footer_s_text_box_shows_each_page_s_number() {
        use crate::ir::FieldKind;
        let document = document(|style| {
            let footer = holding(
                style,
                vec![floating_box(
                    text_box(vec![fields(style, vec![FieldKind::Page])]),
                    (60.0, 30.0),
                    (100.0, 165.0),
                )],
            );
            vec![
                Section::new(close_frames())
                    .with_footers(HeaderFooterSet::default().with_primary(vec![footer]))
                    .with_blocks(vec![
                        lines(style, 1, spacing(0.0, 0.0)),
                        lines(style, 1, spacing(0.0, 0.0).with_page_break_before(true)),
                    ]),
            ]
        });
        let (laid, _) = laid(&document, 10);
        let numbers: Vec<Vec<String>> = laid
            .expect("pages")
            .pages
            .iter()
            .map(|page| texts(page).into_iter().filter(|text| text != "A").collect())
            .collect();
        assert_eq!(numbers, [["1"], ["2"]]);
    }

    #[test]
    fn a_page_field_in_a_text_box_of_the_body_shows_the_page_its_paragraph_is_on() {
        use crate::ir::FieldKind;
        // Seven lines, then a paragraph of three that is kept together: it moves to page
        // 2, and so does the box its first line holds.
        // A box with a `PAGE` field, or one with text alone.
        let boxed = |style, page: bool| {
            let content = if page {
                fields(style, vec![FieldKind::Page])
            } else {
                text_paragraph(style, "Á", spacing(0.0, 0.0))
            };
            floating_box(text_box(vec![content]), (60.0, 30.0), (200.0, 30.0))
        };
        // `boxes`: in the first line or the second, with a `PAGE` field or not.
        let document = |props: ParagraphProps, boxes: &[(bool, bool)]| {
            let boxes = boxes.to_vec();
            document(move |style| {
                let mut blocks: Vec<Block> =
                    (0..7).map(|_| lines(style, 1, spacing(0.0, 0.0))).collect();
                let mut inlines = vec![Inline::text("A", style)];
                for _ in 0..2 {
                    inlines.push(Inline::line_break(BreakClear::None, style));
                    inlines.push(Inline::text("A", style));
                }
                // The second line's first, so that the first line's index stays.
                for &(first, page) in boxes.iter().rev() {
                    inlines.insert(if first { 0 } else { 2 }, boxed(style, page));
                }
                blocks.push(
                    Paragraph::new(style)
                        .with_props(props.clone())
                        .with_inlines(inlines)
                        .into(),
                );
                vec![Section::new(setup()).with_blocks(blocks)]
            })
        };
        let numbers = |document: &Document| {
            let (laid, report) = laid(document, 10);
            let numbers: Vec<Vec<String>> = laid
                .expect("pages")
                .pages
                .iter()
                .map(|page| texts(page).into_iter().filter(|text| text != "A").collect())
                .collect();
            (numbers, messages(&report))
        };
        let kept = spacing(0.0, 0.0).with_keep_lines(true);
        let (shown, _) = numbers(&document(kept, &[(true, true)]));
        assert_eq!(shown, [vec![], vec!["2".to_owned()]]);
        // Split over the pages, its first line on page 1 and the box in its second, on page
        // 2: the box shows the number of the page the paragraph starts on, as the field of
        // its text does, and that is reported.
        let split = spacing(0.0, 0.0).with_widow_control(false);
        let note = "a PAGE field of a paragraph split over pages";
        let (shown, report) = numbers(&document(split.clone(), &[(false, true)]));
        assert_eq!(shown, [vec![], vec!["1".to_owned()]]);
        assert!(report.iter().any(|m| m.starts_with(note)), "{report:?}");
        // With the box in its first line, on page 1, there is nothing to report.
        let (shown, report) = numbers(&document(split.clone(), &[(true, true)]));
        assert_eq!(shown, [vec!["1".to_owned()], vec![]]);
        assert!(!report.iter().any(|m| m.starts_with(note)), "{report:?}");
        // Nor when the box in its second line has no `PAGE` field.
        let (shown, report) = numbers(&document(split, &[(true, true), (false, false)]));
        assert_eq!(shown, [vec!["1".to_owned()], vec!["Á".to_owned()]]);
        assert!(!report.iter().any(|m| m.starts_with(note)), "{report:?}");
    }

    #[test]
    fn a_page_field_in_a_text_box_in_a_field_result_shows_each_page_s_number() {
        use crate::ir::{Field, FieldKind};
        // A box in the result of a field the layout does not compute, in a footer: the
        // result is laid out, and the footer for each page.
        let document = document(|style| {
            let boxed = floating_box(
                text_box(vec![fields(style, vec![FieldKind::Page])]),
                (60.0, 30.0),
                (100.0, 165.0),
            );
            let field =
                Field::new(FieldKind::Other("QUOTE".into()), style).with_result(vec![boxed]);
            let footer = holding(style, vec![Inline::Field(field)]);
            vec![
                Section::new(close_frames())
                    .with_footers(HeaderFooterSet::default().with_primary(vec![footer]))
                    .with_blocks(vec![
                        lines(style, 1, spacing(0.0, 0.0)),
                        lines(style, 1, spacing(0.0, 0.0).with_page_break_before(true)),
                        lines(style, 1, spacing(0.0, 0.0).with_page_break_before(true)),
                    ]),
            ]
        });
        assert!(document.validate().is_ok());
        let (laid, _) = laid(&document, 10);
        let numbers: Vec<Vec<String>> = laid
            .expect("pages")
            .pages
            .iter()
            .map(|page| texts(page).into_iter().filter(|text| text != "A").collect())
            .collect();
        assert_eq!(numbers, [["1"], ["2"], ["3"]]);
    }

    #[test]
    fn a_text_box_s_lists_count_from_its_start_and_its_tables_and_floats_are_reported() {
        use crate::ir::{Level, LevelTextPart, ListDefinition, ListInstance, ListItem};
        let mut document = Document::default();
        let style = document
            .add_run_style(RunStyle::default().with_fonts(RunFonts::new("Officewright Test")));
        let level = Level::default()
            .with_text([
                LevelTextPart::Placeholder(0),
                LevelTextPart::Literal(".".into()),
            ])
            .with_start(1);
        let list = document.add_list(ListDefinition::default().with_levels([level]));
        let instance = document.add_list_instance(ListInstance::new(list));
        let item = || -> Block {
            Paragraph::new(style)
                .with_list(Some(ListItem::new(instance, 0, style)))
                .with_inlines([Inline::text("A", style)])
                .into()
        };
        let table = Table::default()
            .with_grid([Pt(50.0)])
            .with_rows([Row::default().with_cells([
                Cell::default().with_blocks([text_paragraph(style, "T", spacing(0.0, 0.0))])
            ])]);
        let floating = anchored_picture(
            &mut document,
            (
                crate::ir::HorizontalReference::Page,
                crate::ir::HorizontalPlacement::Offset(Pt(0.0)),
            ),
            (
                crate::ir::VerticalReference::Page,
                crate::ir::VerticalPlacement::Offset(Pt(0.0)),
            ),
        );
        let in_box = text_box(vec![
            item(),
            item(),
            table.into(),
            holding(style, vec![floating, Inline::text("F", style)]),
        ]);
        document.add_section(Section::new(setup()).with_blocks(vec![
            item(),
            holding(
                style,
                vec![floating_box(in_box, (100.0, 100.0), (150.0, 20.0))],
            ),
            item(),
        ]));
        let (laid, report) = laid(&document, 10);
        let texts = texts(&laid.expect("pages").pages[0]);
        // The body counts 1 and 2 around the box, whose list counts 1 and 2 of its own;
        // the table's text is not drawn.
        assert_eq!(
            texts,
            ["1.", "A", "2.", "A", "1.", "A", "2.", "A", "F"],
            "{texts:?}"
        );
        let messages = messages(&report);
        assert!(
            messages.contains(&"tables in text boxes are not drawn yet".to_owned()),
            "{messages:?}"
        );
        assert!(
            messages.contains(&"floating objects in text boxes are not drawn".to_owned()),
            "{messages:?}"
        );
    }

    #[test]
    fn a_text_box_s_paragraph_draws_its_borders_and_keeps_their_room() {
        use crate::ir::{BorderStyle, ParagraphBorders};
        // #597: a paragraph of one line of 20 pt in a text box, with a top and a bottom border
        // of 0.5 pt, 1 pt from its text: two rectangles 0.48 pt high, the bottom one 1.44 + 20
        // + 0.96 pt below the top one, and nothing reported.
        let red = officewright_core::Color::rgb(255, 0, 0);
        let border = red_border(BorderStyle::Single);
        let document = document(|style| {
            let bordered = lines(
                style,
                1,
                spacing(0.0, 0.0).with_borders(
                    ParagraphBorders::default()
                        .with_top(Some(border))
                        .with_bottom(Some(border)),
                ),
            );
            let in_box = text_box(vec![bordered]);
            vec![Section::new(setup()).with_blocks(vec![holding(
                style,
                vec![floating_box(in_box, (100.0, 100.0), (150.0, 40.0))],
            )])]
        });
        let (laid, report) = laid(&document, 10);
        let laid = laid.expect("pages");
        let page = laid.pages.first().expect("a page");
        let mut ys: Vec<(f64, f64)> = rects_of(page, red).iter().map(|r| (r.1, r.3)).collect();
        ys.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert_eq!(ys.len(), 2, "{ys:?}");
        assert!(
            (ys[1].0 - ys[0].0 - (1.44 + 20.0 + 0.96)).abs() < 1e-9,
            "{ys:?}"
        );
        assert!(ys.iter().all(|(_, h)| (h - 0.48).abs() < 1e-9), "{ys:?}");
        let messages = messages(&report);
        assert!(
            !messages.iter().any(|m| m.contains("borders")),
            "{messages:?}"
        );
    }

    #[test]
    fn a_text_box_in_a_text_box_is_not_laid_out() {
        use crate::ir::{InlineObject, ObjectContent, Size};
        // `validate` refuses a box in a box; laid out all the same, the outer box draws its
        // text and the inner one nothing, so that boxes cannot nest the layout deeply.
        let document = document(|style| {
            let inner = Inline::Object(InlineObject::new(
                ObjectContent::text_box(text_box(vec![text_paragraph(
                    style,
                    "A",
                    spacing(0.0, 0.0),
                )])),
                Size::new(Pt(30.0), Pt(10.0)),
            ));
            let outer = text_box(vec![holding(style, vec![inner, Inline::text("Á", style)])]);
            one_section(vec![holding(
                style,
                vec![floating_box(outer, (100.0, 60.0), (50.0, 40.0))],
            )])
        });
        assert!(document.validate().is_err());
        let (laid, _) = laid(&document, 10);
        assert_eq!(texts(&laid.expect("pages").pages[0]), ["Á"]);
    }

    #[test]
    fn a_text_box_in_a_text_box_counts_neither_in_what_headers_lay_out_nor_in_their_fields() {
        use crate::ir::{FieldKind, InlineObject, ObjectContent, Size};
        // `validate` refuses a box in a box, and the layout lays none out: in a header, the
        // inner box's text costs nothing, and its `PAGE` field does not make the header be
        // laid out again for each page.
        let document = |inner: &dyn Fn(RunStyleId) -> Block| {
            document(|style| {
                let nested = Inline::Object(InlineObject::new(
                    ObjectContent::text_box(text_box(vec![inner(style)])),
                    Size::new(Pt(30.0), Pt(10.0)),
                ));
                let outer = text_box(vec![holding(style, vec![nested, Inline::text("A", style)])]);
                let header = holding(style, vec![floating_box(outer, (200.0, 15.0), (20.0, 2.0))]);
                vec![
                    Section::new(close_frames())
                        .with_headers(HeaderFooterSet::default().with_primary(vec![header]))
                        .with_blocks(vec![
                            lines(style, 1, spacing(0.0, 0.0)),
                            lines(style, 1, spacing(0.0, 0.0).with_page_break_before(true)),
                            lines(style, 1, spacing(0.0, 0.0).with_page_break_before(true)),
                        ]),
                ]
            })
        };
        let left_out = |messages: &[String]| {
            messages
                .iter()
                .any(|message| message.starts_with("headers and footers are left out past"))
        };
        // The header costs 5: its paragraph, the box, and the box's paragraph, the inner
        // object and its text. The inner box's 100 characters do not count.
        let nested = document(&|style| text_paragraph(style, &"A".repeat(100), spacing(0.0, 0.0)));
        assert!(nested.validate().is_err());
        let (_, messages) = laid_within(&nested, (MAX_FRAME_DRAWN, 8, tables::MAX_TABLE_REDRAWN));
        assert!(!left_out(&messages), "{messages:?}");
        // Laid out once for the three pages, it costs 5 of 8; laid out for each page, it
        // would use the bound up before the third.
        let paged = document(&|style| fields(style, vec![FieldKind::Page]));
        let (_, messages) = laid_within(&paged, (MAX_FRAME_DRAWN, 8, tables::MAX_TABLE_REDRAWN));
        assert!(!left_out(&messages), "{messages:?}");
    }

    #[test]
    fn what_a_header_s_text_box_lays_out_and_walks_counts_towards_the_frames_bounds() {
        // A header paragraph holding a box: the box's text counts towards what headers lay
        // out, and the pieces of its lines towards what they draw and walk, though the
        // tabs draw nothing. Past either bound the header is left out, and reported.
        let document = |inlines: &dyn Fn(RunStyleId) -> Vec<Inline>| {
            document(|style| {
                let inner = Paragraph::new(style)
                    .with_props(spacing(0.0, 0.0))
                    .with_inlines(inlines(style));
                let header = holding(
                    style,
                    vec![floating_box(
                        text_box(vec![inner.into()]),
                        (200.0, 15.0),
                        (20.0, 2.0),
                    )],
                );
                vec![
                    Section::new(close_frames())
                        .with_headers(HeaderFooterSet::default().with_primary(vec![header]))
                        .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
                ]
            })
        };
        let left_out = |messages: &[String]| {
            messages
                .iter()
                .any(|message| message.starts_with("headers and footers are left out past"))
        };
        let text = |count: usize| move |style| vec![Inline::text("A".repeat(count), style)];
        let tabs = |count: usize| move |style| vec![Inline::Tab { style }; count];
        // The header's paragraph costs 1, the box 1, and its paragraph 1 and its text.
        let (laid, messages) = laid_within(
            &document(&text(10)),
            (MAX_FRAME_DRAWN, 20, tables::MAX_TABLE_REDRAWN),
        );
        assert!(!left_out(&messages), "{messages:?}");
        assert!(texts(&laid.sink[0]).contains(&"A".repeat(10)));
        let (laid, messages) = laid_within(
            &document(&text(40)),
            (MAX_FRAME_DRAWN, 20, tables::MAX_TABLE_REDRAWN),
        );
        assert!(left_out(&messages), "{messages:?}");
        assert_eq!(texts(&laid.sink[0]), ["A"]);
        // The holder's line walks its one piece, and the box's line one for each tab.
        let (_, messages) = laid_within(
            &document(&tabs(5)),
            (20, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN),
        );
        assert!(!left_out(&messages), "{messages:?}");
        let (_, messages) = laid_within(
            &document(&tabs(40)),
            (20, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN),
        );
        assert!(left_out(&messages), "{messages:?}");
    }

    #[test]
    fn the_tables_of_a_header_s_text_box_count_towards_what_headers_lay_out() {
        // A box's tables are not laid out, but each is passed over every time the box is,
        // so each counts 1. The header's paragraph costs 1, the box 1, and its paragraph 1
        // and its text 1: with 16 tables, 20, which uses up a bound of 20.
        let document = |count: usize| {
            document(move |style| {
                let table = || -> Block {
                    Table::default()
                        .with_grid([Pt(10.0)])
                        .with_rows(vec![Row::default().with_cells(vec![Cell::default()])])
                        .into()
                };
                let mut blocks = vec![lines(style, 1, spacing(0.0, 0.0))];
                blocks.extend((0..count).map(|_| table()));
                let header = holding(
                    style,
                    vec![floating_box(text_box(blocks), (200.0, 15.0), (20.0, 2.0))],
                );
                vec![
                    Section::new(close_frames())
                        .with_headers(HeaderFooterSet::default().with_primary(vec![header]))
                        .with_blocks(vec![lines(style, 1, spacing(0.0, 0.0))]),
                ]
            })
        };
        let left_out = |messages: &[String]| {
            messages
                .iter()
                .any(|message| message.starts_with("headers and footers are left out past"))
        };
        let bounds = (MAX_FRAME_DRAWN, 20, tables::MAX_TABLE_REDRAWN);
        let (_, messages) = laid_within(&document(15), bounds);
        assert!(!left_out(&messages), "{messages:?}");
        let (_, messages) = laid_within(&document(16), bounds);
        assert!(left_out(&messages), "{messages:?}");
    }

    /// A document of Word 2013 and later, in the test font at 10 pt, with one section of
    /// `page` whose footnotes go to `position`, under a separator of an exact 20 pt line
    /// holding what `separator` makes, and notes going on from the page before under one
    /// holding the continuation separator; `make` gives the section's blocks from the
    /// document, the text's style and the superscript style of the notes' numbers.
    fn with_notes(
        page: PageSetup,
        position: crate::ir::NotePosition,
        separator: fn(RunStyleId) -> Inline,
        make: impl FnOnce(&mut Document, RunStyleId, RunStyleId) -> Vec<Block>,
    ) -> Document {
        with_notes_in(CompatMode::Word2013, page, position, separator, make)
    }

    /// [`with_notes`] in compatibility mode `mode`.
    fn with_notes_in(
        mode: CompatMode,
        page: PageSetup,
        position: crate::ir::NotePosition,
        separator: fn(RunStyleId) -> Inline,
        make: impl FnOnce(&mut Document, RunStyleId, RunStyleId) -> Vec<Block>,
    ) -> Document {
        use crate::ir::{NoteKind, NoteProps, NoteSeparators, VerticalPosition};
        let mut document =
            Document::new(crate::ir::DocumentSettings::default().with_compat_mode(mode));
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let mark = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0))
                .with_vertical(VerticalPosition::Superscript),
        );
        document.set_note_separators(
            NoteKind::Footnote,
            NoteSeparators::default()
                .with_separator([holding(style, vec![separator(style)])])
                .with_continuation_separator([holding(
                    style,
                    vec![Inline::continuation_separator(style)],
                )]),
        );
        let blocks = make(&mut document, style, mark);
        document.add_section(
            Section::new(page)
                .with_footnotes(NoteProps::footnotes().with_position(position))
                .with_blocks(blocks),
        );
        document
    }

    /// Adds a footnote of `count` exact 20 pt lines of `N`, `props` spacing it, the first
    /// starting with the note's number in `mark`.
    fn footnote(
        document: &mut Document,
        (style, mark): (RunStyleId, RunStyleId),
        count: usize,
        props: ParagraphProps,
    ) -> crate::ir::NoteId {
        use crate::ir::{Note, NoteKind};
        let mut inlines = vec![Inline::note_number(mark)];
        for line in 0..count {
            if line > 0 {
                inlines.push(Inline::line_break(BreakClear::None, style));
            }
            inlines.push(Inline::text("N", style));
        }
        let paragraph = Paragraph::new(style)
            .with_props(props)
            .with_inlines(inlines);
        document.add_note(Note::new(NoteKind::Footnote, [paragraph.into()]))
    }

    /// A paragraph of exact 20 pt lines of `A`, `before` it, then `A` and the references to
    /// `notes`, then `after` it.
    fn referencing(
        style: RunStyleId,
        (before, after): (usize, usize),
        notes: &[crate::ir::NoteId],
        props: ParagraphProps,
    ) -> Block {
        let mut inlines = Vec::new();
        for _ in 0..before {
            inlines.push(Inline::text("A", style));
            inlines.push(Inline::line_break(BreakClear::None, style));
        }
        inlines.push(Inline::text("A", style));
        inlines.extend(
            notes
                .iter()
                .map(|note| Inline::note_reference(*note, false, style)),
        );
        for _ in 0..after {
            inlines.push(Inline::line_break(BreakClear::None, style));
            inlines.push(Inline::text("A", style));
        }
        Paragraph::new(style)
            .with_props(props)
            .with_inlines(inlines)
            .into()
    }

    #[test]
    fn a_footnote_goes_to_the_bottom_of_its_page_under_the_separator() {
        use crate::ir::NotePosition;
        // A body of eight 20 pt lines from 20 to 180: a line referencing a note of one line
        // leaves the note, under the separator's line, the last 40 pt. The separator is a
        // line 144 pt long where the face strikes text out (2.25 pt above the baseline at
        // 16), or as long as a narrower column; so is the continuation separator in Word
        // 2013 and later, which before is as long as the column. The note's own number is
        // its reference's, in its own style.
        let drawn = |width: f64, (mode, separator): (CompatMode, fn(RunStyleId) -> Inline)| {
            let page = setup().with_size(PageSize::new(Pt(width), Pt(200.0)));
            let document = with_notes_in(
                mode,
                page,
                NotePosition::PageBottom,
                separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                    vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
                },
            );
            let (laid, _) = laid(&document, 10);
            let pages = laid.expect("pages").pages;
            assert_eq!(pages.len(), 1);
            drawing(&pages[0])
        };
        let expected = |end: f64| {
            [
                "text A1 20 36".to_owned(),
                format!("line 20 153.75 {end} 153.75 0.5"),
                "text 1 20 172.5".to_owned(),
                "text N 23 176".to_owned(),
            ]
        };
        let newer = CompatMode::Word2013;
        let older = CompatMode::Word2010;
        for mode in [newer, older] {
            assert_eq!(drawn(300.0, (mode, Inline::separator)), expected(164.0));
            assert_eq!(drawn(140.0, (mode, Inline::separator)), expected(120.0));
        }
        let continuation = Inline::continuation_separator;
        assert_eq!(drawn(300.0, (newer, continuation)), expected(164.0));
        assert_eq!(drawn(140.0, (newer, continuation)), expected(120.0));
        assert_eq!(drawn(300.0, (older, continuation)), expected(280.0));
        assert_eq!(
            drawn(300.0, (CompatMode::Word2003, continuation)),
            expected(280.0)
        );
    }

    #[test]
    fn a_long_paragraph_of_a_footnote_costs_each_page_its_own_lines() {
        use crate::ir::{Note, NoteKind, NotePosition};
        // A paragraph of twice the lines goes on over twice the pages, and asks for the
        // heights of about twice the lines: each page for those it draws, not for all above
        // them, nor for all of the paragraph where the note ends with it.
        let asked = |count: usize, after: usize| {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, _| {
                    let content = [count, 1]
                        .into_iter()
                        .take(1 + after)
                        .map(|count| lines(style, count, spacing(0.0, 0.0)));
                    let note = document.add_note(Note::new(NoteKind::Footnote, content));
                    vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
                },
            );
            crate::lines::ADVANCED.with(|asked| asked.set(0));
            let (laid, _) = laid(&document, 1000);
            let pages = laid.expect("pages").pages.len();
            (pages, crate::lines::ADVANCED.with(std::cell::Cell::get))
        };
        for after in [0, 1] {
            let ((few, short), (many, long)) = (asked(700, after), asked(1400, after));
            assert!(few >= 100 && many + 1 >= 2 * few, "{few} {many}");
            assert!(long <= short * 5 / 2, "{after}: {short} {long}");
        }
    }

    /// Where a page's separators are drawn, and its texts with their baselines.
    type Separated = (Vec<f64>, Vec<(String, f64)>);

    /// The tops of the separators that `page` draws, and the baselines of its texts.
    fn separators_and_texts(page: &Page) -> Separated {
        let mut separators = Vec::new();
        let mut texts = Vec::new();
        for item in &page.items {
            match item {
                DisplayItem::Line(line) => separators.push(line.from.y.0),
                DisplayItem::Glyphs(run) => texts.push((
                    run.clusters.iter().map(|c| c.text.as_str()).collect(),
                    run.origin.y.0,
                )),
                _ => {}
            }
        }
        (separators, texts)
    }

    #[test]
    fn a_line_whose_footnotes_do_not_fit_below_it_moves_to_the_next_page_with_them() {
        use crate::ir::NotePosition;
        // Seven lines from 20 to 160, then `before` lines of a paragraph and a line
        // referencing a note of one line: the 40 pt of the note and its separator must fit
        // below the line too.
        let lay = |filler: usize, before: usize, widow: bool| {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                    vec![
                        lines(style, filler, spacing(0.0, 0.0)),
                        referencing(
                            style,
                            (before, 0),
                            &[note],
                            spacing(0.0, 0.0).with_widow_control(widow),
                        ),
                    ]
                },
            );
            let (laid, _) = laid(&document, 10);
            laid.expect("pages")
                .pages
                .iter()
                .map(separators_and_texts)
                .collect::<Vec<_>>()
        };
        let text = |text: &str, y: f64| (text.to_owned(), y);
        let note = (vec![153.75], [text("1", raised(176.0)), text("N", 176.0)]);
        // With room below it, the line stays.
        let pages = lay(5, 0, false);
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].0, note.0);
        assert_eq!(pages[0].1.get(5), Some(&text("A1", 136.0)));
        // Without, it moves, and its note with it: the page it leaves draws none.
        let pages = lay(7, 0, false);
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].0, [0.0; 0]);
        assert_eq!(pages[0].1.len(), 7);
        let mut second = vec![text("A1", 36.0)];
        second.extend(note.1.clone());
        assert_eq!(pages[1], (note.0.clone(), second.clone()));
        // A paragraph's lines before it stay on the page, unless widow control takes them
        // along.
        let pages = lay(6, 1, false);
        assert_eq!(pages[0].0, [0.0; 0]);
        assert_eq!(pages[0].1.len(), 7);
        assert_eq!(pages[1], (note.0.clone(), second.clone()));
        let pages = lay(6, 1, true);
        assert_eq!(pages[0].1.len(), 6);
        assert_eq!(pages[1].1.first(), Some(&text("A", 36.0)));
        assert_eq!(pages[1].1.get(1), Some(&text("A1", 56.0)));
    }

    #[test]
    fn a_line_whose_text_fits_the_body_is_not_reported_taller_for_its_spacing() {
        use crate::ir::NotePosition;
        // A line spaced at 15 lines, 172.5 pt for 11.5 pt of text, at the top of a body of
        // 160 pt, referencing a note of one exact 150 pt line, which cannot start below it
        // with its separator. Nothing moves the line further, and only the room its spacing
        // adds below its text reaches past the body, so it is not reported taller than the
        // body.
        let exact = |height: f64| {
            ParagraphProps::default()
                .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(height))))
        };
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let note = footnote(document, (style, mark), 1, exact(150.0));
                let spaced = ParagraphProps::default()
                    .with_spacing(Spacing::default().with_line(LineSpacing::Multiple(15.0)));
                vec![referencing(style, (0, 0), &[note], spaced)]
            },
        );
        let (laid, report) = laid(&document, 100);
        let laid = laid.expect("pages");
        assert_eq!(laid.pages.first().map(|page| page.fragments.len()), Some(1));
        let messages = messages(&report);
        assert!(
            !messages
                .iter()
                .any(|message| message == "a line is taller than the body of its page"),
            "{messages:?}"
        );
    }

    #[test]
    fn the_room_multiple_spacing_adds_reaches_over_the_notes_only_before_word_2013() {
        use crate::ir::NotePosition;
        // A line referencing a note of one line (20 to 40), whose separator and line take the
        // body's last 40 pt (140 to 180), an exact line of 53 pt, and a paragraph of two lines
        // spaced 3 lines, 34.5 pt each for 11.5 pt of text, without widow control, then a
        // line: the text of the second spaced line (127.5 to 162) ends 1 pt above the notes,
        // and the room its spacing adds reaches 22 pt over them, as in case 05 of
        // `E-line-multiple-foot` (#717). Word 2010 keeps the line, and the notes where they
        // are, the separator 13.75 pt down their room; Word 2013 and later move the line to
        // the next page. Without the note, the paragraph 40 pt lower, the text of its second
        // line ending 1 pt above the bottom of the body, stays in every mode, the room
        // reaching past the body.
        let exact = |height: f64| {
            ParagraphProps::default()
                .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(height))))
        };
        let spaced = ParagraphProps::default()
            .with_spacing(Spacing::default().with_line(LineSpacing::Multiple(3.0)))
            .with_widow_control(false);
        let lay = |mode: CompatMode, noted: bool| {
            let document = with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let (first, filler) = if noted {
                        let note = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                        let first = referencing(style, (0, 0), &[note], spacing(0.0, 0.0));
                        (first, 53.0)
                    } else {
                        (lines(style, 1, spacing(0.0, 0.0)), 93.0)
                    };
                    vec![
                        first,
                        lines(style, 1, exact(filler)),
                        lines(style, 2, spaced.clone()),
                        lines(style, 1, spacing(0.0, 0.0)),
                    ]
                },
            );
            let (laid, _) = laid(&document, 10);
            laid.expect("pages")
                .pages
                .iter()
                .map(|page| {
                    let fragments: Vec<_> = page
                        .fragments
                        .iter()
                        .map(|fragment| (fragment.paragraph, fragment.lines.clone()))
                        .collect();
                    (fragments, separators_and_texts(page))
                })
                .collect::<Vec<_>>()
        };
        let note = |page: &(Vec<(usize, Range<usize>)>, Separated)| {
            let (separators, texts) = &page.1;
            let line = texts.iter().find(|(text, _)| text == "N").map(|at| at.1);
            (separators.clone(), line)
        };
        let fragments = |page: &(Vec<(usize, Range<usize>)>, Separated)| page.0.clone();
        let kept = vec![(0, 0..1), (1, 0..1), (2, 0..2)];
        let older = lay(CompatMode::Word2010, true);
        assert_eq!(older.len(), 2);
        assert_eq!(fragments(&older[0]), kept);
        assert_eq!(note(&older[0]), (vec![153.75], Some(176.0)));
        assert_eq!(fragments(&older[1]), [(3, 0..1)]);
        let newer = lay(CompatMode::Word2013, true);
        assert_eq!(newer.len(), 2);
        assert_eq!(fragments(&newer[0]), [(0, 0..1), (1, 0..1), (2, 0..1)]);
        assert_eq!(note(&newer[0]), (vec![153.75], Some(176.0)));
        assert_eq!(fragments(&newer[1]), [(2, 1..2), (3, 0..1)]);
        for mode in [CompatMode::Word2013, CompatMode::Word2010] {
            let pages = lay(mode, false);
            assert_eq!(pages.len(), 2, "{mode:?}");
            assert_eq!(fragments(&pages[0]), kept, "{mode:?}");
            assert_eq!(fragments(&pages[1]), [(3, 0..1)], "{mode:?}");
        }
    }

    #[test]
    fn footnotes_stack_in_the_order_of_their_references_once_each() {
        use crate::ir::NotePosition;
        // A line references a note of one line with 10 pt of space before it, then one of
        // two lines; the next line a note whose custom mark is the text after it; the line
        // after that the first note again. Under the separator (70 to 90), 10 pt, then the
        // notes in that order (100 to 120, 120 to 160, 160 to 180), the custom mark's with
        // no number; the third line, which no room is left for, goes to the next page with
        // its note's number, and takes no note there.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let long = footnote(document, (style, mark), 2, spacing(0.0, 0.0));
                let spaced = footnote(document, (style, mark), 1, spacing(10.0, 0.0));
                let custom = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                vec![
                    referencing(style, (0, 0), &[spaced, long], spacing(0.0, 0.0)),
                    holding(
                        style,
                        vec![
                            Inline::text("A", style),
                            Inline::note_reference(custom, true, style),
                            Inline::text("*", style),
                        ],
                    ),
                    referencing(style, (0, 0), &[spaced], spacing(0.0, 0.0)),
                ]
            },
        );
        let (laid, _) = laid(&document, 10);
        let pages: Vec<_> = laid
            .expect("pages")
            .pages
            .iter()
            .map(separators_and_texts)
            .collect();
        let text = |text: &str, y: f64| (text.to_owned(), y);
        assert_eq!(
            pages,
            [
                (
                    vec![83.75],
                    vec![
                        text("A1", 36.0),
                        text("2", 36.0),
                        text("A", 56.0),
                        text("*", 56.0),
                        text("1", raised(116.0)),
                        text("N", 116.0),
                        text("2", raised(136.0)),
                        text("N", 136.0),
                        text("N", 156.0),
                        text("N", 176.0),
                    ]
                ),
                (vec![], vec![text("A1", 36.0)]),
            ]
        );
    }

    /// The separators and texts of the pages `document` is laid out on, and the messages of
    /// its report.
    fn noted_pages(document: &Document) -> (Vec<Separated>, Vec<String>) {
        let (result, report) = laid(document, 10);
        let pages = result
            .expect("pages")
            .pages
            .iter()
            .map(separators_and_texts)
            .collect();
        (pages, messages(&report))
    }

    /// `text` with its baseline at `y`.
    fn at(text: &str, y: f64) -> (String, f64) {
        (text.to_owned(), y)
    }

    /// The baseline of a note's number in a line whose baseline is at `line`: 3.5 pt above
    /// it, the rise of a superscript of the test font at 10 pt (`display::rise_at`).
    fn raised(line: f64) -> f64 {
        line - 3.5
    }

    #[test]
    fn a_footnote_that_does_not_fit_below_its_line_is_cut_and_goes_on_on_the_next_page() {
        use crate::ir::NotePosition;
        // A line (20 to 40), then a line (40 to 60) referencing a note of nine lines and one
        // of one line, then another line of its paragraph, without widow control, and a
        // paragraph of one line. Below the line, five lines of the first note fit under the
        // separator and fill the page. The paragraph's next line and the next paragraph go
        // to the next page, with the four other lines of the note under the continuation
        // separator, then the second note.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let long = footnote(document, (style, mark), 9, spacing(0.0, 0.0));
                let short = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                vec![
                    lines(style, 1, spacing(0.0, 0.0)),
                    referencing(
                        style,
                        (0, 1),
                        &[long, short],
                        spacing(0.0, 0.0).with_widow_control(false),
                    ),
                    lines(style, 1, spacing(0.0, 0.0)),
                ]
            },
        );
        let (pages, messages) = noted_pages(&document);
        let note =
            |from: f64, count: u32| (0..count).map(move |n| at("N", from + 20.0 * f64::from(n)));
        let mut first = vec![at("A", 36.0), at("A1", 56.0), at("2", 56.0)];
        first.push(at("1", raised(96.0)));
        first.extend(note(96.0, 5));
        let mut second = vec![at("A", 36.0), at("A", 56.0)];
        second.extend(note(96.0, 4));
        second.extend([at("2", raised(176.0)), at("N", 176.0)]);
        assert_eq!(pages, [(vec![73.75], first), (vec![73.75], second)]);
        assert!(
            !messages.iter().any(|m| m.contains("footnote")),
            "{messages:?}"
        );
    }

    #[test]
    fn a_footnote_s_widow_control_decides_where_it_is_cut_or_else_its_line_moves() {
        use crate::ir::NotePosition;
        // Five lines (20 to 120), then a line (120 to 140) referencing a note of three lines,
        // which leaves room for the separator and one line of the note: with widow control
        // the note is not cut there, without it is. The line then goes to the next page with
        // the note, in every mode (`E-footnote-no-room.docx` and `-14`, cases 02 and 04).
        let document = |mode: CompatMode, widow: bool, filler: usize| {
            with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let props = spacing(0.0, 0.0).with_widow_control(widow);
                    let note = footnote(document, (style, mark), 3, props);
                    vec![
                        lines(style, filler, spacing(0.0, 0.0)),
                        referencing(style, (0, 0), &[note], spacing(0.0, 0.0)),
                    ]
                },
            )
        };
        let lay = |mode: CompatMode, widow: bool| {
            let document = with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let props = spacing(0.0, 0.0).with_widow_control(widow);
                    let note = footnote(document, (style, mark), 3, props);
                    vec![
                        lines(style, 5, spacing(0.0, 0.0)),
                        referencing(style, (0, 0), &[note], spacing(0.0, 0.0)),
                    ]
                },
            );
            noted_pages(&document).0
        };
        let filler = || (0..5).map(|n| at("A", 36.0 + 20.0 * f64::from(n)));
        let whole = [
            at("1", raised(136.0)),
            at("N", 136.0),
            at("N", 156.0),
            at("N", 176.0),
        ];
        let moved = lay(CompatMode::Word2013, true);
        let mut second = vec![at("A1", 36.0)];
        second.extend(whole.clone());
        assert_eq!(
            moved,
            [(vec![], filler().collect()), (vec![113.75], second)]
        );
        assert_eq!(lay(CompatMode::Word2010, true), moved);
        let cut = lay(CompatMode::Word2013, false);
        let mut first: Vec<_> = filler().collect();
        first.extend([at("A1", 136.0), at("1", raised(176.0)), at("N", 176.0)]);
        assert_eq!(
            cut,
            [
                (vec![153.75], first.clone()),
                (vec![133.75], vec![at("N", 156.0), at("N", 176.0)])
            ]
        );
        // Without widow control Word 2010 cuts it too.
        assert_eq!(lay(CompatMode::Word2010, false), cut);
        // Where each page's separator ends: the continuation separator above the notes
        // that go on is as long as the column in Word 2010.
        let ends = |document: &Document| {
            let (laid, _) = laid(document, 10);
            laid.expect("pages")
                .pages
                .iter()
                .map(|page| {
                    page.items
                        .iter()
                        .filter_map(|item| match item {
                            DisplayItem::Line(line) => Some(line.to.x.0),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ends(&document(CompatMode::Word2010, true, 5)),
            [vec![], vec![164.0]]
        );
        assert_eq!(
            ends(&document(CompatMode::Word2010, false, 5)),
            [vec![164.0], vec![280.0]]
        );
        assert_eq!(
            ends(&document(CompatMode::Word2013, false, 5)),
            [vec![164.0], vec![164.0]]
        );
        // With room for two lines of the note, widow control would leave one on the next
        // page: it is not cut there either.
        let two = noted_pages(&document(CompatMode::Word2013, true, 4)).0;
        assert_eq!(two.len(), 2);
        assert_eq!(two[0].0, [0.0; 0]);
        let two = noted_pages(&document(CompatMode::Word2013, false, 4)).0;
        assert_eq!(two[0].0, [133.75]);
        assert_eq!(two[1].1, [at("N", 176.0)]);
    }

    #[test]
    fn a_footnote_s_widow_control_holds_on_each_page_it_goes_on_to() {
        use crate::ir::{NoteKind, NotePosition, NoteSeparators};
        // A line (20 to 40) referencing a note of five exact 60 pt lines, with widow control,
        // under a continuation separator with 10 pt after it. Two lines fit below the line
        // and stay; on the next page, under the continuation separator and its space after,
        // two of the other three would fit, but widow control leaves two for the page
        // after, so one goes there.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let continuation = Paragraph::new(style)
                    .with_props(spacing(0.0, 10.0))
                    .with_inlines([Inline::continuation_separator(style)]);
                document.set_note_separators(
                    NoteKind::Footnote,
                    NoteSeparators::default()
                        .with_separator([holding(style, vec![Inline::separator(style)])])
                        .with_continuation_separator([continuation.into()]),
                );
                let tall = ParagraphProps::default()
                    .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(60.0))));
                let note = footnote(document, (style, mark), 5, tall);
                vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
            },
        );
        let (pages, _) = noted_pages(&document);
        assert_eq!(
            pages,
            [
                (
                    vec![53.75],
                    vec![
                        at("A1", 36.0),
                        at("1", raised(108.0)),
                        at("N", 108.0),
                        at("N", 168.0)
                    ]
                ),
                (vec![103.75], vec![at("N", 168.0)]),
                (vec![43.75], vec![at("N", 108.0), at("N", 168.0)]),
            ]
        );
    }

    #[test]
    fn the_paragraph_after_a_cut_footnote_goes_to_the_next_page() {
        use crate::ir::NotePosition;
        // Three lines (20 to 80), then a line (80 to 100) referencing a note of four lines
        // with widow control: of the three that fit below the line, two stay, leaving 20 pt
        // above the notes (100 to 120). They stay empty: the next line of the paragraph,
        // which has no widow control, goes to the next page, as does the paragraph after it,
        // or a table (`E-footnote-cut-lines.docx` and `-14`).
        let lay = |after: usize, next: fn(RunStyleId) -> Vec<Block>| {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), 4, spacing(0.0, 0.0));
                    let mut blocks = vec![
                        lines(style, 3, spacing(0.0, 0.0)),
                        referencing(
                            style,
                            (0, after),
                            &[note],
                            spacing(0.0, 0.0).with_widow_control(false),
                        ),
                    ];
                    blocks.extend(next(style));
                    blocks
                },
            );
            noted_pages(&document).0
        };
        let mut first: Vec<_> = (0..3)
            .map(|n| at("A", 36.0 + 20.0 * f64::from(n)))
            .collect();
        first.extend([
            at("A1", 96.0),
            at("1", raised(156.0)),
            at("N", 156.0),
            at("N", 176.0),
        ]);
        let expected = [
            (vec![133.75], first),
            (
                vec![133.75],
                vec![at("A", 36.0), at("N", 156.0), at("N", 176.0)],
            ),
        ];
        assert_eq!(
            lay(0, |style| vec![lines(style, 1, spacing(0.0, 0.0))]),
            expected
        );
        assert_eq!(lay(0, |style| vec![table_of(style, 1, false)]), expected);
        assert_eq!(lay(1, |_| Vec::new()), expected);
    }

    #[test]
    fn the_continuation_notice_goes_under_the_part_of_a_footnote_cut() {
        use crate::ir::{NoteKind, NotePosition, NoteSeparators};
        // As in the first case of the cut above, with a notice of one line with 10 pt
        // before it: under the separator (70 to 90), three lines of the note, the space and
        // the notice (160 to 180) fill the page; the next page has the six others, and no
        // notice.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let line = |inline: Inline| [holding(style, vec![inline])];
                document.set_note_separators(
                    NoteKind::Footnote,
                    NoteSeparators::default()
                        .with_separator(line(Inline::separator(style)))
                        .with_continuation_separator(line(Inline::continuation_separator(style)))
                        .with_continuation_notice([Paragraph::new(style)
                            .with_props(spacing(10.0, 0.0))
                            .with_inlines([Inline::text("C", style)])
                            .into()]),
                );
                let note = footnote(document, (style, mark), 9, spacing(0.0, 0.0));
                vec![
                    lines(style, 1, spacing(0.0, 0.0)),
                    referencing(style, (0, 0), &[note], spacing(0.0, 0.0)),
                ]
            },
        );
        let (pages, _) = noted_pages(&document);
        let note =
            |from: f64, count: u32| (0..count).map(move |n| at("N", from + 20.0 * f64::from(n)));
        let mut first = vec![at("A", 36.0), at("A1", 56.0), at("1", raised(106.0))];
        first.extend(note(106.0, 3));
        first.push(at("C", 176.0));
        assert_eq!(
            pages,
            [(vec![83.75], first), (vec![53.75], note(76.0, 6).collect())]
        );
    }

    #[test]
    fn a_footnote_longer_than_a_page_goes_on_over_pages_that_take_no_text() {
        use crate::ir::NotePosition;
        // A line (20 to 40) referencing a note of twenty lines, then a line and a table of
        // two rows, or the table alone: six lines of the note fill the first page, seven the
        // second, which takes no text, and seven the third, whose body they fill; what
        // follows waits for the fourth.
        for line in [true, false] {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), 20, spacing(0.0, 0.0));
                    let mut blocks = vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))];
                    if line {
                        blocks.push(lines(style, 1, spacing(0.0, 0.0)));
                    }
                    blocks.push(table_of(style, 2, false));
                    blocks
                },
            );
            let (pages, messages) = noted_pages(&document);
            let count =
                |page: &Separated, text: &str| page.1.iter().filter(|(t, _)| t == text).count();
            assert_eq!(
                pages.iter().map(|page| page.0.clone()).collect::<Vec<_>>(),
                [vec![53.75], vec![33.75], vec![33.75], vec![]]
            );
            assert_eq!(
                pages
                    .iter()
                    .map(|page| count(page, "N"))
                    .collect::<Vec<_>>(),
                [6, 7, 7, 0]
            );
            assert_eq!(
                pages
                    .iter()
                    .map(|page| count(page, "A"))
                    .collect::<Vec<_>>(),
                [0, 0, 0, if line { 3 } else { 2 }]
            );
            assert!(
                !messages.iter().any(|m| m.contains("footnote")),
                "{messages:?}"
            );
        }
    }

    #[test]
    fn text_that_does_not_fit_beside_the_rest_of_a_footnote_moves_on_whole() {
        use crate::ir::NotePosition;
        // A line (20 to 40) referencing a note of twelve lines, six on the first page and
        // six on the second, which leave it 20 pt (20 to 40): a paragraph of three lines kept
        // together, without widow control, moves to the third page, as it would from a page
        // with text.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let note = footnote(document, (style, mark), 12, spacing(0.0, 0.0));
                let kept = spacing(0.0, 0.0)
                    .with_keep_lines(true)
                    .with_widow_control(false);
                vec![
                    referencing(style, (0, 0), &[note], spacing(0.0, 0.0)),
                    lines(style, 3, kept),
                ]
            },
        );
        let (pages, _) = noted_pages(&document);
        assert_eq!(pages.len(), 3);
        assert_eq!(pages[1].0, [53.75]);
        assert!(!pages[1].1.iter().any(|(text, _)| text == "A"));
        assert_eq!(
            pages[2],
            (vec![], vec![at("A", 36.0), at("A", 56.0), at("A", 76.0)])
        );
    }

    #[test]
    fn a_line_of_a_footnote_taller_than_a_page_runs_past_its_bottom_and_is_reported() {
        use crate::ir::NotePosition;
        const PAST: &str =
            "a line or table of a footnote taller than the body of its page runs past its bottom";
        // A line alone on its page referencing a note of one exact 200 pt line, taller than
        // the body's 160: nothing moves the line, which is not reported, so the note goes
        // on the next page, where it starts under the continuation separator (20 to 40)
        // and runs past the bottom; no notice goes under it, since it ends there.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let line = |inline: Inline| [holding(style, vec![inline])];
                document.set_note_separators(
                    crate::ir::NoteKind::Footnote,
                    crate::ir::NoteSeparators::default()
                        .with_separator(line(Inline::separator(style)))
                        .with_continuation_separator(line(Inline::continuation_separator(style)))
                        .with_continuation_notice(line(Inline::text("C", style))),
                );
                let tall = ParagraphProps::default()
                    .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(200.0))));
                let note = footnote(document, (style, mark), 1, tall);
                vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
            },
        );
        let (pages, messages) = noted_pages(&document);
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0], (vec![], vec![at("A1", 36.0)]));
        assert_eq!(pages[1].0, [33.75]);
        assert_eq!(pages[1].1.last(), Some(&at("N", 200.0)));
        assert_eq!(
            messages.iter().filter(|m| *m == PAST).count(),
            1,
            "{messages:?}"
        );
        assert!(
            !messages
                .iter()
                .any(|m| m.starts_with("a line is taller") || m.contains("continuation notice")),
            "{messages:?}"
        );
    }

    #[test]
    fn a_footnote_is_cut_between_its_parts_and_never_within_a_table() {
        use crate::ir::{Note, NoteKind, NotePosition};
        // Two lines (20 to 60), then a line (60 to 80) referencing a note of a paragraph of
        // three lines and a table of two rows, or of a paragraph of two lines and one of
        // three with 10 pt before it, with widow control. Below the line, under the
        // separator, the first paragraph fits, and the table does not, or but one line of
        // the second paragraph does: the note is cut after its first paragraph, and the rest
        // goes on under the continuation separator, the second paragraph's space before
        // with it.
        let lay = |rest: fn(RunStyleId) -> Block, first: usize| {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let mut inlines = vec![Inline::note_number(mark)];
                    for line in 0..first {
                        if line > 0 {
                            inlines.push(Inline::line_break(BreakClear::None, style));
                        }
                        inlines.push(Inline::text("N", style));
                    }
                    let paragraph = Paragraph::new(style)
                        .with_props(spacing(0.0, 0.0))
                        .with_inlines(inlines);
                    let note = document.add_note(Note::new(
                        NoteKind::Footnote,
                        [paragraph.into(), rest(style)],
                    ));
                    vec![
                        lines(style, 2, spacing(0.0, 0.0)),
                        referencing(style, (0, 0), &[note], spacing(0.0, 0.0)),
                    ]
                },
            );
            noted_pages(&document).0
        };
        let text: Vec<_> = (0..2)
            .map(|n| at("A", 36.0 + 20.0 * f64::from(n)))
            .collect();
        let mut first = text.clone();
        first.extend([
            at("A1", 76.0),
            at("1", raised(136.0)),
            at("N", 136.0),
            at("N", 156.0),
            at("N", 176.0),
        ]);
        assert_eq!(
            lay(|style| table_of(style, 2, false), 3),
            [
                (vec![113.75], first),
                (vec![133.75], vec![at("A", 156.0), at("A", 176.0)])
            ]
        );
        let mut first = text;
        first.extend([
            at("A1", 76.0),
            at("1", raised(156.0)),
            at("N", 156.0),
            at("N", 176.0),
        ]);
        let three = |style| {
            Paragraph::new(style)
                .with_props(spacing(10.0, 0.0))
                .with_inlines([
                    Inline::text("N", style),
                    Inline::line_break(BreakClear::None, style),
                    Inline::text("N", style),
                    Inline::line_break(BreakClear::None, style),
                    Inline::text("N", style),
                ])
                .into()
        };
        assert_eq!(
            lay(three, 2),
            [
                (vec![133.75], first),
                (
                    vec![103.75],
                    vec![at("N", 136.0), at("N", 156.0), at("N", 176.0)]
                )
            ]
        );
    }

    #[test]
    fn a_blank_page_takes_none_of_a_footnote_that_goes_on() {
        use crate::ir::{NotePosition, SectionStart};
        // A line (20 to 40), then one (40 to 60) referencing a note of nine lines, five of
        // which fit below it on page 1; the next section starts on an odd page, so page 2
        // is blank, and the four other lines go on on page 3.
        let mut text = None;
        let mut document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                text = Some(style);
                let note = footnote(document, (style, mark), 9, spacing(0.0, 0.0));
                vec![
                    lines(style, 1, spacing(0.0, 0.0)),
                    referencing(style, (0, 0), &[note], spacing(0.0, 0.0)),
                ]
            },
        );
        let style = text.expect("the text's style");
        document.add_section(
            Section::new(setup())
                .with_start(SectionStart::OddPage)
                .with_blocks([lines(style, 1, spacing(0.0, 0.0))]),
        );
        let (pages, _) = noted_pages(&document);
        assert_eq!(pages.len(), 3);
        assert_eq!(pages[0].0, [73.75]);
        assert_eq!(pages[1], (vec![], vec![]));
        let mut third = vec![at("A", 36.0)];
        third.extend((0..4).map(|n| at("N", 116.0 + 20.0 * f64::from(n))));
        assert_eq!(pages[2], (vec![93.75], third));
    }

    #[test]
    fn a_keep_chain_beside_the_rest_of_a_cut_footnote_moves_past_its_page() {
        use crate::ir::NotePosition;
        // Three lines (20 to 80), then a line (80 to 100) referencing a note of nine lines,
        // three of which fit below it; then a paragraph kept with the next, which goes to
        // the next page, under the six other lines, and the next, which does not fit there.
        // The two move on to the page after, together, as from a page with text, leaving
        // the rest of the note alone on its page, as Word's render of
        // `E-footnote-rest-beside-text.docx` does in case 02 (#728). So they do past a page
        // that holds only the middle of a note of nineteen lines from the line alone: six of
        // its lines on page 1, seven on page 2 and six on page 3, beside which the second
        // paragraph does not fit.
        let lay = |filler: usize, count: usize| {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), count, spacing(0.0, 0.0));
                    let mut blocks = Vec::new();
                    if filler > 0 {
                        blocks.push(lines(style, filler, spacing(0.0, 0.0)));
                    }
                    blocks.extend([
                        referencing(style, (0, 0), &[note], spacing(0.0, 0.0)),
                        lines(style, 1, spacing(0.0, 0.0).with_keep_next(true)),
                        lines(style, 1, spacing(0.0, 0.0)),
                    ]);
                    blocks
                },
            );
            noted_pages(&document)
        };
        let notes = |page: &Separated| page.1.iter().filter(|(t, _)| t == "N").count();
        let texts = |page: &Separated| page.1.iter().filter(|(t, _)| t == "A").count();
        let chain = (vec![], vec![at("A", 36.0), at("A", 56.0)]);
        let (pages, messages) = lay(3, 9);
        assert_eq!(pages.len(), 3);
        assert_eq!((pages[0].0.clone(), notes(&pages[0])), (vec![113.75], 3));
        assert_eq!((pages[1].0.clone(), notes(&pages[1])), (vec![53.75], 6));
        assert_eq!(texts(&pages[1]), 0, "{pages:?}");
        assert_eq!(pages[2], chain);
        assert!(
            !messages.iter().any(|m| m.contains("split")),
            "{messages:?}"
        );
        let (pages, messages) = lay(0, 19);
        assert_eq!(pages.iter().map(notes).collect::<Vec<_>>(), [6, 7, 6, 0]);
        assert_eq!(pages.iter().map(texts).collect::<Vec<_>>(), [0, 0, 0, 2]);
        assert_eq!(pages.get(3), Some(&chain));
        assert!(
            !messages.iter().any(|m| m.contains("split")),
            "{messages:?}"
        );
    }

    #[test]
    fn a_paragraph_that_starts_past_the_rest_of_a_footnote_drops_its_space_above() {
        use crate::ir::NotePosition;
        // A line referencing a note of fifteen lines: six on page 1, seven on page 2, two on
        // page 3, which leave 100 pt there. A paragraph with 50 pt before it starts a section,
        // or before Word 2013 a page, on page 2, which takes no text: it goes on page 3
        // without that space, as at the top of any page that is not its section's first, and
        // with the two paragraphs it is kept with, 60 pt in all.
        for mode in [CompatMode::Word2013, CompatMode::Word2010] {
            let sections = mode == CompatMode::Word2013;
            let mut chain = Vec::new();
            let mut document = with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), 15, spacing(0.0, 0.0));
                    let first = spacing(50.0, 0.0).with_page_break_before(!sections);
                    chain = vec![
                        lines(style, 1, first.with_keep_next(true)),
                        lines(style, 1, spacing(0.0, 0.0).with_keep_next(true)),
                        lines(style, 1, spacing(0.0, 0.0)),
                    ];
                    let mut blocks = vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))];
                    if !sections {
                        blocks.append(&mut chain);
                    }
                    blocks
                },
            );
            if sections {
                document.add_section(Section::new(setup()).with_blocks(chain));
            }
            let (pages, _) = noted_pages(&document);
            let texts = |page: &Separated| {
                let text = page.1.iter().filter(|(text, _)| text == "A");
                text.map(|(_, y)| *y).collect::<Vec<_>>()
            };
            let texts: Vec<_> = pages.iter().map(texts).collect();
            assert_eq!(texts, [vec![], vec![], vec![36.0, 56.0, 76.0]], "{mode:?}");
        }
    }

    #[test]
    fn a_note_that_goes_on_stays_placed_when_the_page_of_its_rest_is_dropped() {
        use crate::ir::NotePosition;
        // As above, with the last paragraph referencing the cut note again: when the chain
        // goes back to move to page 3, the note stays on page 1, its rest on page 2, so that
        // the second reference brings no note of its own on page 3.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let note = footnote(document, (style, mark), 9, spacing(0.0, 0.0));
                vec![
                    lines(style, 3, spacing(0.0, 0.0)),
                    referencing(style, (0, 0), &[note], spacing(0.0, 0.0)),
                    lines(style, 1, spacing(0.0, 0.0).with_keep_next(true)),
                    referencing(style, (0, 0), &[note], spacing(0.0, 0.0)),
                ]
            },
        );
        let (pages, _) = noted_pages(&document);
        let notes = |page: &Separated| page.1.iter().filter(|(t, _)| t == "N").count();
        assert_eq!(pages.len(), 3);
        assert_eq!(pages.iter().map(notes).collect::<Vec<_>>(), [3, 6, 0]);
        assert_eq!(pages[2].0, [0.0; 0]);
    }

    #[test]
    fn a_footnote_going_on_takes_what_fits_where_widow_control_allows_no_cut() {
        use crate::ir::NotePosition;
        // A line alone on its page (20 to 40) referencing a note of three exact 60 pt lines
        // with widow control: below the line, widow control allows no cut of the two that
        // fit, and nothing moves the line, so the note goes on the next page. There two of
        // its lines fit under the continuation separator and widow control still allows no
        // cut: as nothing moves them further, both stay, and the third goes on.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let tall = ParagraphProps::default()
                    .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(60.0))));
                let note = footnote(document, (style, mark), 3, tall);
                vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
            },
        );
        let (pages, _) = noted_pages(&document);
        assert_eq!(
            pages,
            [
                (vec![], vec![at("A1", 36.0)]),
                (
                    vec![53.75],
                    vec![at("1", raised(108.0)), at("N", 108.0), at("N", 168.0)]
                ),
                (vec![113.75], vec![at("N", 168.0)]),
            ]
        );
    }

    #[test]
    fn a_note_after_one_that_goes_on_goes_on_again_where_it_cannot_start() {
        use crate::ir::NotePosition;
        // A line (20 to 40), then one (40 to 60) referencing a note of eleven lines and one
        // of three with widow control: five lines of the first fit on page 1, the second
        // goes on wholly. On page 2 the other six lines of the first leave room for one of
        // the second, which widow control does not cut: it goes on wholly again, to page 3.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let long = footnote(document, (style, mark), 11, spacing(0.0, 0.0));
                let short = footnote(document, (style, mark), 3, spacing(0.0, 0.0));
                vec![
                    lines(style, 1, spacing(0.0, 0.0)),
                    referencing(style, (0, 0), &[long, short], spacing(0.0, 0.0)),
                ]
            },
        );
        let (pages, _) = noted_pages(&document);
        let note =
            |from: f64, count: u32| (0..count).map(move |n| at("N", from + 20.0 * f64::from(n)));
        let mut first = vec![at("A", 36.0), at("A1", 56.0), at("2", 56.0)];
        first.push(at("1", raised(96.0)));
        first.extend(note(96.0, 5));
        let mut third = vec![at("2", raised(136.0))];
        third.extend(note(136.0, 3));
        assert_eq!(
            pages,
            [
                (vec![73.75], first),
                (vec![53.75], note(76.0, 6).collect()),
                (vec![113.75], third),
            ]
        );
    }

    #[test]
    fn a_keep_rule_moving_a_cut_footnote_s_line_leaves_the_notes_before_it_as_they_were() {
        use crate::ir::{NoteKind, NotePosition, NoteSeparators};
        // A line (20 to 40) referencing a note of one line, then one (40 to 60), kept with
        // the next paragraph, referencing a note of nine lines, which is cut under the first
        // note with the continuation notice below it. The next paragraph goes to page 2, so
        // the two move there: page 1 keeps the first note at the bottom of its body (160 to
        // 180), with no notice, and page 2 has the cut, with the notice.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let line = |inline: Inline| [holding(style, vec![inline])];
                document.set_note_separators(
                    NoteKind::Footnote,
                    NoteSeparators::default()
                        .with_separator(line(Inline::separator(style)))
                        .with_continuation_separator(line(Inline::continuation_separator(style)))
                        .with_continuation_notice(line(Inline::text("C", style))),
                );
                let short = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                let long = footnote(document, (style, mark), 9, spacing(0.0, 0.0));
                vec![
                    referencing(style, (0, 0), &[short], spacing(0.0, 0.0)),
                    referencing(
                        style,
                        (0, 0),
                        &[long],
                        spacing(0.0, 0.0).with_keep_next(true),
                    ),
                    lines(style, 1, spacing(0.0, 0.0)),
                ]
            },
        );
        let (pages, _) = noted_pages(&document);
        let count = |page: &Separated, text: &str| page.1.iter().filter(|(t, _)| t == text).count();
        assert_eq!(pages.len(), 3);
        assert_eq!(
            pages[0],
            (
                vec![153.75],
                vec![at("A1", 36.0), at("1", raised(176.0)), at("N", 176.0)]
            )
        );
        assert_eq!(
            (
                pages[1].0.clone(),
                count(&pages[1], "N"),
                count(&pages[1], "C")
            ),
            (vec![53.75], 5, 1)
        );
        assert_eq!(
            (
                pages[2].0.clone(),
                count(&pages[2], "N"),
                count(&pages[2], "C")
            ),
            (vec![93.75], 4, 0)
        );
    }

    /// The separators of footnotes, the continuation separator and a continuation notice of
    /// one line holding `C`, spaced by `props`.
    fn with_notice(document: &mut Document, style: RunStyleId, props: ParagraphProps) {
        use crate::ir::{NoteKind, NoteSeparators};
        let line = |inline: Inline| [holding(style, vec![inline])];
        let notice = Paragraph::new(style)
            .with_props(props)
            .with_inlines([Inline::text("C", style)]);
        document.set_note_separators(
            NoteKind::Footnote,
            NoteSeparators::default()
                .with_separator(line(Inline::separator(style)))
                .with_continuation_separator(line(Inline::continuation_separator(style)))
                .with_continuation_notice([notice.into()]),
        );
    }

    #[test]
    fn a_page_takes_no_line_after_the_block_of_a_note_it_cuts() {
        use crate::ir::NotePosition;
        // A line (20 to 40), then a paragraph without widow control of three lines: the
        // second (60 to 80) references a note of nine lines, the third (80 to 100) one of one
        // line, then a paragraph of one line. Under the second line four lines of the note
        // fit; the third line goes to the next page with its note, in every mode. With widow
        // control the three lines are one block, whose notes go under the third: three lines
        // of the first note fit there, and the second goes wholly to the next page (page 14
        // of `business/form-ec-state-aid-notification-el`; the Word sweep's family 5, #727).
        let lay = |mode: CompatMode, widow: bool| {
            let document = with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let long = footnote(document, (style, mark), 9, spacing(0.0, 0.0));
                    let short = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                    let paragraph = Paragraph::new(style)
                        .with_props(spacing(0.0, 0.0).with_widow_control(widow))
                        .with_inlines([
                            Inline::text("A", style),
                            Inline::line_break(BreakClear::None, style),
                            Inline::text("B", style),
                            Inline::note_reference(long, false, style),
                            Inline::line_break(BreakClear::None, style),
                            Inline::text("C", style),
                            Inline::note_reference(short, false, style),
                        ]);
                    vec![
                        lines(style, 1, spacing(0.0, 0.0)),
                        paragraph.into(),
                        lines(style, 1, spacing(0.0, 0.0)),
                    ]
                },
            );
            noted_pages(&document).0
        };
        let note =
            |from: f64, count: u32| (0..count).map(move |n| at("N", from + 20.0 * f64::from(n)));
        let mut first = vec![at("A", 36.0), at("A", 56.0), at("B1", 76.0), at("C2", 96.0)];
        first.push(at("1", raised(136.0)));
        first.extend(note(136.0, 3));
        let mut second: Vec<_> = note(56.0, 6).collect();
        second.extend([at("2", raised(176.0)), at("N", 176.0)]);
        let block = [
            (vec![113.75], first),
            (vec![33.75], second),
            (vec![], vec![at("A", 36.0)]),
        ];
        let mut first = vec![at("A", 36.0), at("A", 56.0), at("B1", 76.0)];
        first.push(at("1", raised(116.0)));
        first.extend(note(116.0, 4));
        let mut second = vec![at("C2", 36.0)];
        second.extend(note(76.0, 5));
        second.extend([at("2", raised(176.0)), at("N", 176.0)]);
        let lines = [
            (vec![93.75], first),
            (vec![53.75], second),
            (vec![], vec![at("A", 36.0)]),
        ];
        for mode in [CompatMode::Word2013, CompatMode::Word2010] {
            assert_eq!(lay(mode, true), block, "{mode:?}");
            assert_eq!(lay(mode, false), lines, "{mode:?}");
        }
    }

    #[test]
    fn the_rest_of_a_footnote_on_a_narrower_page_is_laid_out_at_its_width() {
        use crate::ir::{Note, NoteKind, NotePosition};
        // A line referencing a note of one paragraph of sixty words, cut on page 1, whose
        // body is 260 pt wide; the next section's body is 100 pt wide (100 to 200). The rest
        // of the note goes on there at that width, within the body, from the start of the
        // line its cut falls in, which is reported where that line starts elsewhere there.
        let mut text = None;
        let mut document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                text = Some(style);
                let mut inlines = vec![Inline::note_number(mark)];
                inlines.extend((0..60).map(|n| Inline::text(format!(" W{n:02}"), style)));
                let paragraph = Paragraph::new(style)
                    .with_props(spacing(0.0, 0.0))
                    .with_inlines(inlines);
                let note = document.add_note(Note::new(NoteKind::Footnote, [paragraph.into()]));
                vec![
                    lines(style, 4, spacing(0.0, 0.0)),
                    referencing(style, (0, 0), &[note], spacing(0.0, 0.0)),
                ]
            },
        );
        let style = text.expect("the text's style");
        let narrow = setup().with_margins(
            Margins::default()
                .with_top(Pt(20.0))
                .with_bottom(Pt(20.0))
                .with_left(Pt(100.0))
                .with_right(Pt(100.0)),
        );
        document.add_section(Section::new(narrow).with_blocks([lines(
            style,
            1,
            spacing(0.0, 0.0),
        )]));
        let (laid, report) = laid(&document, 10);
        let pages = laid.expect("pages").pages;
        let words = |page: &Page| -> Vec<String> {
            separators_and_texts(page)
                .1
                .iter()
                .flat_map(|(text, _)| {
                    text.split_whitespace()
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
                .filter(|word| word.starts_with('W'))
                .collect()
        };
        let reach = |page: &Page| {
            page.items
                .iter()
                .filter_map(|item| match item {
                    DisplayItem::Glyphs(run) => run
                        .clusters
                        .iter()
                        .flat_map(|cluster| &cluster.glyphs)
                        .map(|glyph| run.origin.x.0 + glyph.x.0)
                        .reduce(f64::max),
                    _ => None,
                })
                .fold(0.0, f64::max)
        };
        let first = words(&pages[0]);
        let rest: Vec<String> = pages[1..].iter().flat_map(words).collect();
        assert!(!first.is_empty() && !rest.is_empty(), "{first:?} {rest:?}");
        assert!(pages[1..].iter().all(|page| reach(page) < 200.0));
        // Every word is there, in order, at most a line's start drawn again.
        let last = first.last().cloned().unwrap_or_default();
        let again = rest
            .iter()
            .position(|word| *word == last)
            .map_or(0, |i| i + 1);
        let mut all = first.clone();
        all.extend(rest.iter().skip(again).cloned());
        let expected: Vec<String> = (0..60).map(|n| format!("W{n:02}")).collect();
        assert_eq!(all, expected);
        let reported = messages(&report)
            .iter()
            .any(|m| m.starts_with("the rest of a footnote cut on a page of another width"));
        assert_eq!(reported, rest.first() != expected.get(first.len()));
        // Page 1 ends with W28; at 100 pt, W29 is on the line that starts with W25, and
        // the rest starts there: W25 to W28 are drawn again, within that line.
        assert_eq!(first.last().map(String::as_str), Some("W28"));
        assert_eq!(
            separators_and_texts(&pages[1]).1.first(),
            Some(&at("W25 W26 W27 W28 W29", 56.0))
        );
        assert!(reported);
    }

    #[test]
    fn a_keep_chain_beside_the_rest_of_a_footnote_moves_to_a_page_where_it_fits() {
        use crate::ir::NotePosition;
        // A line (20 to 40) referencing a note of nine lines, six of which fit below it; then,
        // after a page break, a line kept with a paragraph of four lines kept together. On
        // page 2 the rest of the note leaves 80 pt (20 to 100), where the line goes but not
        // the four lines: the two move to page 3 together, as from a page with text, though
        // the line started page 2's text.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let note = footnote(document, (style, mark), 9, spacing(0.0, 0.0));
                let kept = spacing(0.0, 0.0)
                    .with_keep_next(true)
                    .with_page_break_before(true);
                vec![
                    referencing(style, (0, 0), &[note], spacing(0.0, 0.0)),
                    lines(style, 1, kept),
                    lines(style, 4, spacing(0.0, 0.0).with_keep_lines(true)),
                ]
            },
        );
        let (pages, messages) = noted_pages(&document);
        let count = |page: &Separated| page.1.iter().filter(|(t, _)| t == "A").count();
        assert_eq!(pages.iter().map(count).collect::<Vec<_>>(), [0, 0, 5]);
        assert!(
            !messages.iter().any(|m| m.contains("split")),
            "{messages:?}"
        );
    }

    #[test]
    fn going_back_to_after_a_cut_keeps_its_notice() {
        use crate::ir::NotePosition;
        // A line (20 to 40) referencing a note of nine lines, cut after five with the notice
        // under them; then a line kept with a paragraph of three lines kept together, which
        // do not fit beside it under the rest of the note on page 2. Going back to before the
        // line leaves page 1 as it was, its notice included.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                with_notice(document, style, spacing(0.0, 0.0));
                let note = footnote(document, (style, mark), 9, spacing(0.0, 0.0));
                vec![
                    referencing(style, (0, 0), &[note], spacing(0.0, 0.0)),
                    lines(style, 1, spacing(0.0, 0.0).with_keep_next(true)),
                    lines(style, 3, spacing(0.0, 0.0).with_keep_lines(true)),
                ]
            },
        );
        let (pages, _) = noted_pages(&document);
        assert_eq!(pages[0].1.last(), Some(&at("C", 176.0)));
        assert_eq!(pages[0].1.iter().filter(|(t, _)| t == "N").count(), 5);
    }

    #[test]
    fn a_note_that_goes_on_wholly_brings_no_notice() {
        use crate::ir::NotePosition;
        // Word 2010: a line (20 to 40) referencing a note of one line, three more lines,
        // and a line (100 to 120) referencing a note of three lines with widow control,
        // which cannot start below it and goes wholly to page 2. Nothing is cut on page 1,
        // so its notes have no notice.
        let document = with_notes_in(
            CompatMode::Word2010,
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                with_notice(document, style, spacing(0.0, 0.0));
                let short = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                let long = footnote(document, (style, mark), 3, spacing(0.0, 0.0));
                vec![
                    referencing(style, (0, 0), &[short], spacing(0.0, 0.0)),
                    lines(style, 3, spacing(0.0, 0.0)),
                    referencing(style, (0, 0), &[long], spacing(0.0, 0.0)),
                ]
            },
        );
        let (pages, _) = noted_pages(&document);
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].0, [153.75]);
        assert!(
            !pages
                .iter()
                .any(|page| page.1.iter().any(|(t, _)| t == "C"))
        );
        assert_eq!(pages[1].0, [113.75]);
    }

    #[test]
    fn the_part_of_a_footnote_cut_ends_at_the_bottom_whatever_its_space_after() {
        use crate::ir::NotePosition;
        // A line alone (20 to 40) referencing a note of seven lines with 10 pt after it and
        // widow control: of the six that fit below the line, five stay. The part cut keeps
        // no space after: it ends at the bottom of the body.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let note = footnote(document, (style, mark), 7, spacing(0.0, 10.0));
                vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
            },
        );
        let (pages, _) = noted_pages(&document);
        let mut first = vec![at("A1", 36.0), at("1", raised(96.0))];
        first.extend((0..5).map(|n| at("N", 96.0 + 20.0 * f64::from(n))));
        assert_eq!(pages[0], (vec![73.75], first));
    }

    #[test]
    fn a_footnote_of_lines_taller_than_the_page_goes_on_a_line_a_page() {
        use crate::ir::NotePosition;
        // A line alone referencing a note of two exact 200 pt lines, each taller than the
        // body: the note goes on the next page, then one line a page.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let tall = ParagraphProps::default()
                    .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(200.0))))
                    .with_widow_control(false);
                let note = footnote(document, (style, mark), 2, tall);
                vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
            },
        );
        let (pages, _) = noted_pages(&document);
        let notes = |page: &Separated| page.1.iter().filter(|(t, _)| t == "N").count();
        assert_eq!(pages.iter().map(notes).collect::<Vec<_>>(), [0, 1, 1]);
    }

    #[test]
    fn the_space_after_the_notice_ends_the_notes() {
        use crate::ir::NotePosition;
        // A line alone (20 to 40) referencing a note of five exact 30 pt lines, under a notice
        // of one line with 10 pt after it: three lines fit with the notice, which ends 10 pt
        // above the bottom of the body (150 to 170). So do three of six 25 pt lines, where
        // four would fit but for the space after the notice (#726).
        for (height, count, separator) in [(30.0, 5, 53.75), (25.0, 6, 68.75)] {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    with_notice(document, style, spacing(0.0, 10.0));
                    let lines = ParagraphProps::default()
                        .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(height))));
                    let note = footnote(document, (style, mark), count, lines);
                    vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
                },
            );
            let (pages, _) = noted_pages(&document);
            assert_eq!(pages[0].0, [separator], "{height}");
            assert_eq!(pages[0].1.last(), Some(&at("C", 166.0)), "{height}");
            assert_eq!(
                pages[0].1.iter().filter(|(t, _)| t == "N").count(),
                3,
                "{height}"
            );
        }
    }

    #[test]
    fn a_notice_that_does_not_fit_under_a_forced_part_is_left_out_and_reported() {
        use crate::ir::NotePosition;
        const LEFT_OUT: &str = "a continuation notice that does not fit under the part of a \
                                footnote cut on a page is left out";
        // A line alone referencing a note of two exact 130 pt lines without widow control:
        // the note goes on page 2, where its first line fits under the continuation
        // separator (40 to 170) but not with the notice: the notice is left out, and
        // reported.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                with_notice(document, style, spacing(0.0, 0.0));
                let tall = ParagraphProps::default()
                    .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(130.0))))
                    .with_widow_control(false);
                let note = footnote(document, (style, mark), 2, tall);
                vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
            },
        );
        let (pages, messages) = noted_pages(&document);
        let notes = |page: &Separated| page.1.iter().filter(|(t, _)| t == "N").count();
        assert_eq!(pages.iter().map(notes).collect::<Vec<_>>(), [0, 1, 1]);
        assert!(
            !pages
                .iter()
                .any(|page| page.1.iter().any(|(t, _)| t == "C"))
        );
        assert_eq!(messages.iter().filter(|m| *m == LEFT_OUT).count(), 1);
    }

    #[test]
    fn the_line_after_a_cut_note_s_goes_to_the_next_page_though_it_fits_above_the_cut() {
        use crate::ir::NotePosition;
        // Two lines (20 to 60), then a paragraph without widow control of four lines, the
        // second (80 to 100) referencing a note of four lines with widow control: two lines
        // of the note stay below it, and would below the third line (100 to 120) too, which
        // goes to the next page all the same, in every mode (the Word sweep's family 5,
        // #727).
        for mode in [CompatMode::Word2013, CompatMode::Word2010] {
            let document = with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), 4, spacing(0.0, 0.0));
                    vec![
                        lines(style, 2, spacing(0.0, 0.0)),
                        referencing(
                            style,
                            (1, 2),
                            &[note],
                            spacing(0.0, 0.0).with_widow_control(false),
                        ),
                    ]
                },
            );
            let (pages, _) = noted_pages(&document);
            let mut first: Vec<_> = (0..3)
                .map(|n| at("A", 36.0 + 20.0 * f64::from(n)))
                .collect();
            first.extend([
                at("A1", 96.0),
                at("1", raised(156.0)),
                at("N", 156.0),
                at("N", 176.0),
            ]);
            assert_eq!(
                pages,
                [
                    (vec![133.75], first),
                    (
                        vec![133.75],
                        vec![at("A", 36.0), at("A", 56.0), at("N", 156.0), at("N", 176.0)]
                    ),
                ],
                "{mode:?}"
            );
        }
    }

    #[test]
    fn the_notes_of_a_block_go_under_its_last_line() {
        use crate::ir::NotePosition;
        // A paragraph of five lines (20 to 120) kept together, the first referencing a note
        // of nine lines, without widow control, after a note of one line, or, alone, with
        // 10 pt before it. Under the first line more of the long note would fit; under the
        // fifth, which ends the paragraph's only block, one line of it does.
        let lay = |short: bool| {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let props =
                        spacing(if short { 0.0 } else { 10.0 }, 0.0).with_widow_control(false);
                    let mut notes = Vec::new();
                    if short {
                        notes.push(footnote(document, (style, mark), 1, spacing(0.0, 0.0)));
                    }
                    notes.push(footnote(document, (style, mark), 9, props));
                    vec![referencing(
                        style,
                        (0, 4),
                        &notes,
                        spacing(0.0, 0.0).with_keep_lines(true),
                    )]
                },
            );
            noted_pages(&document).0
        };
        let text = |first: &str| {
            let mut texts = vec![at(first, 36.0)];
            texts.extend((1..5).map(|n| at("A", 36.0 + 20.0 * f64::from(n))));
            texts
        };
        let pages = lay(true);
        let mut first = text("A1");
        first.insert(1, at("2", 36.0));
        first.extend([
            at("1", raised(156.0)),
            at("N", 156.0),
            at("2", raised(176.0)),
            at("N", 176.0),
        ]);
        assert_eq!(pages[0], (vec![133.75], first));
        let pages = lay(false);
        let mut first = text("A1");
        first.extend([at("1", raised(176.0)), at("N", 176.0)]);
        assert_eq!(pages[0], (vec![143.75], first));
    }

    #[test]
    fn a_paragraph_kept_together_goes_by_its_lines_only_on_a_page_that_holds_nothing_else() {
        use crate::ir::NotePosition;
        // Three lines kept together with 10 pt after them, the first referencing a note of
        // three lines, which is not cut: with the separator 140 pt, and the space after goes
        // under the last line, as the paragraph is one block. Under a line of text it leaves
        // the page to the next, though its lines, one by one, would fit with the note. Of
        // five lines, which with the note are longer than a page, the first four go on the
        // page they come to.
        let lay = |above: bool, count: usize| {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), 3, spacing(0.0, 0.0));
                    let mut blocks = Vec::new();
                    if above {
                        blocks.push(lines(style, 1, spacing(0.0, 0.0)));
                    }
                    let props = spacing(0.0, 10.0)
                        .with_keep_lines(true)
                        .with_widow_control(false);
                    blocks.push(referencing(style, (0, count - 1), &[note], props));
                    blocks
                },
            );
            let (pages, _) = noted_pages(&document);
            (texts_and_notes(&pages, 0), texts_and_notes(&pages, 1))
        };
        assert_eq!(lay(true, 3), ((1, 0), (3, 3)));
        assert_eq!(lay(false, 3), ((3, 3), (0, 0)));
        assert_eq!(lay(false, 5), ((4, 3), (1, 0)));
    }

    #[test]
    fn before_word_2013_the_first_block_stays_whole_on_a_page_that_holds_nothing_else() {
        use crate::ir::NotePosition;
        // A paragraph of four lines with widow control, the first referencing a note of one
        // line of 150 pt, which cannot start under it on any page. No render shows what Word
        // does there; the layout keeps the first block, two lines, in the older modes as on a
        // page that holds a note, and from Word 2013 on the one line a page takes at least.
        let lay = |mode: CompatMode| {
            let document = with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let tall = ParagraphProps::default()
                        .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(150.0))));
                    let note = footnote(document, (style, mark), 1, tall);
                    vec![referencing(style, (0, 3), &[note], spacing(0.0, 0.0))]
                },
            );
            texts_and_notes(&noted_pages(&document).0, 0)
        };
        assert_eq!(lay(CompatMode::Word2010), (2, 0));
        assert_eq!(lay(CompatMode::Word2013), (1, 0));
    }

    #[test]
    fn before_word_2013_the_first_block_of_a_paragraph_stays_without_its_note_on_a_page_with_notes()
    {
        use crate::ir::NotePosition;
        // A line (20 to 40) referencing a note of one line where `held`, whose 40 pt with the
        // separator leave the text 120 pt, or none; as many lines as leave 40 pt above the
        // notes' room; and a paragraph of five lines without widow control, line `at`
        // referencing a note of three lines, which cannot start under it. Before Word 2013
        // the page keeps the paragraph's first line, and no more of it, where it holds a
        // note already: its own note goes wholly to the next page, under the continuation
        // separator, as long as the column (note 21 of
        // `business/form-ec-state-aid-notification-de`, note 27 of `-el`). A later line goes
        // with its note, as does the first on a page without notes, or from Word 2013 on
        // (the Word sweep's family 5, #727). With widow control the first two lines are the
        // block, the third is in the next.
        let lay = |mode: CompatMode, held: bool, at: usize, widow: bool| {
            let document = with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let before = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                    let note = footnote(document, (style, mark), 3, spacing(0.0, 0.0));
                    let before: &[_] = if held { &[before] } else { &[] };
                    vec![
                        referencing(style, (0, 0), before, spacing(0.0, 0.0)),
                        lines(style, if held { 3 } else { 5 }, spacing(0.0, 0.0)),
                        referencing(
                            style,
                            (at - 1, 5 - at),
                            &[note],
                            spacing(0.0, 0.0).with_widow_control(widow),
                        ),
                    ]
                },
            );
            let (pages, _) = noted_pages(&document);
            (
                texts_and_notes(&pages, 0),
                texts_and_notes(&pages, 1),
                pages,
            )
        };
        let older = CompatMode::Word2010;
        let (first, second, pages) = lay(older, true, 1, false);
        assert_eq!((first, second), ((5, 1), (4, 3)), "{pages:?}");
        assert_eq!(pages[0].1.get(4), Some(&at("A2", 116.0)));
        for (case, mode, held, line, widow, expected) in [
            ("the second line", older, true, 2, false, ((5, 1), (4, 3))),
            ("the block of two", older, true, 2, true, ((6, 1), (3, 3))),
            ("its first line", older, true, 1, true, ((6, 1), (3, 3))),
            ("the next block", older, true, 3, true, ((6, 1), (3, 3))),
            ("no note yet", older, false, 1, false, ((6, 0), (4, 3))),
            (
                "Word 2013",
                CompatMode::Word2013,
                true,
                1,
                false,
                ((4, 1), (4, 3)),
            ),
        ] {
            let (first, second, pages) = lay(mode, held, line, widow);
            assert_eq!((first, second), expected, "{case}: {pages:?}");
        }
    }

    #[test]
    fn a_footnote_that_fits_is_not_cut_nor_reported() {
        use crate::ir::NotePosition;
        // A note that fits is neither cut nor reported: six lines under its separator, 140 pt
        // from the line at 40 to the bottom, end at the bottom of the body; five lines with
        // 10 pt after end that space above it.
        for (count, after, last) in [(6, 0.0, 176.0), (5, 10.0, 166.0)] {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), count, spacing(0.0, after));
                    vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
                },
            );
            let (result, report) = laid(&document, 10);
            let pages = result.expect("pages").pages;
            assert_eq!(pages.len(), 1);
            assert_eq!(
                separators_and_texts(&pages[0]).1.last(),
                Some(&("N".to_owned(), last))
            );
            assert!(
                !messages(&report).iter().any(|m| m.contains("footnote")),
                "{report:?}"
            );
        }
    }

    #[test]
    fn footnotes_beneath_the_text_follow_its_last_line_on_the_page() {
        use crate::ir::NotePosition;
        // Two lines, the first referencing a note: beneath the text, the separator starts
        // at the second line's bottom (60), where at the bottom of the page it starts at
        // 140.
        let separator_at = |position| {
            let document = with_notes(
                setup(),
                position,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                    vec![referencing(style, (0, 1), &[note], spacing(0.0, 0.0))]
                },
            );
            let (laid, _) = laid(&document, 10);
            separators_and_texts(&laid.expect("pages").pages[0]).0
        };
        assert_eq!(separator_at(NotePosition::BeneathText), [73.75]);
        assert_eq!(separator_at(NotePosition::PageBottom), [153.75]);
    }

    #[test]
    fn footnotes_beneath_the_text_go_under_the_room_multiple_spacing_adds() {
        use crate::ir::NotePosition;
        // As in `the_room_multiple_spacing_adds_reaches_over_the_notes_only_before_word_2013`,
        // with the notes beneath the text: a line referencing a note of one line (20 to 40),
        // an exact line of 53 pt, and two lines spaced 3 lines, whose second's text ends 1 pt
        // above the notes' room (140 to 180) while its spacing's room reaches 22 pt over it.
        // Word 2010 keeps the line, and the notes go under all of its room (to 162), past
        // the bottom of the body, as Word's render of `E-line-multiple-foot-beneath-14.docx`
        // shows (cases 05 and 07, #753); Word 2013 and later move the line, and the notes
        // follow the room of the first spaced line (93 to 127.5). With 10 pt after the note
        // and the exact line 10 pt shorter, the same 10 pt higher.
        let exact = |height: f64| {
            ParagraphProps::default()
                .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(height))))
        };
        let spaced = ParagraphProps::default()
            .with_spacing(Spacing::default().with_line(LineSpacing::Multiple(3.0)))
            .with_widow_control(false);
        let lay = |mode: CompatMode, after: f64| {
            let document = with_notes_in(
                mode,
                setup(),
                NotePosition::BeneathText,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), 1, spacing(0.0, after));
                    vec![
                        referencing(style, (0, 0), &[note], spacing(0.0, 0.0)),
                        lines(style, 1, exact(53.0 - after)),
                        lines(style, 2, spaced.clone()),
                        lines(style, 1, spacing(0.0, 0.0)),
                    ]
                },
            );
            let (laid, report) = laid(&document, 10);
            let pages = laid.expect("pages").pages;
            let first = pages.first().map(|page| {
                let fragments: Vec<_> = page
                    .fragments
                    .iter()
                    .map(|fragment| (fragment.paragraph, fragment.lines.clone()))
                    .collect();
                let (separators, texts) = separators_and_texts(page);
                let note = texts.iter().find(|(text, _)| text == "N").map(|at| at.1);
                (fragments, separators, note)
            });
            (first, messages(&report))
        };
        for after in [0.0, 10.0] {
            let (older, messages) = lay(CompatMode::Word2010, after);
            assert_eq!(
                older,
                Some((
                    vec![(0, 0..1), (1, 0..1), (2, 0..2)],
                    vec![175.75 - after],
                    Some(198.0 - after)
                )),
                "{after}"
            );
            assert!(
                !messages.iter().any(|m| m.contains("footnote")),
                "{messages:?}"
            );
            let (newer, _) = lay(CompatMode::Word2013, after);
            assert_eq!(
                newer,
                Some((
                    vec![(0, 0..1), (1, 0..1), (2, 0..1)],
                    vec![141.25 - after],
                    Some(163.5 - after)
                )),
                "{after}"
            );
        }
    }

    #[test]
    fn footnotes_beneath_the_text_too_tall_for_the_body_start_at_its_top() {
        use crate::ir::NotePosition;
        // On page 1 a line and its note of one line; on page 2 the rest of the note, too
        // tall for the body (20 to 180): a line of exact 180 pt, one of 20 pt with 170 pt
        // after it, or a table of ten rows of 20 pt. Beneath the text it stands where it does
        // at the bottom of the page: under its separator at the top of the body, never above.
        let table = |style| -> Block {
            let rows = (0..10).map(|_| row_of(style, &[1], false));
            let rows = rows.map(|row| row.with_height(RowHeight::Exact(Pt(20.0))));
            table_with(rows.collect(), 0.0).into()
        };
        let exact = |height: f64, after: f64| {
            ParagraphProps::default().with_spacing(
                Spacing::default()
                    .with_line(LineSpacing::Exact(Pt(height)))
                    .with_after(Pt(after)),
            )
        };
        for case in 0..3 {
            let lay = |position| {
                let document = with_notes(
                    setup(),
                    position,
                    Inline::separator,
                    |document, style, _| {
                        use crate::ir::{Note, NoteKind};
                        let tall = match case {
                            0 => lines(style, 1, exact(180.0, 0.0)),
                            1 => lines(style, 1, exact(20.0, 170.0)),
                            _ => table(style),
                        };
                        let first = lines(style, 1, spacing(0.0, 0.0));
                        let note = Note::new(NoteKind::Footnote, [first, tall]);
                        let note = document.add_note(note);
                        vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
                    },
                );
                noted_pages(&document).0
            };
            let beneath = lay(NotePosition::BeneathText);
            assert_eq!(beneath.len(), 2, "{case}");
            assert_eq!(beneath[1].0, [33.75], "{case}");
            assert!(beneath[1].1.iter().all(|(_, y)| *y > 40.0), "{beneath:?}");
            assert_eq!(beneath[1], lay(NotePosition::PageBottom)[1], "{case}");
        }
    }

    #[test]
    fn a_footnote_moves_with_the_line_a_keep_rule_moves() {
        use crate::ir::NotePosition;
        // Five lines (20 to 120), a line referencing a note, kept with the next paragraph,
        // which keeps its three lines together: they do not fit above the note (140), so
        // the chain moves to the next page, and the note with it, leaving none behind.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let note = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                vec![
                    lines(style, 5, spacing(0.0, 0.0)),
                    referencing(
                        style,
                        (0, 0),
                        &[note],
                        spacing(0.0, 0.0).with_keep_next(true),
                    ),
                    lines(style, 3, spacing(0.0, 0.0).with_keep_lines(true)),
                ]
            },
        );
        let (laid, _) = laid(&document, 10);
        let pages: Vec<_> = laid
            .expect("pages")
            .pages
            .iter()
            .map(separators_and_texts)
            .collect();
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].0, [0.0; 0]);
        assert_eq!(pages[0].1.len(), 5);
        assert_eq!(pages[1].0, [153.75]);
        assert_eq!(pages[1].1.first(), Some(&("A1".to_owned(), 36.0)));
        assert_eq!(pages[1].1.last(), Some(&("N".to_owned(), 176.0)));
    }

    /// Adds a footnote of `count` exact 20 pt lines, `N0`, `N1` and so on.
    fn numbered_footnote(
        document: &mut Document,
        style: RunStyleId,
        count: usize,
    ) -> crate::ir::NoteId {
        use crate::ir::{Note, NoteKind};
        let mut inlines = Vec::new();
        for line in 0..count {
            if line > 0 {
                inlines.push(Inline::line_break(BreakClear::None, style));
            }
            inlines.push(Inline::text(format!("N{line}"), style));
        }
        let paragraph = Paragraph::new(style)
            .with_props(spacing(0.0, 0.0))
            .with_inlines(inlines);
        document.add_note(Note::new(NoteKind::Footnote, [paragraph.into()]))
    }

    /// The texts of each page of a document in mode `mode` whose footnotes go to
    /// `position`, holding a table without borders of the rows `make` gives, and whether
    /// its report says that header rows are not repeated on a page.
    fn noted_rows(
        (mode, position): (CompatMode, crate::ir::NotePosition),
        make: impl FnOnce(&mut Document, RunStyleId) -> Vec<Row>,
    ) -> (Vec<Vec<(String, f64)>>, bool) {
        let document = with_notes_in(
            mode,
            setup(),
            position,
            Inline::separator,
            |document, style, _| vec![table_with(make(document, style), 0.0).into()],
        );
        let (pages, messages) = noted_pages(&document);
        let left_out = messages
            .iter()
            .any(|message| message.starts_with("table header rows are not repeated on a page"));
        (pages.into_iter().map(|page| page.1).collect(), left_out)
    }

    /// The modes and places of footnotes that the tests of notes and header rows lay out.
    fn note_places() -> impl Iterator<Item = (CompatMode, crate::ir::NotePosition)> {
        use crate::ir::NotePosition;
        [
            CompatMode::Word2007,
            CompatMode::Word2010,
            CompatMode::Word2013,
        ]
        .into_iter()
        .flat_map(|mode| {
            [NotePosition::PageBottom, NotePosition::BeneathText].map(|position| (mode, position))
        })
    }

    #[test]
    fn a_floating_table_goes_to_the_page_of_the_block_after_it_and_its_footnote() {
        use crate::ir::{
            HorizontalAnchor, HorizontalPlacement, HorizontalReference, NotePosition,
            TablePosition, VerticalAnchor, VerticalPlacement, VerticalReference,
        };
        // Lines of text, a table `T` floating at the top of the paragraph after it, and that
        // paragraph, a line `B` referencing a note of three lines, which cannot start under
        // it. The line goes to page 2 with its note, and the table with the line. Before Word
        // 2013 both stay where the page holds a note already, and the note goes there alone.
        let place = TablePosition::default()
            .with_horizontal(
                HorizontalAnchor::default()
                    .with_relative_to(HorizontalReference::Column)
                    .with_placement(HorizontalPlacement::Offset(Pt(200.0))),
            )
            .with_vertical(
                VerticalAnchor::default()
                    .with_relative_to(VerticalReference::Paragraph)
                    .with_placement(VerticalPlacement::Offset(Pt(0.0))),
            );
        let modes = [
            CompatMode::Word2007,
            CompatMode::Word2010,
            CompatMode::Word2013,
        ];
        for (mode, held) in modes.map(|mode| [(mode, false), (mode, true)]).concat() {
            let document = with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let before = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                    let note = footnote(document, (style, mark), 3, spacing(0.0, 0.0));
                    let before: &[_] = if held { &[before] } else { &[] };
                    let cell = Cell::default()
                        .with_blocks([holding(style, vec![Inline::text("T", style)])]);
                    let table = table_with(vec![Row::default().with_cells([cell])], 0.0);
                    let props = table.props().clone().with_position(Some(place));
                    let line = vec![
                        Inline::text("B", style),
                        Inline::note_reference(note, false, style),
                    ];
                    vec![
                        referencing(style, (0, 0), before, spacing(0.0, 0.0)),
                        lines(style, if held { 3 } else { 5 }, spacing(0.0, 0.0)),
                        table.with_grid([Pt(40.0)]).with_props(props).into(),
                        holding(style, line),
                    ]
                },
            );
            let (pages, _) = noted_pages(&document);
            let on = |text: &str| -> Vec<(usize, f64)> {
                let pages = pages.iter().enumerate();
                pages
                    .flat_map(|(page, drawn)| drawn.1.iter().map(move |line| (page, line)))
                    .filter(|(_, line)| line.0.starts_with(text))
                    .map(|(page, line)| (page, line.1))
                    .collect()
            };
            let stays = held && mode < CompatMode::Word2013;
            let line = if stays { (0, 116.0) } else { (1, 36.0) };
            assert_eq!(on("B"), [line], "{mode:?} {held}: {pages:?}");
            assert_eq!(on("T"), [line], "{mode:?} {held}: {pages:?}");
            let notes = on("N").into_iter().filter(|(page, _)| *page == 1).count();
            assert_eq!(notes, 3, "{mode:?} {held}: {pages:?}");
        }
    }

    #[test]
    fn a_floating_table_takes_no_room_from_header_rows_beside_the_rest_of_a_footnote() {
        use crate::ir::{
            HorizontalPlacement, HorizontalReference, TablePosition, VerticalPlacement,
            VerticalReference,
        };
        // As above, but a table floats at the right of the first page, anchored to a paragraph
        // above the table with the header rows: the note's rest, the header rows and the rows
        // after them are where they are without it, for every length of the note.
        for (mode, position) in note_places() {
            let lay = |count: usize, floats: bool| {
                let document = with_notes_in(
                    mode,
                    setup(),
                    position,
                    Inline::separator,
                    |document, style, _| {
                        let note = numbered_footnote(document, style, count);
                        let cell = [referencing(style, (0, 0), &[note], spacing(0.0, 0.0))];
                        let rows = vec![
                            row_of(style, &[3], false).with_header(true),
                            Row::default().with_cells(vec![Cell::default().with_blocks(cell)]),
                            row_of(style, &[6], false),
                        ];
                        let mut blocks = vec![
                            holding(style, vec![Inline::text("P", style)]),
                            table_with(rows, 0.0).into(),
                        ];
                        if floats {
                            let place = TablePosition::default()
                                .with_horizontal(
                                    crate::ir::HorizontalAnchor::default()
                                        .with_relative_to(HorizontalReference::Column)
                                        .with_placement(HorizontalPlacement::Offset(Pt(200.0))),
                                )
                                .with_vertical(
                                    crate::ir::VerticalAnchor::default()
                                        .with_relative_to(VerticalReference::Paragraph)
                                        .with_placement(VerticalPlacement::Offset(Pt(0.0))),
                                );
                            let mut table = table_with(vec![row_of(style, &[1], false)], 0.0);
                            let props = table.props().clone().with_position(Some(place));
                            table = table.with_grid([Pt(40.0)]).with_props(props);
                            blocks.insert(0, table.into());
                        }
                        blocks
                    },
                );
                let (pages, messages) = noted_pages(&document);
                let texts: Vec<Vec<(String, f64)>> = pages.into_iter().map(|page| page.1).collect();
                (texts, messages)
            };
            for count in 1..=40 {
                let (plain, floating) = (lay(count, false), lay(count, true));
                let drawn: usize = floating.0.iter().map(Vec::len).sum();
                let without: usize = plain.0.iter().map(Vec::len).sum();
                assert_eq!(drawn, without + 1, "{mode:?} {position:?} {count}");
                let mut rest = floating.0.clone();
                for line in plain.0.iter().flatten() {
                    assert!(
                        rest.iter_mut().any(|page| {
                            let found = page.iter().position(|other| other == line);
                            found.map(|at| page.remove(at)).is_some()
                        }),
                        "{mode:?} {position:?} {count} {line:?}"
                    );
                }
                assert_eq!(plain.0.len(), floating.0.len(), "{count}");
                assert_eq!(plain.1, floating.1, "{mode:?} {position:?} {count}");
            }
        }
    }

    #[test]
    fn header_rows_are_not_repeated_on_a_page_the_rest_of_a_footnote_fills() {
        // #881. A header row of three lines (20 to 80), a row referencing a note, and a row
        // of a line. The note's first three lines go under the first row (from 120); its
        // rest takes the next pages whole, seven lines each under the separator, without the
        // header row, as Word gives a page to the middle of a note without any text (page 2
        // of `E-footnote-longer-than-page.docx`).
        for place in note_places() {
            let lay = |count: usize| {
                noted_rows(place, |document, style| {
                    let note = numbered_footnote(document, style, count);
                    let cell = [referencing(style, (0, 0), &[note], spacing(0.0, 0.0))];
                    vec![
                        row_of(style, &[3], false).with_header(true),
                        Row::default().with_cells(vec![Cell::default().with_blocks(cell)]),
                        row_of(style, &[1], false),
                    ]
                })
            };
            let notes = |lines: std::ops::Range<usize>, first: f64| -> Vec<(String, f64)> {
                let start = lines.start;
                lines
                    .map(|line| at(&format!("N{line}"), first + 20.0 * (line - start) as f64))
                    .collect()
            };
            let header = [at("A", 36.0), at("A", 56.0), at("A", 76.0)];
            let first: Vec<_> = header
                .iter()
                .cloned()
                .chain([at("A1", 96.0)])
                .chain(notes(0..3, 136.0))
                .collect();
            let row: Vec<_> = header.iter().cloned().chain([at("A", 96.0)]).collect();
            // The last three of 20 lines, with their separator, leave 80 pt: the header row
            // and the last row stand above them.
            let above: Vec<_> = row.iter().cloned().chain(notes(17..20, 136.0)).collect();
            assert_eq!(
                lay(20),
                (
                    vec![
                        first.clone(),
                        notes(3..10, 56.0),
                        notes(10..17, 56.0),
                        above
                    ],
                    false
                ),
                "{place:?}"
            );
            let (_, position) = place;
            // The last two of 19 lines leave the same rows 20 pt more than they take: beneath
            // the text they stand right under them, not over the header row nor at the bottom
            // of the page (#882).
            let last = match position {
                crate::ir::NotePosition::BeneathText => 136.0,
                _ => 156.0,
            };
            let above: Vec<_> = row.iter().cloned().chain(notes(17..19, last)).collect();
            assert_eq!(
                lay(19),
                (
                    vec![
                        first.clone(),
                        notes(3..10, 56.0),
                        notes(10..17, 56.0),
                        above
                    ],
                    false
                ),
                "{place:?}"
            );
            // The last four of 21 lines leave 60 pt, room for the header row alone: a page
            // takes it only above more of its table, which the next page does.
            let top = match position {
                crate::ir::NotePosition::BeneathText => 56.0,
                _ => 116.0,
            };
            assert_eq!(
                lay(21),
                (
                    vec![
                        first,
                        notes(3..10, 56.0),
                        notes(10..17, 56.0),
                        notes(17..21, top),
                        row
                    ],
                    false
                ),
                "{place:?}"
            );
        }
    }

    #[test]
    fn header_rows_wait_for_the_page_that_takes_the_row_after_them() {
        // The rest of a note leaves a page 100 pt: a header row of three lines goes there
        // only where the row after it does. Each case: that row, and whether it fits before
        // Word 2013 and from then on. Two of its lines fit (80 to 120), and in Word 2013 and
        // later widow control keeps the third from being left alone, which older modes
        // ignore in cells ([MS-OI29500] 2.1.66 a); a row of two lines fits whole; one kept
        // on a page does not where it has three lines; and one whose line references a note
        // of its own does not in Word 2013 and later, as the note cannot start there, while
        // older modes keep the line.
        use crate::ir::NotePosition;
        type Make = fn(&mut Document, RunStyleId) -> Row;
        let cases: [(&str, Make, bool, bool); 6] = [
            (
                "four lines",
                |_, style| row_of(style, &[4], false),
                true,
                true,
            ),
            (
                "three lines, widow control",
                |_, style| row_of(style, &[3], true),
                true,
                false,
            ),
            (
                "two lines",
                |_, style| row_of(style, &[2], true),
                true,
                true,
            ),
            (
                "three lines kept on a page",
                |_, style| row_of(style, &[3], false).with_cant_split(true),
                false,
                false,
            ),
            (
                "two lines kept on a page",
                |_, style| row_of(style, &[2], false).with_cant_split(true),
                true,
                true,
            ),
            (
                "a note of its own",
                |document, style| {
                    let note = numbered_footnote(document, style, 9);
                    let cell = [referencing(style, (1, 0), &[note], spacing(0.0, 0.0))];
                    Row::default()
                        .with_cant_split(true)
                        .with_cells(vec![Cell::default().with_blocks(cell)])
                },
                true,
                false,
            ),
        ];
        for (name, make, older, modern) in cases {
            for (mode, fits) in [
                (CompatMode::Word2007, older),
                (CompatMode::Word2010, older),
                (CompatMode::Word2013, modern),
            ] {
                let place = (mode, NotePosition::PageBottom);
                let (pages, left_out) = noted_rows(place, |document, style| {
                    // Three lines on the first page, two on the next.
                    let note = numbered_footnote(document, style, 5);
                    let cell = [referencing(style, (0, 0), &[note], spacing(0.0, 0.0))];
                    let next = make(document, style);
                    vec![
                        row_of(style, &[3], false).with_header(true),
                        Row::default().with_cells(vec![Cell::default().with_blocks(cell)]),
                        next,
                    ]
                });
                let count = |page: usize| {
                    pages[page]
                        .iter()
                        .filter(|(t, _)| t.starts_with('A'))
                        .count()
                };
                assert!(!left_out, "{name} {mode:?}");
                assert_eq!(count(0), 4, "{name} {mode:?}");
                if fits {
                    assert!(count(1) > 3, "{name} {mode:?}: {pages:?}");
                } else {
                    assert_eq!(count(1), 0, "{name} {mode:?}: {pages:?}");
                    assert!(count(2) > 3, "{name} {mode:?}: {pages:?}");
                }
            }
        }
    }

    #[test]
    fn a_row_that_waits_past_the_rest_of_a_footnote_goes_on_as_on_any_page() {
        // The rest of a note leaves page 4 room for the header row of three lines alone, so
        // that the table goes on on page 5. A row that waits whole shows the number of the
        // page it is put on; of a row of four lines whose first two are on page 1, page 5
        // takes the other two.
        for place in note_places() {
            let (pages, _) = noted_rows(place, |document, style| {
                let note = numbered_footnote(document, style, 21);
                let cell = [referencing(style, (0, 0), &[note], spacing(0.0, 0.0))];
                let field = Paragraph::new(style)
                    .with_props(spacing(0.0, 0.0))
                    .with_inlines([Inline::Field(crate::ir::Field::new(FieldKind::Page, style))]);
                vec![
                    row_of(style, &[3], false).with_header(true),
                    Row::default().with_cells(vec![Cell::default().with_blocks(cell)]),
                    Row::default().with_cells(vec![Cell::default().with_blocks([field.into()])]),
                ]
            });
            let header = [at("A", 36.0), at("A", 56.0), at("A", 76.0)];
            assert_eq!(pages.len(), 5, "{place:?}");
            assert_eq!(pages[3].len(), 4, "{place:?}: {pages:?}");
            let last: Vec<_> = header.iter().cloned().chain([at("5", 96.0)]).collect();
            assert_eq!(pages[4], last, "{place:?}");

            let (pages, _) = noted_rows(place, |document, style| {
                let note = numbered_footnote(document, style, 20);
                let cell = [referencing(style, (0, 3), &[note], spacing(0.0, 0.0))];
                vec![
                    row_of(style, &[3], false).with_header(true),
                    Row::default().with_cells(vec![Cell::default().with_blocks(cell)]),
                ]
            });
            let of_row = |page: &[(String, f64)]| {
                let texts = page.iter().map(|(text, _)| text.clone());
                texts
                    .filter(|text| text.starts_with('A'))
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                of_row(&pages[0]),
                ["A", "A", "A", "A1", "A"],
                "{place:?}: {pages:?}"
            );
            assert_eq!(pages.len(), 5, "{place:?}: {pages:?}");
            assert_eq!(pages[3].len(), 4, "{place:?}: {pages:?}");
            let last: Vec<_> = header
                .iter()
                .cloned()
                .chain([at("A", 96.0), at("A", 116.0)])
                .collect();
            assert_eq!(pages[4], last, "{place:?}");
        }
    }

    #[test]
    fn a_row_its_header_rows_never_leave_room_goes_beside_the_rest_of_a_footnote() {
        // A header row of seven lines (140 pt) leaves a page 20 pt, too little for the row of
        // two lines after it, kept on a page: no page repeats the header row, which is
        // reported, and the row does not wait for a page without notes. It stands on the
        // page of the note's last two lines, which starts at 20 with 60 pt of notes: the
        // seven lines before took the page above whole.
        use crate::ir::NotePosition;
        for place in note_places() {
            let (pages, left_out) = noted_rows(place, |document, style| {
                let note = numbered_footnote(document, style, 9);
                let cell = [referencing(style, (0, 0), &[note], spacing(0.0, 0.0))];
                vec![
                    row_of(style, &[7], false).with_header(true),
                    Row::default().with_cells(vec![Cell::default().with_blocks(cell)]),
                    row_of(style, &[2], false).with_cant_split(true),
                ]
            });
            assert!(left_out, "{place:?}");
            let notes = match place.1 {
                NotePosition::BeneathText => [at("N7", 96.0), at("N8", 116.0)],
                _ => [at("N7", 156.0), at("N8", 176.0)],
            };
            let mut last = vec![at("A", 36.0), at("A", 56.0)];
            last.extend(notes);
            assert_eq!(pages.last(), Some(&last), "{place:?}");
            let before = pages.len().checked_sub(2).and_then(|page| pages.get(page));
            let whole: Vec<_> = (0..7)
                .map(|line| at(&format!("N{line}"), 56.0 + 20.0 * f64::from(line)))
                .collect();
            assert_eq!(before, Some(&whole), "{place:?}");
        }
    }

    #[test]
    fn the_pages_of_a_long_footnote_lay_out_no_row_that_waits_for_it() {
        // A row referencing a note of 8000 lines and a row of 4000 lines after it. Without a
        // header row, the note's first six lines go under the first row, the other 7994 on
        // 1142 pages, and the second row on 500; with one of three lines, the note's first
        // three lines, 7994 on 1142 pages, and the last three beside the header row and a
        // line, then 3999 lines five a page. Laid out again for each page of the note, the
        // second row takes far more than the time below.
        use crate::ir::NotePosition;
        for (header, count) in [(0, 1643), (3, 1944)] {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, _| {
                    let note = numbered_footnote(document, style, 8000);
                    let cell = [referencing(style, (0, 0), &[note], spacing(0.0, 0.0))];
                    let mut rows = vec![
                        Row::default().with_cells(vec![Cell::default().with_blocks(cell)]),
                        row_of(style, &[4000], false),
                    ];
                    if header > 0 {
                        rows.insert(0, row_of(style, &[header], false).with_header(true));
                    }
                    vec![table_with(rows, 0.0).into()]
                },
            );
            let started = std::time::Instant::now();
            let (result, _) = laid(&document, 10_000);
            assert_eq!(result.expect("pages").pages.len(), count, "{header}");
            assert!(
                started.elapsed() < LINEAR_NOTES,
                "{header} lines of header rows took {:?}",
                started.elapsed()
            );
        }
    }

    #[test]
    fn a_table_after_a_footnote_s_line_ends_its_page_above_the_notes() {
        use crate::ir::NotePosition;
        // A line referencing a note (20 to 40), then a table of rows of 20 pt: five rows
        // fit above the note's room (140), the other three go to the next page. With 10 pt
        // or 30 pt after the note, its room starts that much higher, and four or three rows
        // fit above it (#726).
        for (after, rows) in [(0.0, [5, 3]), (10.0, [4, 4]), (30.0, [3, 5])] {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), 1, spacing(0.0, after));
                    vec![
                        referencing(style, (0, 0), &[note], spacing(0.0, 0.0)),
                        table_of(style, 8, false),
                    ]
                },
            );
            let (laid, _) = laid(&document, 10);
            let pages = laid.expect("pages").pages;
            let count = |page: &Page| {
                separators_and_texts(page)
                    .1
                    .iter()
                    .filter(|(text, _)| text == "A")
                    .count()
            };
            assert_eq!(pages.iter().map(count).collect::<Vec<_>>(), rows, "{after}");
        }
    }

    #[test]
    fn footnotes_in_nested_tables_are_reported_as_left_out() {
        use crate::ir::{Note, NoteKind, NotePosition};
        const TABLES: &str = "footnotes referenced in tables nested in table cells are not laid \
                              out yet: their texts are left out";
        // A footnote referenced in the body, in a table's cell, there in the stored result of
        // a field the layout does not compute (which it lays out) or of one it computes
        // (which it does not), and a footnote and an endnote in a nested table's cell: only
        // the footnote is left out.
        let reported = |place: usize| {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let footnote = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                    let endnote = document.add_note(Note::new(NoteKind::Endnote, []));
                    let cell = |block: Block| -> Block {
                        Table::default()
                            .with_grid([Pt(100.0)])
                            .with_rows([
                                Row::default().with_cells([Cell::default().with_blocks([block])])
                            ])
                            .into()
                    };
                    let in_result = |kind| {
                        holding(
                            style,
                            vec![Inline::Field(
                                crate::ir::Field::new(kind, style)
                                    .with_result([Inline::note_reference(footnote, false, style)]),
                            )],
                        )
                    };
                    let nested =
                        |note| cell(cell(referencing(style, (0, 0), &[note], spacing(0.0, 0.0))));
                    match place {
                        0 => vec![referencing(style, (0, 0), &[footnote], spacing(0.0, 0.0))],
                        1 => vec![cell(referencing(
                            style,
                            (0, 0),
                            &[footnote],
                            spacing(0.0, 0.0),
                        ))],
                        2 => vec![cell(in_result(crate::ir::FieldKind::Other("QUOTE".into())))],
                        3 => vec![cell(in_result(crate::ir::FieldKind::Page))],
                        4 => vec![nested(footnote)],
                        _ => vec![nested(endnote)],
                    }
                },
            );
            let (laid, report) = laid(&document, 10);
            laid.expect("pages");
            let messages = messages(&report);
            messages.iter().any(|r| r == TABLES)
        };
        assert_eq!(
            [0, 1, 2, 3, 4, 5].map(reported),
            [false, false, false, false, true, false]
        );
    }

    /// A table of fixed layout, without borders, of one row whose cells hold `cells`.
    fn row_holding(cells: Vec<Block>) -> Block {
        table_with(
            vec![
                Row::default().with_cells(
                    cells
                        .into_iter()
                        .map(|block| Cell::default().with_blocks([block]))
                        .collect::<Vec<_>>(),
                ),
            ],
            0.0,
        )
        .into()
    }

    #[test]
    fn a_footnote_in_a_cell_goes_on_the_page_of_its_line_and_takes_room_from_the_row() {
        use crate::ir::NotePosition;
        // A body of eight 20 pt lines from 20 to 180; a note of one line and its separator
        // take 40 pt. A row of ten lines whose line `at` references the note, after
        // `filler` lines of text, as the rows of Word's render of `E-footnote-table.docx`.
        let lay = |mode: CompatMode, filler: usize, at: usize| {
            let document = with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                    let cell = referencing(style, (at - 1, 10 - at), &[note], spacing(0.0, 0.0));
                    let mut blocks = Vec::new();
                    if filler > 0 {
                        blocks.push(lines(style, filler, spacing(0.0, 0.0)));
                    }
                    blocks.push(row_holding(vec![cell]));
                    blocks
                },
            );
            let (laid, report) = laid(&document, 10);
            let pages: Vec<Separated> = laid
                .expect("pages")
                .pages
                .iter()
                .map(separators_and_texts)
                .collect();
            assert!(messages(&report).iter().all(|m| !m.contains("footnote")));
            pages
        };
        let note = |separator: f64| (separator, [at("1", raised(176.0)), at("N", 176.0)]);
        let texts = |page: &Separated| page.1.len();
        let notes_of = |page: &Separated| page.1.iter().filter(|(t, _)| t == "N").count();
        // Line 3 of the row references the note: the first page holds six of its lines and
        // the note, not the eight it holds without a note; the second the other four.
        for mode in [CompatMode::Word2013, CompatMode::Word2010] {
            let pages = lay(mode, 0, 3);
            assert_eq!(pages.len(), 2);
            assert_eq!(pages[0].0, [note(153.75).0]);
            assert_eq!(pages[0].1.get(2), Some(&at("A1", 76.0)));
            assert_eq!(&pages[0].1[6..], &note(0.0).1);
            assert_eq!(texts(&pages[0]), 8);
            assert_eq!(texts(&pages[1]), 4);
        }
        // Line 9: on the second page, with its note.
        let pages = lay(CompatMode::Word2013, 0, 9);
        assert_eq!(pages.len(), 2);
        assert_eq!((texts(&pages[0]), notes_of(&pages[0])), (8, 0));
        assert_eq!(pages[1].1.first(), Some(&at("A1", 36.0)));
        assert_eq!(notes_of(&pages[1]), 1);
        // Line 8, the last of the first page, leaves its note no room: it goes to the next
        // page with its note, in every mode.
        for mode in [CompatMode::Word2013, CompatMode::Word2010] {
            let pages = lay(mode, 0, 8);
            assert_eq!((texts(&pages[0]), notes_of(&pages[0])), (7, 0));
            assert_eq!(pages[1].1.first(), Some(&at("A1", 36.0)));
            assert_eq!(notes_of(&pages[1]), 1);
        }
        // After four lines of text, the row's first two lines and the note fit; after five,
        // its first line would, but widow control keeps two together, and the row moves.
        let pages = lay(CompatMode::Word2013, 4, 1);
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].1.get(4), Some(&at("A1", 116.0)));
        assert_eq!(&pages[0].1[6..8], &note(0.0).1);
        let pages = lay(CompatMode::Word2013, 5, 1);
        assert_eq!((texts(&pages[0]), notes_of(&pages[0])), (5, 0));
        assert_eq!(pages[1].1.first(), Some(&at("A1", 36.0)));
    }

    #[test]
    fn footnotes_of_cells_go_in_the_order_of_their_cells_once_each() {
        use crate::ir::NotePosition;
        // Two cells of a row reference a note each, the first again in the second cell, and
        // a header row repeated on the next page references a third: each note is drawn
        // once, on the first page, in the order of the cells, the header's first.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let first = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                let second = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                let header = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                let row = |cells: Vec<Block>, head: bool| {
                    Row::default().with_header(head).with_cells(
                        cells
                            .into_iter()
                            .map(|block| Cell::default().with_blocks([block]))
                            .collect::<Vec<_>>(),
                    )
                };
                let mut rows = vec![row(
                    vec![referencing(style, (0, 0), &[header], spacing(0.0, 0.0))],
                    true,
                )];
                rows.push(row(
                    vec![
                        referencing(style, (0, 0), &[first], spacing(0.0, 0.0)),
                        referencing(style, (0, 0), &[second, first], spacing(0.0, 0.0)),
                    ],
                    false,
                ));
                rows.extend((0..8).map(|_| row(vec![lines(style, 1, spacing(0.0, 0.0))], false)));
                vec![table_with(rows, 0.0).into()]
            },
        );
        let (pages, reported) = noted_pages(&document);
        assert!(
            reported.iter().all(|m| !m.contains("footnote")),
            "{reported:?}"
        );
        assert_eq!(pages.len(), 2);
        // Under the separator, the notes of three lines: from 113.75 to 180.
        assert_eq!(pages[0].0, [113.75]);
        let numbers: Vec<&str> = pages[0]
            .1
            .iter()
            .filter(|(_, y)| *y > 113.75)
            .map(|(text, _)| text.as_str())
            .collect();
        assert_eq!(numbers, ["1", "N", "2", "N", "3", "N"]);
        // The repeated header row draws its reference's number again, not its note.
        assert_eq!(pages[1].0, [0.0; 0]);
        assert_eq!(pages[1].1.first(), Some(&at("A1", 36.0)));
    }

    #[test]
    fn a_cell_line_alone_on_its_page_sends_the_note_it_leaves_no_room_to_the_next() {
        use crate::ir::NotePosition;
        // A row of one line 160 pt high, the whole body, on a page of its own: nothing moves
        // it further, so it stays, and its note goes wholly to the next page in every mode.
        for mode in [CompatMode::Word2013, CompatMode::Word2010] {
            let document = with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                    let tall = ParagraphProps::default()
                        .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(160.0))));
                    vec![row_holding(vec![referencing(style, (0, 0), &[note], tall)])]
                },
            );
            let (pages, _) = noted_pages(&document);
            assert_eq!(pages.len(), 2, "{mode:?}");
            assert_eq!(pages[0].1.len(), 1);
            assert_eq!(pages[1].1.iter().filter(|(t, _)| t == "N").count(), 1);
        }
    }

    /// `count` lines without widow control, each a paragraph or, where `one`, all of one
    /// paragraph, `notes` giving the line of each note they reference.
    fn lines_noted(
        style: RunStyleId,
        count: usize,
        notes: &[(usize, crate::ir::NoteId)],
        one: bool,
    ) -> Vec<Block> {
        let line = |at: usize| {
            let noted = notes.iter().filter(move |(line, _)| *line == at);
            std::iter::once(Inline::text("A", style))
                .chain(noted.map(|(_, note)| Inline::note_reference(*note, false, style)))
                .collect::<Vec<_>>()
        };
        let paragraph = |inlines: Vec<Inline>| -> Block {
            Paragraph::new(style)
                .with_props(spacing(0.0, 0.0).with_widow_control(false))
                .with_inlines(inlines)
                .into()
        };
        let lines = (1..=count).map(line);
        if one {
            let parted = lines.reduce(|mut above, below| {
                above.push(Inline::line_break(BreakClear::None, style));
                above.extend(below);
                above
            });
            vec![paragraph(parted.unwrap_or_default())]
        } else {
            lines.map(paragraph).collect()
        }
    }

    #[test]
    fn before_word_2013_a_row_keeps_the_lines_that_fit_above_the_notes_before() {
        use crate::ir::NotePosition;
        // A line referencing note A, whose 40 pt with the separator leave the text 120 pt,
        // then a row of ten lines, each a paragraph or all of one, whose line 1 references B
        // and line 4 C. Line 4 fits above A and B, but C cannot start under it: Word 2013
        // and later cut the row above it, older modes keep it and send C wholly to the next
        // page, but only as the first of its paragraph, as in the body.
        let lay = |mode: CompatMode, one: bool| {
            let document = with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let notes =
                        [(); 3].map(|()| footnote(document, (style, mark), 1, spacing(0.0, 0.0)));
                    let cell = lines_noted(style, 10, &[(1, notes[1]), (4, notes[2])], one);
                    vec![
                        referencing(style, (0, 0), &[notes[0]], spacing(0.0, 0.0)),
                        table_with(
                            vec![Row::default().with_cells([Cell::default().with_blocks(cell)])],
                            0.0,
                        )
                        .into(),
                    ]
                },
            );
            noted_pages(&document).0
        };
        let notes = |page: &Separated| -> Vec<String> {
            page.1
                .iter()
                .filter(|(text, _)| text.chars().all(|ch| ch.is_ascii_digit()))
                .map(|(text, _)| text.clone())
                .collect()
        };
        let newer = lay(CompatMode::Word2013, false);
        // The notes of A and B under the separator from 120: one 20 pt line each.
        assert_eq!(newer[0].0, [133.75]);
        assert_eq!(newer[0].1.get(3), Some(&at("A", 96.0)));
        assert_eq!(newer[0].1.get(4), Some(&at("1", raised(156.0))));
        assert_eq!(notes(&newer[0]), ["1", "2"]);
        assert_eq!(newer[1].1.first(), Some(&at("A3", 36.0)));
        assert_eq!(notes(&newer[1]), ["3"]);
        assert_eq!(lay(CompatMode::Word2013, true), newer);
        assert_eq!(lay(CompatMode::Word2010, true), newer);
        let older = lay(CompatMode::Word2010, false);
        assert_eq!(older[0].1.get(4), Some(&at("A3", 116.0)));
        assert_eq!(notes(&older[0]), ["1", "2"]);
        assert_eq!(older[1].1.first(), Some(&at("A", 36.0)));
        assert_eq!(notes(&older[1]), ["3"]);
    }

    #[test]
    fn before_word_2013_a_row_keeps_the_lines_that_fit_above_the_space_after_the_notes() {
        use crate::ir::NotePosition;
        // A line referencing note A, with 15 pt after it, then a row of ten paragraphs of
        // one line, whose first references B and third C. The separator, A, the space after
        // it and B take the body's last 75 pt, from 105, the space after A no longer ending
        // the notes: line 3 (80 to 100) fits above them, but C cannot start under it. Word
        // 2007 keeps it, with lines 1 and 2, and sends C wholly to the next page, where the
        // row goes on.
        // With 10 pt after B, which then ends the notes, from 95, line 3 goes on too.
        let lay = |after: f64| {
            let document = with_notes_in(
                CompatMode::Word2007,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let first = footnote(document, (style, mark), 1, spacing(0.0, 15.0));
                    let notes = [after, 0.0]
                        .map(|after| footnote(document, (style, mark), 1, spacing(0.0, after)));
                    let cell = lines_noted(style, 10, &[(1, notes[0]), (3, notes[1])], false);
                    vec![
                        referencing(style, (0, 0), &[first], spacing(0.0, 0.0)),
                        table_with(
                            vec![Row::default().with_cells([Cell::default().with_blocks(cell)])],
                            0.0,
                        )
                        .into(),
                    ]
                },
            );
            noted_pages(&document).0
        };
        let texts = |page: &Separated| -> Vec<(String, f64)> {
            page.1
                .iter()
                .filter(|(text, _)| text.starts_with('A'))
                .cloned()
                .collect()
        };
        let pages = lay(0.0);
        assert_eq!(
            texts(&pages[0]),
            [
                at("A1", 36.0),
                at("A2", 56.0),
                at("A", 76.0),
                at("A3", 96.0)
            ]
        );
        assert_eq!(pages[1].1.first(), Some(&at("A", 36.0)));
        let pages = lay(10.0);
        assert_eq!(
            texts(&pages[0]),
            [at("A1", 36.0), at("A2", 56.0), at("A", 76.0)]
        );
        assert_eq!(pages[1].1.first(), Some(&at("A3", 36.0)));
    }

    #[test]
    fn a_row_alone_on_its_page_whose_notes_cannot_start_puts_its_least_piece() {
        use crate::ir::NotePosition;
        // A row of five lines, without widow control, whose first line references a note
        // of one line as high as the body: on a page that holds nothing else, the row's
        // first line goes on alone, and the note to the next page.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let tall = ParagraphProps::default()
                    .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(160.0))));
                let note = footnote(document, (style, mark), 1, tall);
                let cell = referencing(
                    style,
                    (0, 4),
                    &[note],
                    spacing(0.0, 0.0).with_widow_control(false),
                );
                vec![row_holding(vec![cell])]
            },
        );
        let (pages, _) = noted_pages(&document);
        assert_eq!(pages[0].1, [at("A1", 36.0)]);
        assert!(pages.len() > 2, "{pages:?}");
    }

    #[test]
    fn a_note_that_cannot_start_under_header_rows_forces_no_other_cell() {
        // Header rows of 100 pt and a row of 60 take page 1. The next row has a line that
        // references a note of three lines, which widow control keeps whole and the 40 pt
        // left under it cannot take, beside a nested row of 80 pt. Under the header rows
        // page 2 takes the line alone; the nested row, higher than the 60 pt under them, goes
        // to page 3, which has room for it and the note without them.
        for place in note_places() {
            let (pages, _) = noted_rows(place, |document, style| {
                let note = numbered_footnote(document, style, 3);
                let line = referencing(style, (0, 0), &[note], spacing(0.0, 0.0));
                let nested = table_with(vec![row_of(style, &[4], false)], 0.0);
                vec![
                    row_of(style, &[5, 5], false).with_header(true),
                    row_of(style, &[3, 3], false),
                    Row::default().with_cells(vec![
                        Cell::default().with_blocks([line]),
                        Cell::default().with_blocks([Block::from(nested)]),
                    ]),
                ]
            });
            let lows: Vec<f64> = pages
                .iter()
                .map(|page| page.iter().map(|(_, y)| *y).fold(0.0, f64::max))
                .collect();
            assert!(lows.iter().all(|&low| low <= 176.0), "{place:?}: {pages:?}");
            assert_eq!(pages.len(), 3, "{place:?}: {pages:?}");
            let mut last = [36.0, 56.0, 76.0, 96.0].map(|y| at("A", y)).to_vec();
            last.extend([at("N0", 136.0), at("N1", 156.0), at("N2", 176.0)]);
            assert_eq!(pages.last(), Some(&last), "{place:?}");
        }
    }

    #[test]
    fn a_cell_takes_lines_after_a_note_it_cuts_as_the_body_does() {
        use crate::ir::{NoteId, NotePosition};
        // The same blocks in the body and in the one cell of a row without borders or
        // margins put the same on each page (reviews of #577). 1: eight paragraphs of one
        // line, the third referencing a note of six lines, which is cut: page 1 takes no
        // later paragraph. 2: one paragraph of eight lines without widow control, line 3
        // referencing a note of six lines and line 5 one of one: page 1 takes no line after
        // the cut. 3: case 1 with a note of five lines, which widow control cuts after
        // three, short of the page's bottom: page 1 takes no later paragraph. 4: case 1 with
        // the third paragraph referencing a note of one line after the long one: the line
        // stays with the cut note, the short one going wholly to the next page. 5: two lines, a line
        // referencing a note of seven lines, a table of one line, and a line: the table
        // goes to the next page. 6: case 2 with only line 2 referencing a note, of four
        // lines, which fits whole under it: page 1 takes three lines and the note whole,
        // not five lines and a cut note. 7: case 6 with line 7 referencing a note of six
        // lines: page 2 takes line 7 and the note whole. 8: case 1 with the seventh
        // paragraph referencing a note of six lines, which cannot start under it: it goes to
        // the next page with its note. 9: case 8 with a table of one line for the eighth
        // paragraph. 10: case 1 with the sixth paragraph referencing a note of two lines,
        // which widow control keeps from starting under it, and the eighth one of one
        // line. 11: a paragraph of four lines, the first referencing a note of four
        // lines: the row would fit whole with the note cut, but the note fits whole under
        // its line, so page 1 takes three lines and the note. 12: case 2 with the note of
        // one line referenced by line 4, right under the line of the cut note. 13: a line,
        // then a paragraph of eight lines with widow control, the first referencing a note
        // of five lines, which fits whole under it: widow control lets the paragraph end
        // under its second line first, and the note is cut there, after three lines. 14:
        // case 13 with a paragraph of three lines and a note of four, which is cut under
        // the third line, after two. 15: case 2 with line 1 referencing a note of two lines
        // and line 2 one of five: the second does not fit whole under its line after the
        // first, and is cut. 16: four lines, then a paragraph of four lines with widow
        // control, the first referencing a note of four lines, two lines of which fit
        // under it and none under the second line: the paragraph goes to the next page.
        // 17: a line, then a paragraph of three lines with widow control, line 1
        // referencing a note of one line and line 2 one of four: the note of line 1 counts
        // under line 2, though widow control lets no page end there, and page 1 takes
        // everything with two lines of the second note. 18: case 17 without the line.
        // From 19 on, under a line that references a note of one line, which leaves room for
        // five lines more. 19: eight paragraphs of one line, the fourth referencing a note
        // of three lines, which cannot start under it: Word 2010 keeps that line and sends
        // its note wholly to the next page. 20: one paragraph of eight lines without widow
        // control, its fourth so: the line goes with its note in Word 2010 too, as it is not
        // in its paragraph's first block. 21: two lines, then a paragraph of five lines with
        // widow control, its second so: Word 2010 keeps the first two. 22: case 21 with the
        // third line so, which is the second block. 23: one paragraph of eight lines without
        // widow control, line 2 referencing a note of eight lines, which is cut after three,
        // and line 3 one of two, which cannot start beside the other five: line 3, the first
        // of page 2 but not in its paragraph's first block, goes on to page 3 with it, in
        // Word 2010 too (a hypothesis until a Word render).
        let lay = |mode: CompatMode, case: usize, cell: bool| {
            let document = with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let count = match case {
                        3 | 13 | 15 => 5,
                        5 => 7,
                        6 | 11 | 14 | 16 | 17 | 18 => 4,
                        10 => 2,
                        23 => 8,
                        19.. => 3,
                        _ => 6,
                    };
                    let long = footnote(document, (style, mark), count, spacing(0.0, 0.0));
                    let short = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                    let pair = footnote(document, (style, mark), 2, spacing(0.0, 0.0));
                    let line =
                        |notes: &[NoteId]| referencing(style, (0, 0), notes, spacing(0.0, 0.0));
                    // One paragraph of `count` lines, with widow control where `widow`
                    // says so, `notes` giving the line of each note it references.
                    let lines_with = |count: usize, notes: &[(usize, NoteId)], widow: bool| {
                        let mut inlines = Vec::new();
                        for at in 1..=count {
                            if at > 1 {
                                inlines.push(Inline::line_break(BreakClear::None, style));
                            }
                            inlines.push(Inline::text("A", style));
                            inlines.extend(
                                notes
                                    .iter()
                                    .filter(|(line, _)| *line == at)
                                    .map(|(_, note)| Inline::note_reference(*note, false, style)),
                            );
                        }
                        Paragraph::new(style)
                            .with_props(spacing(0.0, 0.0).with_widow_control(widow))
                            .with_inlines(inlines)
                            .into()
                    };
                    let lines_of =
                        |count, notes: &[(usize, NoteId)]| lines_with(count, notes, false);
                    // `count` paragraphs of one line, the notes of `notes` referenced by
                    // theirs, and a table of one line in place of paragraph `table`.
                    let paragraphs =
                        |count: usize, notes: &[(usize, &[NoteId])], table: Option<usize>| {
                            (1..=count)
                                .map(|at| {
                                    if table == Some(at) {
                                        return row_holding(vec![line(&[])]);
                                    }
                                    let referenced = notes
                                        .iter()
                                        .find(|(line, _)| *line == at)
                                        .map_or(&[][..], |(_, notes)| *notes);
                                    line(referenced)
                                })
                                .collect::<Vec<Block>>()
                        };
                    let blocks: Vec<Block> = match case {
                        2 => vec![lines_of(8, &[(3, long), (5, short)])],
                        4 => paragraphs(8, &[(3, &[long, short])], None),
                        5 => paragraphs(5, &[(3, &[long])], Some(4)),
                        6 => vec![lines_of(8, &[(2, long)])],
                        7 => vec![lines_of(8, &[(7, long)])],
                        8 => paragraphs(8, &[(7, &[long])], None),
                        9 => paragraphs(8, &[(7, &[long])], Some(8)),
                        10 => paragraphs(8, &[(6, &[long]), (8, &[short])], None),
                        11 => vec![lines_of(4, &[(1, long)])],
                        12 => vec![lines_of(8, &[(3, long), (4, short)])],
                        13 => vec![line(&[]), lines_with(8, &[(1, long)], true)],
                        14 => vec![line(&[]), lines_with(3, &[(1, long)], true)],
                        15 => vec![lines_of(8, &[(1, pair), (2, long)])],
                        16 => {
                            let mut blocks = paragraphs(4, &[], None);
                            blocks.push(lines_with(4, &[(1, long)], true));
                            blocks
                        }
                        17 => vec![line(&[]), lines_with(3, &[(1, short), (2, long)], true)],
                        18 => vec![lines_with(3, &[(1, short), (2, long)], true)],
                        19 => paragraphs(8, &[(4, &[long])], None),
                        20 => vec![lines_of(8, &[(4, long)])],
                        23 => vec![lines_of(8, &[(2, long), (3, pair)])],
                        21 | 22 => {
                            let mut blocks = paragraphs(2, &[], None);
                            blocks.push(lines_with(5, &[(case - 19, long)], true));
                            blocks
                        }
                        _ => paragraphs(8, &[(3, &[long])], None),
                    };
                    let mut above = Vec::new();
                    if case >= 19 {
                        above.push(line(&[short]));
                    }
                    if cell {
                        above.push(
                            table_with(
                                vec![
                                    Row::default()
                                        .with_cells([Cell::default().with_blocks(blocks)]),
                                ],
                                0.0,
                            )
                            .into(),
                        );
                    } else {
                        above.extend(blocks);
                    }
                    above
                },
            );
            noted_pages(&document).0
        };
        for mode in [CompatMode::Word2013, CompatMode::Word2010] {
            for case in 1..=23 {
                let body = lay(mode, case, false);
                let cell = lay(mode, case, true);
                assert_eq!(cell, body, "{mode:?}, case {case}");
            }
        }
        // The lines of text on page `page` in the cell.
        let lines = |mode: CompatMode, case: usize, page: usize| {
            lay(mode, case, true)[page]
                .1
                .iter()
                .filter(|(text, _)| text.starts_with('A'))
                .count()
        };
        // The separator takes a line's room: beside a note of five lines the page has room
        // for two, beside one of four for three.
        for mode in [CompatMode::Word2013, CompatMode::Word2010] {
            for (case, count) in [
                (1, 3),
                (2, 3),
                (3, 3),
                (4, 3),
                (5, 3),
                (6, 3),
                (7, 6),
                (8, 6),
                (9, 6),
                (10, 5),
                (11, 3),
                (12, 3),
                (13, 3),
                (14, 4),
                (15, 2),
                (16, 4),
                (17, 4),
                (18, 3),
                (20, 4),
                (22, 5),
                (23, 3),
            ] {
                assert_eq!(lines(mode, case, 0), count, "{mode:?}, case {case}");
            }
            assert_eq!(lines(mode, 7, 1), 1, "{mode:?}");
            assert_eq!(lines(mode, 23, 1), 0, "{mode:?}");
        }
        assert_eq!(lines(CompatMode::Word2013, 19, 0), 4);
        assert_eq!(lines(CompatMode::Word2010, 19, 0), 5);
        assert_eq!(lines(CompatMode::Word2013, 21, 0), 3);
        assert_eq!(lines(CompatMode::Word2010, 21, 0), 5);
    }

    #[test]
    fn a_paragraph_s_space_after_stays_above_the_notes_of_its_last_block() {
        use crate::ir::NotePosition;
        // Lines of 20 pt from 20, the notes' room ending at 180, a separator of 20 pt. A
        // paragraph with `after` below it whose last line, or one of an earlier block,
        // references a note of two lines (60 pt with the separator): under five lines, to
        // 120, the note fits whole without space after, and with 10 pt after neither whole
        // nor, by its widow control, cut, so that the last block goes to the next page (the
        // Word sweep's family 5, #727). The note of an earlier block does not count it.
        let lay = |after: f64, lines: (usize, usize), count: usize| {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), count, spacing(0.0, 0.0));
                    vec![referencing(style, lines, &[note], spacing(0.0, after))]
                },
            );
            let (pages, _) = noted_pages(&document);
            (texts_and_notes(&pages, 0), texts_and_notes(&pages, 1))
        };
        assert_eq!(lay(0.0, (4, 0), 2), ((5, 2), (0, 0)));
        assert_eq!(lay(10.0, (4, 0), 2), ((3, 0), (2, 2)));
        assert_eq!(lay(10.0, (3, 1), 2), ((3, 0), (2, 2)));
        assert_eq!(lay(10.0, (2, 2), 2), ((5, 2), (0, 0)));
        // A note of six lines is cut under four lines, to 100, where it leaves room for three
        // of them, and above that space for two.
        assert_eq!(lay(0.0, (3, 0), 6), ((4, 3), (0, 3)));
        assert_eq!(lay(10.0, (3, 0), 6), ((4, 2), (0, 4)));
    }

    #[test]
    fn the_first_note_of_a_page_keeps_its_space_before_less_the_space_after_the_note_before() {
        use crate::ir::NotePosition;
        // A page whose line references a note of one line with 10 pt before it, alone in the
        // document, or after a page whose note has `after` below it: the note of the next
        // page is under its separator by what of its 10 pt that space does not cover (the
        // Word sweep's family 5, #727). The separator's line is 6.25 pt above the bottom of
        // its 20 pt, which are above that space.
        let lay = |mode: CompatMode, after: Option<f64>| {
            let document = with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let mut blocks = Vec::new();
                    if let Some(after) = after {
                        let note = footnote(document, (style, mark), 1, spacing(0.0, after));
                        blocks.push(referencing(style, (0, 5), &[note], spacing(0.0, 0.0)));
                    }
                    let note = footnote(document, (style, mark), 1, spacing(10.0, 0.0));
                    let props = spacing(0.0, 0.0).with_page_break_before(after.is_some());
                    blocks.push(referencing(style, (0, 0), &[note], props));
                    blocks
                },
            );
            noted_pages(&document).0.pop().expect("a page").0
        };
        for mode in [CompatMode::Word2013, CompatMode::Word2010] {
            for (after, separator) in [
                (None, 143.75),
                (Some(0.0), 143.75),
                (Some(4.0), 147.75),
                (Some(20.0), 153.75),
            ] {
                assert_eq!(lay(mode, after), [separator], "{mode:?}, {after:?}");
            }
        }
    }

    #[test]
    fn a_note_sent_on_keeps_its_space_before_less_the_space_after_the_note_before_it() {
        use crate::ir::NotePosition;
        // A line referencing a note of one line with 4 pt after, three lines, and one
        // referencing a note of three lines with 10 pt before and 20 pt after, which cannot
        // start under it. In Word 2010 the line stays, and the note goes to the next page
        // whole: 6 pt under the continuation separator, whose line is 6.25 pt above the
        // bottom of its 20 pt. 60 pt of lines and 20 pt after them end at 180.
        let document = with_notes_in(
            CompatMode::Word2010,
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let before = footnote(document, (style, mark), 1, spacing(0.0, 4.0));
                let note = footnote(document, (style, mark), 3, spacing(10.0, 20.0));
                vec![
                    referencing(style, (0, 0), &[before], spacing(0.0, 0.0)),
                    lines(style, 3, spacing(0.0, 0.0)),
                    referencing(style, (0, 0), &[note], spacing(0.0, 0.0)),
                ]
            },
        );
        let (pages, _) = noted_pages(&document);
        assert_eq!(texts_and_notes(&pages, 0), (5, 1), "{pages:?}");
        assert_eq!(texts_and_notes(&pages, 1), (0, 3), "{pages:?}");
        assert_eq!(pages[1].0, [180.0 - 20.0 - 60.0 - 6.0 - 6.25]);
    }

    #[test]
    fn the_space_after_the_separator_and_that_before_the_first_note_do_not_add_up() {
        use crate::ir::{NoteKind, NotePosition, NoteSeparators};
        // A separator with 8 pt after it above a note with 4 or 12 pt before: the larger is
        // between them, as between two paragraphs.
        let lay = |before: f64| {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let separator = Paragraph::new(style)
                        .with_props(spacing(0.0, 8.0))
                        .with_inlines([Inline::separator(style)]);
                    document.set_note_separators(
                        NoteKind::Footnote,
                        NoteSeparators::default().with_separator([separator.into()]),
                    );
                    let note = footnote(document, (style, mark), 1, spacing(before, 0.0));
                    vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
                },
            );
            noted_pages(&document).0[0].0.clone()
        };
        assert_eq!(lay(4.0), [160.0 - 8.0 - 6.25]);
        assert_eq!(lay(12.0), [160.0 - 12.0 - 6.25]);
    }

    #[test]
    fn a_note_that_fits_whole_under_its_line_in_a_row_with_borders_is_not_cut() {
        use crate::ir::NotePosition;
        // A table with borders 6 pt thick, of a paragraph of eight lines without widow
        // control, the second referencing a note of four lines (re-check of #577). Under
        // the border above, two lines end at 66 and the border below them at 72, above the
        // note's 100 pt from 80: the note fits whole under its line, so page 1 takes the
        // two lines and the note whole, and no more lines with the note cut.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let note = footnote(document, (style, mark), 4, spacing(0.0, 0.0));
                let paragraph = referencing(
                    style,
                    (1, 6),
                    &[note],
                    spacing(0.0, 0.0).with_widow_control(false),
                );
                let row = Row::default().with_cells([Cell::default().with_blocks([paragraph])]);
                vec![table_with(vec![row], 6.0).into()]
            },
        );
        let (pages, _) = noted_pages(&document);
        let count = |page: &Separated, start: char| {
            page.1
                .iter()
                .filter(|(text, _)| text.starts_with(start))
                .count()
        };
        assert_eq!(count(&pages[0], 'A'), 2, "{pages:?}");
        assert_eq!(count(&pages[0], 'N'), 4, "{pages:?}");
    }

    #[test]
    fn a_row_of_a_least_height_does_not_cut_a_note_that_fits_whole_under_its_line() {
        use crate::ir::{NotePosition, RowHeight};
        // A row of at least 100 pt holding three lines, the third referencing a note of
        // four lines, at the top of the page (re-check of #577): the note fits whole under
        // its line, so the row is filled only as far as the note leaves room, and the
        // note goes on the page whole, not cut to fill the row.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let note = footnote(document, (style, mark), 4, spacing(0.0, 0.0));
                let row = Row::default()
                    .with_height(RowHeight::AtLeast(Pt(100.0)))
                    .with_cells([Cell::default().with_blocks([referencing(
                        style,
                        (2, 0),
                        &[note],
                        spacing(0.0, 0.0),
                    )])]);
                vec![table_with(vec![row], 0.0).into()]
            },
        );
        let (pages, _) = noted_pages(&document);
        let count = |page: &Separated, start: char| {
            page.1
                .iter()
                .filter(|(text, _)| text.starts_with(start))
                .count()
        };
        assert_eq!(count(&pages[0], 'A'), 3, "{pages:?}");
        assert_eq!(count(&pages[0], 'N'), 4, "{pages:?}");
    }

    #[test]
    fn the_room_under_a_note_s_line_takes_the_cell_s_margins_and_the_borders() {
        use crate::ir::{CellMargins, NotePosition};
        // A line, then a table with borders 6 pt thick and cells with top and bottom
        // margins of 6 pt, of a paragraph of `count` lines without widow control, the
        // first referencing a note of four lines (re-check of #577). Under that line, with
        // the margins and the borders, 96 pt are left, under the note's 100 pt whole: the
        // note is cut after two lines, under a piece of one line. Without one margin or
        // border, the note would fit whole there.
        let lay = |count: usize| {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), 4, spacing(0.0, 0.0));
                    let margins = CellMargins::default()
                        .with_top(Pt(6.0))
                        .with_bottom(Pt(6.0));
                    let paragraph = referencing(
                        style,
                        (0, count - 1),
                        &[note],
                        spacing(0.0, 0.0).with_widow_control(false),
                    );
                    let row = Row::default().with_cells([Cell::default()
                        .with_margins(Some(margins))
                        .with_blocks([paragraph])]);
                    vec![
                        lines(style, 1, spacing(0.0, 0.0)),
                        table_with(vec![row], 6.0).into(),
                    ]
                },
            );
            let (pages, _) = noted_pages(&document);
            let texts = |start: char| {
                pages[0]
                    .1
                    .iter()
                    .filter(|(text, _)| text.starts_with(start))
                    .count()
            };
            (texts('A'), texts('N'))
        };
        assert_eq!(lay(8), (2, 2));
        assert_eq!(lay(2), (2, 2));
    }

    /// The lines starting with `A` and with `N` on page `page` of `pages`: the text and
    /// the notes' lines.
    fn texts_and_notes(pages: &[Separated], page: usize) -> (usize, usize) {
        let count = |start: char| {
            pages.get(page).map_or(0, |page| {
                page.1
                    .iter()
                    .filter(|(text, _)| text.starts_with(start))
                    .count()
            })
        };
        (count('A'), count('N'))
    }

    #[test]
    fn a_note_of_another_cell_below_a_cut_line_takes_no_room_under_it() {
        use crate::ir::NotePosition;
        // A row of two cells of five lines without widow control, at the top of the page:
        // line 2 of the first references a note of one line, line 1 of the second one of
        // six (re-check of #577). Under line 1, the second note fits whole: the note of
        // the first cell's line 2, below it, takes no room there. Page 1 takes the first
        // line of each cell and the second note whole.
        for mode in [CompatMode::Word2013, CompatMode::Word2010] {
            let document = with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let short = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                    let long = footnote(document, (style, mark), 6, spacing(0.0, 0.0));
                    let props = || spacing(0.0, 0.0).with_widow_control(false);
                    let row = Row::default().with_cells([
                        Cell::default().with_blocks([referencing(
                            style,
                            (1, 3),
                            &[short],
                            props(),
                        )]),
                        Cell::default().with_blocks([referencing(style, (0, 4), &[long], props())]),
                    ]);
                    vec![table_with(vec![row], 0.0).into()]
                },
            );
            let (pages, _) = noted_pages(&document);
            assert_eq!(texts_and_notes(&pages, 0), (2, 6), "{mode:?}: {pages:?}");
        }
    }

    #[test]
    fn a_note_is_weighed_against_the_notes_of_lines_that_end_above_its_line_s_bottom() {
        use crate::ir::NotePosition;
        // A row of two cells of five lines without widow control, at the top of the page;
        // the first cell's paragraph has 10 pt before it, so that its line 2, from 30 to
        // 50, references a note of one line across the bottom of the second cell's line 2,
        // from 20 to 40, which references a note of five lines (re-check of #577). A piece
        // ending under the second cell's line 2 takes neither the first cell's line 2 nor
        // its note, and leaves the second note room to fit whole: page 1 takes the first
        // cell's line 1, the second's lines 1 and 2, and the second note whole.
        for mode in [CompatMode::Word2013, CompatMode::Word2010] {
            let document = with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let short = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                    let long = footnote(document, (style, mark), 5, spacing(0.0, 0.0));
                    let props = |before| spacing(before, 0.0).with_widow_control(false);
                    let row = Row::default().with_cells([
                        Cell::default().with_blocks([referencing(
                            style,
                            (1, 3),
                            &[short],
                            props(10.0),
                        )]),
                        Cell::default().with_blocks([referencing(
                            style,
                            (1, 3),
                            &[long],
                            props(0.0),
                        )]),
                    ]);
                    vec![table_with(vec![row], 0.0).into()]
                },
            );
            let (pages, _) = noted_pages(&document);
            assert_eq!(pages.len(), 2, "{mode:?}: {pages:?}");
            assert_eq!(texts_and_notes(&pages, 0), (3, 5), "{mode:?}: {pages:?}");
        }
    }

    #[test]
    fn a_note_is_weighed_against_the_notes_of_lines_a_piece_ending_under_its_line_takes() {
        use crate::ir::{CellMargins, NotePosition};
        // As above, but with the lines of both cells' line 2 from 20 to 40 and a margin of
        // 10 pt under the first cell: its line 2 needs a piece of 50 pt, more than the 40
        // under the second cell's line 2, so its note takes no room there either.
        for mode in [CompatMode::Word2013, CompatMode::Word2010] {
            let document = with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let short = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                    let long = footnote(document, (style, mark), 5, spacing(0.0, 0.0));
                    let props = || spacing(0.0, 0.0).with_widow_control(false);
                    let row = Row::default().with_cells([
                        Cell::default()
                            .with_margins(Some(CellMargins::default().with_bottom(Pt(10.0))))
                            .with_blocks([referencing(style, (1, 3), &[short], props())]),
                        Cell::default().with_blocks([referencing(style, (1, 3), &[long], props())]),
                    ]);
                    vec![table_with(vec![row], 0.0).into()]
                },
            );
            let (pages, _) = noted_pages(&document);
            assert_eq!(pages.len(), 2, "{mode:?}: {pages:?}");
            assert_eq!(texts_and_notes(&pages, 0), (3, 5), "{mode:?}: {pages:?}");
        }
    }

    #[test]
    fn a_piece_taller_than_its_room_takes_no_line_whose_note_was_not_weighed() {
        use crate::ir::{NotePosition, RowHeight};
        // A row of two cells at the top of the page: the first holds a nested table of one row,
        // then a line; the second a paragraph of lines kept together, then one of two lines.
        // With a nested row of 180 pt and nine lines kept together, both higher than the body,
        // the page takes the nested table past its bottom and the first line of the second
        // cell. A piece as high as the table has room for all nine lines, but the note of the
        // second was not weighed, and went on no page (#971). Where the lines kept together
        // fit, the page takes them with their notes, and the table goes to the next page: with
        // one of 140 pt three lines, the second referencing a note of nine lines, four of which
        // fit; with one of 100 pt three lines and the notes of the first two, of one line and
        // of two.
        let mut nine = [0; 9];
        nine[1] = 9;
        let cases = [
            (180.0, nine.as_slice(), 0, (2, 0)),
            (140.0, &[0, 9, 0], 0, (3, 4)),
            (100.0, &[1, 2, 0], 2, (3, 3)),
        ];
        for mode in [CompatMode::Word2013, CompatMode::Word2010] {
            for (height, kept, fourth, first) in cases {
                let document = with_notes_in(
                    mode,
                    setup(),
                    NotePosition::PageBottom,
                    Inline::separator,
                    |document, style, mark| {
                        // A paragraph whose lines reference a note of so many lines each, or
                        // none.
                        let mut paragraph = |notes: &[usize], props: ParagraphProps| -> Block {
                            let mut inlines = Vec::new();
                            for (at, &lines) in notes.iter().enumerate() {
                                if at > 0 {
                                    inlines.push(Inline::line_break(BreakClear::None, style));
                                }
                                inlines.push(Inline::text("A", style));
                                if lines > 0 {
                                    let props = spacing(0.0, 0.0);
                                    let note = footnote(document, (style, mark), lines, props);
                                    inlines.push(Inline::note_reference(note, false, style));
                                }
                            }
                            Paragraph::new(style)
                                .with_props(props)
                                .with_inlines(inlines)
                                .into()
                        };
                        let free = || spacing(0.0, 0.0).with_widow_control(false);
                        let nested = Row::default()
                            .with_height(RowHeight::AtLeast(Pt(height)))
                            .with_cells([Cell::default().with_blocks([paragraph(&[0], free())])]);
                        let nested = table_with(vec![nested], 0.0).into();
                        let row = Row::default().with_cells([
                            Cell::default().with_blocks([nested, paragraph(&[0], free())]),
                            Cell::default().with_blocks([
                                paragraph(kept, spacing(0.0, 0.0).with_keep_lines(true)),
                                paragraph(&[fourth, 0], free()),
                            ]),
                        ]);
                        vec![table_with(vec![row], 0.0).into()]
                    },
                );
                let (pages, _) = noted_pages(&document);
                assert_eq!(texts_and_notes(&pages, 0), first, "{mode:?}: {pages:?}");
                let shown = (0..pages.len()).map(|page| texts_and_notes(&pages, page));
                let shown = shown.fold((0, 0), |all, page| (all.0 + page.0, all.1 + page.1));
                let notes = kept.iter().sum::<usize>() + fourth;
                assert_eq!(
                    shown,
                    (kept.len() + 4, notes),
                    "{height}, {mode:?}: {pages:?}"
                );
            }
        }
    }

    #[test]
    fn a_note_is_weighed_against_no_note_of_a_line_widow_control_keeps_off_the_piece() {
        use crate::ir::NotePosition;
        // A row of two cells at the top of the page (re-check of #577): the first of three
        // lines, its line 2 referencing a note of one line; the second of five lines, its
        // line 2 referencing a note of five. The first cell's widow control (or its lines
        // kept together) lets no page end inside its three lines, so a piece ending under
        // the second cell's line 2 takes nothing of it, and leaves the second note room to
        // fit whole: page 1 takes the second cell's lines 1 and 2 and the second note
        // whole, page 2 the rest and the first note. So with widow control in both cells,
        // which a paragraph that references a footnote follows in a cell in every mode.
        let off = || spacing(0.0, 0.0).with_widow_control(false);
        let cases = [
            ("widow control", spacing(0.0, 0.0), off()),
            ("lines kept together", off().with_keep_lines(true), off()),
            (
                "widow control in both",
                spacing(0.0, 0.0),
                spacing(0.0, 0.0),
            ),
        ];
        for (case, first, second) in cases {
            for mode in [CompatMode::Word2013, CompatMode::Word2010] {
                let document = with_notes_in(
                    mode,
                    setup(),
                    NotePosition::PageBottom,
                    Inline::separator,
                    |document, style, mark| {
                        let short = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                        let long = footnote(document, (style, mark), 5, spacing(0.0, 0.0));
                        let row = Row::default().with_cells([
                            Cell::default().with_blocks([referencing(
                                style,
                                (1, 1),
                                &[short],
                                first.clone(),
                            )]),
                            Cell::default().with_blocks([referencing(
                                style,
                                (1, 3),
                                &[long],
                                second.clone(),
                            )]),
                        ]);
                        vec![table_with(vec![row], 0.0).into()]
                    },
                );
                let (pages, _) = noted_pages(&document);
                assert_eq!(pages.len(), 2, "{case}, {mode:?}: {pages:?}");
                let taken = [texts_and_notes(&pages, 0), texts_and_notes(&pages, 1)];
                assert_eq!(taken, [(2, 5), (6, 1)], "{case}, {mode:?}: {pages:?}");
            }
        }
    }

    #[test]
    fn a_note_is_weighed_against_the_notes_of_lines_of_other_cells_beside_its_line() {
        use crate::ir::NotePosition;
        // A row of two cells of five lines without widow control, at the top of the page,
        // the lines of both lining up: line 2 of the first references a note of one line,
        // line 2 of the second one of five (re-check of #577). Under line 2, the second note
        // does not fit whole after the first, so it is cut: page 1 takes two lines of each
        // cell, the first note and three lines of the second.
        for mode in [CompatMode::Word2013, CompatMode::Word2010] {
            let document = with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let short = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                    let long = footnote(document, (style, mark), 5, spacing(0.0, 0.0));
                    let props = || spacing(0.0, 0.0).with_widow_control(false);
                    let row = Row::default().with_cells([
                        Cell::default().with_blocks([referencing(
                            style,
                            (1, 3),
                            &[short],
                            props(),
                        )]),
                        Cell::default().with_blocks([referencing(style, (1, 3), &[long], props())]),
                    ]);
                    vec![table_with(vec![row], 0.0).into()]
                },
            );
            let (pages, _) = noted_pages(&document);
            assert_eq!(pages.len(), 2, "{mode:?}: {pages:?}");
            assert_eq!(texts_and_notes(&pages, 0), (4, 4), "{mode:?}: {pages:?}");
            assert_eq!(texts_and_notes(&pages, 1), (6, 2), "{mode:?}: {pages:?}");
        }
    }

    #[test]
    fn the_lines_of_other_cells_are_weighed_as_a_page_that_holds_nothing_else_puts_them() {
        use crate::ir::{LineSpacing, NotePosition, RowHeight, Spacing};
        // Re-check of #577. A line, then a row of at least 70 pt of two cells without widow
        // control: the first of two lines, line 1 referencing a note of one line; the
        // second of three, line 3 referencing one of three. Under line 3 the row's least
        // height does not fit, so the piece of that room on this page puts nothing; on a
        // page of its own it takes the first cell's lines, whose note is weighed: page 1
        // takes the row whole, the first note and a line of the second.
        let least = |mode: CompatMode| {
            with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let off = || spacing(0.0, 0.0).with_widow_control(false);
                    let a = footnote(document, (style, mark), 1, off());
                    let b = footnote(document, (style, mark), 3, off());
                    let row = Row::default()
                        .with_height(RowHeight::AtLeast(Pt(70.0)))
                        .with_cells([
                            Cell::default().with_blocks([referencing(style, (0, 1), &[a], off())]),
                            Cell::default().with_blocks([referencing(style, (2, 0), &[b], off())]),
                        ]);
                    vec![lines(style, 1, off()), table_with(vec![row], 0.0).into()]
                },
            )
        };
        // A line (or none), then a row of two cells of three lines with widow control:
        // line 1 of the first references a note of one line, line 2 of the second one of
        // `long` lines. No cell can end under line 2, so the piece on a page of its own
        // takes a line of each cell, and the first note is weighed: page 1 takes the row
        // whole, the first note and as much of the second as fits.
        let widow = |mode: CompatMode, text: usize, long: usize| {
            with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let a = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                    let b = footnote(document, (style, mark), long, spacing(0.0, 0.0));
                    let row = Row::default().with_cells([
                        Cell::default().with_blocks([referencing(
                            style,
                            (0, 2),
                            &[a],
                            spacing(0.0, 0.0),
                        )]),
                        Cell::default().with_blocks([referencing(
                            style,
                            (1, 1),
                            &[b],
                            spacing(0.0, 0.0),
                        )]),
                    ]);
                    let mut blocks = Vec::new();
                    if text > 0 {
                        blocks.push(lines(style, text, spacing(0.0, 0.0)));
                    }
                    blocks.push(table_with(vec![row], 0.0).into());
                    blocks
                },
            )
        };
        // At the top of the page: a cell of one exact 40.5 pt line referencing a note of one
        // line, beside one of five lines without widow control, its line 2 referencing a note
        // of five. The 40.5 pt line ends below line 2, so a piece ending under line 2 does
        // not take it, and its note is not weighed: page 1 takes lines 1 and 2 of the
        // second cell and its note whole.
        let tall = |mode: CompatMode| {
            with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let a = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                    let b = footnote(document, (style, mark), 5, spacing(0.0, 0.0));
                    let exact = ParagraphProps::default()
                        .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(40.5))));
                    let row = Row::default().with_cells([
                        Cell::default().with_blocks([referencing(style, (0, 0), &[a], exact)]),
                        Cell::default().with_blocks([referencing(
                            style,
                            (1, 3),
                            &[b],
                            spacing(0.0, 0.0).with_widow_control(false),
                        )]),
                    ]);
                    vec![table_with(vec![row], 0.0).into()]
                },
            )
        };
        for mode in [CompatMode::Word2013, CompatMode::Word2010] {
            let (pages, _) = noted_pages(&least(mode));
            assert_eq!(pages.len(), 2, "{mode:?}: {pages:?}");
            assert_eq!(texts_and_notes(&pages, 0), (6, 2), "{mode:?}: {pages:?}");
            let (pages, _) = noted_pages(&widow(mode, 1, 4));
            assert_eq!(pages.len(), 2, "{mode:?}: {pages:?}");
            assert_eq!(texts_and_notes(&pages, 0), (7, 3), "{mode:?}: {pages:?}");
            let (pages, _) = noted_pages(&widow(mode, 0, 5));
            assert_eq!(texts_and_notes(&pages, 0), (6, 4), "{mode:?}: {pages:?}");
            let (pages, _) = noted_pages(&tall(mode));
            assert_eq!(texts_and_notes(&pages, 0), (2, 5), "{mode:?}: {pages:?}");
            assert_eq!(texts_and_notes(&pages, 1), (4, 1), "{mode:?}: {pages:?}");
        }
    }

    #[test]
    fn a_row_word_could_not_hold_goes_whole_with_its_note_cut() {
        use crate::ir::NotePosition;
        // A line, then a row of 64 cells, more than Word holds, which no page cuts: its
        // first cell of four lines, the first referencing a note of five lines, the others
        // of a line each (re-check of #577). As a row of exact height, it goes whole on
        // page 1 with two lines of its note, the rest of the note on page 2.
        let document = with_notes_in(
            CompatMode::Word2013,
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let note = footnote(document, (style, mark), 5, spacing(0.0, 0.0));
                let first = Cell::default().with_blocks([referencing(
                    style,
                    (0, 3),
                    &[note],
                    spacing(0.0, 0.0),
                )]);
                let others = (1..64)
                    .map(|_| Cell::default().with_blocks([lines(style, 1, spacing(0.0, 0.0))]));
                let row = Row::default().with_cells(std::iter::once(first).chain(others));
                vec![
                    lines(style, 1, spacing(0.0, 0.0)),
                    table_with(vec![row], 0.0).into(),
                ]
            },
        );
        let (pages, _) = noted_pages(&document);
        assert_eq!(pages.len(), 2, "{pages:?}");
        assert_eq!(texts_and_notes(&pages, 0), (68, 2), "{pages:?}");
        assert_eq!(texts_and_notes(&pages, 1), (0, 3), "{pages:?}");
    }

    #[test]
    fn a_band_no_page_cuts_goes_whole_with_its_note_cut() {
        use crate::ir::{NotePosition, RowHeight, VerticalMerge};
        // Bands no page cuts under a line, whose note is cut where it does not fit under
        // the band (re-check of #577). A line, then a row of an exact 80 pt of four lines,
        // the first referencing a note of five lines: page 1 takes the row whole and two
        // lines of the note, page 2 the rest of the note. Under three lines the note cannot
        // start under the row, which goes to page 2 with it; before Word 2013, under a line
        // that references a note of one line, the row stays, its note going wholly to page
        // 2. And a line, then two rows tied by a merged cell, the first's other
        // cell referencing a note of four lines, the second's holding two lines: page 1
        // takes the band whole and two lines of the note.
        let exact = |mode: CompatMode, above: usize, held: bool| {
            with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), 5, spacing(0.0, 0.0));
                    let row = Row::default()
                        .with_height(RowHeight::Exact(Pt(80.0)))
                        .with_cells([Cell::default().with_blocks([referencing(
                            style,
                            (0, 3),
                            &[note],
                            spacing(0.0, 0.0),
                        )])]);
                    let before = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                    let before: &[_] = if held { &[before] } else { &[] };
                    vec![
                        referencing(style, (0, above - 1), before, spacing(0.0, 0.0)),
                        table_with(vec![row], 0.0).into(),
                    ]
                },
            )
        };
        let (pages, _) = noted_pages(&exact(CompatMode::Word2013, 1, false));
        assert_eq!(pages.len(), 2, "{pages:?}");
        assert_eq!(texts_and_notes(&pages, 0), (5, 2), "{pages:?}");
        let (pages, _) = noted_pages(&exact(CompatMode::Word2010, 3, false));
        assert_eq!(texts_and_notes(&pages, 0), (3, 0), "{pages:?}");
        assert_eq!(texts_and_notes(&pages, 1), (4, 3), "{pages:?}");
        let (pages, _) = noted_pages(&exact(CompatMode::Word2010, 1, true));
        assert_eq!(pages.len(), 2, "{pages:?}");
        assert_eq!(texts_and_notes(&pages, 0), (5, 1), "{pages:?}");
        assert_eq!(texts_and_notes(&pages, 1), (0, 5), "{pages:?}");
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let note = footnote(document, (style, mark), 4, spacing(0.0, 0.0));
                let merged = |merge| {
                    Cell::default()
                        .with_vertical_merge(merge)
                        .with_blocks([lines(style, 1, spacing(0.0, 0.0))])
                };
                let rows = vec![
                    Row::default().with_cells([
                        merged(VerticalMerge::Restart),
                        Cell::default().with_blocks([referencing(
                            style,
                            (0, 0),
                            &[note],
                            spacing(0.0, 0.0),
                        )]),
                    ]),
                    Row::default().with_cells([
                        merged(VerticalMerge::Continue),
                        Cell::default().with_blocks([lines(style, 2, spacing(0.0, 0.0))]),
                    ]),
                ];
                vec![
                    lines(style, 1, spacing(0.0, 0.0)),
                    table_with(rows, 0.0).into(),
                ]
            },
        );
        let (pages, _) = noted_pages(&document);
        assert_eq!(texts_and_notes(&pages, 0).1, 2, "{pages:?}");
        assert!(pages[0].1.contains(&at("A1", 56.0)), "{pages:?}");
    }

    #[test]
    fn before_word_2013_a_row_takes_nothing_of_a_deferred_note_s_cell_after_its_line() {
        use crate::ir::NotePosition;
        // A line referencing a note of one line, then a row of two cells: the first holds a
        // line, the second eight paragraphs of one line, the fourth referencing a note of six
        // lines, two of which do not fit under it (re-check of #577). In Word 2010 the line
        // stays, its note going wholly to the next page, and the row takes nothing of that
        // cell after it, though another line would fit above the first note: page 1 takes the
        // first cell's line and four paragraphs of the second.
        let document = with_notes_in(
            CompatMode::Word2010,
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let before = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                let note = footnote(document, (style, mark), 6, spacing(0.0, 0.0));
                let paragraphs: Vec<Block> = (1..=8)
                    .map(|at| {
                        let notes: &[crate::ir::NoteId] = if at == 4 { &[note] } else { &[] };
                        referencing(style, (0, 0), notes, spacing(0.0, 0.0))
                    })
                    .collect();
                let row = Row::default().with_cells([
                    Cell::default().with_blocks([lines(style, 1, spacing(0.0, 0.0))]),
                    Cell::default().with_blocks(paragraphs),
                ]);
                vec![
                    referencing(style, (0, 0), &[before], spacing(0.0, 0.0)),
                    table_with(vec![row], 0.0).into(),
                ]
            },
        );
        let (pages, _) = noted_pages(&document);
        assert_eq!(texts_and_notes(&pages, 0), (6, 1), "{pages:?}");
        assert_eq!(texts_and_notes(&pages, 1), (1, 6), "{pages:?}");
    }

    #[test]
    fn a_line_goes_on_with_its_note_where_only_that_of_the_line_beside_it_cannot_start() {
        use crate::ir::NotePosition;
        // A line referencing a note of one line, then a row of two cells of four lines, each
        // a paragraph, the third of the first cell referencing a note of one line, which fits
        // under it, and the third of the second one of three lines, which then cannot start.
        // The row is cut above both lines in every mode: a hypothesis until a Word render.
        for mode in [CompatMode::Word2013, CompatMode::Word2010] {
            let document = with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let mut note =
                        |count| footnote(document, (style, mark), count, spacing(0.0, 0.0));
                    let (before, short, long) = (note(1), note(1), note(3));
                    let cell = |note| {
                        Cell::default().with_blocks(lines_noted(style, 4, &[(3, note)], false))
                    };
                    let row = Row::default().with_cells([cell(short), cell(long)]);
                    vec![
                        referencing(style, (0, 0), &[before], spacing(0.0, 0.0)),
                        table_with(vec![row], 0.0).into(),
                    ]
                },
            );
            let (pages, _) = noted_pages(&document);
            assert_eq!(texts_and_notes(&pages, 0), (5, 1), "{mode:?}: {pages:?}");
            assert_eq!(texts_and_notes(&pages, 1), (4, 4), "{mode:?}: {pages:?}");
        }
    }

    #[test]
    fn a_cut_note_keeps_a_lower_line_of_another_cell_that_references_a_note_off_the_page() {
        use crate::ir::NotePosition;
        // A row of two cells: a line referencing a note of nine lines, which is cut under it
        // wherever the row ends, and three lines, each a paragraph, the third referencing a
        // note of one line where `noted`. That note would come after the one cut, so its line
        // goes to the next page with it; without a note the line stays.
        let lay = |mode: CompatMode, noted: bool| {
            let document = with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let long = footnote(document, (style, mark), 9, spacing(0.0, 0.0));
                    let short = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                    let notes: &[_] = if noted { &[(3, short)] } else { &[] };
                    let row = Row::default().with_cells([
                        Cell::default().with_blocks(lines_noted(style, 1, &[(1, long)], false)),
                        Cell::default().with_blocks(lines_noted(style, 3, notes, false)),
                    ]);
                    vec![table_with(vec![row], 0.0).into()]
                },
            );
            let (pages, _) = noted_pages(&document);
            (texts_and_notes(&pages, 0), texts_and_notes(&pages, 1))
        };
        for mode in [CompatMode::Word2013, CompatMode::Word2010] {
            assert_eq!(lay(mode, true), ((3, 5), (1, 5)), "{mode:?}");
            assert_eq!(lay(mode, false), ((4, 4), (0, 5)), "{mode:?}");
        }
    }

    #[test]
    fn a_line_of_another_cell_beside_a_cut_note_s_line_keeps_its_note() {
        use crate::ir::NotePosition;
        // A line of text, then a row of two cells (re-check of #577): the first holds a
        // line referencing a note of eight lines and two more lines, without widow
        // control; the second a line referencing a note of one line. The second cell's
        // line is beside the first line of the first cell, not below it: it keeps its note as
        // a line referencing both notes does, the second going wholly to the next page.
        // Page 1 takes the first line of each cell, under the line of text, and five lines of
        // the first note.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let long = footnote(document, (style, mark), 8, spacing(0.0, 0.0));
                let short = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                let props = || spacing(0.0, 0.0).with_widow_control(false);
                let row = Row::default().with_cells([
                    Cell::default().with_blocks([referencing(style, (0, 2), &[long], props())]),
                    Cell::default().with_blocks([referencing(style, (0, 0), &[short], props())]),
                ]);
                vec![
                    lines(style, 1, spacing(0.0, 0.0)),
                    table_with(vec![row], 0.0).into(),
                ]
            },
        );
        let (pages, _) = noted_pages(&document);
        let count = |page: &Separated, start: char| {
            page.1
                .iter()
                .filter(|(text, _)| text.starts_with(start))
                .count()
        };
        // `A`, then `A1` and `A2` side by side.
        assert_eq!(count(&pages[0], 'A'), 3, "{pages:?}");
        assert_eq!(count(&pages[0], 'N'), 5, "{pages:?}");
        assert_eq!(
            pages[0].1.iter().filter(|(_, y)| *y == 56.0).count(),
            2,
            "{pages:?}"
        );
    }

    #[test]
    fn a_note_a_cell_cuts_keeps_no_line_of_another_cell_off_the_page() {
        use crate::ir::NotePosition;
        // A row of two cells, one holding a line that references a note of eight lines,
        // the other two paragraphs of `each` lines without widow control, in either order
        // (re-check of #577). Of three lines each, the row is cut: page 1 takes five lines
        // of the paragraphs, two of the second among them, and two of the note, which is
        // cut. Of two lines each, the row goes whole, and three lines of the note.
        let lay = |mode: CompatMode, each: usize, note_first: bool| {
            let document = with_notes_in(
                mode,
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), 8, spacing(0.0, 0.0));
                    let props = || spacing(0.0, 0.0).with_widow_control(false);
                    let noted =
                        Cell::default().with_blocks([referencing(style, (0, 0), &[note], props())]);
                    let other = Cell::default()
                        .with_blocks([lines(style, each, props()), lines(style, each, props())]);
                    let cells = if note_first {
                        [noted, other]
                    } else {
                        [other, noted]
                    };
                    vec![table_with(vec![Row::default().with_cells(cells)], 0.0).into()]
                },
            );
            let (pages, _) = noted_pages(&document);
            let count = |start: char| {
                pages[0]
                    .1
                    .iter()
                    .filter(|(text, _)| text.starts_with(start))
                    .count()
            };
            (count('A'), count('N'))
        };
        for mode in [CompatMode::Word2013, CompatMode::Word2010] {
            for note_first in [true, false] {
                let case = format!("{mode:?}, note first {note_first}");
                assert_eq!(lay(mode, 3, note_first), (6, 2), "{case}");
                assert_eq!(lay(mode, 2, note_first), (5, 3), "{case}");
            }
        }
    }

    #[test]
    fn a_footnote_in_a_row_a_merged_cell_ties_to_the_one_above_is_laid_out() {
        use crate::ir::{NotePosition, VerticalMerge};
        // Two rows tied by a cell merged down from the first, the second's other cell
        // referencing a note: the band goes whole, and the note under it.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let note = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                let merged = |merge| {
                    Cell::default()
                        .with_vertical_merge(merge)
                        .with_blocks([lines(style, 1, spacing(0.0, 0.0))])
                };
                let rows = vec![
                    Row::default().with_cells([
                        merged(VerticalMerge::Restart),
                        Cell::default().with_blocks([lines(style, 1, spacing(0.0, 0.0))]),
                    ]),
                    Row::default().with_cells([
                        merged(VerticalMerge::Continue),
                        Cell::default().with_blocks([referencing(
                            style,
                            (0, 0),
                            &[note],
                            spacing(0.0, 0.0),
                        )]),
                    ]),
                ];
                vec![table_with(rows, 0.0).into()]
            },
        );
        let (pages, reported) = noted_pages(&document);
        assert!(
            reported.iter().all(|m| !m.contains("footnote")),
            "{reported:?}"
        );
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].0, [153.75]);
        assert!(pages[0].1.contains(&at("A1", 56.0)), "{:?}", pages[0].1);
        assert!(pages[0].1.contains(&at("N", 176.0)));
    }

    #[test]
    fn a_row_s_room_beside_its_notes_is_found_to_well_under_a_line() {
        use crate::ir::NotePosition;
        // A line of text, then a row of 30 exact lines of 7 pt, the third referencing a note
        // of one line: the first page holds the 14 lines (98 pt) that fit above the 40 pt of
        // the note and its separator, which only a search to well under a point finds, as
        // the notes leave the row 100 pt, at which no line ends.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let note = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                let thin = ParagraphProps::default()
                    .with_widow_control(false)
                    .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(7.0))));
                vec![
                    lines(style, 1, spacing(0.0, 0.0)),
                    row_holding(vec![referencing(style, (2, 27), &[note], thin)]),
                ]
            },
        );
        let (pages, _) = noted_pages(&document);
        let rows = pages[0]
            .1
            .iter()
            .filter(|(text, _)| text.starts_with('A'))
            .count();
        assert_eq!(rows, 1 + 14);
        assert_eq!(pages[0].0, [153.75]);
    }

    #[test]
    fn the_notes_of_the_last_piece_of_a_cut_row_start_under_the_border_below_it() {
        use crate::ir::{Border, BorderSide, NotePosition, TableBorders, TableLayout, TableProps};
        // A table with borders 6 pt thick: a row of eleven exact 22 pt lines without widow
        // control, the eighth referencing a note of one line, then a row of one line
        // (re-check of #577). Page 1 takes six lines. On page 2, under the border above,
        // the rest of the row would end at 136 and the border below it at 142, under the
        // note's 40 pt from 140: page 2 takes four lines, the note under them, and page 3
        // the last line and the next row.
        let document =
            with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                    let tall = ParagraphProps::default()
                        .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(22.0))))
                        .with_widow_control(false);
                    let line = BorderSide::Line(Border::default().with_width(Pt(6.0)));
                    let borders = TableBorders::default()
                        .with_top(line)
                        .with_bottom(line)
                        .with_inside_horizontal(line);
                    let rows =
                        vec![
                            Row::default().with_cells([Cell::default()
                                .with_blocks([referencing(style, (7, 3), &[note], tall)])]),
                            Row::default().with_cells([Cell::default().with_blocks([lines(
                                style,
                                1,
                                spacing(0.0, 0.0),
                            )])]),
                        ];
                    vec![
                        Table::default()
                            .with_grid(vec![Pt(100.0)])
                            .with_props(
                                TableProps::default()
                                    .with_layout(TableLayout::Fixed)
                                    .with_borders(borders),
                            )
                            .with_rows(rows)
                            .into(),
                    ]
                },
            );
        let (pages, _) = noted_pages(&document);
        let count = |page: &Separated, start: char| {
            page.1
                .iter()
                .filter(|(text, _)| text.starts_with(start))
                .count()
        };
        assert_eq!(count(&pages[0], 'A'), 6, "{pages:?}");
        assert_eq!(count(&pages[1], 'A'), 4, "{pages:?}");
        assert!(pages[1].1.iter().any(|(text, _)| text == "A1"), "{pages:?}");
        assert_eq!(count(&pages[1], 'N'), 1, "{pages:?}");
        assert_eq!(count(&pages[2], 'A'), 2, "{pages:?}");
        assert_eq!(count(&pages[2], 'N'), 0, "{pages:?}");
    }

    #[test]
    fn the_notes_of_a_band_start_under_the_border_below_it() {
        use crate::ir::{Border, BorderSide, NotePosition, TableBorders, TableLayout, TableProps};
        // A line of text, then a table with borders 6 pt thick: a row that stays on one
        // page, of four exact 23 pt lines, the first referencing a note of one line, and a
        // row of one line (review of #577). The row ends at 138, above the 40 pt of the
        // note and its separator from 140, but the border below it reaches 144: the row
        // goes to the next page, with its note.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let note = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                let tall = ParagraphProps::default()
                    .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(23.0))));
                let line = BorderSide::Line(Border::default().with_width(Pt(6.0)));
                let borders = TableBorders::default()
                    .with_top(line)
                    .with_bottom(line)
                    .with_inside_horizontal(line);
                let rows = vec![
                    Row::default().with_cant_split(true).with_cells([
                        Cell::default().with_blocks([referencing(style, (0, 3), &[note], tall)])
                    ]),
                    Row::default().with_cells([Cell::default().with_blocks([lines(
                        style,
                        1,
                        spacing(0.0, 0.0),
                    )])]),
                ];
                vec![
                    lines(style, 1, spacing(0.0, 0.0)),
                    Table::default()
                        .with_grid(vec![Pt(100.0)])
                        .with_props(
                            TableProps::default()
                                .with_layout(TableLayout::Fixed)
                                .with_borders(borders),
                        )
                        .with_rows(rows)
                        .into(),
                ]
            },
        );
        let (pages, _) = noted_pages(&document);
        let notes = |page: &Separated| page.1.iter().filter(|(text, _)| text == "N").count();
        assert_eq!(pages[0].1, [at("A", 36.0)], "{pages:?}");
        assert_eq!(notes(&pages[1]), 1);
        assert_eq!(
            pages[1].1.first().map(|(text, _)| text.as_str()),
            Some("A1")
        );
        // A row of an exact 118 pt, which is never cut, first on its page: under the border
        // above it, from 20 to 26, it ends at 138, where the border below it starts, and
        // the note and its separator would fit from 140, but that border reaches 144.
        // Nothing moves the row further, so it stays, and its note goes to the next page.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let note = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                let line = BorderSide::Line(Border::default().with_width(Pt(6.0)));
                let borders = TableBorders::default()
                    .with_top(line)
                    .with_bottom(line)
                    .with_inside_horizontal(line);
                let rows = vec![
                    Row::default()
                        .with_height(crate::ir::RowHeight::Exact(Pt(118.0)))
                        .with_cells([Cell::default().with_blocks([referencing(
                            style,
                            (0, 0),
                            &[note],
                            spacing(0.0, 0.0),
                        )])]),
                    Row::default().with_cells([Cell::default().with_blocks([lines(
                        style,
                        1,
                        spacing(0.0, 0.0),
                    )])]),
                ];
                vec![
                    Table::default()
                        .with_grid(vec![Pt(100.0)])
                        .with_props(
                            TableProps::default()
                                .with_layout(TableLayout::Fixed)
                                .with_borders(borders),
                        )
                        .with_rows(rows)
                        .into(),
                ]
            },
        );
        let (pages, _) = noted_pages(&document);
        assert_eq!(notes(&pages[0]), 0, "{pages:?}");
        assert!(
            pages.iter().skip(1).any(|page| notes(page) == 1),
            "{pages:?}"
        );
    }

    #[test]
    fn a_row_of_a_least_height_is_filled_as_far_as_its_notes_leave_room() {
        use crate::ir::{NotePosition, RowHeight};
        // Two lines of text, then a row of at least 100 pt holding three lines, the third
        // referencing a note of three lines (review of #577): nothing of it fits on the
        // first page above its note, and on the second, which holds nothing else, it fills
        // the 80 pt its note and separator leave, exactly, and with 10 pt after the note
        // the 70 pt they leave with that space (#726).
        for after in [0.0, 10.0] {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), 3, spacing(0.0, after));
                    let row = Row::default()
                        .with_height(RowHeight::AtLeast(Pt(100.0)))
                        .with_cells([Cell::default().with_blocks([referencing(
                            style,
                            (2, 0),
                            &[note],
                            spacing(0.0, 0.0),
                        )])]);
                    vec![
                        lines(style, 2, spacing(0.0, 0.0)),
                        table_with(vec![row], 0.0).into(),
                    ]
                },
            );
            let (pages, _) = noted_pages(&document);
            assert_eq!(pages[0].1.len(), 2, "{pages:?}");
            assert_eq!(pages[1].0, [113.75 - after], "{after}");
            assert_eq!(pages[1].1.get(2), Some(&at("A1", 76.0)), "{after}");
        }
    }

    #[test]
    fn many_footnotes_in_cells_take_time_in_proportion() {
        use crate::ir::NotePosition;
        // A row of 3,000 lines, each referencing a note of its own over a thousand pages:
        // each page finds the room of its piece in a few dozen trials.
        const LINES: usize = 3_000;
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let mut inlines = Vec::new();
                for line in 0..LINES {
                    if line > 0 {
                        inlines.push(Inline::line_break(BreakClear::None, style));
                    }
                    let note = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                    inlines.push(Inline::text("A", style));
                    inlines.push(Inline::note_reference(note, false, style));
                }
                let cell = Paragraph::new(style)
                    .with_props(spacing(0.0, 0.0))
                    .with_inlines(inlines);
                vec![row_holding(vec![cell.into()])]
            },
        );
        let started = std::time::Instant::now();
        let (laid, _) = laid(&document, 10_000);
        let pages = laid.expect("pages").pages;
        // Three lines and their notes on each page: 60 pt of text, 20 of separator, 60 of
        // notes.
        assert_eq!(pages.len(), LINES / 3);
        assert!(
            started.elapsed() < LINEAR_NOTES,
            "{LINES} referencing lines of a cell took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn footnote_numbers_start_again_on_each_page_as_their_pages_place_them() {
        use crate::ir::{
            NoteKind, NotePosition, NoteProps, NoteRestart, NoteSeparators, VerticalPosition,
        };
        // A section numbering its footnotes again on each page: two references on the
        // first page, then one after a page break, which shows 1 again, as its note does.
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let mark = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0))
                .with_vertical(VerticalPosition::Superscript),
        );
        document.set_note_separators(
            NoteKind::Footnote,
            NoteSeparators::default()
                .with_separator([holding(style, vec![Inline::separator(style)])]),
        );
        let notes = [(); 3].map(|()| footnote(&mut document, (style, mark), 1, spacing(0.0, 0.0)));
        let blocks = vec![
            referencing(style, (0, 0), &[notes[0], notes[1]], spacing(0.0, 0.0)),
            referencing(
                style,
                (0, 0),
                &[notes[2]],
                spacing(0.0, 0.0).with_page_break_before(true),
            ),
        ];
        let paged = NoteProps::footnotes()
            .with_position(NotePosition::PageBottom)
            .with_restart(NoteRestart::EachPage);
        document.add_section(
            Section::new(setup())
                .with_footnotes(paged)
                .with_blocks(blocks),
        );
        let (pages, reported) = noted_pages(&document);
        // The test font has no digits nor `N`; nothing about the notes is reported.
        assert!(reported.iter().all(|m| !m.contains("note")), "{reported:?}");
        let texts = |page: &Separated| -> Vec<String> {
            page.1.iter().map(|(text, _)| text.clone()).collect()
        };
        assert_eq!(pages.len(), 2);
        assert_eq!(texts(&pages[0]), ["A1", "2", "1", "N", "2", "N"]);
        assert_eq!(texts(&pages[1]), ["A1", "1", "N"]);
    }

    /// A document of one section that numbers its footnotes, and its endnotes where
    /// `endnotes` says so, again on each page, the blocks `make` gives.
    fn numbered_on_each_page(
        endnotes: bool,
        make: impl FnOnce(&mut Document, RunStyleId, RunStyleId) -> Vec<Block>,
    ) -> Document {
        use crate::ir::{
            NoteKind, NotePosition, NoteProps, NoteRestart, NoteSeparators, VerticalPosition,
        };
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let mark = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0))
                .with_vertical(VerticalPosition::Superscript),
        );
        document.set_note_separators(
            NoteKind::Footnote,
            NoteSeparators::default()
                .with_separator([holding(style, vec![Inline::separator(style)])])
                .with_continuation_separator([holding(
                    style,
                    vec![Inline::continuation_separator(style)],
                )]),
        );
        let blocks = make(&mut document, style, mark);
        let section = Section::new(setup()).with_footnotes(
            NoteProps::footnotes()
                .with_position(NotePosition::PageBottom)
                .with_restart(NoteRestart::EachPage),
        );
        let section = if endnotes {
            section.with_endnotes(NoteProps::endnotes().with_restart(NoteRestart::EachPage))
        } else {
            section
        };
        document.add_section(section.with_blocks(blocks));
        document
    }

    #[test]
    fn notes_numbered_again_on_each_page_that_no_page_lays_out_are_reported() {
        use crate::ir::{Note, NoteKind};
        const NUMBERED: &str = "notes that start their numbers again on each page are numbered \
                                through their section where they are endnotes or no page lays \
                                them out";
        // A footnote of a table nested in a table cell, which no page lays out yet, beside
        // one of the body (review of #603): the nested table's keeps its number through
        // the section, and that is reported.
        let document = numbered_on_each_page(false, |document, style, mark| {
            let notes = [(); 2].map(|()| footnote(document, (style, mark), 1, spacing(0.0, 0.0)));
            let cell = |block: Block| -> Block {
                let row = Row::default().with_cells([Cell::default().with_blocks([block])]);
                table_with(vec![row], 0.0).into()
            };
            vec![
                cell(cell(referencing(
                    style,
                    (0, 0),
                    &[notes[0]],
                    spacing(0.0, 0.0),
                ))),
                referencing(style, (0, 0), &[notes[1]], spacing(0.0, 0.0)),
            ]
        });
        let (_, reported) = noted_pages(&document);
        assert!(reported.iter().any(|m| m == NUMBERED), "{reported:?}");
        // An endnote of a section that numbers its endnotes again on each page is
        // numbered through the section.
        let document = numbered_on_each_page(true, |document, style, _| {
            let note = document.add_note(Note::new(NoteKind::Endnote, []));
            vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
        });
        let (_, reported) = noted_pages(&document);
        assert!(reported.iter().any(|m| m == NUMBERED), "{reported:?}");
    }

    #[test]
    fn a_note_going_on_from_the_page_before_does_not_count_on_its_page() {
        // A note of nine lines, cut at the bottom of page 1, goes on on page 2, where the
        // paragraph after a page break references a note of one line (review of #603):
        // that note is the first of page 2, and shows 1.
        let document = numbered_on_each_page(false, |document, style, mark| {
            let long = footnote(document, (style, mark), 9, spacing(0.0, 0.0));
            let short = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
            vec![
                referencing(style, (0, 0), &[long], spacing(0.0, 0.0)),
                referencing(
                    style,
                    (0, 0),
                    &[short],
                    spacing(0.0, 0.0).with_page_break_before(true),
                ),
            ]
        });
        let (pages, _) = noted_pages(&document);
        let texts = |page: &Separated| -> Vec<String> {
            page.1.iter().map(|(text, _)| text.clone()).collect()
        };
        // Page 2: the reference, the rest of the long note under the continuation
        // separator, then the short note.
        assert_eq!(texts(&pages[1]), ["A1", "N", "N", "N", "1", "N"]);
    }

    #[test]
    fn only_the_layout_pass_whose_pages_are_kept_is_reported() {
        use crate::ir::{
            Field, FieldKind, NoteKind, NotePosition, NoteProps, NoteRestart, NoteSeparators,
            NumberFormat, VerticalPosition,
        };
        // Issue #607: a section that numbers its footnotes again on each page, two on page
        // 1, which shows NUMPAGES, and one after a page break. The first layout pass numbers
        // the notes through the section, 1 to 3, and counts 1 page; the second, whose pages
        // are kept, numbers them on their pages, 1, 2 and 1, and counts 2. The report gives
        // what the second does: in decimal, in the test font, which has no digits, only 1
        // and 2 are drawn with the missing-glyph shape; in hexadecimal from FFFE, FFFE and
        // FFFF are written, and 10000, which hexadecimal cannot represent for Word, is not.
        let lay = |format: NumberFormat, start: u16| {
            let mut document = Document::default();
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0)),
            );
            let mark = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0))
                    .with_vertical(VerticalPosition::Superscript),
            );
            document.set_note_separators(
                NoteKind::Footnote,
                NoteSeparators::default()
                    .with_separator([holding(style, vec![Inline::separator(style)])]),
            );
            let notes =
                [(); 3].map(|()| footnote(&mut document, (style, mark), 1, spacing(0.0, 0.0)));
            let count = Paragraph::new(style)
                .with_props(spacing(0.0, 0.0))
                .with_inlines([Inline::Field(Field::new(FieldKind::NumPages, style))]);
            let blocks = vec![
                referencing(style, (0, 0), &[notes[0], notes[1]], spacing(0.0, 0.0)),
                count.into(),
                referencing(
                    style,
                    (0, 0),
                    &[notes[2]],
                    spacing(0.0, 0.0).with_page_break_before(true),
                ),
            ];
            let paged = NoteProps::footnotes()
                .with_position(NotePosition::PageBottom)
                .with_restart(NoteRestart::EachPage)
                .with_format(format)
                .with_start(start);
            document.add_section(
                Section::new(setup())
                    .with_footnotes(paged)
                    .with_blocks(blocks),
            );
            noted_pages(&document)
        };
        let (pages, reported) = lay(NumberFormat::Decimal, 1);
        let texts = |page: &Separated| -> Vec<String> {
            page.1.iter().map(|(text, _)| text.clone()).collect()
        };
        assert_eq!(pages.len(), 2);
        assert_eq!(texts(&pages[0]), ["A1", "2", "2", "1", "N", "2", "N"]);
        assert_eq!(texts(&pages[1]), ["A1", "1", "N"]);
        let common: Vec<&String> = reported
            .iter()
            .filter(|m| m.contains("of the Common script"))
            .collect();
        assert_eq!(
            common,
            [
                "no font has 2 characters of the Common script, such as U+0031 '1'; the \
              missing-glyph shape is drawn"
            ],
            "{reported:?}"
        );
        let (_, reported) = lay(NumberFormat::Hex, 0xFFFE);
        assert!(
            !reported.iter().any(|m| m.contains("cannot represent")),
            "{reported:?}"
        );
        // Nor are the digits of 10000 reported: the hexadecimal numbers are letters, and
        // NUMPAGES writes 2.
        assert!(
            reported
                .iter()
                .any(|m| m.starts_with("no font has 1 character of the Common script")),
            "{reported:?}"
        );
        // What holds for every pass is reported too, though the first pass's report goes
        // with its pages: a format the layout does not write.
        let (_, reported) = lay(NumberFormat::Other("hebrew1".into()), 1);
        assert_eq!(
            reported
                .iter()
                .filter(|m| m.starts_with("note numbers in a format"))
                .count(),
            1,
            "{reported:?}"
        );
    }

    #[test]
    fn note_numbers_that_never_settle_on_their_pages_are_reported() {
        use crate::ir::{Note, NoteKind, NotePosition, NoteProps, NoteRestart, NoteSeparators};
        // Numbers that start again on each page, in the test font, whose digits are its
        // missing-glyph shape, 5 pt wide. Line 1 references nine empty notes; line 7 holds
        // "A", a space and a word of 41 `A` that ends with the reference to a tenth. As
        // "10" the word does not fit in the 260 pt line and goes on to the next page, where
        // the note is the first and shows "1"; as "1" it fits on line 7, where the note is
        // the tenth: each layout pass moves it, and the numbers never settle.
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        document.set_note_separators(
            NoteKind::Footnote,
            NoteSeparators::default()
                .with_separator([holding(style, vec![Inline::separator(style)])]),
        );
        let notes: Vec<_> = (0..10)
            .map(|_| document.add_note(Note::new(NoteKind::Footnote, [])))
            .collect();
        let mut inlines = vec![Inline::text("A", style)];
        inlines.extend(
            notes[..9]
                .iter()
                .map(|&n| Inline::note_reference(n, false, style)),
        );
        for _ in 0..5 {
            inlines.push(Inline::line_break(BreakClear::None, style));
            inlines.push(Inline::text("A", style));
        }
        inlines.push(Inline::line_break(BreakClear::None, style));
        inlines.push(Inline::text(format!("A {}", "A".repeat(41)), style));
        inlines.push(Inline::note_reference(notes[9], false, style));
        let paragraph = Paragraph::new(style)
            .with_props(spacing(0.0, 0.0).with_widow_control(false))
            .with_inlines(inlines);
        let paged = NoteProps::footnotes()
            .with_position(NotePosition::PageBottom)
            .with_restart(NoteRestart::EachPage);
        document.add_section(
            Section::new(setup())
                .with_footnotes(paged)
                .with_blocks([paragraph.into()]),
        );
        let (_, reported) = noted_pages(&document);
        assert!(
            reported.iter().any(|m| m
                == "the numbers of notes that start again on each page changed in each of 3 \
                    layouts; they show those of the one before the last"),
            "{reported:?}"
        );
        // The document counts no pages: nothing is said of NUMPAGES.
        assert!(
            !reported.iter().any(|m| m.contains("NUMPAGES")),
            "{reported:?}"
        );
    }

    #[test]
    fn a_note_referenced_again_takes_its_room_once() {
        use crate::ir::NotePosition;
        // Four lines (20 to 100), then two lines that both reference one note: with the
        // note's 40 pt counted once, both fit above it (140), and it is drawn once.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let note = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                let twice = Paragraph::new(style)
                    .with_props(spacing(0.0, 0.0))
                    .with_inlines([
                        Inline::text("A", style),
                        Inline::note_reference(note, false, style),
                        Inline::line_break(BreakClear::None, style),
                        Inline::text("A", style),
                        Inline::note_reference(note, false, style),
                    ]);
                vec![lines(style, 4, spacing(0.0, 0.0)), twice.into()]
            },
        );
        let (result, _) = laid(&document, 10);
        let pages = result.expect("pages").pages;
        assert_eq!(pages.len(), 1);
        let (separators, texts) = separators_and_texts(&pages[0]);
        assert_eq!(separators, [153.75]);
        assert_eq!(texts.iter().filter(|(text, _)| text == "N").count(), 1);
        // Twice on one line, it is drawn once too.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let note = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                vec![referencing(style, (0, 0), &[note, note], spacing(0.0, 0.0))]
            },
        );
        let (result, _) = laid(&document, 10);
        let (_, texts) = separators_and_texts(&result.expect("pages").pages[0]);
        assert_eq!(texts.iter().filter(|(text, _)| text == "N").count(), 1);
        // Referenced again on a later page, after its own went to the sink, it is not
        // placed there again.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let note = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                vec![
                    referencing(style, (0, 0), &[note], spacing(0.0, 0.0)),
                    lines(style, 14, spacing(0.0, 0.0)),
                    referencing(style, (0, 0), &[note], spacing(0.0, 0.0)),
                ]
            },
        );
        let (numbers, _) = held(&document);
        assert_eq!(numbers, [1, 2, 3]);
        let (laid, _) = laid(&document, 10);
        let separators: Vec<usize> = laid
            .expect("pages")
            .pages
            .iter()
            .map(|page| separators_and_texts(page).0.len())
            .collect();
        assert_eq!(separators, [1, 0, 0]);
    }

    #[test]
    fn a_note_s_page_field_shows_the_page_of_its_reference() {
        use crate::ir::{Field, FieldKind, Note, NoteKind, NotePosition};
        // Two notes whose text is a PAGE field: the first referenced on the first page, the
        // second by a line laid out there with its note (120 to 140), which leaves no room
        // for the note, so that they move to the second page: each note shows its own
        // page.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, _| {
                let page = || {
                    Block::from(
                        Paragraph::new(style)
                            .with_props(spacing(0.0, 0.0))
                            .with_inlines([Inline::Field(
                                Field::new(FieldKind::Page, style)
                                    .with_result([Inline::text("9", style)]),
                            )]),
                    )
                };
                let first = document.add_note(Note::new(NoteKind::Footnote, [page()]));
                let second = document.add_note(Note::new(NoteKind::Footnote, [page()]));
                vec![
                    referencing(style, (0, 0), &[first], spacing(0.0, 0.0)),
                    lines(style, 4, spacing(0.0, 0.0)),
                    referencing(style, (0, 0), &[second], spacing(0.0, 0.0)),
                ]
            },
        );
        let (laid, _) = laid(&document, 10);
        let last: Vec<String> = laid
            .expect("pages")
            .pages
            .iter()
            .filter_map(|page| separators_and_texts(page).1.last().map(|(t, _)| t.clone()))
            .collect();
        assert_eq!(last, ["1", "2"]);
    }

    #[test]
    fn a_paragraph_s_bar_tab_stops_above_the_notes_of_its_lines() {
        use crate::ir::{NotePosition, TabKind, TabStop};
        // Five lines with a bar tab and 30 pt after, the first referencing a note: the bar
        // runs from 20 through the space after only down to the note's room (140), under
        // which the separator is drawn; with 15 pt after the note, down to 125, where the
        // notes' room starts with that space.
        let bar = TabStop::default()
            .with_position(Pt(30.0))
            .with_kind(TabKind::Bar);
        for (after, drawn) in [
            (0.0, [(20.0, 140.0), (153.75, 153.75)]),
            (15.0, [(20.0, 125.0), (138.75, 138.75)]),
        ] {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), 1, spacing(0.0, after));
                    vec![referencing(
                        style,
                        (0, 4),
                        &[note],
                        spacing(0.0, 30.0).with_tabs([bar]),
                    )]
                },
            );
            let (laid, _) = laid(&document, 10);
            assert_eq!(
                drawn_lines(&laid.expect("pages").pages[0]),
                drawn,
                "{after}"
            );
        }
    }

    #[test]
    fn an_endnote_goes_under_the_text_and_not_among_its_page_s_footnotes() {
        use crate::ir::{Note, NoteKind, NotePosition};
        // A line referencing an endnote and a footnote, then another: the footnote goes to
        // the bottom of the page, and the endnote, without a separator here, under the text.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let end = document.add_note(Note::new(
                    NoteKind::Endnote,
                    [holding(style, vec![Inline::text("E", style)])],
                ));
                let foot = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                vec![
                    referencing(style, (0, 1), &[end, foot], spacing(0.0, 0.0)),
                    lines(style, 1, spacing(0.0, 0.0)),
                ]
            },
        );
        let (pages, _) = noted_pages(&document);
        assert_eq!(
            pages,
            [(
                vec![153.75],
                vec![
                    at("Ai", 36.0),
                    at("1", 36.0),
                    at("A", 56.0),
                    at("A", 76.0),
                    at("E", 96.0),
                    at("1", raised(176.0)),
                    at("N", 176.0)
                ]
            )]
        );
    }

    #[test]
    fn a_keep_chain_that_moves_leaves_the_notes_already_on_its_page() {
        use crate::ir::NotePosition;
        // A line referencing a note (20 to 40), two lines (to 80), a line kept with the
        // next (80 to 100) and three lines kept together, which do not fit above the note
        // (140): the chain moves, and the note stays on the first page with its line.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let note = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                vec![
                    referencing(style, (0, 0), &[note], spacing(0.0, 0.0)),
                    lines(style, 2, spacing(0.0, 0.0)),
                    lines(style, 1, spacing(0.0, 0.0).with_keep_next(true)),
                    lines(style, 3, spacing(0.0, 0.0).with_keep_lines(true)),
                ]
            },
        );
        let (laid, _) = laid(&document, 10);
        let pages: Vec<_> = laid
            .expect("pages")
            .pages
            .iter()
            .map(separators_and_texts)
            .collect();
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].0, [153.75]);
        assert_eq!(pages[0].1.last(), Some(&("N".to_owned(), 176.0)));
        assert_eq!(pages[1].0, [0.0; 0]);
        assert_eq!(pages[1].1.len(), 4);
    }

    #[test]
    fn a_keep_chain_that_moves_takes_the_notes_of_the_pages_it_leaves() {
        use crate::ir::NotePosition;
        // Six lines (20 to 140), a line kept with the next (140 to 160), and three lines
        // kept together, the last referencing a note, which go to the second page with
        // their note: the chain then moves there, and the note is placed there again, with
        // the page it was on dropped.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let note = footnote(document, (style, mark), 1, spacing(0.0, 0.0));
                vec![
                    lines(style, 6, spacing(0.0, 0.0)),
                    lines(style, 1, spacing(0.0, 0.0).with_keep_next(true)),
                    referencing(
                        style,
                        (2, 0),
                        &[note],
                        spacing(0.0, 0.0).with_keep_lines(true),
                    ),
                ]
            },
        );
        let (laid, _) = laid(&document, 10);
        let pages: Vec<_> = laid
            .expect("pages")
            .pages
            .iter()
            .map(separators_and_texts)
            .collect();
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].0, [0.0; 0]);
        assert_eq!(pages[0].1.len(), 6);
        assert_eq!(pages[1].1.first(), Some(&("A".to_owned(), 36.0)));
        assert_eq!(pages[1].0, [153.75]);
        assert_eq!(pages[1].1.last(), Some(&("N".to_owned(), 176.0)));
    }

    #[test]
    fn the_notes_end_with_the_space_after_the_last() {
        use crate::ir::NotePosition;
        // A note of one line with 10 pt after it: the notes' room is 50 pt, the separator
        // (130 to 150), the note (150 to 170) and its space after, as Word's render of
        // E-footnote-two-notes case 03 ends its notes the 6 pt after the last above the
        // bottom of the body. Under four lines its line (100 to 120) leaves the whole room.
        // Under five, the line (120 to 140) leaves 40 pt, room for the note but not for its
        // space after: the line moves to the next page with its note, as Word's render of
        // E-footnote-space-after case 01 shows (#726). The lines after stay above that room
        // too: a paragraph of six lines under the referencing line puts four on the page,
        // down to 120, and three with 30 pt after the note, whose room starts at 110.
        let lay = |filler: usize, after: usize, space: f64| {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let note = footnote(document, (style, mark), 1, spacing(0.0, space));
                    let mut blocks = Vec::new();
                    if filler > 0 {
                        blocks.push(lines(style, filler, spacing(0.0, 0.0)));
                    }
                    blocks.push(referencing(style, (0, 0), &[note], spacing(0.0, 0.0)));
                    if after > 0 {
                        let props = spacing(0.0, 0.0).with_widow_control(false);
                        blocks.push(lines(style, after, props));
                    }
                    blocks
                },
            );
            let (laid, _) = laid(&document, 10);
            laid.expect("pages")
                .pages
                .iter()
                .map(separators_and_texts)
                .collect::<Vec<_>>()
        };
        let note_at = |page: &Separated| (page.0.clone(), page.1.last().cloned());
        let note = |separator: f64, line: f64| (vec![separator], Some(("N".to_owned(), line)));
        let pages = lay(4, 0, 10.0);
        assert_eq!(pages.len(), 1);
        assert_eq!(note_at(&pages[0]), note(143.75, 166.0));
        let pages = lay(5, 0, 10.0);
        assert_eq!(pages.len(), 2);
        let filler: Vec<_> = (0..5)
            .map(|n| at("A", 36.0 + 20.0 * f64::from(n)))
            .collect();
        assert_eq!(pages[0], (vec![], filler));
        assert_eq!(pages[1].1.first(), Some(&at("A1", 36.0)));
        assert_eq!(note_at(&pages[1]), note(143.75, 166.0));
        for (space, lines, separator) in [(10.0, 4, 143.75), (30.0, 3, 123.75)] {
            let pages = lay(0, 6, space);
            assert_eq!(pages.len(), 2);
            assert_eq!(pages[0].1.len(), 1 + lines + 2, "{space}");
            assert_eq!(
                note_at(&pages[0]),
                note(separator, separator + 22.25),
                "{space}"
            );
        }
    }

    #[test]
    fn a_footnote_whose_lines_fit_but_not_its_space_after_is_cut_before_its_last_line() {
        use crate::ir::NotePosition;
        // A line alone (20 to 40) referencing a note of six lines with 10 pt after it and
        // widow control: the lines fit under the separator (40 to 180), but not with the
        // space after, which goes with the last line: of the five that fit, widow control
        // keeps four on the page and takes two to the next. A hypothesis until a Word render
        // (#726).
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let note = footnote(document, (style, mark), 6, spacing(0.0, 10.0));
                vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
            },
        );
        let (pages, messages) = noted_pages(&document);
        let note = |from: f64, count: u32| {
            (0..count)
                .map(move |n| at("N", from + 20.0 * f64::from(n)))
                .collect::<Vec<_>>()
        };
        // The four lines end at the bottom of the body (80 to 180); the two others end 10 pt
        // above it (110 to 170).
        let mut first = vec![at("A1", 36.0), at("1", raised(116.0))];
        first.extend(note(116.0, 4));
        assert_eq!(
            pages,
            [(vec![93.75], first), (vec![123.75], note(146.0, 2))]
        );
        assert!(
            !messages.iter().any(|m| m.contains("footnote")),
            "{messages:?}"
        );
    }

    #[test]
    fn the_space_after_a_footnote_goes_with_its_very_last_line_only() {
        use crate::ir::{Note, NoteKind, NotePosition};
        // A line alone (20 to 40) leaves its note 120 pt under the separator (40 to 60), six
        // lines. Hypotheses until a Word render (#726).
        let cut = |make: &dyn Fn(RunStyleId) -> Vec<Block>| {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, _| {
                    let note = document.add_note(Note::new(NoteKind::Footnote, make(style)));
                    vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
                },
            );
            let (pages, _) = noted_pages(&document);
            let count = |page: &Separated| page.1.iter().filter(|(t, _)| t == "A").count();
            pages.iter().map(count).collect::<Vec<_>>()
        };
        // Six lines fill it, and the space after the paragraph that follows on the next page
        // takes none of them away.
        let two = |style| {
            vec![
                lines(style, 6, spacing(0.0, 0.0)),
                lines(style, 1, spacing(0.0, 10.0)),
            ]
        };
        assert_eq!(cut(&two), [6, 1]);
        // Of six lines with 30 pt after the last, five stay: only the last needs that space.
        let loose = |style| {
            vec![lines(
                style,
                6,
                spacing(0.0, 30.0).with_widow_control(false),
            )]
        };
        assert_eq!(cut(&loose), [5, 1]);
        // Two lines of 60 pt that widow control would keep together go to page 2, 140 pt for
        // them: there the first stays alone, as the second does not fit with its space.
        let tall = |style| {
            let spacing = Spacing::default()
                .with_line(LineSpacing::Exact(Pt(60.0)))
                .with_after(Pt(30.0));
            let props = ParagraphProps::default()
                .with_spacing(spacing)
                .with_widow_control(true);
            vec![lines(style, 2, props)]
        };
        assert_eq!(cut(&tall), [0, 1, 1]);
    }

    #[test]
    fn a_note_of_paragraphs_keeps_the_space_between_them() {
        use crate::ir::{Note, NoteKind, NotePosition};
        // A note of two paragraphs, 10 pt after the first: its room is 70 pt with the
        // separator (110 to 130), its paragraphs at 130 to 150 and 160 to 180.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, _| {
                let paragraph = |text: &str, props| -> Block {
                    Paragraph::new(style)
                        .with_props(props)
                        .with_inlines([Inline::text(text, style)])
                        .into()
                };
                let note = document.add_note(Note::new(
                    NoteKind::Footnote,
                    [
                        paragraph("N", spacing(0.0, 10.0)),
                        paragraph("M", spacing(0.0, 0.0)),
                    ],
                ));
                vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
            },
        );
        let (laid, _) = laid(&document, 10);
        let (separators, texts) = separators_and_texts(&laid.expect("pages").pages[0]);
        assert_eq!(separators, [123.75]);
        assert_eq!(
            texts,
            [
                ("A1".to_owned(), 36.0),
                ("N".to_owned(), 146.0),
                ("M".to_owned(), 176.0)
            ]
        );
    }

    #[test]
    fn many_footnote_references_take_time_in_proportion() {
        use crate::ir::{Note, NoteKind, NotePosition};
        // References with a custom mark and no mark text take no room, so that one line
        // holds them all: 80,000 on one line, and 16,000 on each of five lines of a page,
        // each to an empty footnote of its own, are placed in a few seconds in a debug
        // build, where checking each against the notes before it, on its line, in its run
        // of lines or on its page, took from 14 s to minutes.
        const COUNT: usize = 80_000;
        let document = |lines: usize| {
            with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, _| {
                    let mut inlines = vec![Inline::text("A", style)];
                    for index in 0..COUNT {
                        if index > 0 && index % (COUNT / lines) == 0 {
                            inlines.push(Inline::line_break(BreakClear::None, style));
                        }
                        let note = document.add_note(Note::new(NoteKind::Footnote, []));
                        inlines.push(Inline::note_reference(note, true, style));
                    }
                    vec![holding(style, inlines)]
                },
            )
        };
        let started = std::time::Instant::now();
        for lines in [1, 5] {
            let (laid, _) = laid(&document(lines), 10);
            let pages = laid.expect("pages").pages;
            assert_eq!(pages.len(), 1);
            // The notes are placed: their separator is drawn.
            assert_eq!(separators_and_texts(&pages[0]).0.len(), 1);
            assert!(
                started.elapsed() < LINEAR_NOTES,
                "{COUNT} references on {lines} lines took {:?}: placing notes is no longer \
                 linear",
                started.elapsed()
            );
        }
    }

    /// The longest the references of the test above may take in all.
    const LINEAR_NOTES: std::time::Duration = std::time::Duration::from_secs(10);

    /// What the report says of footnotes' separators and notices past their budget.
    const SEPARATORS_LEFT_OUT: &str = "separators and continuation notices of footnotes are left \
                                       out past 1048576 glyphs, characters, shapes and pieces on \
                                       all pages together";

    /// The texts of each page a sink took, without the page.
    #[derive(Default)]
    struct PageTexts(Vec<Vec<String>>);

    impl PageSink for PageTexts {
        fn take(&mut self, page: Page, _: usize, _: &mut Fonts<'_>) -> Result<()> {
            let (_, texts) = separators_and_texts(&page);
            self.0
                .push(texts.into_iter().map(|(text, _)| text).collect());
            Ok(())
        }
    }

    /// The messages of `report` on what is left out or runs over.
    fn overflows(report: &LayoutReport) -> Vec<String> {
        report
            .entries()
            .iter()
            .filter(|entry| entry.kind() == ReportKind::Overflow)
            .map(|entry| entry.message().to_owned())
            .collect()
    }

    /// The longest label there is, of characters that draw nothing.
    pub(super) fn unseen() -> String {
        "\u{200b}".repeat(crate::lists::MAX_SHOWN_CHARS)
    }

    /// `count` empty paragraphs of `line` pt, each an item of one list, whose label is `text`
    /// and draws 0.01 pt high.
    pub(super) fn labelled(
        document: &mut Document,
        text: &str,
        (count, line): (usize, f64),
    ) -> Vec<Block> {
        use crate::ir::{Level, LevelTextPart, ListDefinition, ListInstance, ListItem};

        let small = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(0.01)),
        );
        let level = Level::default().with_text([LevelTextPart::Literal(text.to_owned())]);
        let list = document.add_list(ListDefinition::default().with_levels([level]));
        let instance = document.add_list_instance(ListInstance::new(list));
        let height = Spacing::default()
            .with_line(LineSpacing::Exact(Pt(line)))
            .with_before(Pt(0.0))
            .with_after(Pt(0.0));
        let item: Block = Paragraph::new(small)
            .with_props(ParagraphProps::default().with_spacing(height))
            .with_list(Some(ListItem::new(instance, 0, small)))
            .into();
        vec![item; count]
    }

    /// Whether the report says that separators are left out of a document whose continuation
    /// notice is `notice`, laid out for each of 40 widths of page: a footnote that does not
    /// fit asks for it on each. Whatever becomes of it, each page with notes keeps the
    /// separator or continuation separator above them, for which what is left is enough.
    fn left_out_at_forty_widths(
        notice: impl FnOnce(&mut Document, RunStyleId) -> Vec<Block>,
    ) -> bool {
        use crate::ir::{NoteKind, NotePosition, NoteSeparators};

        let mut later = Vec::new();
        let mut document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let notice = notice(document, style);
                let line = |inline: Inline| [holding(style, vec![inline])];
                document.set_note_separators(
                    NoteKind::Footnote,
                    NoteSeparators::default()
                        .with_separator(line(Inline::separator(style)))
                        .with_continuation_separator(line(Inline::continuation_separator(style)))
                        .with_continuation_notice(notice),
                );
                let mut noted = (0..40).map(|_| {
                    let note = footnote(document, (style, mark), 8, spacing(0.0, 0.0));
                    let props = spacing(0.0, 0.0).with_page_break_before(true);
                    referencing(style, (0, 0), &[note], props)
                });
                let first = noted.next().into_iter().collect();
                later = noted.collect();
                first
            },
        );
        for (width, block) in (1..).zip(later) {
            let size = PageSize::new(Pt(300.0 + 0.05 * f64::from(width)), Pt(200.0));
            let wider = PageSetup::new(size).with_margins(setup().margins());
            document.add_section(Section::new(wider).with_blocks(vec![block]));
        }
        let (_, shown, overflows) = repeated_on(&document);
        let noted: Vec<_> = shown.iter().filter(|&&(notes, _)| notes > 0).collect();
        assert!(noted.len() >= 40, "{shown:?}");
        assert!(noted.iter().all(|&&(_, lines)| lines == 1), "{shown:?}");
        overflows
            .iter()
            .any(|message| message == SEPARATORS_LEFT_OUT)
    }

    /// `count` empty paragraphs of `line` pt.
    pub(super) fn empties(style: RunStyleId, (count, line): (usize, f64)) -> Vec<Block> {
        let height = Spacing::default()
            .with_line(LineSpacing::Exact(Pt(line)))
            .with_before(Pt(0.0))
            .with_after(Pt(0.0));
        let empty: Block = Paragraph::new(style)
            .with_props(ParagraphProps::default().with_spacing(height))
            .into();
        vec![empty; count]
    }

    #[test]
    fn list_labels_count_in_a_continuation_notice_laid_out_for_each_width() {
        // Issue #941: 1,000 empty items cost 1,000 by their content, and with their labels of
        // 31 zero-width spaces hold 31,000 characters laid out: past 2^20 within 40 widths,
        // where the same paragraphs without labels are not.
        assert!(left_out_at_forty_widths(|document, _| {
            labelled(document, &unseen(), (1_000, 1.0))
        }));
        assert!(!left_out_at_forty_widths(|_, style| empties(
            style,
            (1_000, 1.0)
        )));
    }

    #[test]
    fn what_a_layout_keeps_counts_in_a_continuation_notice_laid_out_for_each_width() {
        // Issue #964: 2,000 empty paragraphs cost 2,000 by their content at each of 40 widths,
        // which leaves 2^20 far away, and each layout of them takes the memory of 36,000
        // characters to keep; so do those of a text box, 2,500 lines and 6,000 runs of one
        // character, which cost 5,000 and 6,000.
        assert!(left_out_at_forty_widths(|_, style| empties(
            style,
            (2_000, 1.0)
        )));
        assert!(left_out_at_forty_widths(|_, style| {
            let shape = text_box(empties(style, (2_000, 1.0)));
            let shown = floating_box(shape, (100.0, 100.0), (10.0, 10.0));
            vec![holding(style, vec![shown])]
        }));
        assert!(left_out_at_forty_widths(|_, style| vec![lines(
            style,
            2_500,
            spacing(0.0, 0.0)
        )]));
        assert!(left_out_at_forty_widths(|document, _| {
            vec![paragraph_of_runs(document, 6_000)]
        }));
    }

    #[test]
    fn what_a_table_keeps_counts_in_a_continuation_notice_laid_out_for_each_width() {
        // Issue #964: a table keeps what it draws. 8,000 runs of one character in a cell hold
        // 8,000 characters at each of 40 widths, far within 2^20, and take the memory of
        // 32,000; 1,000 of them take 4,000.
        let runs = |count| {
            left_out_at_forty_widths(|document, _| {
                vec![cell_table(vec![paragraph_of_runs(document, count)])]
            })
        };
        assert!(runs(8_000));
        assert!(!runs(1_000));
        // Rows of an empty cell with a border take its lines, and those that close each row
        // where a header is cut below it, though they hold no text: 1,500 of them are past
        // the limit, and without borders they are not.
        let rows = |border| {
            left_out_at_forty_widths(|_, style| {
                let cell = Cell::default().with_blocks(empties(style, (1, 1.0)));
                let row = Row::default().with_cells([cell]);
                vec![table_with(vec![row; 1_500], border).into()]
            })
        };
        assert!(rows(0.5));
        assert!(!rows(0.0));
        // Labels that draw nothing hold their characters in a cell too: 31,000 of them.
        assert!(left_out_at_forty_widths(|document, _| {
            vec![cell_table(labelled(document, &unseen(), (1_000, 1.0)))]
        }));
    }

    #[test]
    fn list_labels_past_the_limit_at_once_take_no_other_separator_with_them() {
        use crate::ir::{NoteKind, NotePosition, NoteSeparators};

        // 34,000 items cost 34,000 by their content, and their labels hold 1,054,000
        // characters, more than 2^20: a continuation notice of them is laid out once and left
        // out, while the separators, a line each, stay on both pages of the footnote.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let notice = labelled(document, &unseen(), (34_000, 1.0));
                let line = |inline: Inline| [holding(style, vec![inline])];
                document.set_note_separators(
                    NoteKind::Footnote,
                    NoteSeparators::default()
                        .with_separator(line(Inline::separator(style)))
                        .with_continuation_separator(line(Inline::continuation_separator(style)))
                        .with_continuation_notice(notice),
                );
                let note = footnote(document, (style, mark), 12, spacing(0.0, 0.0));
                vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
            },
        );
        let (_, shown, overflows) = repeated_on(&document);
        let separators: Vec<_> = shown.iter().map(|&(_, lines)| lines).collect();
        assert_eq!(separators, [1, 1], "{shown:?}");
        assert_eq!(overflows, [SEPARATORS_LEFT_OUT]);
    }

    #[test]
    fn list_labels_that_draw_nothing_count_in_a_continuation_separator() {
        use crate::ir::{NoteKind, NotePosition, NoteSeparators};

        // Issue #941: 1,000 empty items with labels of 31 zero-width spaces hold 31,000
        // characters. A footnote going on over 60 pages repeats them on 32 within 2^20.
        let document = with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let separator = labelled(document, &unseen(), (1_000, 0.01));
                let line = |inline: Inline| [holding(style, vec![inline])];
                document.set_note_separators(
                    NoteKind::Footnote,
                    NoteSeparators::default()
                        .with_separator(line(Inline::separator(style)))
                        .with_continuation_separator(separator),
                );
                let note = footnote(document, (style, mark), 360, spacing(0.0, 0.0));
                vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
            },
        );
        let (_, _, overflows) = repeated_on(&document);
        assert_eq!(overflows, [SEPARATORS_LEFT_OUT]);
    }

    #[test]
    fn list_labels_count_when_a_separator_is_laid_out_and_on_every_page() {
        use crate::ir::{NoteKind, NotePosition, NoteSeparators};

        // Items with labels of 31 letters cost 57 each laid out, the letters and what keeping a
        // paragraph, a line and its two pieces takes, the label and the tab after it, and 32
        // drawn, a run one more than its letters. Laid out once, 844 are drawn on 37 pages
        // within 2^20, where 38 would fit had laying them out cost their content alone, one
        // each; and 867 on 36, which leave 373, so that nothing else of their size is counted.
        for (items, pages) in [(844, 37), (867, 36)] {
            let document = with_notes(
                setup(),
                NotePosition::PageBottom,
                Inline::separator,
                |document, style, mark| {
                    let separator = labelled(document, &"B".repeat(31), (items, 0.01));
                    let line = |inline: Inline| [holding(style, vec![inline])];
                    document.set_note_separators(
                        NoteKind::Footnote,
                        NoteSeparators::default()
                            .with_separator(separator)
                            .with_continuation_separator(line(Inline::continuation_separator(
                                style,
                            ))),
                    );
                    noted_lines(document, (style, mark), 45)
                },
            );
            let (long, _, overflows) = repeated_on(&document);
            assert_eq!(long, (0..pages).collect::<Vec<_>>(), "{items} items");
            assert_eq!(overflows, [SEPARATORS_LEFT_OUT]);
        }
    }

    /// The characters 200 items with labels of [`unseen`] hold, on 20 pages and a half.
    const ON_TWENTY_PAGES: usize = 200 * crate::lists::MAX_SHOWN_CHARS * 41 / 2;

    /// On how many of 60 pages the header of the blocks `header` gives, after a line of `H`,
    /// shows that line, with budgets of what headers draw and lay out `budgets`, and whether
    /// the header is reported as left out.
    fn headed_by(
        header: impl FnOnce(&mut Document, RunStyleId) -> Vec<Block>,
        budgets: (usize, usize),
    ) -> (usize, bool) {
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let mut blocks: Vec<Block> = vec![holding(style, vec![Inline::text("H", style)])];
        blocks.extend(header(&mut document, style));
        let body: Vec<Block> = (0..60)
            .map(|n| lines(style, 1, spacing(0.0, 0.0).with_page_break_before(n > 0)))
            .collect();
        document.add_section(
            Section::new(close_frames())
                .with_headers(HeaderFooterSet::default().with_primary(blocks))
                .with_blocks(body),
        );
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let laid = paginate_with(
            &document,
            &mut fonts,
            &mut shaper,
            100,
            (budgets.0, budgets.1, tables::MAX_TABLE_REDRAWN),
            Vec::new,
        )
        .expect("pages");
        let headed = laid
            .sink
            .iter()
            .filter(|page| texts(page).iter().any(|text| text.starts_with('H')))
            .count();
        let left_out = overflows(&fonts.into_report())
            .iter()
            .any(|message| message.starts_with("headers and footers are left out past"));
        (headed, left_out)
    }

    #[test]
    fn list_labels_count_in_what_headers_draw_and_lay_out() {
        // Issue #941: 200 empty items with labels of 31 zero-width spaces hold 6,200
        // characters, so the budget is enough for 20 pages, whether they count as drawn on
        // every page or, in a table with a `PAGE` field, as laid out again for every page. It
        // is taken part by part and page by page: the 21st still shows the header.
        let items = |document: &mut Document| labelled(document, &unseen(), (200, 0.1));
        let drawn = (ON_TWENTY_PAGES, usize::MAX);
        assert_eq!(headed_by(|document, _| items(document), drawn), (21, true));
        let relaid = headed_by(
            |document, style| {
                let mut blocks = items(document);
                blocks.push(fields(style, vec![crate::ir::FieldKind::Page]));
                vec![cell_table(blocks)]
            },
            (usize::MAX, ON_TWENTY_PAGES),
        );
        assert_eq!(relaid, (21, true));
    }

    /// A table of one cell of `blocks`.
    fn cell_table(blocks: Vec<Block>) -> Block {
        Table::default()
            .with_grid([Pt(100.0)])
            .with_rows(vec![
                Row::default().with_cells(vec![Cell::default().with_blocks(blocks)]),
            ])
            .into()
    }

    #[test]
    fn list_labels_in_a_header_s_tables_and_text_boxes_count() {
        // As above, with the items in a cell of a table, of a floating table, of a table in
        // that cell, and in a text box.
        let items = |document: &mut Document| labelled(document, &unseen(), (200, 0.1));
        let budgets = (ON_TWENTY_PAGES, usize::MAX);
        let in_a_cell = headed_by(|document, _| vec![cell_table(items(document))], budgets);
        assert_eq!(in_a_cell, (21, true));
        // Those of every row count, not of the last alone.
        let above_an_empty_row = headed_by(
            |document, style| {
                let row = |blocks: Vec<Block>| {
                    Row::default().with_cells([Cell::default().with_blocks(blocks)])
                };
                let rows = vec![row(items(document)), row(empties(style, (1, 0.1)))];
                vec![table_with(rows, 0.0).into()]
            },
            budgets,
        );
        assert_eq!(above_an_empty_row, (21, true));
        // So do those of a cell merged into the one above, in a row with no cell of its own,
        // which is laid out only to measure the row.
        let merged = headed_by(
            |document, style| {
                use crate::ir::VerticalMerge;
                let row = |merge, blocks: Vec<Block>| {
                    let cell = Cell::default().with_vertical_merge(merge);
                    Row::default().with_cells([cell.with_blocks(blocks)])
                };
                let rows = vec![
                    row(VerticalMerge::Restart, empties(style, (1, 0.1))),
                    row(VerticalMerge::Continue, items(document)),
                ];
                vec![table_with(rows, 0.0).into()]
            },
            budgets,
        );
        assert_eq!(merged, (21, true));
        let floating = headed_by(
            |document, style| {
                let row = Row::default().with_cells([Cell::default().with_blocks(items(document))]);
                let place = float_table_tests::on_page(20.0, 100.0);
                let table = float_table_tests::table_of(vec![row], 100.0, Some(place));
                vec![table.into(), holding(style, Vec::new())]
            },
            budgets,
        );
        assert_eq!(floating, (21, true));
        let nested = headed_by(
            |document, _| vec![cell_table(vec![cell_table(items(document))])],
            budgets,
        );
        assert_eq!(nested, (21, true));
        let in_a_box = headed_by(
            |document, style| {
                let shape = text_box(items(document));
                let shown = floating_box(shape, (100.0, 100.0), (10.0, 10.0));
                vec![holding(style, vec![shown])]
            },
            budgets,
        );
        assert_eq!(in_a_box, (21, true));
    }

    #[test]
    fn a_header_s_ordinary_list_keeps_every_label() {
        let header = |document: &mut Document, _| labelled(document, "1.", (20, 0.1));
        let budgets = (MAX_FRAME_DRAWN, MAX_FRAME_LAID);
        assert_eq!(headed_by(header, budgets), (60, false));
    }

    /// The special notes of footnotes that repeat on pages.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Repeated {
        Separator,
        Continuation,
        Notice,
    }

    /// A document in which a line of 1 pt of what `long` gives, in a style of 0.01 pt, is the
    /// `repeated` note of footnotes, and the others are the usual ones of 20 pt, without a
    /// notice; then the blocks `make` gives.
    fn with_long_separator(
        repeated: Repeated,
        long: impl FnOnce(RunStyleId) -> Vec<Inline>,
        make: impl FnOnce(&mut Document, RunStyleId, RunStyleId) -> Vec<Block>,
    ) -> Document {
        use crate::ir::{NoteKind, NotePosition, NoteSeparators};
        with_notes(
            setup(),
            NotePosition::PageBottom,
            Inline::separator,
            |document, style, mark| {
                let small = document.add_run_style(
                    RunStyle::default()
                        .with_fonts(RunFonts::new("Officewright Test"))
                        .with_size(Pt(0.01)),
                );
                let height = Spacing::default()
                    .with_line(LineSpacing::Exact(Pt(1.0)))
                    .with_before(Pt(0.0))
                    .with_after(Pt(0.0));
                let long: Block = Paragraph::new(small)
                    .with_props(ParagraphProps::default().with_spacing(height))
                    .with_inlines(long(small))
                    .into();
                let line = |inline: Inline| [holding(style, vec![inline])];
                let usual = NoteSeparators::default()
                    .with_separator(line(Inline::separator(style)))
                    .with_continuation_separator(line(Inline::continuation_separator(style)));
                let separators = match repeated {
                    Repeated::Separator => usual.with_separator([long]),
                    Repeated::Continuation => usual.with_continuation_separator([long]),
                    Repeated::Notice => usual.with_continuation_notice([long]),
                };
                document.set_note_separators(NoteKind::Footnote, separators);
                make(document, style, mark)
            },
        )
    }

    /// `count` paragraphs, each at the top of a page, of a line that references a footnote of
    /// one line.
    fn noted_lines(
        document: &mut Document,
        styles: (RunStyleId, RunStyleId),
        count: usize,
    ) -> Vec<Block> {
        (0..count)
            .map(|_| {
                let note = footnote(document, styles, 1, spacing(0.0, 0.0));
                let props = spacing(0.0, 0.0).with_page_break_before(true);
                referencing(styles.0, (0, 0), &[note], props)
            })
            .collect()
    }

    #[test]
    fn footnote_separators_and_notices_too_long_for_any_page_cost_no_time() {
        // Of more characters than all pages together may draw, in notes over about 100 pages:
        // never laid out, while the notes stay. Laid out and drawn on every page, each of the
        // three alone takes over a minute (#889).
        let started = std::time::Instant::now();
        for repeated in [
            Repeated::Separator,
            Repeated::Continuation,
            Repeated::Notice,
        ] {
            let document = with_long_separator(
                repeated,
                |small| vec![Inline::text("B".repeat((1 << 20) + 1), small)],
                |document, style, mark| match repeated {
                    Repeated::Separator => noted_lines(document, (style, mark), 100),
                    _ => {
                        let note = footnote(document, (style, mark), 700, spacing(0.0, 0.0));
                        vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
                    }
                },
            );
            let book = book(vec![minimal()]);
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            let pages = paginate_into(&document, &mut fonts, &mut shaper, 1000, PageTexts::default)
                .expect("pages")
                .0;
            assert!(pages.len() >= 88, "{repeated:?}: {} pages", pages.len());
            let texts = || pages.iter().flatten();
            assert!(!texts().any(|text| text.starts_with('B')), "{repeated:?}");
            let lines = texts().filter(|text| *text == "N").count();
            let expected = if repeated == Repeated::Separator {
                100
            } else {
                700
            };
            assert_eq!(lines, expected, "{repeated:?}");
            assert_eq!(overflows(&fonts.into_report()), [SEPARATORS_LEFT_OUT]);
        }
        assert!(
            started.elapsed() < NEVER_LAID_OUT,
            "took {:?}: separators past their budget are laid out",
            started.elapsed()
        );
    }

    /// The longest the documents of the test above may take in all.
    const NEVER_LAID_OUT: std::time::Duration = std::time::Duration::from_secs(10);

    /// The pages of `document` that draw text of `B`, each page's lines of notes and how many
    /// lines it draws for separators, and what the report says is left out.
    fn repeated_on(document: &Document) -> (Vec<usize>, Vec<(usize, usize)>, Vec<String>) {
        let (result, report) = laid(document, 1000);
        let pages: Vec<Separated> = result
            .expect("pages")
            .pages
            .iter()
            .map(separators_and_texts)
            .collect();
        let long = (0..pages.len())
            .filter(|&page| pages[page].1.iter().any(|(text, _)| text.starts_with('B')))
            .collect();
        let shown = pages
            .iter()
            .map(|(lines, texts)| {
                let notes = texts.iter().filter(|(text, _)| text == "N").count();
                (notes, lines.len())
            })
            .collect();
        (long, shown, overflows(&report))
    }

    #[test]
    fn long_footnote_separators_are_left_out_past_their_budget() {
        // One of 30,000 characters is laid out once and drawn on 33 pages within 2^20: the
        // pages after have none, and their notes stay.
        let document = with_long_separator(
            Repeated::Separator,
            |small| vec![Inline::text("B".repeat(30_000), small)],
            |document, style, mark| noted_lines(document, (style, mark), 40),
        );
        let (long, shown, overflows) = repeated_on(&document);
        assert_eq!(long, (0..33).collect::<Vec<_>>());
        assert_eq!(shown, [(1, 0); 40]);
        assert_eq!(overflows, [SEPARATORS_LEFT_OUT]);
    }

    #[test]
    fn long_continuation_separators_of_footnotes_are_left_out_past_their_budget() {
        // One of 30,000 characters is laid out for each of two widths of pages and drawn 32
        // times within 2^20: on 9 narrow pages, then on 23 of the wide ones. The next page
        // keeps its room in vain, and the one after has a line of the note there. The usual
        // separators stay to the end.
        let mut later = Vec::new();
        let mut document = with_long_separator(
            Repeated::Continuation,
            |small| vec![Inline::text("B".repeat(30_000), small)],
            |document, style, mark| {
                let mut noted = |count| {
                    let note = footnote(document, (style, mark), count, spacing(0.0, 0.0));
                    let props = spacing(0.0, 0.0).with_page_break_before(true);
                    referencing(style, (0, 0), &[note], props)
                };
                let narrow = vec![noted(6 + 7 * 9), noted(1)];
                later = vec![noted(6 + 7 * 24 + 8), noted(1)];
                narrow
            },
        );
        let wide =
            PageSetup::new(PageSize::new(Pt(320.0), Pt(200.0))).with_margins(setup().margins());
        document.add_section(Section::new(wide).with_blocks(later));
        let (long, shown, overflows) = repeated_on(&document);
        assert_eq!(long, (1..10).chain(12..35).collect::<Vec<_>>());
        let expected: Vec<_> = std::iter::once((6, 1))
            .chain([(7, 0); 9])
            .chain([(1, 1), (6, 1)])
            .chain([(7, 0); 24])
            .chain([(8, 0), (1, 1)])
            .collect();
        assert_eq!(shown, expected);
        assert_eq!(overflows, [SEPARATORS_LEFT_OUT]);
    }

    #[test]
    fn long_continuation_notices_of_footnotes_are_left_out_past_their_budget() {
        // One of 30,000 characters is laid out once and drawn under 33 parts of a note within
        // 2^20. The 34th page keeps its room in vain, those after have a line of the note
        // there, and the usual separators stay. Where the note ends on the page after the
        // 34th, nothing asks for the notice again, and its loss is reported all the same.
        for after in [vec![7, 7], vec![5]] {
            let count = 5 + 6 * 33 + after.iter().sum::<usize>();
            let document = with_long_separator(
                Repeated::Notice,
                |small| vec![Inline::text("B".repeat(30_000), small)],
                |document, style, mark| {
                    let note = footnote(document, (style, mark), count, spacing(0.0, 0.0));
                    vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
                },
            );
            let (long, shown, overflows) = repeated_on(&document);
            assert_eq!(long, (0..33).collect::<Vec<_>>());
            let expected: Vec<_> = std::iter::once(5)
                .chain([6; 33])
                .chain(after)
                .map(|lines| (lines, 1))
                .collect();
            assert_eq!(shown, expected);
            assert_eq!(overflows, [SEPARATORS_LEFT_OUT]);
        }
    }

    /// `count` `PAGE` fields in words after a `B`, in `small`: "one" for each on the first page,
    /// three letters where laying a field out costs one.
    fn numbers_in_words(small: RunStyleId, count: usize) -> Vec<Inline> {
        let words = crate::ir::Field::new(FieldKind::Page, small)
            .with_format(Some(crate::ir::NumberFormat::CardinalText));
        let mut inlines = vec![Inline::text("B", small)];
        inlines.extend(std::iter::repeat_n(Inline::Field(words), count));
        inlines
    }

    /// A paragraph of exact 1 pt of `count` texts of one `B` 0.01 pt high, in two styles in
    /// turn: each is a run of its own, which costs two to draw, the run and its character.
    fn paragraph_of_runs(document: &mut Document, count: usize) -> Block {
        use crate::ir::ColorValue;
        let mut styled = |grey| {
            let color = ColorValue::Rgb(officewright_core::Color::rgb(grey, grey, grey));
            document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(0.01))
                    .with_color(color),
            )
        };
        let styles = [styled(0), styled(100)];
        let height = Spacing::default()
            .with_line(LineSpacing::Exact(Pt(1.0)))
            .with_before(Pt(0.0))
            .with_after(Pt(0.0));
        Paragraph::new(styles[0])
            .with_props(ParagraphProps::default().with_spacing(height))
            .with_inlines((0..count).map(|index| Inline::text("B", styles[index % 2])))
            .into()
    }

    #[test]
    fn footnote_separators_cost_what_they_lay_out_or_what_they_draw() {
        use crate::ir::{NoteKind, NoteSeparators};
        // A separator of 30,000 empty texts, which are laid out and draw nothing, and one
        // character goes on as many pages as one of 30,001 characters. One of 30,000 numbers
        // in words, which is laid out as 90,000 characters, goes on 10 pages, in its
        // paragraph or in a text box it anchors. One of 30,000 runs of one character, whose
        // layout takes 150,018 to keep, draws 60,000 on a page, and goes on 14.
        let shown = |long: &dyn Fn(RunStyleId) -> Vec<Inline>| {
            let document =
                with_long_separator(Repeated::Separator, long, |document, style, mark| {
                    noted_lines(document, (style, mark), 40)
                });
            let (long, _, overflows) = repeated_on(&document);
            (long, overflows)
        };
        let empty = shown(&|small| {
            let mut inlines = vec![Inline::text("", small); 30_000];
            inlines.push(Inline::text("B", small));
            inlines
        });
        let left_out = vec![SEPARATORS_LEFT_OUT.to_owned()];
        assert_eq!(empty, ((0..33).collect(), left_out.clone()));
        let fields = shown(&|small| numbers_in_words(small, 30_000));
        assert_eq!(fields, ((0..10).collect(), left_out.clone()));
        let boxed = shown(&|small| {
            let text = Paragraph::new(small)
                .with_props(spacing(0.0, 0.0))
                .with_inlines(numbers_in_words(small, 30_000));
            let text_box = text_box(vec![text.into()]);
            vec![floating_box(text_box, (260.0, 20.0), (20.0, 20.0))]
        });
        assert_eq!(boxed, ((0..10).collect(), left_out.clone()));
        let document = with_long_separator(
            Repeated::Separator,
            |_| Vec::new(),
            |document, style, mark| {
                let separator = paragraph_of_runs(document, 30_000);
                let separators: NoteSeparators = document
                    .note_separators(NoteKind::Footnote)
                    .clone()
                    .with_separator([separator]);
                document.set_note_separators(NoteKind::Footnote, separators);
                noted_lines(document, (style, mark), 40)
            },
        );
        let (long, _, overflows) = repeated_on(&document);
        assert_eq!((long, overflows), ((0..14).collect(), left_out));
    }

    #[test]
    fn a_footnote_notice_that_draws_more_than_is_left_takes_no_other_separator_with_it() {
        use crate::ir::{NoteKind, NoteSeparators};
        // The separator above the note, of 460,000 characters laid out and drawn once, and the
        // layout of the notice, of 20,000 runs of one character, leave about 28,000. The notice
        // draws 40,000 runs and characters, so it is drawn on no page. The first page keeps its
        // room, and so does the second, laid out before the first is drawn; the continuation
        // separators stay. A note that ends on the second page asks for no other notice, and
        // the loss is reported all the same.
        let lay = |count: usize| {
            let document = with_long_separator(
                Repeated::Separator,
                |small| vec![Inline::text("C".repeat(460_000), small)],
                |document, style, mark| {
                    let notice = paragraph_of_runs(document, 20_000);
                    let separators: NoteSeparators = document
                        .note_separators(NoteKind::Footnote)
                        .clone()
                        .with_continuation_notice([notice]);
                    document.set_note_separators(NoteKind::Footnote, separators);
                    let note = footnote(document, (style, mark), count, spacing(0.0, 0.0));
                    vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
                },
            );
            let (long, shown, overflows) = repeated_on(&document);
            assert_eq!(long, Vec::<usize>::new());
            assert_eq!(overflows, [SEPARATORS_LEFT_OUT]);
            shown
        };
        assert_eq!(lay(40), [(6, 0), (6, 1), (7, 1), (7, 1), (7, 1), (7, 1)]);
        assert_eq!(lay(10), [(6, 0), (4, 1)]);
    }

    #[test]
    fn a_footnote_keeps_its_place_under_the_room_of_a_separator_left_out() {
        // A note of 40 paragraphs, one on a page, each with a picture at the top of its space
        // before, 10 pt above its first line: under the usual separator, under the 33
        // continuation separators drawn, and on the next page, which keeps the room of one in
        // vain. The paragraphs after are the first in their room, where their space before is
        // not counted.
        let document = with_long_separator(
            Repeated::Continuation,
            |small| vec![Inline::text("B".repeat(30_000), small)],
            |document, style, _| {
                let pictures = from_paragraph_and_line(document, 13);
                let paragraph = |count: usize| -> Block {
                    let mut inlines = pictures.to_vec();
                    for line in 0..count {
                        if line > 0 {
                            inlines.push(Inline::line_break(BreakClear::None, style));
                        }
                        inlines.push(Inline::text("N", style));
                    }
                    Paragraph::new(style)
                        .with_props(spacing(10.0, 0.0))
                        .with_inlines(inlines)
                        .into()
                };
                let paragraphs = (0..40).map(|page| paragraph(if page == 0 { 5 } else { 7 }));
                let note = document.add_note(crate::ir::Note::new(
                    crate::ir::NoteKind::Footnote,
                    paragraphs,
                ));
                vec![referencing(style, (0, 0), &[note], spacing(0.0, 0.0))]
            },
        );
        let pages = laid(&document, 1000).0.expect("pages").pages;
        let tops: Vec<_> = pages
            .chunks(1)
            .flat_map(paragraph_tops_above_lines)
            .map(|(_, top)| top)
            .collect();
        let expected = [[10.0; 35].as_slice(), &[0.0; 5]].concat();
        assert_eq!(tops.len(), expected.len());
        for (page, (top, expected)) in tops.iter().zip(expected).enumerate() {
            assert!((top - expected).abs() < 0.01, "page {page}: {top}");
        }
    }
}
