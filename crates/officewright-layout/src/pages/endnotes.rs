//! Endnotes: their texts in the flow of the body, under their separator, after the last
//! line of their section or of the document (design 6.8).
//!
//! The notes follow the text as more paragraphs and tables of it would, in the order of
//! their references, as Word's render of `E-endnote-doc-end.docx` shows (case 02: the
//! separator right under the last line of the last page, then notes i to iii one under the
//! other), and so go on over pages by the body's rules: those of `E-endnote-doc-end-full.docx`
//! go with their separator to a page after the last, full one. At the end of sections, each
//! section's notes have a separator of their own, and the text of a continuous section starts
//! right under the last note of the one before (`E-endnote-section-end.docx`, case 02).
//!
//! Notes that go on to another page do so under their continuation separator, at the top of
//! its body, and with their continuation notice under what stays, if they have one. Word's
//! renders show how:
//!
//! - the keep rules and the widow control of the text cut the notes over pages, also one
//!   longer than a page (`E-endnote-pages.docx`; `-end` and `-end-off` at the end of the
//!   document). The continuation separator above the rest is as wide as the body in modes 14
//!   and 15, and takes no room from the notes in Word 2013 and later ([`Pager::bottom_of`]);
//! - the separator is on the page of the first lines under it, as that of footnotes is, and
//!   is not followed by the continuation separator where it moves (case 08 there, and
//!   `-room-end`);
//! - the notice comes under the last line with its own space before, and takes its room from
//!   the notes of the page (`E-endnote-pages-notice.docx`);
//! - footnotes stay at the bottom of a page that endnotes share with them, which takes the
//!   endnotes that fit above them (`E-endnote-beside.docx`, cases 01, 02 and 09);
//! - the space after the text's last paragraph meets the separator's space before as between
//!   two paragraphs, and so does the separator's space after with the first note's before
//!   (cases 03 to 06 there);
//! - tables and pictures are laid out as in the text (cases 07 and 08 there);
//! - mode 14 places endnotes as mode 15 does but for that room (`E-endnote-pages-14.docx`,
//!   `E-endnote-beside-14.docx`).
//!
//! Not yet: where a section's text is in columns, Word sets its notes in columns too, as even
//! as those of the text, under one separator above the first (`E-endnote-section-columns.docx`,
//! cases 01 to 03). Such a section is laid out in one column here
//! ([`laid_columns`](super::laid_columns)), and its notes with it, at the width of the body.
//!
//! Hypotheses that no document asks yet: Word 2003 and 2007 place endnotes as mode 14 does;
//! those that go below the body for the room of the continuation separator end above the
//! footer of their page and what floats in it, as no render has a footer there
//! ([`Pager::bottom_of`]); the continuation separator is there also where the
//! page ends between two notes, and the space between it and what follows is that between two
//! paragraphs; the notice takes room only where not all of the rest fits, gives way to a
//! first line or a table that has the page to itself under the separator, and is left out,
//! and reported, where it does not fit; endnotes whose first lines do not fit beside the rest
//! of a footnote go to the next page with their separator; a page break that ends the text's
//! last paragraph sends the notes to the next page, and a last paragraph kept with the next
//! is kept with the separator; floating pictures and text boxes of the notes are placed as
//! the body's, their text and the separator go around them and around the floating objects
//! and tables of the text above, but the continuation separator and notice do not, which is
//! reported, and a separator longer than any room they leave it is as long as the widest;
//! the list numbers of each note count from their start, as those of a footnote do; and a
//! note whose only references are hidden is left out with them.
//!
//! A table of a note does not float, whatever its position: it is laid out in the text,
//! since Word ignores the position (MS-OI29500 §17.4.57(b)).

use std::collections::HashSet;

use officewright_core::Pt;

