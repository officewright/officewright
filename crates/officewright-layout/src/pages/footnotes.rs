//! Footnotes on the pages of their references: laid out at the width of the body, under
//! the separator, at the bottom of the body or beneath its text (design 6.8).
//!
//! When the pager places lines, the footnotes they reference and no page holds yet go on
//! their page with them, and their room is taken from the bottom of the body. The notes are
//! stacked as the paragraphs of a header are, with the space between them and the space
//! after the last, as Word's render of `E-footnote-two-notes.docx` shows (case 03: two
//! notes of 6 pt before and after end 6 pt above the bottom of the body, 6 pt apart and 6
//! pt under the separator). The space above the first note of a page is its space before
//! less the space after of the note before it in the document, even one on an earlier page
//! (`Pager::first_note_space`). The space after the last note is part of their room, as
//! Word's render of `E-footnote-space-after.docx` (mode 15) shows (case 01: a note of one
//! line with 12 pt after, whose line leaves room for the separator and the note's line but
//! not for that space, moves with its line to the next page, where it ends 12 pt above the
//! bottom of the body). Hypotheses until a Word render: the text after the line stays above
//! that space too; a note is cut as though the space were part of its last line; and the
//! space before the separator is not counted.
//!
//! Which lines and notes a page takes follows from the Word sweep's family 5 (#727): 1027
//! cases in modes 12, 14 and 15, all of which the layout puts on the pages Word does, as it
//! does the 378 held out to check the rule.
//!
//! - The lines of a paragraph go on the page in blocks that end where a page may end in the
//!   paragraph: with widow control after its second line, its third and so on up to the last
//!   but two, and after its last; without it after each line; after its last alone where it
//!   keeps its lines together. That a page or column break ends a block too is a hypothesis.
//! - The notes of a block go under its last line, and where that ends the paragraph under its
//!   space after as well. A note that would fit whole under its own line is cut where the
//!   rest of the block needs the room, but not for a later block.
//! - A note that does not fit whole there is cut: what fits stays, down to the bottom of the
//!   body, and the rest goes on at the top of the next page's notes, under the continuation
//!   separator, before the notes of that page's own references (`E-footnote-long.docx`,
//!   `E-footnote-no-room.docx`). A note is cut between its parts, never within a table, or
//!   between the lines of a paragraph where its widow control lets it, which leaves at least
//!   two of its lines on each side (`E-footnote-no-room.docx` cases 01 and 03 cut, 02 does
//!   not); the continuation notice goes under the part cut (`E-footnote-long-notice.docx`).
//!   The notes the block references after the one cut go wholly on the next page (page 14
//!   of `business/form-ec-state-aid-notification-el`: a paragraph of three lines, note 18 of
//!   its second line cut, note 19 of its third on page 15).
//! - A block whose note cannot start on the page, where not even its first part fits, goes
//!   to the next page with it (`E-footnote-no-room.docx` and `-14`, cases 02 and 04). Before
//!   Word 2013 the first block of a paragraph stays all the same on a page that holds a note
//!   already, and its note goes wholly to the next page, under the continuation separator:
//!   note 21 of `business/form-ec-state-aid-notification-de` and note 27 of `-el`.
//! - After a note cut or sent on, the page takes nothing more (`E-footnote-cut-lines.docx`
//!   and `-14`).
//!
//! Hypotheses, as the sweep did not ask them: mode 11 is as mode 12; before Word 2013 the
//! rest of an older note counts as a note the page holds, a paragraph that goes on from the
//! page before has no first block, and a block of two notes, the second of which cannot
//! start, moves unless the page held a note before it. On a page that holds nothing else,
//! which nothing moves further, a paragraph is not kept together where it does not fit, then
//! its lines go on one by one, and notes that cannot start go on the next page in every mode;
//! before Word 2013 the first block of the paragraph stays whole there too.
//!
//! Hypotheses until a Word render: keep rules other than widow control do not hold inside
//! notes; the notice follows the part cut with its own space before only, and is left out,
//! and reported, where only the part fits on a page that holds nothing else; the rest of a
//! note on the next page is cut again only where it does not fit that page's whole body,
//! its text taking what is left; a blank page that an odd or even section start puts in
//! takes none of it; on a page of another width it is laid out again at that width, going
//! on from the start of the line its cut falls in, which repeats part of that line where it
//! starts elsewhere there, and is reported; and a line or a table's row that does not fit
//! beside the rests of notes moves to the next page, as from a page with text.
//!
//! A page that holds the rests of notes is not the top of a page for the text: a paragraph
//! kept together, or a chain kept with the next, that does not fit beside them moves to the
//! next page, as from a page with text, and may leave the page with no text at all, as
//! Word's render of `E-footnote-rest-beside-text.docx` shows (case 01: twelve lines kept
//! together, case 02: six lines kept with six more, both beside the rest of a note of fifty
//! lines, #728).
//!
//! The rests of notes take their room on a page before the header rows of a table that
//! goes on there, as before any other text; these are repeated only where the rests leave
//! them room with more of their table (`Pager::repeat_header`, #881). A hypothesis until a
//! Word render, as no reference has a note going on past the page of a table with header
//! rows.
//!
//! Beneath the text the notes go under all the room multiple line spacing adds below its last
//! line, also where that takes them past the bottom of the body, as Word's render of
//! `E-line-multiple-foot-beneath-14.docx` shows (cases 05 and 07, #753).
//!
//! In a section of several columns, all this holds for each column as for a page: the notes
//! of the lines in a column are at its foot, as wide as it, under a separator of its own,
//! and what does not fit goes on at the foot of the next column, or of the first of the next
//! page where a page break or a section start ends the page before. Word sets the notes of
//! such a page otherwise (`E-columns-notes.docx`, mode 15): as one block at its foot, under
//! one separator at the left margin, their lines balanced over the section's columns, and
//! the text of every column ends above the block. That is not laid out yet (#510), and is
//! reported for each such section.
//!
//! The paragraphs of notes draw their borders as those of the text do (`Painting::paint_borders`,
//! #1029). All of it is a hypothesis until a Word render, as no reference has borders in a
//! footnote (`E-para-border-strokes`, which asks for some, is not rendered yet):
//!
//! - the notes of a page are one stack: paragraphs with the same borders and indents share one
//!   box, those of two notes too, and those of the separator and the first note, as the
//!   paragraphs of endnotes do in the text;
//! - a part of a note that starts a page or column draws its top border there, where it starts
//!   with the first line of a paragraph, also of one that shares its box with the paragraph
//!   before it; a paragraph cut between its lines has no border at the cut, and a note cut
//!   between two paragraphs of a box closes it there as the text does (`BoxBorders::ends_page`);
//! - the border below a paragraph takes its room with the last line: where only the line fits,
//!   it goes on, as in a table cell and as with the space after the note.
//!
//! Hypotheses for columns until a Word render, as `E-columns-notes.docx` asks none of them: the
//! text after a note cut in a column goes on in the next column; before Word 2013 only a note
//! that the column itself holds keeps a line there whose own note cannot start; the space above
//! the first note of a column is less by that after the note before it, also one of a column
//! before; and the rest of a note takes its room in a column before header rows as on a page.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use officewright_core::Pt;

use super::columns::{MAX_COLUMN_LAID, NOTE_LAID_SHARE, reaches_into};
use super::{
    Area, Body, Content, EPSILON, Flowed, FramePart, Page, PageSink, Pager, Walk, drawn, ends_page,
    last_page_field, layout_cost, page_box, report_list_formats, space_laid_above, stack_borders,
    stack_space, trailing_space,
};
use crate::display::{DisplayItem, Float, Gap, PageBox, Painting, Point};
use crate::edges::past_lines;
use crate::error::Result;
use crate::fonts::Fonts;
use crate::ir::{
    Block, Border, CompatMode, Document, Inline, NoteId, NoteKind, NotePosition, PageSetup,
    Paragraph, ParagraphProps, Table,
};
use crate::itemize::{FieldValues, Item};
use crate::lines::{PieceKind, inline_at};
use crate::lists::Counters;
use crate::paragraph::{self, BoxBorders, ParagraphLayout, border_room};
use crate::report::{Location, ReportKind, Step};
use crate::tables::{self, Prepared, Trial, TrialLine};

/// The steps of the search for the room of a table's piece whose footnotes start on its
/// page: each halves what is left of the room, to well under a point.
const ROOM_STEPS: usize = 32;

/// The most the separators and continuation notices of footnotes and endnotes lay out, by
/// [`layout_cost`] or by what keeping the layout takes ([`super::kept`]) where that is more,
/// for each width of a page, and draw, by [`drawn`], [`layout_cost`] or the characters laid
/// out, whichever is the most, on every page, all together: one that no longer fits is left
/// out, which is reported. Every page with notes repeats them, so without it a long one would
/// cost its length on each (#889). So would the separator of endnotes in every section that
/// has its notes at its end, where those after the first count too.
pub(super) const MAX_SEPARATORS: usize = 1 << 20;

/// How near the room its notes leave the search must land for the piece to take that room
/// exactly: far more than the search's last step, far less than a line.
const SNAP: f64 = 1e-3;

/// How a piece of a table goes on its page with its footnotes ([`Pager::table_room`]):
/// the notes it references, the end of the room of the page's notes with them, the space
/// after the last included, from the top of that room, the least room that puts it (`None`
/// for a piece that puts nothing), and whether one of its notes is cut.
struct TableFit {
    notes: Vec<NoteId>,
    end: f64,
    room: Option<f64>,
    cut: bool,
}

/// A place in the content of a note: before line `line` of part `part`, where a table has
/// only line 0, or, past the last part, its end.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct At {
    part: usize,
    line: usize,
}

/// A footnote's content laid out, or a separator's or the continuation notice's, at
/// `width`: its paragraphs and tables, each with its top from the top of the first, and the
/// height from the top of the first to the bottom of the last, the room of their borders
/// included: the top of a paragraph's part is that of its first line, under its top border.
/// Of a footnote also what laying it out costs, by `layout_cost`, and where it has a `PAGE`
/// field, the number of the page it was laid out for and the place of the last such field; of
/// a special note, which it is.
pub(super) struct NoteLayout<'d> {
    pub(super) parts: Vec<(Flowed<'d>, FramePart, f64)>,
    /// How far down each of `parts` its lines start, and its height after the last: a table
    /// has its height alone. Every page a note goes on over asks for places in it, so they
    /// are not added up from its first line each time (#910).
    lines_down: Vec<Vec<f64>>,
    pub(super) height: f64,
    width: f64,
    cost: usize,
    number: Option<(u32, At)>,
    special: Option<(NoteKind, Special)>,
}