use super::footnotes::{
    MAX_SEPARATORS, NoteLayout, Painted, Span, Special, report_separators_left_out,
};
use super::{
    Content, EPSILON, Flowed, LINE_KEPT, PARAGRAPH_KEPT, Page, PageSink, Pager, Walk, layout_cost,
    page_box, report_list_formats, space_laid_above, stack_borders, stack_space, trailing_space,
};
use crate::display::Point;
use crate::error::Result;
use crate::fonts::Fonts;
use crate::ir::{
    Block, CompatMode, Document, Inline, MAX_TABLE_DEPTH, NoteId, NoteKind, NotePosition, Paragraph,
};
use crate::itemize::{FieldValues, computed, hidden};
use crate::lines::Line;
use crate::lists::{Counters, Label};
use crate::paragraph;
use crate::report::{Location, ReportKind, Step};
use crate::wrap::Exclusion;

/// What of the endnotes a paragraph or table of the flow is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Endnote {
    /// Of the separator above them.
    Separator,
    /// Of a note.
    Note {
        /// The note.
        note: NoteId,
        /// Where in the flow the notes under its separator start.
        from: usize,
    },
}

impl Endnote {
    /// The note it is of.
    pub(super) fn note(self) -> Option<NoteId> {
        match self {
            Self::Separator => None,
            Self::Note { note, .. } => Some(note),
        }
    }
}

/// About the most characters a page number below a million has in words, which each field that
/// shows one counts in [`separator_cost`].
const NUMBER: usize = 64;