impl<'d> NoteLayout<'d> {
    pub(super) fn first(&self) -> Option<&Flowed<'d>> {
        self.parts.first().map(|(part, ..)| part)
    }

    pub(super) fn last(&self) -> Option<&Flowed<'d>> {
        self.parts.last().map(|(part, ..)| part)
    }

    /// Its end.
    pub(super) fn end(&self) -> At {
        At {
            part: self.parts.len(),
            line: 0,
        }
    }

    /// The borders part `part` draws among the others ([`stack_borders`]).
    fn borders(&self, part: usize) -> BoxBorders {
        let at = |part: usize| self.parts.get(part).map(|(part, ..)| part);
        at(part).map_or(BoxBorders::default(), |own| {
            stack_borders(part.checked_sub(1).and_then(at), own, at(part + 1))
        })
    }

    /// The top border of what starts at `from` where it starts a box: none where it goes on
    /// within a paragraph.
    fn first_border(&self, from: At) -> Option<Border> {
        let first = self.starting(from).and_then(Flowed::paragraph)?;
        first.props().borders().top()
    }

    /// The border below what ends at `to`: none where it ends within a paragraph; the one
    /// between two paragraphs of a box where that `goes_on` below the note.
    fn last_border(&self, to: At, goes_on: bool) -> Option<Border> {
        let last = self.ending(to).and_then(Flowed::paragraph)?;
        if goes_on {
            last.props().borders().between()
        } else {
            self.borders(to.part.checked_sub(1)?).bottom
        }
    }

    /// The top of what starts at `from` from the top of the content: that of its first line,
    /// or of its top border, unless its box goes on (`joined`) from above.
    fn start(&self, from: At, joined: bool) -> f64 {
        let border = self.first_border(from).filter(|_| !joined);
        self.top(from) - border.map_or(0.0, border_room)
    }

    /// The top of `at` from the top of the content, without the border above it.
    fn top(&self, at: At) -> f64 {
        match self.parts.get(at.part) {
            Some((_, FramePart::Paragraph(..), top)) => {
                let down = self.lines_down.get(at.part);
                let line = down.and_then(|down| down.get(at.line).or(down.last()));
                top + line.copied().unwrap_or(0.0)
            }
            Some((_, FramePart::Table(..) | FramePart::Floating(..), top)) => *top,
            None => self.height,
        }
    }

    /// The bottom of what ends at `at`: of the part before it, its border included, where it
    /// starts a part.
    fn bottom(&self, at: At) -> f64 {
        match at
            .part
            .checked_sub(1)
            .filter(|_| at.line == 0)
            .and_then(|before| self.parts.get(before).zip(self.lines_down.get(before)))
        {
            Some(((_, _, top), down)) => {
                let border = self.last_border(at, false).map_or(0.0, border_room);
                top + down.last().copied().unwrap_or(0.0) + border
            }
            None => self.top(at),
        }
    }

    /// The height of what is between `from` and `to`, whose box goes on from above where
    /// `joined`.
    fn between(&self, from: At, to: At, joined: bool) -> f64 {
        if to <= from {
            0.0
        } else {
            (self.bottom(to) - self.start(from, joined)).max(0.0)
        }
    }

    /// How much further down than its own bottom what ends at `to` reaches where its box goes
    /// on below it: the room of the border between two paragraphs less that of its bottom one.
    fn further(&self, to: At) -> f64 {
        let room = |goes_on| self.last_border(to, goes_on).map_or(0.0, border_room);
        room(true) - room(false)
    }

    /// The part that what starts at `from` starts with, none where it goes on within one.
    fn starting(&self, from: At) -> Option<&Flowed<'d>> {
        self.parts
            .get(from.part)
            .filter(|_| from.line == 0)
            .map(|(part, ..)| part)
    }

    /// The part that what ends at `to` ends with, none where it ends within one.
    fn ending(&self, to: At) -> Option<&Flowed<'d>> {
        to.part
            .checked_sub(1)
            .filter(|_| to.line == 0)
            .and_then(|before| self.parts.get(before))
            .map(|(part, ..)| part)
    }

    /// The lines of part `part`, where it is a paragraph.
    fn lines(&self, part: usize) -> Option<&[crate::lines::Line]> {
        match self.parts.get(part) {
            Some((_, FramePart::Paragraph(laid, _), _)) => Some(&laid.lines),
            _ => None,
        }
    }

    /// Where `at`, a place in this layout, is in `other`, the same content laid out at
    /// another width: in the same part, at the line there that holds the start of its line
    /// here, and whether that line starts there too.
    fn place_in(&self, at: At, other: &NoteLayout<'_>) -> (At, bool) {
        let start = self
            .lines(at.part)
            .and_then(|here| here.get(at.line))
            .map(|line| line.range.start)
            .filter(|_| at.line > 0);
        let (Some(start), Some(there)) = (start, other.lines(at.part)) else {
            return (at, true);
        };
        let line = there
            .partition_point(|line| line.range.start <= start)
            .saturating_sub(1);
        let exact = there
            .get(line)
            .is_some_and(|line| line.range.start == start);
        (
            At {
                part: at.part,
                line,
            },
            exact,
        )
    }

    /// The last line or table that shows a `PAGE` field.
    fn last_number(&self) -> Option<At> {
        let parts = self.parts.iter().enumerate().rev();
        parts
            .filter_map(|(part, (flowed, laid, _))| {
                let line = match (laid, &flowed.content) {
                    (FramePart::Paragraph(layout, _), _) => last_page_field(layout),
                    (_, Content::Table(table, _)) => {
                        super::rows_have_page_field(table.rows()).then_some(0)
                    }
                    _ => None,
                };
                line.map(|line| At { part, line })
            })
            .next()
    }

    /// Whether what goes on from `from` to the page numbered `page` shows the number of
    /// another page.
    fn shows_other_page(&self, from: At, page: u32) -> bool {
        self.number
            .is_some_and(|(laid_for, last)| laid_for != page && last >= from)
    }

    /// The place one line of a paragraph past `from`, or past the table it starts.
    fn step(&self, from: At) -> At {
        match self.parts.get(from.part) {
            Some((_, FramePart::Paragraph(layout, _), _)) if from.line + 1 < layout.lines.len() => {
                At {
                    part: from.part,
                    line: from.line + 1,
                }
            }
            _ => At {
                part: from.part + 1,
                line: 0,
            },
        }
    }

    /// How far the content goes from `from` in `room`, its box going on from above where
    /// `joined`: to its end where the rest fits with `after`, the space after its last part
    /// where that is a paragraph, else to before the first table or line that does not, the
    /// last of a paragraph with the border below it and the last of all with that space too,
    /// or, where `widow` keeps the widow control of the paragraph cut, never leaving fewer
    /// than two of its lines on either side, or than one on this side where the paragraph goes
    /// on from before `from`, as the lines of the text are kept. `from` where nothing fits.
    fn cut(&self, (from, joined): (At, bool), room: f64, widow: bool, after: f64) -> At {
        let start = self.start(from, joined);
        let count = self.parts.len();
        for (index, (part, laid, top)) in self.parts.iter().enumerate().skip(from.part) {
            let first = if index == from.part { from.line } else { 0 };
            let last = index + 1 == count;
            match laid {
                FramePart::Table(drawn, _) | FramePart::Floating(drawn, _) => {
                    if top + drawn.height.0 - start > room + EPSILON {
                        return At {
                            part: index,
                            line: 0,
                        };
                    }
                }
                FramePart::Paragraph(layout, _) => {
                    let mut y = self.top(At {
                        part: index,
                        line: first,
                    }) - start;
                    let rest = layout.lines.len().saturating_sub(first);
                    let mut fit = 0;
                    let border = self.borders(index).rooms().1;
                    let end = if last { border + after } else { border };
                    for (at, line) in layout.lines.iter().enumerate().skip(first) {
                        let below = if at + 1 == layout.lines.len() {
                            end
                        } else {
                            0.0
                        };
                        if y + line.advance() + below > room + EPSILON {
                            break;
                        }
                        y += line.advance();
                        fit += 1;
                    }
                    if fit < rest {
                        let mut take = fit;
                        if widow && part.paragraph().is_some_and(|p| p.props().widow_control()) {
                            if rest - take < 2 {
                                take = rest.saturating_sub(2);
                            }
                            let least = if first == 0 { 2 } else { 1 };
                            if take < least {
                                take = 0;
                            }
                        }
                        return At {
                            part: index,
                            line: first + take,
                        };
                    }
                }
            }
        }
        self.end()
    }
}

/// Whether the box of borders of `above`, the last part of what is above, none where that
/// ends within a paragraph, goes on in `below`, the first part of what is below, none where
/// that goes on within one ([`paragraph::same_border_box`]).
fn joins(above: Option<&Flowed<'_>>, below: Option<&Flowed<'_>>) -> bool {
    let above = above.and_then(Flowed::paragraph);
    above
        .zip(below.and_then(Flowed::paragraph))
        .is_some_and(|(above, below)| paragraph::same_border_box(above.props(), below.props()))
}

/// What of a note is drawn, from `from` to `to`, and how it meets what is above and below it.
#[derive(Clone, Copy)]
pub(super) struct Span<'p> {
    from: At,
    to: At,
    /// How much of the space before its first paragraph is laid out above it, where it starts
    /// one.
    lead: f64,
    /// The paragraph above whose box of borders its first paragraph goes on, if any, and the
    /// space between the two.
    above: Option<(&'p ParagraphProps, f64)>,
    /// Whether the box of its last paragraph goes on below.
    goes_on: bool,
}

impl Span<'_> {
    /// All of a note that ends at `end`, `lead` of the space before it laid out above it.
    pub(super) fn whole(end: At, lead: f64) -> Self {
        Self {
            from: At::default(),
            to: end,
            lead,
            above: None,
            goes_on: false,
        }
    }
}

/// What a note draws ([`Pager::painted`]).
#[derive(Default)]
pub(super) struct Painted {
    pub(super) items: Vec<DisplayItem>,
    pub(super) floats: Vec<Float>,
    /// The fill of the space between its first paragraph and the one above whose box that goes
    /// on, for the caller to put behind what it has of that one.
    gap: Option<Gap>,
}

/// What of a footnote is on a page: which note, its layout, the part from `from` to `to`,
/// which is none where the note goes wholly on the next page, whether its first paragraph is
/// in the box of the last of what is above it ([`joins`]), whether its reference is on a page
/// before, its top and its bottom from the top of the notes' room, and the space after it,
/// which the room ends with when it is the last.
struct PageNote<'d> {
    note: NoteId,
    layout: Rc<NoteLayout<'d>>,
    from: At,
    to: At,
    joined: bool,
    continued: bool,
    top: f64,
    bottom: f64,
    after: f64,
}

impl PageNote<'_> {
    /// Whether none of what is left of the note is on the page: a note with no content
    /// is, with its separator.
    fn is_empty(&self) -> bool {
        self.to <= self.from && self.from < self.layout.end()
    }

    /// Whether the note ends on the page.
    fn ends(&self) -> bool {
        self.to >= self.layout.end()
    }
}

/// The footnotes at the foot of an area of a page, in the order of their references, under
/// the separator, the rest of notes cut in the area before first, and under a note cut in
/// this one the continuation notice, with its top and the space after it.
#[derive(Default)]
pub(super) struct AreaNotes<'d> {
    notes: Vec<PageNote<'d>>,
    separator: Option<Rc<NoteLayout<'d>>>,
    notice: Option<(Rc<NoteLayout<'d>>, f64, f64)>,
}

impl<'d> AreaNotes<'d> {
    /// The last note drawn in the area.
    fn last_drawn(&self) -> Option<&PageNote<'d>> {
        self.notes.iter().rev().find(|note| !note.is_empty())
    }

    /// The room the notes take, the separator's included, and the space after the last;
    /// none without notes.
    pub(super) fn room(&self) -> f64 {
        match &self.notice {
            Some((notice, top, after)) => top + notice.height + after,
            None => self
                .last_drawn()
                .map_or(0.0, |note| note.bottom + note.after),
        }
    }

    /// Whether the area takes no more paragraphs: a note in it goes on to the next.
    pub(super) fn closed(&self) -> bool {
        self.notes.iter().any(|note| !note.ends())
    }

    /// Whether its first notes go on from the area before.
    pub(super) fn continues(&self) -> bool {
        self.notes.first().is_some_and(|note| note.continued)
    }

    /// How many notes it holds.
    pub(super) fn len(&self) -> usize {
        self.notes.len()
    }

    /// Keeps the first `count` notes, and returns those of the others whose references
    /// are in the area.
    pub(super) fn truncate(&mut self, count: usize) -> Vec<NoteId> {
        let dropped = self
            .notes
            .drain(count.min(self.notes.len())..)
            .filter(|placed| !placed.continued)
            .map(|placed| placed.note)
            .collect();
        if !self.closed() {
            self.notice = None;
        }
        dropped
    }

    /// The notes it holds.
    pub(super) fn notes(&self) -> impl Iterator<Item = NoteId> + '_ {
        self.notes.iter().map(|placed| placed.note)
    }

    /// The notes whose references are in the area, those going on from the area before
    /// left out.
    pub(super) fn referenced(&self) -> impl Iterator<Item = NoteId> + '_ {
        self.notes
            .iter()
            .filter(|placed| !placed.continued)
            .map(|placed| placed.note)
    }

    /// What of its notes goes on to the next area.
    pub(super) fn going_on(&self) -> Vec<Waiting<'d>> {
        self.notes
            .iter()
            .filter(|placed| !placed.ends())
            .map(|placed| Waiting {
                note: placed.note,
                layout: Rc::clone(&placed.layout),
                from: placed.to,
                continued: true,
            })
            .collect()
    }

    /// The last note drawn, under which the next goes.
    fn tail(&self) -> Option<Tail<'d>> {
        self.last_drawn().map(|note| Tail {
            layout: Rc::clone(&note.layout),
            to: note.to,
            bottom: note.bottom,
            after: note.after,
        })
    }
}

/// A footnote, or the rest of one, that goes on a page: which, its layout, where what goes
/// starts, and whether its reference is on a page before.
#[derive(Clone)]
pub(super) struct Waiting<'d> {
    note: NoteId,
    layout: Rc<NoteLayout<'d>>,
    from: At,
    continued: bool,
}

impl Waiting<'_> {
    /// Which note it is.
    pub(super) fn note(&self) -> NoteId {
        self.note
    }
}

/// The last note drawn in a page's notes: its layout, where what is drawn of it ends, its
/// bottom from the top of the notes' room, and the space after it, which ends the room
/// where it ends there.
#[derive(Clone)]
struct Tail<'d> {
    layout: Rc<NoteLayout<'d>>,
    to: At,
    bottom: f64,
    after: f64,
}

impl Tail<'_> {
    /// The end of the notes' room with it last, from the top of that room.
    fn end(&self) -> f64 {
        self.bottom + self.after
    }
}

/// What of footnotes goes on a page: the notes, the separator above them where they are
/// the first drawn there, the continuation notice where one is cut, and the last drawn.
struct Plan<'d> {
    notes: Vec<PageNote<'d>>,
    separator: Option<Rc<NoteLayout<'d>>>,
    notice: Option<(Rc<NoteLayout<'d>>, f64, f64)>,
    tail: Option<Tail<'d>>,
}

/// How notes that do not fit go on a page: whether one that cannot start there may go
/// wholly on the next page (`defer`), and whether the first on the page puts at least a line
/// or a table there all the same (`force`), past the bottom where it is taller than that.
#[derive(Clone, Copy)]
struct Rules {
    defer: bool,
    force: bool,
}

/// The special notes of footnotes or endnotes, from Word's footnote types.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Special {
    Separator,
    ContinuationSeparator,
    ContinuationNotice,
}

impl Special {
    /// Its paragraphs and tables for the notes of `kind` in `document`, and the name of their
    /// field.
    pub(super) fn content(self, document: &Document, kind: NoteKind) -> (&[Block], &'static str) {
        let separators = document.note_separators(kind);
        match self {
            Self::Separator => (separators.separator(), "separator"),
            Self::ContinuationSeparator => (
                separators.continuation_separator(),
                "continuation_separator",
            ),
            Self::ContinuationNotice => (separators.continuation_notice(), "continuation_notice"),
        }
    }
}

/// The footnotes laid out so far in a pass, by note, while their page may still change: for
/// each width, and with a `PAGE` field for each page.
pub(super) type NoteLayouts<'d> = HashMap<NoteId, Vec<Rc<NoteLayout<'d>>>>;

/// The special notes of footnotes and endnotes: those laid out, by the bits of their width;
/// what they may still lay out and draw, at first what the separators of endnotes in the flow
/// left of [`MAX_SEPARATORS`]; and what each costs. None of it is kept at checkpoints: going
/// back does not undo what was laid out and drawn.
pub(super) struct Specials<'d> {
    laid: HashMap<(u64, NoteKind, Special), Rc<NoteLayout<'d>>>,
    budget: usize,
    costs: HashMap<(NoteKind, Special), Cost>,
}

/// What a special note costs: [`layout_cost`], or more where it has shown that it does.
#[derive(Clone, Copy, Debug, Default)]
struct Cost {
    /// Laid out at a width: the most a layout of it takes to keep.
    laid: usize,
    /// Drawn on a page: the most characters it has held, or drawn.
    drawn: usize,
}

impl<'d> Specials<'d> {
    /// Those of `document`, whose flow took `spent` for separators of endnotes.
    pub(super) fn new(document: &'d Document, spent: usize) -> Self {
        let mut costs = HashMap::new();
        for kind in [NoteKind::Footnote, NoteKind::Endnote] {
            for special in [
                Special::Separator,
                Special::ContinuationSeparator,
                Special::ContinuationNotice,
            ] {
                let blocks = special.content(document, kind).0;
                let cost = layout_cost(document, blocks);
                costs.insert(
                    (kind, special),
                    Cost {
                        laid: cost,
                        drawn: cost,
                    },
                );
            }
        }
        Self {
            laid: HashMap::new(),
            budget: MAX_SEPARATORS.saturating_sub(spent),
            costs,
        }
    }

    /// What `special` costs.
    fn cost(&self, special: (NoteKind, Special)) -> Cost {
        self.costs.get(&special).copied().unwrap_or_default()
    }

    /// The layout of `special` at `width`, if it was laid out.
    pub(super) fn laid(&self, special: (NoteKind, Special), width: Pt) -> Option<&NoteLayout<'d>> {
        let key = (width.0.to_bits(), special.0, special.1);
        self.laid.get(&key).map(Rc::as_ref)
    }
}

/// Reports, once for each kind, that separators and continuation notices of the notes of
/// `kind` are left out past what those of all notes may lay out and draw.
pub(super) fn report_separators_left_out(fonts: &mut Fonts<'_>, kind: NoteKind) {
    let notes = match kind {
        NoteKind::Footnote => "footnotes",
        NoteKind::Endnote => "endnotes",
    };
    fonts.report_once(
        ReportKind::Overflow,
        &Location::default(),
        format!(
            "separators and continuation notices of {notes} are left out past \
             {MAX_SEPARATORS} glyphs, characters, shapes and pieces on all pages together"
        ),
    );
}

/// Whether `table` references a footnote in a cell, nested tables' included.
pub(super) fn has_footnote(document: &crate::ir::Document, table: &Table, depth: usize) -> bool {
    table
        .rows()
        .iter()
        .flat_map(|row| row.cells())
        .flat_map(|cell| cell.blocks())
        .any(|block| match block {
            Block::Paragraph(paragraph) => references_footnote(document, paragraph.inlines(), true),
            Block::Table(table) => {
                depth < crate::ir::MAX_TABLE_DEPTH && has_footnote(document, table, depth + 1)
            }
        })
}

/// Whether a table nested in a cell of `table` references a footnote in a cell, where the
/// notes are not laid out yet.
pub(super) fn nested_footnote(document: &crate::ir::Document, table: &Table) -> bool {
    table
        .rows()
        .iter()
        .flat_map(|row| row.cells())
        .flat_map(|cell| cell.blocks())
        .any(|block| matches!(block, Block::Table(nested) if has_footnote(document, nested, 1)))
}

/// Whether `inlines` reference a footnote, and with `results` the stored results of their
/// fields that the layout does not compute, one field deep, as the itemizer lays them out.
pub(crate) fn references_footnote(
    document: &crate::ir::Document,
    inlines: &[Inline],
    results: bool,
) -> bool {
    inlines.iter().any(|inline| match inline {
        Inline::NoteReference { note, .. } => document
            .note(*note)
            .is_some_and(|note| note.kind() == NoteKind::Footnote),
        Inline::Field(field) if results && !crate::itemize::computed(field.kind()) => {
            references_footnote(document, field.result(), false)
        }
        _ => false,
    })
}

/// Whether a page may end after line `line`, counted from 1, of the `count` of a paragraph,
/// kept whole or not and with widow control or not: a block of its lines ends there.
fn block_ends(line: usize, count: usize, (whole, widow_control): (bool, bool)) -> bool {
    line == count || (!whole && (!widow_control || (line >= 2 && line + 2 <= count)))
}

/// The line of `lines`, those of a table's piece, that ends the block of `line`, one of them:
/// the first from it on under which a page may end in its paragraph, or else the last the
/// piece takes of that paragraph.
fn block_end<'l, 'd>(lines: &[TrialLine<'l, 'd>], line: &TrialLine<'l, 'd>) -> TrialLine<'l, 'd> {
    let mut end = *line;
    for other in lines {
        if (other.cell, other.part) == (line.cell, line.part) && other.line >= line.line {
            end = *other;
            if other.ends {
                break;
            }
        }
    }
    end
}