/// What the separator of endnotes `blocks`, which gave `flowed` of the flow, costs in a
/// section, as [`MAX_SEPARATORS`] counts it: its content by [`layout_cost`]; what that leaves
/// out, the characters of its list labels and of the page numbers its fields show, before
/// they are laid out; and what each of its paragraphs keeps, an empty one too, as in the
/// layouts of the other special notes.
fn separator_cost(document: &Document, blocks: &[Block], flowed: &[Flowed<'_>]) -> usize {
    let characters = |label: &Label| label.text.chars().count();
    let labels = flowed.iter().map(|part| match &part.content {
        Content::Paragraph(_, label) => label.as_ref().map_or(0, characters),
        Content::Table(_, labels) => labels.iter().flatten().map(characters).sum(),
    });
    labels.fold(
        layout_cost(document, blocks).saturating_add(unseen_cost(document, blocks, true)),
        usize::saturating_add,
    )
}

/// What the paragraphs of `blocks`, those of tables and, when `boxes` holds, of text boxes
/// included, keep each, and their fields show ([`NUMBER`]).
fn unseen_cost(document: &Document, blocks: &[Block], boxes: bool) -> usize {
    let of_paragraph = |inlines: &[Inline]| {
        inlines
            .iter()
            .map(|inline| match inline {
                _ if hidden(document, inline) => 0,
                Inline::Field(field) if computed(field.kind()) => NUMBER,
                _ => paragraph::text_box(inline)
                    .filter(|_| boxes)
                    .map_or(0, |(text_box, _)| {
                        unseen_cost(document, text_box.blocks(), false)
                    }),
            })
            .fold(PARAGRAPH_KEPT + LINE_KEPT, usize::saturating_add)
    };
    blocks
        .iter()
        .map(|block| match block {
            Block::Paragraph(paragraph) => of_paragraph(paragraph.inlines()),
            Block::Table(table) => table
                .rows()
                .iter()
                .flat_map(|row| row.cells())
                .map(|cell| unseen_cost(document, cell.blocks(), boxes))
                .fold(0, usize::saturating_add),
        })
        .fold(0, usize::saturating_add)
}

/// The endnotes of the sections walked so far: those seen, those that wait for the end of
/// the document, what their separator costs ([`separator_cost`]), once the first is in the
/// flow, and what those after the first, which each section with notes at its end repeats,
/// take of [`MAX_SEPARATORS`].
#[derive(Default)]
pub(super) struct Endnotes {
    seen: HashSet<NoteId>,
    waiting: Vec<NoteId>,
    separator: Option<usize>,
    pub(super) spent: usize,
}

impl Endnotes {
    /// Takes the endnotes that the text of section `index` of `document` references for the
    /// first time, and adds them to `out`, which ends with that text, where they go at the
    /// end of the section.
    pub(super) fn end_section<'d>(
        &mut self,
        document: &'d Document,
        index: usize,
        out: &mut Vec<Flowed<'d>>,
        fonts: &mut Fonts<'_>,
    ) -> Result<()> {
        let Some(section) = document.sections().get(index) else {
            return Ok(());
        };
        if section.endnotes().position() != NotePosition::SectionEnd {
            self.blocks(document, section.blocks(), 0);
            return Ok(());
        }
        let waiting = std::mem::take(&mut self.waiting);
        self.blocks(document, section.blocks(), 0);
        self.put(document, index, out, fonts)?;
        self.waiting = waiting;
        Ok(())
    }

    /// Adds the endnotes that `blocks`, nested `depth` deep in tables, reference and none
    /// before them did.
    fn blocks(&mut self, document: &Document, blocks: &[Block], depth: usize) {
        for block in blocks {
            match block {
                Block::Paragraph(paragraph) => self.inlines(document, paragraph.inlines(), true),
                Block::Table(table) if depth < MAX_TABLE_DEPTH => {
                    for cell in table.rows().iter().flat_map(|row| row.cells()) {
                        self.blocks(document, cell.blocks(), depth + 1);
                    }
                }
                Block::Table(_) => {}
            }
        }
    }

    /// Adds those that `inlines` reference where the itemizer lays references out: not in
    /// hidden text, and with `results` in the stored results of fields that the layout does
    /// not compute, one field deep. Those of text boxes are passed over, as Word ignores
    /// them (MS-OI29500 2.1.302 b).
    fn inlines(&mut self, document: &Document, inlines: &[Inline], results: bool) {
        for inline in inlines {
            match inline {
                Inline::NoteReference { note, .. } => {
                    let endnote = document
                        .note(*note)
                        .is_some_and(|note| note.kind() == NoteKind::Endnote);
                    if endnote && !hidden(document, inline) && self.seen.insert(*note) {
                        self.waiting.push(*note);
                    }
                }
                Inline::Field(field) if results && !computed(field.kind()) => {
                    self.inlines(document, field.result(), false);
                }
                _ => {}
            }
        }
    }

    /// Adds to `out` the notes that wait, under their separator, as the last paragraphs and
    /// tables of section `section` of `document`.
    pub(super) fn put<'d>(
        &mut self,
        document: &'d Document,
        section: usize,
        out: &mut Vec<Flowed<'d>>,
        fonts: &mut Fonts<'_>,
    ) -> Result<()> {
        if self.waiting.is_empty() {
            return Ok(());
        }
        let story = |out: &mut Vec<Flowed<'d>>,
                     fonts: &mut Fonts<'_>,
                     blocks: &'d [Block],
                     steps: &[Step],
                     endnote: Endnote|
         -> Result<()> {
            let mut location = Location::default();
            for step in steps {
                location.push(*step);
            }
            let mut counters = Counters::default();
            let start = out.len();
            Walk {
                document,
                section,
                location: &mut location,
                counters: &mut counters,
                out,
            }
            .blocks(blocks)?;
            for flowed in out.iter_mut().skip(start) {
                flowed.endnote = Some(endnote);
                // Word reads no position of a table in a note (MS-OI29500 §17.4.57(b)).
                flowed.floats = false;
            }
            report_list_formats(&counters, fonts);
            Ok(())
        };
        let separator = document.note_separators(NoteKind::Endnote).separator();
        let spent = self.spent.saturating_add(self.separator.unwrap_or(0));
        if spent > MAX_SEPARATORS {
            report_separators_left_out(fonts, NoteKind::Endnote);
        } else {
            self.spent = spent;
            let start = out.len();
            story(
                out,
                fonts,
                separator,
                &[Step::Field("endnote_separators"), Step::Field("separator")],
                Endnote::Separator,
            )?;
            if self.separator.is_none() {
                let flowed = out.get(start..).unwrap_or_default();
                self.separator = Some(separator_cost(document, separator, flowed));
            }
        }
        let mut from = None;
        for note in self.waiting.drain(..) {
            let from = *from.get_or_insert(out.len());
            let blocks = document.note(note).map_or(&[][..], |note| note.blocks());
            story(
                out,
                fonts,
                blocks,
                &[
                    Step::Field("notes"),
                    Step::Index(note.index()),
                    Step::Field("blocks"),
                ],
                Endnote::Note { note, from },
            )?;
        }
        Ok(())
    }
}