/// Whether `line` is in the first block of its paragraph, which starts among `lines`, those
/// of a table's piece.
fn in_first_block(lines: &[TrialLine<'_, '_>], line: &TrialLine<'_, '_>) -> bool {
    let mut above = lines.iter().filter(|other| {
        (other.cell, other.part) == (line.cell, line.part) && other.line < line.line
    });
    line.line == 0 || above.clone().any(|other| other.line == 0) && above.all(|other| !other.ends)
}

/// Whether `trial`, a table's piece, takes anything of the cell of `end`, the last line of a
/// block, after that line: after its paragraph in a band no page cuts, which takes the
/// paragraph whole.
fn takes_after(trial: &Trial<'_, '_>, end: &TrialLine<'_, '_>) -> bool {
    let last = trial.last.get(end.cell).copied().flatten();
    let below = |other: &TrialLine<'_, '_>| {
        (other.cell, other.part) == (end.cell, end.part) && other.line > end.line
    };
    last.is_some_and(|part| part > end.part)
        || (end.room.is_some() && trial.lines.iter().any(below))
}

impl<'d, S: PageSink> Pager<'d, '_, '_, S> {
    /// The bottom of what the body text of the current area may take: the area's bottom,
    /// less the room its footnotes take, the space after the last included, and that of the
    /// continuation notice of the endnotes in it, and no lower than its text where a
    /// footnote in it goes on to the next area.
    pub(super) fn text_bottom(&self) -> Result<f64> {
        let notes = self.area_notes();
        let notice = self.notice_room();
        let bottom = self.body_bottom()? - notes.map_or(0.0, AreaNotes::room) - notice;
        Ok(if notes.is_some_and(AreaNotes::closed) {
            bottom.min(self.cursor)
        } else {
            bottom
        })
    }

    /// The top of the room the footnotes of the current area take at its bottom, the space
    /// after the last included, as far as nothing below its text takes it yet.
    pub(super) fn notes_top(&self) -> Result<f64> {
        let room = self.area_notes().map_or(0.0, AreaNotes::room);
        Ok(self.body()?.bottom.0 - room)
    }

    /// The bottom of the room that the footnotes of what is being placed may take on the
    /// current area: its body's, above the continuation notice of its endnotes where a note
    /// among them is what is placed.
    fn notes_bottom(&self) -> Result<f64> {
        Ok(self.body()?.bottom.0 - self.notice_room())
    }

    /// Whether the current area holds notes that go on from the area before, which take
    /// its room before its text.
    pub(super) fn holds_continued_notes(&self) -> bool {
        self.area_notes().is_some_and(AreaNotes::continues)
    }

    /// The footnotes that line `line` of `layout`, the layout of `paragraph`, references
    /// and no page holds yet, in order.
    fn line_footnotes(
        &self,
        paragraph: &Paragraph,
        layout: &ParagraphLayout,
        line: usize,
    ) -> Vec<NoteId> {
        let mut notes = Vec::new();
        let mut seen = HashSet::new();
        let Some(line) = layout.lines.get(line) else {
            return notes;
        };
        for piece in &line.pieces {
            let PieceKind::Object { item, height: None } = piece.kind else {
                continue;
            };
            let Some(Item::NoteReference(path, _)) = layout.itemized.items.get(item) else {
                continue;
            };
            let Some(Inline::NoteReference { note, .. }) = inline_at(paragraph.inlines(), path)
            else {
                continue;
            };
            let footnote = self
                .document
                .note(*note)
                .is_some_and(|ir| ir.kind() == NoteKind::Footnote);
            if footnote && !self.placed.contains(note) && seen.insert(*note) {
                notes.push(*note);
            }
        }
        notes
    }

    /// `notes`, referenced in section `section`, waiting whole for a page.
    fn waiting(&mut self, notes: Vec<NoteId>, section: usize) -> Result<Vec<Waiting<'d>>> {
        notes
            .into_iter()
            .map(|note| {
                Ok(Waiting {
                    note,
                    layout: self.note_layout(note, section)?,
                    from: At::default(),
                    continued: false,
                })
            })
            .collect()
    }

    /// How many of the lines of `layout`, the layout of paragraph `paragraph` of section
    /// `section`, above a paragraph with `below` or none, from `first` on fit on the current
    /// page, one nothing else is on where `bare`, from `top` with the footnotes they
    /// reference, and whether the last of those ends in a page or column break. The lines
    /// go on the page in blocks that end where a page may end in the paragraph, each with
    /// its notes under its last line (see the module's rules); a page that cuts a note, or
    /// sends one on, takes no line after that block. Where not even the first block fits on a
    /// `bare` page, which nothing moves further, the lines are not kept together, and then
    /// each is a block of its own.
    pub(super) fn fitting_with_notes(
        &mut self,
        (section, paragraph, below): (usize, &Paragraph, Option<&ParagraphProps>),
        layout: &ParagraphLayout,
        (first, bare): (usize, bool),
        top: f64,
    ) -> Result<(usize, bool)> {
        let props = paragraph.props();
        let after = paragraph::own_space_after(self.document, props, below).0;
        let whole = first == 0 && props.keep_lines();
        let widow_control = props.widow_control();
        let mut fit = (0, false);
        for keeps in [
            (whole, widow_control),
            (false, widow_control),
            (false, false),
        ] {
            let lines = (paragraph, layout, first);
            fit = self.fitting_blocks(section, lines, (top, after), bare, keeps)?;
            if fit.0 > 0 || !bare {
                break;
            }
        }
        Ok(fit)
    }

    /// How many of the lines of a paragraph of section `section`, given with its layout and
    /// the first of them, fit on the current page, one nothing else is on where `bare`, from
    /// `top` with their footnotes, in blocks that end where `keeps`, whether the paragraph is
    /// kept whole and its widow control, lets a page end ([`block_ends`]) or with a page or
    /// column break, and whether the last ends in one; `after` is the space below the
    /// paragraph.
    fn fitting_blocks(
        &mut self,
        section: usize,
        (paragraph, layout, first): (&Paragraph, &ParagraphLayout, usize),
        (top, after): (f64, f64),
        bare: bool,
        keeps: (bool, bool),
    ) -> Result<(usize, bool)> {
        // Endnotes may go lower than the body without footnotes under them (`bottom_of`).
        let lowest = self.body_bottom()? - self.notice_room();
        let bottom = self.notes_bottom()?;
        let beside = self.cut_tables_end();
        let Some(held) = self.area_notes() else {
            return Ok((0, false));
        };
        if held.closed() {
            return Ok((0, false));
        }
        let older = self.document.settings().compat_mode() < CompatMode::Word2013;
        let mut tail = held.tail();
        let mut taken: HashSet<NoteId> = HashSet::new();
        // The notes of the block's lines so far, and the lines of the blocks before it.
        let mut notes = Vec::new();
        let mut fit = 0;
        let mut y = top;
        for (index, line) in layout.lines.iter().enumerate().skip(first) {
            // The room multiple line spacing adds below the text may reach past the
            // bottom of the body (`Line::below_text`). Over the notes of the page it
            // reaches only before Word 2013, the notes staying where they are
            // (`paint_footnotes`): Word's renders of `E-line-multiple-foot-11`, `-12` and
            // `-14` keep a line whose text ends 1 pt above the notes, spaced 3 lines (case
            // 05) and 1.15 lines (case 07), and Word 2013 and later move it to the next
            // page (`E-line-multiple-foot`, mode 15), as its whole height does not fit
            // above them (#717). The notes of the block itself go below all of it, as
            // `E-line-multiple-foot-beneath-14` shows (cases 05 and 07, #753). The notes'
            // room ends with the space after the last (`E-footnote-space-after`, #726).
            let end = tail.as_ref().map_or(lowest, |tail| bottom - tail.end());
            let reach = if older || tail.is_none() {
                line.below_text.0
            } else {
                0.0
            };
            if y + line.advance() - reach > end + EPSILON {
                break;
            }
            y += line.advance();
            notes.extend(
                self.line_footnotes(paragraph, layout, index)
                    .into_iter()
                    .filter(|note| taken.insert(*note)),
            );
            let breaks = ends_page(line);
            let last = index + 1;
            if !breaks && !block_ends(last, layout.lines.len(), keeps) {
                continue;
            }
            if !notes.is_empty() {
                let below = if last == layout.lines.len() {
                    after
                } else {
                    0.0
                };
                let waiting = self.waiting(std::mem::take(&mut notes), section)?;
                let rules = Rules {
                    defer: false,
                    force: false,
                };
                let room = bottom - (y + below).max(beside);
                match self.plan(tail.clone(), waiting, room, section, rules)? {
                    Some(plan) if plan.notes.iter().all(PageNote::ends) => tail = plan.tail,
                    Some(_) => return Ok((last - first, breaks)),
                    // The lines stay without the notes that cannot start.
                    None if older && first == 0 && fit == 0 && (bare || tail.is_some()) => {
                        return Ok((last - first, breaks));
                    }
                    None => break,
                }
            }
            fit = last - first;
            if breaks {
                return Ok((fit, true));
            }
        }
        Ok((fit, false))
    }

    /// The space between `above`, the last part of what is above, none where that ends
    /// within a paragraph or nothing is, and `below`, the first part of what is below, none
    /// where that goes on within a paragraph.
    fn gap(&self, above: Option<&Flowed<'_>>, below: Option<&Flowed<'_>>) -> f64 {
        match (above, below) {
            (Some(above), Some(below)) => stack_space(self.document, Some(above), below),
            (Some(above), None) => trailing_space(self.document, above),
            (None, _) => 0.0,
        }
    }

    /// The space above `note`, laid out as `layout`, where it starts as the first note of a
    /// page: that between it and the note referenced before it in the document, less the
    /// space after that note, even where that one is on an earlier page (#727: the pages
    /// built after `business/form-ec-state-aid-notification-de` and `-el` in the Word
    /// sweep's family 5).
    fn first_note_space(&self, note: NoteId, layout: &NoteLayout<'d>) -> f64 {
        let Some(first) = layout.first().and_then(Flowed::paragraph) else {
            return 0.0;
        };
        let above = self
            .note_before(note)
            .and_then(|before| self.document.note(before))
            .and_then(|before| match before.blocks().last() {
                Some(Block::Paragraph(paragraph)) => Some(paragraph.props()),
                _ => None,
            });
        let props = first.props();
        let gap = match above {
            Some(above) => paragraph::space_between(self.document, above, props).0,
            None => paragraph::space_before(self.document, props).0,
        };
        space_laid_above(self.document, above, props, gap)
    }

    /// The footnote referenced before `note` in the document, on a page held or handed on
    /// to the sink.
    fn note_before(&self, note: NoteId) -> Option<NoteId> {
        let held = self.footnotes.iter().flatten().rev().flat_map(|area| {
            let referenced = area.notes.iter().rev().filter(|placed| !placed.continued);
            referenced.map(|placed| placed.note)
        });
        let handed = self.noted.iter().rev().flat_map(|page| page.iter().rev());
        let mut before = held.chain(handed.copied());
        // A note its page sent on is among them.
        if self.placed.contains(&note) {
            before.find(|placed| *placed == note);
        }
        before.next()
    }

    /// Where `waiting` go on the current page, the notes of section `section`, under
    /// `tail`, the last note drawn there, and within `room` from the top of the notes'
    /// room: each whole that fits, else cut, the notes after the one cut wholly on the
    /// next page, as are those that cannot start where `rules` let them; `None` where one
    /// cannot start and they do not.
    fn plan(
        &mut self,
        mut tail: Option<Tail<'d>>,
        waiting: Vec<Waiting<'d>>,
        room: f64,
        section: usize,
        rules: Rules,
    ) -> Result<Option<Plan<'d>>> {
        let mut plan = Plan {
            notes: Vec::with_capacity(waiting.len()),
            separator: None,
            notice: None,
            tail: None,
        };
        // Whether a note goes on to the next page: those after it go there wholly.
        let mut closed = false;
        for Waiting {
            note,
            layout,
            from,
            continued,
        } in waiting
        {
            let base = tail.as_ref().map_or(0.0, |tail| tail.bottom);
            if closed {
                plan.notes.push(PageNote {
                    note,
                    layout,
                    from,
                    to: from,
                    joined: false,
                    continued,
                    top: base,
                    bottom: base,
                    after: 0.0,
                });
                continue;
            }
            let (top, joined, separator) = match &tail {
                Some(tail) => {
                    let (above, below) = (tail.layout.ending(tail.to), layout.starting(from));
                    let joined = joins(above, below);
                    let further = if joined {
                        tail.layout.further(tail.to)
                    } else {
                        0.0
                    };
                    (tail.bottom + further + self.gap(above, below), joined, None)
                }
                None => {
                    let special = if continued {
                        Special::ContinuationSeparator
                    } else {
                        Special::Separator
                    };
                    let separator = self.special_layout((NoteKind::Footnote, special), section)?;
                    let gap = if from == At::default() {
                        let after = separator
                            .last()
                            .map_or(0.0, |last| trailing_space(self.document, last));
                        self.first_note_space(note, &layout).max(after)
                    } else {
                        self.gap(separator.last(), layout.starting(from))
                    };
                    let joined = joins(separator.last(), layout.starting(from));
                    let further = if joined {
                        separator.further(separator.end())
                    } else {
                        0.0
                    };
                    (separator.height + further + gap, joined, Some(separator))
                }
            };
            let end = layout.end();
            let mut to = end;
            // The space after the note's last part ends the notes' room where it ends there,
            // as the space after the notice does under a part cut (#726).
            let trailing = layout
                .last()
                .map_or(0.0, |last| trailing_space(self.document, last));
            if top + layout.between(from, end, joined) + trailing > room + EPSILON {
                let notice = self
                    .special_layout((NoteKind::Footnote, Special::ContinuationNotice), section)?;
                let before = notice
                    .first()
                    .map_or(0.0, |first| stack_space(self.document, None, first));
                let after = notice
                    .last()
                    .map_or(0.0, |last| trailing_space(self.document, last));
                let notice_room = notice
                    .first()
                    .map_or(0.0, |_| before + notice.height + after);
                let left = room - top - notice_room;
                to = layout.cut((from, joined), left, true, trailing);
                if to == from && rules.force && tail.is_none() {
                    to = layout.cut((from, joined), left, false, trailing);
                    if to == from {
                        to = layout.step(from);
                    }
                    if top + layout.between(from, to, joined) > room + EPSILON {
                        self.report_note_past_bottom(note);
                    }
                }
                if to == from && !rules.defer {
                    return Ok(None);
                }
                let bottom = top + layout.between(from, to, joined);
                if from < to && to < end && notice.first().is_some() {
                    if bottom + notice_room > room + EPSILON {
                        self.report_notice_left_out(note);
                    } else {
                        plan.notice = Some((notice, bottom + before, after));
                    }
                }
            }
            closed = to < end;
            if to <= from && from < end {
                plan.notes.push(PageNote {
                    note,
                    layout,
                    from,
                    to: from,
                    joined: false,
                    continued,
                    top: base,
                    bottom: base,
                    after: 0.0,
                });
                continue;
            }
            let bottom = top + layout.between(from, to, joined);
            let after = if to == end { trailing } else { 0.0 };
            plan.separator = plan.separator.or(separator);
            tail = Some(Tail {
                layout: Rc::clone(&layout),
                to,
                bottom,
                after,
            });
            plan.notes.push(PageNote {
                note,
                layout,
                from,
                to,
                joined,
                continued,
                top,
                bottom,
                after,
            });
        }
        plan.tail = tail;
        Ok(Some(plan))
    }

    /// Puts `plan` on the current page; what of its notes goes on waits for the next.
    fn apply(&mut self, plan: Plan<'d>) {
        let Some(area) = self.footnotes.last_mut().and_then(|areas| areas.last_mut()) else {
            return;
        };
        if plan.separator.is_some() {
            area.separator = plan.separator;
        }
        if plan.notice.is_some() {
            area.notice = plan.notice;
        }
        for placed in plan.notes {
            if !placed.continued {
                self.placed.insert(placed.note);
            }
            if !placed.ends() {
                self.pending.push(Waiting {
                    note: placed.note,
                    layout: Rc::clone(&placed.layout),
                    from: placed.to,
                    continued: true,
                });
            }
            area.notes.push(placed);
        }
    }

    /// Puts on the current page the footnotes that `lines` of `layout`, the layout of
    /// paragraph `paragraph` of section `section`, reference and no page holds yet, under
    /// the lines, which end at `end`, and under the paragraph's space after, above a
    /// paragraph with `below` or none, where the last block of the paragraph is among them and
    /// references a note: whole where they fit, else cut or wholly on the next page.
    pub(super) fn add_footnotes(
        &mut self,
        (section, paragraph, below): (usize, &Paragraph, Option<&ParagraphProps>),
        layout: &ParagraphLayout,
        lines: std::ops::Range<usize>,
        end: f64,
    ) -> Result<()> {
        let props = paragraph.props();
        let count = layout.lines.len();
        let keeps = (
            lines.start == 0 && props.keep_lines(),
            props.widow_control(),
        );
        // No page or column break ends a block above the last line: the lines put together
        // go no further than the first (`fitting_blocks`).
        let last_block = (lines.start + 1..count)
            .rev()
            .find(|&line| block_ends(line, count, keeps))
            .unwrap_or(lines.start);
        let noted = lines.end == count
            && (last_block..count)
                .any(|line| !self.line_footnotes(paragraph, layout, line).is_empty());
        let after = if noted {
            paragraph::own_space_after(self.document, props, below).0
        } else {
            0.0
        };
        let mut seen = HashSet::new();
        let mut notes = Vec::new();
        for line in lines {
            for note in self.line_footnotes(paragraph, layout, line) {
                if seen.insert(note) {
                    notes.push(note);
                }
            }
        }
        self.put_footnotes(notes, section, end + after)
    }

    /// The footnotes that `lines` reference and no page holds yet, in order, each with the
    /// first of `lines` that references it.
    fn lines_footnotes<'l>(&self, lines: &[TrialLine<'l, 'd>]) -> Vec<(NoteId, usize)> {
        let mut seen = HashSet::new();
        let mut notes = Vec::new();
        for (index, line) in lines.iter().enumerate() {
            for note in self.line_footnotes(line.paragraph, line.layout, line.line) {
                if seen.insert(note) {
                    notes.push((note, index));
                }
            }
        }
        notes
    }

    /// The room in `room` below `top` that the piece of `laid`, a band of `prepared`, a
    /// table of section `section`, may take with `flags` ([`Prepared::piece`]) beside the
    /// footnotes its cells' lines reference, and those notes.
    ///
    /// The piece takes the lines that fit above their notes, as a paragraph does (the
    /// module's rules): the row is cut where the notes of the lines it takes start on the
    /// page. A note is cut only where it does not fit whole under the block of its line,
    /// after the notes of the lines of its cell down to the block's end, as in the body, and
    /// of those that a piece ending right under that block on a page of its own takes in the
    /// other cells: those that need no more room, their cells' margins and the borders below
    /// included, down to where a page may end in their paragraphs, or, where no cell can end
    /// there, as many lines of each cell as fit, at least one, whatever widow control says.
    /// The piece then takes nothing of that note's cell after the block, nor a line below it
    /// that references a note after it, which goes wholly to the next page; the lines of the
    /// block, and those of other cells beside it, keep the notes they reference after it,
    /// which go wholly to the next page. A band no page cuts under a line (of several rows, a
    /// row of exact height or a row Word could not hold, `Prepared::cuts`) goes whole, its
    /// notes cut where they do not fit under it, and takes nothing of the cut note's cell
    /// after its paragraph.
    ///
    /// Where that leaves out a block whose note cannot start even right under it, the row is
    /// cut above it. Before Word 2013, on a page that holds a note already, the first block of
    /// a paragraph stays, and so do the lines after it as far as they fit above the notes
    /// before, but nothing of its cell after it, and their notes go wholly to the next page.
    ///
    /// Word's render of `E-footnote-table.docx` (mode 15) shows a row cut three lines higher
    /// for a note of its third line, and the Word sweep's family 5 a row of one paragraph
    /// that goes to the next page with its note in modes 14 and 15 (#727). Hypotheses until a
    /// Word render: that a paragraph in a cell goes by blocks as one in the body where its
    /// note is cut, or stays without it; that with notes in more cells of a row the cut comes
    /// as high as their notes need in every cell; that a note cut keeps nothing of the other
    /// cells from the page but a line below its block that references a later note; and that a
    /// row's least height is filled only as far as the room its notes leave. On a page that
    /// holds nothing else, where not even the least piece leaves its notes room to start, the
    /// least piece goes on and its notes wholly to the next page. The room found is the least
    /// that puts the piece found, so that a piece filled to a least height takes exactly the
    /// room its notes leave.
    pub(super) fn table_room(
        &mut self,
        (prepared, laid): (&Prepared<'d, '_>, &tables::LaidBand<'d>),
        (top, room): (f64, f64),
        flags: (bool, bool),
        section: usize,
    ) -> Result<(f64, Vec<NoteId>)> {
        let fits = |pager: &mut Self, room: f64| {
            pager.table_fits((prepared, laid), (top, room), flags, section)
        };
        if let Some(fit) = fits(self, room)? {
            return Ok((room, fit.notes));
        }
        // A page that holds nothing else takes a piece in any room: in less than the least
        // piece takes, the first unit of every cell, also a nested row taller than the rest of
        // the page. So the search starts at the least piece where that fits, and at no room
        // where not even that does, which puts one line of a cell and not all that fit.
        let least = Some(prepared.least(laid))
            .filter(|&least| flags.0 && least <= room)
            .unwrap_or(0.0);
        let Some(mut best) = fits(self, least)? else {
            let notes = prepared
                .trial(laid, Some(least), flags)
                .map(|trial| self.note_ids(&trial.lines))
                .unwrap_or_default();
            return Ok((least, notes));
        };
        // The most room whose piece's notes start on the page: fewer lines leave their
        // notes more room, so a search halving the room finds it.
        let (mut low, mut high) = (least, room);
        for _ in 0..ROOM_STEPS {
            let middle = (low + high) / 2.0;
            match fits(self, middle)? {
                Some(found) => {
                    low = middle;
                    best = found;
                }
                None => high = middle,
            }
        }
        // The room the notes found leave the piece, exactly, where it puts the same: a
        // row filled to its least height then takes all of it, not what the search's last
        // step lands on, a little over or under it.
        let exact = self.notes_bottom()? - top - best.end;
        if (exact - low).abs() <= SNAP && exact <= room {
            if let Some(found) = fits(self, exact)? {
                if found.notes == best.notes {
                    best = found;
                    low = exact;
                }
            }
        }
        let modern = self.document.settings().compat_mode() >= CompatMode::Word2013;
        let held = self.area_notes().and_then(AreaNotes::tail).is_some();
        if modern || !held || best.cut {
            return Ok((best.room.unwrap_or(low), best.notes));
        }
        // Before Word 2013, on a page that holds a note already, the lines after go on as
        // far as they fit above those notes, their notes, which cannot start, going wholly
        // to the next page; but nothing of the cell of the first such line after its
        // paragraph, as a page takes no later paragraph after a note it sends wholly on.
        let deferred = |pager: &Self, room: f64| {
            let trial = prepared.trial(laid, Some(room), flags)?;
            let referenced = pager.lines_footnotes(&trial.lines);
            let index = referenced
                .iter()
                .position(|(note, _)| !best.notes.contains(note))?;
            let line = referenced
                .get(index)
                .and_then(|&(_, first)| trial.lines.get(first))?;
            let end = block_end(&trial.lines, line);
            let earlier: Vec<NoteId> = referenced
                .iter()
                .take(index + 1)
                .map(|&(note, _)| note)
                .collect();
            let first = in_first_block(&trial.lines, line);
            Some((end, first, takes_after(&trial, &end), earlier))
        };
        let kept =
            |pager: &Self, room: f64| deferred(pager, room).is_none_or(|(.., after, _)| !after);
        // Only the first block of a paragraph stays, and only where its note cannot start
        // even right under it.
        let bottom = self.notes_bottom()? - top;
        if let Some((end, first, _, earlier)) = deferred(self, room) {
            let starts = match end.room {
                Some(under) => self.notes_plan(earlier, bottom - under, section)?.is_some(),
                None => false,
            };
            if !first || starts {
                return Ok((best.room.unwrap_or(low), best.notes));
            }
        }
        let mut above = (room - (best.end - self.notes_end())).max(low);
        if !kept(self, above) {
            let mut high = above;
            above = low;
            for _ in 0..ROOM_STEPS {
                let middle = (above + high) / 2.0;
                if kept(self, middle) {
                    above = middle;
                } else {
                    high = middle;
                }
            }
        }
        Ok(prepared
            .trial(laid, Some(above), flags)
            .map_or((above, Vec::new()), |trial| {
                (trial.least_room(above), self.note_ids(&trial.lines))
            }))
    }

    /// How `notes`, footnotes of section `section` that no page holds yet, go on the page
    /// under the page's notes in the room `left` above the bottom of the body; `None`
    /// where one of them cannot start there.
    fn notes_plan(
        &mut self,
        notes: Vec<NoteId>,
        left: f64,
        section: usize,
    ) -> Result<Option<Plan<'d>>> {
        let waiting = self.waiting(notes, section)?;
        let tail = self.area_notes().and_then(AreaNotes::tail);
        let rules = Rules {
            defer: false,
            force: false,
        };
        self.plan(tail, waiting, left, section, rules)
    }

    /// The footnotes `lines` reference and no page holds yet, in order.
    fn note_ids(&self, lines: &[TrialLine<'_, 'd>]) -> Vec<NoteId> {
        self.lines_footnotes(lines)
            .into_iter()
            .map(|(note, _)| note)
            .collect()
    }

    /// The end of the room of the notes the current page holds, the space after the last
    /// included, from the top of that room.
    fn notes_end(&self) -> f64 {
        self.area_notes()
            .and_then(AreaNotes::tail)
            .map_or(0.0, |tail| tail.end())
    }

    /// How the piece of `laid` that `room` below `top` takes goes on the current page with
    /// its footnotes: `None` where one of them cannot start under the page's notes, where
    /// it cuts a note that fits whole under the line that references it, or where it
    /// takes a line or a nested table that a note it cuts keeps off the page
    /// ([`table_room`](Self::table_room)).
    fn table_fits(
        &mut self,
        (prepared, laid): (&Prepared<'d, '_>, &tables::LaidBand<'d>),
        (top, room): (f64, f64),
        flags: (bool, bool),
        section: usize,
    ) -> Result<Option<TableFit>> {
        let end = self.notes_end();
        let Some(trial) = prepared.trial(laid, Some(room), flags) else {
            return Ok(Some(TableFit {
                notes: Vec::new(),
                end,
                room: None,
                cut: false,
            }));
        };
        let referenced = self.lines_footnotes(&trial.lines);
        let notes: Vec<NoteId> = referenced.iter().map(|(note, _)| *note).collect();
        if notes.is_empty() {
            return Ok(Some(TableFit {
                notes,
                end,
                room: Some(trial.least_room(room)),
                cut: false,
            }));
        }
        let bottom = self.notes_bottom()? - top;
        let under = trial.room().max(self.cut_tables_end() - top);
        let Some(plan) = self.notes_plan(notes.clone(), bottom - under, section)? else {
            return Ok(None);
        };
        // The first note that does not end on the page is cut, and those after it go
        // wholly to the next page: the piece takes nothing of the cut note's cell after
        // the block of its line, nor a line below that block that references a note after
        // it, while the lines of other cells beside it keep their notes, as those of the
        // block do.
        if let Some(cut) = plan.notes.iter().position(|placed| !placed.ends()) {
            let Some(&(_, at)) = referenced.get(cut) else {
                return Ok(None);
            };
            let Some(line) = trial.lines.get(at) else {
                return Ok(None);
            };
            let end = block_end(&trial.lines, line);
            let later_note = referenced.iter().skip(cut + 1).any(|&(_, first)| {
                trial
                    .lines
                    .get(first)
                    .is_some_and(|other| other.top >= end.bottom - EPSILON)
            });
            if later_note || takes_after(&trial, &end) {
                return Ok(None);
            }
            // A note is cut only by the block of its line, where it does not fit whole
            // under it, as in the body: where it would end whole in the room under that
            // block, the piece takes no more, wherever a page may end in the other cells and
            // whatever height the row has.
            if let Some(under) = end.room {
                // The notes up to the cut one that a piece ending right under that block
                // takes: in the cut note's cell, those of every line down to its end, as
                // the body weighs the lines of a block; in the other cells, those of the
                // lines that the piece of that room on a page of its own takes: a cell's
                // lines down to where a page may end in its paragraphs (widow control, lines
                // kept together), or, where no cell can end there, as many lines of each
                // cell as fit, at least one, whatever widow control says, as a page that
                // holds nothing else puts them.
                let beside: HashSet<NoteId> = prepared
                    .trial(laid, Some(under), (true, true))
                    .map(|piece| {
                        let lines: Vec<TrialLine<'_, 'd>> = piece
                            .lines
                            .iter()
                            .filter(|other| other.cell != end.cell)
                            .copied()
                            .collect();
                        self.note_ids(&lines).into_iter().collect()
                    })
                    .unwrap_or_default();
                let earlier = referenced
                    .iter()
                    .take(cut + 1)
                    .filter(|&&(note, first)| {
                        trial.lines.get(first).is_some_and(|other| {
                            other.cell == end.cell && other.bottom <= end.bottom + EPSILON
                        }) || beside.contains(&note)
                    })
                    .map(|&(note, _)| note);
                if let Some(plan) = self.notes_plan(earlier.collect(), bottom - under, section)? {
                    if plan.notes.last().is_some_and(|placed| placed.ends()) {
                        return Ok(None);
                    }
                }
            }
        }
        let cut = plan.notes.iter().any(|placed| !placed.ends());
        Ok(Some(TableFit {
            notes,
            end: plan.tail.map_or(end, |tail| tail.end()),
            room: Some(trial.least_room(room)),
            cut,
        }))
    }

    /// Puts on the current page `notes`, footnotes of section `section` that no page
    /// holds yet, referenced by what ends at `end`: whole where they fit below it and the
    /// last rows of a cut table it is beside, else cut or wholly on the next page.
    pub(super) fn put_footnotes(
        &mut self,
        notes: Vec<NoteId>,
        section: usize,
        end: f64,
    ) -> Result<()> {
        if notes.is_empty() {
            return Ok(());
        }
        let waiting = self.waiting(notes, section)?;
        let room = self.notes_bottom()? - end.max(self.cut_tables_end());
        let tail = self.area_notes().and_then(AreaNotes::tail);
        let rules = Rules {
            defer: true,
            force: false,
        };
        if let Some(plan) = self.plan(tail, waiting, room, section, rules)? {
            self.apply(plan);
        }
        Ok(())
    }

    /// Puts at the top of the notes of the current page, a page of section `section`,
    /// what of the notes of the page before goes on: as much as its body holds, and at
    /// least a line or a table.
    pub(super) fn continue_footnotes(&mut self, section: usize) -> Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let mut waiting = std::mem::take(&mut self.pending);
        let body = self.body()?;
        let number = self.field_values(section).page;
        // What goes on to an area of another width is laid out again at its width.
        for rest in &mut waiting {
            let laid = if rest.layout.width == body.width.0 {
                None
            } else {
                self.note_layout_going_on(rest, section)?
            };
            if let Some(laid) = laid {
                let (from, exact) = rest.layout.place_in(rest.from, &laid);
                if !exact {
                    self.report_note_width(rest.note);
                }
                rest.layout = laid;
                rest.from = from;
            }
            if rest.layout.shows_other_page(rest.from, number) {
                self.fonts.report_once(
                    ReportKind::FeatureUnsupported,
                    &note_location(rest.note),
                    "a page number in a footnote that goes on to another page shows the number \
                     of one page only"
                        .to_owned(),
                );
            }
        }
        let rules = Rules {
            defer: true,
            force: true,
        };
        let room = body.bottom.0 - body.top.0;
        if let Some(plan) = self.plan(None, waiting, room, section, rules)? {
            self.apply(plan);
        }
        Ok(())
    }

    /// Takes again, after going back to a checkpoint, what of the notes of the current
    /// area goes on to the next.
    pub(super) fn reset_continued_footnotes(&mut self) {
        self.pending = self
            .area_notes()
            .map(AreaNotes::going_on)
            .unwrap_or_default();
    }

    /// The footnote of `rest`, a note of section `section` that goes on to the current area,
    /// laid out at its width: in columns, the layout of it at that width from any page, so
    /// that a long note is laid out once for each width of its section's columns, however
    /// many of them it goes over; a `PAGE` field in it shows the number of the page that was
    /// for. `None` where it would be laid out again past what the footnotes may be, so that a
    /// long one over columns of many widths takes time and memory in proportion to its size:
    /// the rest of it keeps its lines, which is reported.
    fn note_layout_going_on(
        &mut self,
        rest: &Waiting<'d>,
        section: usize,
    ) -> Result<Option<Rc<NoteLayout<'d>>>> {
        let page = match self.column_edges() {
            Some(_) => None,
            None => Some(self.field_values(section).page),
        };
        if let Some(laid) = self.laid_note(rest.note, page)? {
            return Ok(Some(laid));
        }
        if rest.layout.cost > self.note_budget {
            self.fonts.report_once(
                ReportKind::Overflow,
                &note_location(rest.note),
                format!(
                    "footnotes that go on to columns or pages of another width are laid out \
                     again for them up to {MAX_COLUMN_LAID} characters and pieces and \
                     {NOTE_LAID_SHARE} times the text of the footnotes: the lines after stay \
                     as wide as before"
                ),
            );
            return Ok(None);
        }
        self.note_budget -= rest.layout.cost;
        self.note_layout(rest.note, section).map(Some)
    }

    /// The layout of footnote `note` at the width of the current area, if there is one: for
    /// the page numbered `page`, or for any, where it has a `PAGE` field.
    fn laid_note(&self, note: NoteId, page: Option<u32>) -> Result<Option<Rc<NoteLayout<'d>>>> {
        let width = self.body()?.width.0;
        let layouts = self.note_layouts.get(&note);
        Ok(layouts
            .into_iter()
            .flatten()
            .find(|laid| {
                laid.width == width
                    && laid
                        .number
                        .zip(page)
                        .is_none_or(|((laid_for, _), page)| laid_for == page)
            })
            .map(Rc::clone))
    }

    /// The content of footnote `note`, referenced in section `section`, laid out at the
    /// width of the current page's body, with its number: the layout of it laid out
    /// before at that width, unless it has a `PAGE` field, which is laid out again for each
    /// page.
    fn note_layout(&mut self, note: NoteId, section: usize) -> Result<Rc<NoteLayout<'d>>> {
        let page = self.field_values(section).page;
        if let Some(laid) = self.laid_note(note, Some(page))? {
            return Ok(laid);
        }
        let blocks: &'d [Block] = self.document.note(note).map_or(&[], |ir| ir.blocks());
        let mut location = Location::default();
        location.push(Step::Field("notes"));
        location.push(Step::Index(note.index()));
        location.push(Step::Field("blocks"));
        let mut laid = self.lay_out_note(blocks, location, section, (Some(note), false))?;
        laid.cost = layout_cost(self.document, blocks);
        laid.number = laid.last_number().map(|last| (page, last));
        let laid = Rc::new(laid);
        let held = self.note_layouts.entry(note).or_default();
        held.push(Rc::clone(&laid));
        #[cfg(test)]
        {
            self.note_layouts_held = self.note_layouts_held.max(held.len());
        }
        Ok(laid)
    }

    /// Special note `special` of the notes of `kind` laid out at the width of the current
    /// page's body, as the notes of section `section` show it: nothing where it is left out
    /// for what it costs.
    pub(super) fn special_layout(
        &mut self,
        (kind, special): (NoteKind, Special),
        section: usize,
    ) -> Result<Rc<NoteLayout<'d>>> {
        let width = self.body()?.width.0;
        let key = (width.to_bits(), kind, special);
        let known = self.specials.laid.get(&key);
        let cost = self.specials.cost((kind, special));
        // One laid out at this width already costs only what drawing it does.
        let next = match known {
            Some(_) => cost.drawn,
            None => cost.laid.max(cost.drawn),
        };
        if next > self.specials.budget {
            report_separators_left_out(self.fonts, kind);
            return Ok(Rc::new(NoteLayout {
                parts: Vec::new(),
                lines_down: Vec::new(),
                height: 0.0,
                width,
                cost: 0,
                number: None,
                special: None,
            }));
        }
        if let Some(laid) = known {
            return Ok(Rc::clone(laid));
        }
        let (blocks, field) = special.content(self.document, kind);
        let mut location = Location::default();
        location.push(Step::Field(match kind {
            NoteKind::Footnote => "footnote_separators",
            NoteKind::Endnote => "endnote_separators",
        }));
        location.push(Step::Field(field));
        let laid = Rc::new(NoteLayout {
            special: Some((kind, special)),
            ..self.lay_out_note(blocks, location, section, (None, kind == NoteKind::Endnote))?
        });
        // What the layout holds, list labels included, and what keeping it takes may be more
        // than the content costs: they are charged, for this width and from now on.
        let parts = laid.parts.iter().map(|(_, part, _)| part);
        let held = parts.clone().map(FramePart::held);
        let kept = parts.map(FramePart::kept);
        let shown = Cost {
            laid: kept.fold(0, usize::saturating_add).max(cost.laid),
            drawn: held.fold(0, usize::saturating_add).max(cost.drawn),
        };
        self.specials.costs.insert((kind, special), shown);
        // Where what is left does not cover it, its content alone is, so that no other
        // separator goes with it, and it is not laid out again.
        let budget = self.specials.budget;
        self.specials.budget = budget
            .checked_sub(shown.laid)
            .unwrap_or_else(|| budget.saturating_sub(cost.laid));
        self.specials.laid.insert(key, Rc::clone(&laid));
        Ok(laid)
    }

    /// `blocks` of a note laid out one under the other with the space between them, at
    /// the width of the current page's body, with the field values of section `section`
    /// on it, the number of `note`, and whether they are a separator or the continuation
    /// notice of endnotes. Their lists count from their start, as those of a
    /// header do: a hypothesis until a Word render.
    fn lay_out_note(
        &mut self,
        blocks: &'d [Block],
        mut location: Location,
        section: usize,
        (note, of_endnotes): (Option<NoteId>, bool),
    ) -> Result<NoteLayout<'d>> {
        let width = self.body()?.width;
        let mut flowed = Vec::new();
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
        let values = FieldValues {
            note,
            of_endnotes,
            ..self.field_values(section)
        };
        let mut parts: Vec<(Flowed<'d>, FramePart, f64)> = Vec::new();
        let mut lines_down = Vec::new();
        let mut height = 0.0;
        let mut flowed = flowed.into_iter().peekable();
        while let Some(mut part) = flowed.next() {
            // Word reads no position of a table in a note (MS-OI29500 §17.4.57(b)).
            part.floats = false;
            let above = parts.last().map(|(above, ..)| above);
            if above.is_some() {
                height += stack_space(self.document, above, &part);
            }
            let (room_above, room_below) = stack_borders(above, &part, flowed.peek()).rooms();
            height += room_above;
            let laid = self.frame_part(&part, &values, width);
            let top = height;
            height += laid.height() + room_below;
            lines_down.push(match &laid {
                FramePart::Paragraph(layout, _) => {
                    let mut down = 0.0;
                    let ends = layout.lines.iter().map(|line| {
                        down += line.advance();
                        down
                    });
                    std::iter::once(0.0).chain(ends).collect()
                }
                FramePart::Table(..) | FramePart::Floating(..) => vec![laid.height()],
            });
            parts.push((part, laid, top));
        }
        Ok(NoteLayout {
            parts,
            lines_down,
            height,
            width: width.0,
            cost: 0,
            number: None,
            special: None,
        })
    }

    /// Adds to `page` what `notes`, the footnotes of its area `area`, draw: at the bottom
    /// of the area, or beneath its text where the area's section places them so, under the
    /// separator; never above its text nor the top of the area, so that a line or table of a
    /// note too tall for the area runs past its bottom, where the pager reported it.
    pub(super) fn paint_footnotes(&mut self, page: &mut Page, area: usize, notes: &AreaNotes<'d>) {
        if notes.last_drawn().is_none() {
            return;
        }
        let Some(&Area { body, section, .. }) = page.areas.get(area) else {
            return;
        };
        // Where the text ends: below the room multiple line spacing adds under the text of
        // each fragment's last line, or above it where that room reaches `over` the notes;
        // the continuation notice of endnotes ends the text of its page.
        let notice = page.notice_bottom.map_or(0.0, |bottom| bottom.0);
        let text_bottom = |over: bool| {
            page.area_fragments(area)
                .iter()
                .map(|fragment| {
                    let reach = if over { fragment.below_text.0 } else { 0.0 };
                    fragment.top.0 + fragment.height.0 - reach
                })
                .fold(body.top.0.max(notice), f64::max)
        };
        if self.columns_of(section) > 1 {
            let mut location = Location::default();
            location.push(Step::Field("sections"));
            location.push(Step::Index(section));
            self.fonts.report_once_at(
                ReportKind::FeatureUnsupported,
                &location,
                "footnotes in columns stand in the column of their reference, where Word sets \
                 those of a page in one block across its foot"
                    .to_owned(),
            );
        }
        let section = self.document.sections().get(section);
        let position = section.map_or(NotePosition::PageBottom, |section| {
            section.footnotes().position()
        });
        // At the bottom of the page, before Word 2013 that room reaches over the notes,
        // which stay where they are: footnote 1 of `E-line-multiple-foot-11`, `-12` and
        // `-14` at 759.9 pt under the line of case 05, whose room reaches 25.9 pt below
        // their top (#717). Word 2013 and later move such a line to the next page
        // (`fitting_with_notes`), as they do one that reaches into the space after the last
        // note (#726); where text reaches into their room all the same, the notes go down
        // under it. Notes taller than what the text leaves of the body start at the text's
        // bottom. Beneath the text the notes go under all of that room in every mode, also
        // past the bottom of the body: in case 05 of `E-line-multiple-foot-beneath-14` the
        // note is 26 pt lower than at the bottom of the page (#753).
        let older = self.document.settings().compat_mode() < CompatMode::Word2013;
        let at_bottom = (body.bottom.0 - notes.room()).max(text_bottom(older));
        let top = match position {
            NotePosition::BeneathText => text_bottom(false),
            _ => at_bottom,
        };
        let texts = notes.notes.iter().filter(|placed| !placed.is_empty());
        let reach = texts.fold(None, |reach: Option<(NoteId, f64, f64)>, placed| {
            let (from, to) = (top + placed.top, top + placed.bottom);
            Some(match reach {
                Some((note, above, below)) => (note, above.min(from), below.max(to)),
                None => (placed.note, from, to),
            })
        });
        if let Some((note, above, below)) = reach {
            self.report_note_over_floats(page, note, &body, (above, below));
            self.report_over_frame_tables(page, (above, below));
        }
        let setup = section.map_or_else(PageSetup::default, |section| *section.page());
        let page_box = page_box(&setup, page.number).in_column(&body);
        let x = body.left;
        let mut items = Vec::new();
        let mut floats = Vec::new();
        // What is drawn, in order: each with its part, its top and bottom from the top of the
        // notes' room, whether its first paragraph is in the box of the last above it, and
        // whether it is placed under what is above it with its own space before only, as the
        // continuation notice is.
        let separator = notes.separator.iter().map(|separator| {
            let span = (At::default(), separator.end());
            (separator, span, (0.0, separator.height), (false, false))
        });
        let placed = notes
            .notes
            .iter()
            .filter(|placed| !placed.is_empty())
            .map(|placed| {
                let span = (placed.from, placed.to);
                let ends = (placed.top, placed.bottom);
                (&placed.layout, span, ends, (placed.joined, false))
            });
        let notice = notes.notice.iter().map(|(notice, y, _)| {
            let span = (At::default(), notice.end());
            (notice, span, (*y, y + notice.height), (false, true))
        });
        // What ends above the part painted next and where, for the space laid out above its
        // first paragraph.
        let mut above: (Option<&Flowed<'d>>, f64) = (None, 0.0);
        // The items of that part.
        let mut drawn_above = 0..0;
        let mut shown = separator.chain(placed).chain(notice).peekable();
        while let Some((layout, (from, to), (y, bottom), (joined, alone))) = shown.next() {
            let goes_on = shown.peek().is_some_and(|(.., (joined, _))| *joined);
            let gap = y - above.1;
            let props = above.0.filter(|_| !alone).and_then(Flowed::paragraph);
            let props = props.map(Paragraph::props);
            let first = layout.starting(from).and_then(Flowed::paragraph);
            let span = Span {
                from,
                to,
                lead: first.map_or(0.0, |first| {
                    space_laid_above(self.document, props, first.props(), gap)
                }),
                above: props.filter(|_| joined).map(|props| (props, gap)),
                goes_on,
            };
            let origin = Point { x, y: Pt(top + y) };
            let further = if goes_on { layout.further(to) } else { 0.0 };
            above = (layout.ending(to), bottom + further);
            // Drawing the pages before may have used up what this page's separator or notice
            // was laid out for: it is left out, and its room stays.
            let painted = self.painted(layout, span, origin, page_box);
            let painted = painted.unwrap_or_default();
            if let Some(gap) = painted.gap {
                gap.lay(&mut items, drawn_above);
            }
            let start = items.len();
            items.extend(painted.items);
            drawn_above = start..items.len();
            floats.extend(painted.floats);
        }
        page.items.extend(items);
        page.floats.extend(floats);
    }

    /// What `note` draws of `span`, the top left corner of that at `origin`;
    /// `None` for a separator or continuation notice that is left out for what it costs.
    pub(super) fn painted(
        &mut self,
        note: &NoteLayout<'d>,
        span: Span<'_>,
        origin: Point,
        page: PageBox,
    ) -> Option<Painted> {
        let laid_out = match note.special {
            Some((kind, special)) => {
                let cost = self.specials.cost((kind, special));
                if cost.drawn > self.specials.budget {
                    report_separators_left_out(self.fonts, kind);
                    return None;
                }
                Some(((kind, special), cost))
            }
            None => None,
        };
        let (mut items, mut floats) = (Vec::new(), Vec::new());
        let gap = self.paint_note(note, span, origin, page, (&mut items, &mut floats));
        if let Some((special, cost)) = laid_out {
            let shown = items
                .iter()
                .chain(floats.iter().flat_map(|float| &float.items))
                .map(drawn)
                .fold(0, usize::saturating_add)
                .max(cost.drawn);
            let cost = Cost {
                drawn: shown,
                ..cost
            };
            self.specials.costs.insert(special, cost);
            let Some(rest) = self.specials.budget.checked_sub(shown) else {
                report_separators_left_out(self.fonts, special.0);
                return None;
            };
            self.specials.budget = rest;
        }
        Some(Painted { items, floats, gap })
    }

    /// Adds to `items` what `note` draws of `span`, the top left corner of that at `origin`,
    /// and to `floats` its floating objects, and returns the fill above its first paragraph
    /// ([`Painted::gap`]).
    fn paint_note(
        &mut self,
        note: &NoteLayout<'d>,
        span: Span<'_>,
        origin: Point,
        page: PageBox,
        (items, floats): (&mut Vec<DisplayItem>, &mut Vec<Float>),
    ) -> Option<Gap> {
        let Span { from, to, .. } = span;
        let mut gap_above = None;
        let start = note.start(from, span.above.is_some());
        for (index, (part, laid, _)) in note.parts.iter().enumerate().skip(from.part) {
            if index > to.part || (index == to.part && to.line == 0) {
                break;
            }
            let first = if index == from.part { from.line } else { 0 };
            let at = Point {
                x: origin.x,
                y: Pt(origin.y.0
                    + note.top(At {
                        part: index,
                        line: first,
                    })
                    - start),
            };
            match (laid, &part.content) {
                (FramePart::Paragraph(layout, _), Content::Paragraph(paragraph, _)) => {
                    let last = if index == to.part {
                        to.line.min(layout.lines.len())
                    } else {
                        layout.lines.len()
                    };
                    tables::report_bar(paragraph, &part.location, self.fonts);
                    let props = paragraph.props();
                    let own = note.borders(index);
                    let between = (first == 0 && index > from.part)
                        .then(|| index.checked_sub(1).and_then(|at| note.parts.get(at)))
                        .flatten();
                    // The space before it laid out above its first line drawn, none within
                    // it, its top border, and the paragraph above whose box it goes on, with
                    // the space between the two.
                    let (space, top_border, above) = match between {
                        _ if first > 0 => (0.0, None, None),
                        Some((above, ..)) => {
                            let gap = stack_space(self.document, Some(above), part);
                            let above = above.paragraph().map(Paragraph::props);
                            let space = space_laid_above(self.document, above, props, gap);
                            let shared = above.filter(|_| own.shares_above);
                            (space, own.top, shared.map(|above| (above, gap)))
                        }
                        None => {
                            let border = note.first_border(from);
                            (
                                span.lead,
                                border.filter(|_| span.above.is_none()),
                                span.above,
                            )
                        }
                    };
                    let below = At {
                        part: index + 1,
                        line: 0,
                    };
                    let goes_on = span.goes_on && to == below;
                    let bottom_border = if last < layout.lines.len() {
                        None
                    } else if goes_on {
                        note.last_border(to, true)
                    } else {
                        own.bottom
                    };
                    let borders = BoxBorders {
                        top: top_border,
                        bottom: bottom_border,
                        shares_above: above.is_some(),
                        shares_below: own.shares_below || goes_on,
                        // Where the note is cut between two paragraphs of its box.
                        ends_page: own.shares_below && to == below,
                    };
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
                        // Hypothesis: in notes, as no reference shows them, bar tabs reach
                        // only through the lines.
                        bar_reach: (0.0, 0.0),
                    };
                    let lines = first..last;
                    let around = (top_border, bottom_border);
                    let before = items.len();
                    let gap = painting.paint_shading(lines.clone(), at, around, above, items);
                    if index == from.part {
                        gap_above = gap;
                    } else if let Some(gap) = gap {
                        gap.lay(items, 0..before);
                    }
                    let joined = above.map_or(0.0, |(_, gap)| gap);
                    painting.paint_borders(lines.clone(), at, (&borders, joined), items);
                    // Floating objects are placed from the top of the border above the first
                    // line, as in the body.
                    let space = space + top_border.map_or(0.0, border_room);
                    painting.paint_with_space_before(lines.clone(), at, space, items);
                    floats.extend(painting.floats);
                    let (of, drawn) = ((self.document, *paragraph), (&**layout, lines));
                    past_lines(of, drawn, at, (page.width, page.height), self.fonts)
                        .report(self.fonts, &part.location);
                }
                (FramePart::Table(drawn, _) | FramePart::Floating(drawn, _), _) => {
                    let mut table = drawn.items.clone();
                    let to = (at, (at.y.0, at.y.0 + drawn.height.0));
                    self.put_table(&mut table, to, &page, (&part.location, false));
                    items.extend(table);
                }
                (FramePart::Paragraph(..), Content::Table(..)) => {}
            }
        }
        gap_above
    }

    /// Reports, once, that the footnotes in the area `area` of `page`, the first of them
    /// `note`, whose text goes from `top` to `bottom`, run over a floating object or table of
    /// its body that text wraps around.
    fn report_note_over_floats(
        &mut self,
        page: &Page,
        note: NoteId,
        area: &Body,
        (top, bottom): (f64, f64),
    ) {
        let edges = (area.left.0, area.left.0 + area.width.0);
        let mut around = page.exclusions.iter();
        if around.any(|exclusion| exclusion.meets(top, bottom) && reaches_into(exclusion, edges)) {
            self.fonts.report_once(
                ReportKind::FeatureUnsupported,
                &note_location(note),
                "the text of footnotes does not wrap around the floating objects and tables of \
                 the body yet: it runs over or under them"
                    .to_owned(),
            );
        }
    }

    /// Reports, once, that the continuation notice under a part of footnote `note` cut on a
    /// page that holds nothing else is left out, where only the part fits.
    fn report_notice_left_out(&mut self, note: NoteId) {
        self.fonts.report_once(
            ReportKind::Overflow,
            &note_location(note),
            "a continuation notice that does not fit under the part of a footnote cut on a \
             page is left out"
                .to_owned(),
        );
    }

    /// Reports, once, that the rest of footnote `note`, cut on a page of another width than
    /// the next, goes on there from the start of the line its cut falls in.
    fn report_note_width(&mut self, note: NoteId) {
        self.fonts.report_once(
            ReportKind::FeatureUnsupported,
            &note_location(note),
            "the rest of a footnote cut on a page of another width than the next goes on there \
             from the start of the line its cut falls in, which repeats part of that line"
                .to_owned(),
        );
    }

    /// Reports, once, a line or table of footnote `note` too tall for the body of the page
    /// that the rest of the note goes on to, which runs past its bottom.
    fn report_note_past_bottom(&mut self, note: NoteId) {
        let location = note_location(note);
        self.fonts.report_once(
            ReportKind::Overflow,
            &location,
            "a line or table of a footnote taller than the body of its page runs past its \
             bottom"
                .to_owned(),
        );
    }
}

/// Where footnote `note` is in the document.
fn note_location(note: NoteId) -> Location {
    let mut location = Location::default();
    location.push(Step::Field("notes"));
    location.push(Step::Index(note.index()));
    location
}