impl<'d, S: PageSink> Pager<'d, '_, '_, S> {
    /// Whether the endnotes being placed go on from the current page to the next: some of
    /// them are on it, under their separator or its continuation.
    pub(super) fn endnotes_go_on(&self) -> bool {
        let Some(Endnote::Note { from, .. }) = self.endnote else {
            return false;
        };
        self.pages
            .last()
            .and_then(|page| page.fragments.last())
            .is_some_and(|last| last.paragraph >= from)
    }

    /// The room kept for the continuation notice under the endnotes being placed. Notes that
    /// need it go on to the next page, so no others on this one meet it.
    pub(super) fn notice_room(&self) -> f64 {
        match (self.endnote, self.notice) {
            (Some(Endnote::Note { .. }), Some((_, room))) => room,
            _ => 0.0,
        }
    }

    /// Settles, once for each page and the notes under one separator, whether the
    /// continuation notice needs room under them there: where what is left of them does not
    /// fit on the current page, from part `index` of `flow` on, `gap` under the text above,
    /// and of a paragraph from the line given on. That takes laying out again what fits and
    /// the first part that does not, so that the time stays in proportion to the notes.
    pub(super) fn keep_notice_room(
        &mut self,
        flow: &[Flowed<'d>],
        index: usize,
        paragraph: Option<(&[Line], usize)>,
        gap: f64,
    ) -> Result<()> {
        let (Some(flowed), Some(Endnote::Note { from, .. })) = (flow.get(index), self.endnote)
        else {
            return Ok(());
        };
        if self.notice.is_some_and(|(notes, _)| notes == from) {
            return Ok(());
        }
        self.notice = Some((from, 0.0));
        let special = Special::ContinuationNotice;
        if special
            .content(self.document, NoteKind::Endnote)
            .0
            .is_empty()
        {
            return Ok(());
        }
        // The border above its first line, as `Pager::place` keeps room for it.
        let border = match (flowed.paragraph(), paragraph) {
            (Some(own), Some((_, 0))) => {
                let above = self.above.filter(|_| !self.area_is_empty());
                let above = above.and_then(|above| flow.get(above));
                let above = above.and_then(Flowed::paragraph).map(Paragraph::props);
                paragraph::border_room_above(own.props(), above)
            }
            _ => 0.0,
        };
        let room = self.text_bottom()? - self.cursor - gap - border;
        if self.rest_fits(flow, (index, from), paragraph, room)? {
            return Ok(());
        }
        let notice = self.special_layout((NoteKind::Endnote, special), flowed.section)?;
        let Some(first) = notice.first() else {
            return Ok(());
        };
        let needed = stack_space(self.document, None, first) + notice.height;
        // Where nothing but their separator is above them on the page, they fit no better on
        // the next: a first line that does not fit above the notice goes there in its place,
        // as does a table, whose rows may not be cut for it.
        let least = match paragraph {
            Some((lines, first)) => lines.get(first).map_or(0.0, Line::advance),
            None => f64::INFINITY,
        };
        let alone = self
            .pages
            .last()
            .and_then(|page| page.fragments.first())
            .is_none_or(|top| {
                flow.get(top.paragraph..index).is_some_and(|above| {
                    above
                        .iter()
                        .all(|part| part.endnote == Some(Endnote::Separator))
                })
            });
        if !alone || self.holds_continued_notes() || least + needed <= room + EPSILON {
            self.notice = Some((from, needed));
        }
        Ok(())
    }

    /// Whether the endnotes under the separator before part `from` of `flow` end within
    /// `room`, from part `index` on, and of a paragraph from the line given on. They are
    /// measured as if their text went around nothing: where going around an object takes the
    /// rest to the next page after all, the notice finds no room, and is left out and
    /// reported.
    fn rest_fits(
        &mut self,
        flow: &[Flowed<'d>],
        (index, from): (usize, usize),
        paragraph: Option<(&[Line], usize)>,
        room: f64,
    ) -> Result<bool> {
        let mut left = room;
        let width = self.body()?.width;
        // What only measuring draws takes nothing from what the document may draw.
        let leaders = self.leaders;
        let mut above: Option<&Flowed<'d>> = None;
        for part in flow.iter().skip(index) {
            let Some(endnote @ Endnote::Note { from: notes, .. }) = part.endnote else {
                break;
            };
            if notes != from || left < -EPSILON {
                break;
            }
            let height = match (above, paragraph) {
                // As far as they fit: a long paragraph is not walked whole on every page.
                (None, Some((lines, first))) => {
                    let mut height = 0.0;
                    for line in lines.iter().skip(first) {
                        height += line.advance();
                        if height > left + EPSILON {
                            break;
                        }
                    }
                    height
                }
                _ => {
                    let values = FieldValues {
                        note: endnote.note(),
                        ..self.field_values(part.section)
                    };
                    self.frame_part(part, &values, width).height()
                }
            };
            // The border below the last part takes no room, as in the text (`Pager::put`).
            if let Some(above) = above {
                left -= stack_space(self.document, Some(above), part);
                left -= stack_borders(None, above, Some(part)).rooms().1;
                left -= stack_borders(Some(above), part, None).rooms().0;
            }
            left -= height;
            above = Some(part);
        }
        self.leaders = leaders;
        Ok(left >= -EPSILON)
    }

    /// Draws the continuation notice under the endnotes that go on from the current page,
    /// a page of section `section`, where it fits above the footnotes.
    pub(super) fn put_continuation_notice(&mut self, section: usize) -> Result<()> {
        let special = (NoteKind::Endnote, Special::ContinuationNotice);
        let notice = self.special_layout(special, section)?;
        let Some(first) = notice.first() else {
            return Ok(());
        };
        let space = stack_space(self.document, None, first);
        let top = self.cursor + space;
        let bottom = self.text_bottom()? + self.notice_room();
        if top + notice.height > bottom + EPSILON {
            self.fonts.report_once(
                ReportKind::Overflow,
                &first.location,
                "the continuation notice of endnotes is left out on a page where it does not \
                 fit under them"
                    .to_owned(),
            );
            return Ok(());
        }
        if self.put_continuation(&notice, (top, space)) {
            if let Some(page) = self.pages.last_mut() {
                page.notice_bottom = Some(Pt(top + notice.height));
            }
        }
        Ok(())
    }

    /// Draws the continuation separator at the top of the body of the current page, a page of
    /// section `section` that endnotes go on to, and moves what follows under it.
    pub(super) fn put_continuation_separator(&mut self, section: usize) -> Result<()> {
        let special = (NoteKind::Endnote, Special::ContinuationSeparator);
        let separator = self.special_layout(special, section)?;
        let Some(last) = separator.last() else {
            return Ok(());
        };
        if self.put_continuation(&separator, (self.cursor, 0.0)) {
            let room = separator.height + trailing_space(self.document, last);
            self.cursor += room;
            if let Some(page) = self.pages.last_mut() {
                page.under_separator = Some(Pt(room));
            }
        }
        Ok(())
    }

    /// Draws `laid`, a continuation separator or notice, on the current page with its top at
    /// `y`, `space` below what is above it, and returns whether it does: not where it is left
    /// out for what it costs. It goes around no object of the page, nor a table of its header
    /// or footer, which is reported; an object that comes to a separator later, `put` reports.
    fn put_continuation(&mut self, laid: &NoteLayout<'d>, (y, space): (f64, f64)) -> bool {
        let Some((page, area)) = self
            .pages
            .last()
            .and_then(|page| Some((page, page.areas.last()?.body)))
        else {
            return false;
        };
        let page_box = page_box(&self.setup_of(page.section), page.number).in_column(&area);
        let origin = Point {
            x: area.left,
            y: Pt(y),
        };
        let lead = laid
            .first()
            .and_then(Flowed::paragraph)
            .map_or(0.0, |first| {
                space_laid_above(self.document, None, first.props(), space)
            });
        let span = Span::whole(laid.end(), lead);
        let Some(Painted { items, floats, .. }) = self.painted(laid, span, origin, page_box) else {
            return false;
        };
        let meets = |band: &Exclusion| band.meets(y, y + laid.height);
        let over = self.pages.last().is_some_and(|page| {
            page.exclusions.iter().any(meets)
                || page.frame_tables.iter().any(|table| meets(&table.band))
        });
        if let Some(first) = laid.first().filter(|_| over) {
            self.fonts.report_once(
                ReportKind::FeatureUnsupported,
                &first.location,
                "the continuation separator and notice of endnotes do not go around floating \
                 objects and tables yet: they run over or under them"
                    .to_owned(),
            );
        }
        if let Some(page) = self.pages.last_mut() {
            page.items.extend(items);
            page.floats.extend(floats);
        }
        true
    }

    /// The bottom of the current area of `page`, for what is placed in it. Word 2013
    /// and later take the room of the continuation separator at the top of a page from no
    /// endnote under it, so that they go lower by that room: Word's render of
    /// `E-endnote-pages.docx` has 58 lines of 12 pt under it on page 14, all that the note of
    /// case 07 fills, the last to 10 pt past the bottom margin, and that of
    /// `E-endnote-pages-14.docx` has 57. Hypotheses: that tables and the continuation notice
    /// go as low, and so do the endnotes of a later section on the page, but not the text
    /// between them, nor endnotes above footnotes; and that nothing goes below the top of the
    /// page's footer ([`Page::footer_top`]), or the edge of the page where there is none: page
    /// 14 has no footer.
    pub(super) fn bottom_of(&self, page: &Page) -> f64 {
        let bottom = page
            .areas
            .last()
            .map_or(page.body.bottom.0, |area| area.body.bottom.0);
        let lower = matches!(self.endnote, Some(Endnote::Note { .. }))
            && self.document.settings().compat_mode() >= CompatMode::Word2013
            && self.area_notes().is_none_or(|notes| notes.room() == 0.0);
        match page.under_separator {
            Some(room) if lower => (bottom + room.0).min(page.footer_top.0).max(bottom),
            _ => bottom,
        }
    }

    /// [`Self::bottom_of`] on the current page.
    pub(super) fn body_bottom(&self) -> Result<f64> {
        let bottom = self.body()?.bottom.0;
        Ok(self
            .pages
            .last()
            .map_or(bottom, |page| self.bottom_of(page)))
    }

    /// The space of `part`, the first on the current page, under the continuation separator
    /// above it beyond the separator's own, which the cursor is under already; `None` where
    /// there is none.
    pub(super) fn space_under_continuation(&self, part: &Flowed<'_>) -> Option<f64> {
        let page = self
            .pages
            .last()
            .filter(|page| page.under_separator.is_some())?;
        let special = (NoteKind::Endnote, Special::ContinuationSeparator);
        let last = self
            .specials
            .laid(special, page.areas.last()?.body.width)?
            .last()?;
        let space = stack_space(self.document, Some(last), part);
        Some((space - trailing_space(self.document, last)).max(0.0))
    }
}
