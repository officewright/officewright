//! The numbers of the pages a footnote goes on to: its `PAGE` fields show that of the page
//! they stand on.
//!
//! A footnote is laid out whole for the page of its reference. What of it goes on to a page
//! of another number takes that number: a part with a `PAGE` field there, a paragraph or a
//! table, is laid out again for the page, and the parts below it move where it takes another
//! height. A paragraph cut between two pages keeps the lines that stand on those before, with
//! their numbers, and its text goes on from exactly where they end, so that a number of
//! another width (9 and 10, or viii and ix) neither loses text nor draws any twice. A field
//! that a line break takes apart, such as a number in words, shows the number of the page it
//! starts on to its end. In a column or on a page of another width too, a paragraph laid out
//! for its number goes on from exactly the cut, so every page and column takes the note
//! further, wherever the numbers end its lines.
//!
//! That is a hypothesis until a Word render: no reference has a page number in a footnote
//! that goes on to another page.
//!
//! What stands on a page is all that is laid out again for it, up to [`MAX_NUMBERED`], so a
//! note takes time in proportion to its length, however many pages it goes on over.

use std::ops::Range;
use std::rc::Rc;

use officewright_core::Pt;

use super::footnotes::{At, NoteLayout, note_location};
use super::{
    Content, Flowed, FramePart, PageSink, Pager, box_fields, paragraph_cost, rows_have_page_field,
    table_cost,
};
use crate::ir::NoteId;
use crate::itemize::{FieldValues, Item, Itemized, PageNumber};
use crate::lines::{Line, PieceKind, break_text};
use crate::paragraph::{self, ParagraphLayout};
use crate::report::ReportKind;

/// The most the footnotes that go on to other pages are laid out again in a pass for the
/// numbers of those pages, by [`paragraph_cost`], besides [`NUMBERED_SHARE`] times their own
/// text; past it their `PAGE` fields keep the numbers they show, and that is reported. A
/// paragraph is laid out again whole on each page it goes on to, so without it one that goes
/// on over many pages would cost its length on every one.
pub(super) const MAX_NUMBERED: usize = 1 << 20;

/// How many times the text of the footnotes they may be laid out again besides
/// [`MAX_NUMBERED`]: each paragraph is once for the page it stands on, and once more for each
/// page it goes on to.
pub(super) const NUMBERED_SHARE: usize = 4;

/// A paragraph or a table of a note laid out: how far down it its lines start, with its
/// height after the last (a table has its height alone), and what its `PAGE` fields show.
/// Every page a note goes on over asks for places in it, so they are not added up from its
/// first line each time (#910).
pub(super) struct LaidPart {
    pub(super) frame: FramePart,
    pub(super) down: Vec<f64>,
    /// The `PAGE` fields of a paragraph's own text, in order: the bytes of the break text
    /// each takes, and what it shows.
    fields: Vec<(Range<usize>, PageNumber)>,
    /// What every `PAGE` field shows, those in a table and in text boxes too, with the line
    /// it starts on, that of the object that shows the box; a table's are on line 0.
    shown: Vec<(usize, PageNumber)>,
}

impl LaidPart {
    /// `part` laid out as `frame` with the field values `values`.
    pub(super) fn new(part: &Flowed<'_>, frame: FramePart, values: &FieldValues) -> Self {
        let mut fields = Vec::new();
        let mut shown = Vec::new();
        let down = match (&frame, &part.content) {
            (FramePart::Paragraph(layout, _), _) => {
                let earlier = values.earlier.iter().cloned();
                let numbers = earlier.chain(std::iter::repeat_with(|| values.number()));
                fields = in_break_text(&layout.itemized).zip(numbers).collect();
                shown.extend(fields.iter().map(|(field, number)| {
                    let line = layout
                        .lines
                        .partition_point(|line| line.range.end <= field.start);
                    (
                        line.min(layout.lines.len().saturating_sub(1)),
                        number.clone(),
                    )
                }));
                shown.extend(box_lines(layout).map(|line| (line, values.number())));
                shown.sort_by_key(|(line, _)| *line);
                let mut down = 0.0;
                let ends = layout.lines.iter().map(|line| {
                    down += line.advance();
                    down
                });
                std::iter::once(0.0).chain(ends).collect()
            }
            (_, content) => {
                if let Content::Table(table, _) = content {
                    if rows_have_page_field(table.rows()) {
                        shown.push((0, values.number()));
                    }
                }
                vec![frame.height()]
            }
        };
        Self {
            frame,
            down,
            fields,
            shown,
        }
    }

    /// Its height.
    pub(super) fn height(&self) -> f64 {
        self.down.last().copied().unwrap_or(0.0)
    }

    /// Its lines, where it is a paragraph.
    pub(super) fn lines(&self) -> Option<&[Line]> {
        match &self.frame {
            FramePart::Paragraph(layout, _) => Some(&layout.lines),
            _ => None,
        }
    }

    /// Whether a `PAGE` field shows a number.
    pub(super) fn has_number(&self) -> bool {
        !self.shown.is_empty()
    }

    /// Whether a `PAGE` field on lines `lines` shows another number than `number`.
    fn shows_other(&self, lines: Range<usize>, number: &PageNumber) -> bool {
        let first = self.shown.partition_point(|(line, _)| *line < lines.start);
        self.shown
            .iter()
            .skip(first)
            .take_while(|(line, _)| *line < lines.end)
            .any(|(_, shown)| shown != number)
    }

    /// Byte `at` of its break text in that of `other`, the same paragraph laid out with other
    /// numbers: as far after the same field, or in it.
    pub(super) fn byte_in(&self, at: usize, other: &LaidPart) -> usize {
        let before = self.fields.partition_point(|(field, _)| field.start < at);
        let Some(((here, _), (there, _))) = before
            .checked_sub(1)
            .and_then(|last| self.fields.get(last).zip(other.fields.get(last)))
        else {
            return at;
        };
        match at.checked_sub(here.end) {
            Some(past) => there.end + past,
            None => there.end.min(there.start + (at - here.start)),
        }
    }

    /// Whether line `line` of a paragraph starts inside the number a `PAGE` field shows.
    fn starts_in_number(&self, line: usize) -> bool {
        self.lines()
            .and_then(|lines| lines.get(line))
            .is_some_and(|line| self.in_number(line.range.start))
    }

    /// Whether byte `at` of its break text is inside the number a `PAGE` field shows.
    fn in_number(&self, at: usize) -> bool {
        let before = self.fields.partition_point(|(field, _)| field.start < at);
        before
            .checked_sub(1)
            .and_then(|last| self.fields.get(last))
            .is_some_and(|(field, _)| at < field.end)
    }
}

/// The bytes of the break text that each `PAGE` field of `itemized` takes, in order.
fn in_break_text(itemized: &Itemized) -> impl Iterator<Item = Range<usize>> {
    let starts = if itemized.page_fields.is_empty() {
        Vec::new()
    } else {
        break_text(itemized).1
    };
    let runs = itemized.items.iter().zip(starts);
    let mut runs = runs.filter_map(|(item, start)| match item {
        Item::Text(run) => Some((run.range.clone(), start)),
        _ => None,
    });
    let mut run = runs.next();
    let mut fields = Vec::with_capacity(itemized.page_fields.len());
    for field in &itemized.page_fields {
        while run
            .as_ref()
            .is_some_and(|(text, _)| text.end <= field.start)
        {
            match runs.next() {
                Some(next) => run = Some(next),
                // An empty field at the paragraph's end.
                None => break,
            }
        }
        let start = run.as_ref().map_or(0, |(text, start)| {
            start + field.start.saturating_sub(text.start)
        });
        fields.push(start..start + field.len());
    }
    fields.into_iter()
}

/// The lines of `layout` that hold an object with a text box in which a `PAGE` field shows
/// text.
fn box_lines(layout: &ParagraphLayout) -> impl Iterator<Item = usize> {
    let boxes = box_fields(layout);
    let mut lines = Vec::new();
    if !boxes.is_empty() {
        for (index, line) in layout.lines.iter().enumerate() {
            let shows = |piece: &crate::lines::Piece| matches!(piece.kind, PieceKind::Object { item, .. } if boxes.contains(&item));
            if line.pieces.iter().any(shows) {
                lines.push(index);
            }
        }
    }
    lines.into_iter()
}

/// A part of a note laid out again for the page the note goes on to: its place among the
/// note's parts, and how much taller it and those laid out again before it make what is above
/// the part after it.
#[derive(Clone)]
pub(super) struct Renumbered {
    pub(super) part: usize,
    pub(super) laid: Rc<LaidPart>,
    pub(super) taller: f64,
}

impl<'d, S: PageSink> Pager<'d, '_, '_, S> {
    /// `layout`, footnote `note`'s, as the current page, one of section `section`, shows it from
    /// `from` on: with the page's number in the `PAGE` fields that stand on it. Those are the
    /// ones within `room`, what the rests of notes before this one leave of the page's body,
    /// and those of the first line or table where it is the `first` of them, which goes there
    /// all the same. Takes from `room` what the note goes on with.
    ///
    /// On a page of another width than the one before, `layout` is the note at that width, and
    /// `cut` the layout and the place the note is cut at, whose line `from` starts. Where the
    /// paragraph cut is laid out again it goes on from the cut itself: `from` is that place
    /// then, and `cut` taken.
    pub(super) fn numbered_layout(
        &mut self,
        layout: Rc<NoteLayout<'d>>,
        (note, from, cut): (NoteId, &mut At, &mut Option<(Rc<NoteLayout<'d>>, At)>),
        section: usize,
        (room, first): (&mut f64, bool),
    ) -> Rc<NoteLayout<'d>> {
        let left = *room;
        if left <= 0.0 && !first {
            return layout;
        }
        let values = FieldValues {
            note: Some(note),
            ..self.field_values(section)
        };
        let number = values.number();
        // The layout, once a part of it is laid out again.
        let mut again: Option<NoteLayout<'d>> = None;
        for part in from.part..layout.end().part {
            let laid = again.as_ref().unwrap_or(&layout);
            let at = At {
                part,
                line: if part == from.part { from.line } else { 0 },
            };
            let above = laid.top(at) - laid.top(*from);
            if part > from.part && above >= left {
                break;
            }
            let Some((flowed, old, _)) = laid.part(part) else {
                break;
            };
            // The lines that may stand on the page as they are.
            let top = old.down.get(at.line).copied().unwrap_or(0.0);
            let fit = old
                .down
                .partition_point(|down| down - top + above < left)
                .max(at.line + 1);
            let before = cut
                .as_ref()
                .filter(|_| part == from.part)
                .and_then(|(layout, cut)| Some((layout.part(part)?.1, cut.line)));
            // A number taken apart ends as it starts, on the page before.
            let split = before.is_some_and(|(before, line)| {
                before.starts_in_number(line) || old.starts_in_number(at.line)
            });
            if !split && !old.shows_other(at.line..fit, &number) {
                continue;
            }
            let (kept, line) = before.unwrap_or((old, at.line));
            let Some(new) = self.part_from(flowed, (kept, line), (&values, layout.width())) else {
                self.report_numbers_kept(note);
                break;
            };
            let mut next = match again.take() {
                Some(again) => again,
                None => layout.going_on(*from),
            };
            next.replace(part, Rc::new(new));
            again = Some(next);
            if part == from.part {
                from.line = line;
                *cut = None;
            }
        }
        let layout = again.map_or(layout, Rc::new);
        #[cfg(test)]
        {
            self.numbered_held = self.numbered_held.max(layout.renumbered());
        }
        *room = left - layout.between(*from, layout.end());
        layout
    }

    /// `part` of a footnote, laid out as `old`, laid out again `width` wide with the field
    /// values `values` of the page its line `line` goes on to, those before kept with the
    /// numbers they show; `None` past what the footnotes may be laid out again.
    fn part_from(
        &mut self,
        part: &Flowed<'d>,
        (old, line): (&LaidPart, usize),
        (values, width): (&FieldValues, f64),
    ) -> Option<LaidPart> {
        let cost = match &part.content {
            Content::Paragraph(paragraph, _) => paragraph_cost(self.document, paragraph, true),
            Content::Table(table, _) => table_cost(self.document, table),
        };
        if cost > self.number_budget {
            self.number_budget = 0;
            return None;
        }
        let kept = old.lines().and_then(|lines| lines.get(..line));
        let kept = kept.unwrap_or(&[]);
        let end = kept.last().map_or(0, |line| line.range.end);
        let earlier = old
            .fields
            .iter()
            .take_while(|(field, _)| field.start < end)
            .map(|(_, number)| number.clone())
            .collect();
        let values = FieldValues {
            // The note's text is that of its own section wherever it goes on.
            section_pages: self.totals.section(part.section),
            earlier,
            ..values.clone()
        };
        let frame = match &part.content {
            Content::Paragraph(paragraph, label) if !kept.is_empty() => {
                FramePart::paragraph(paragraph::lay_out_rest(
                    self.document,
                    (paragraph, label.as_ref()),
                    Pt(width),
                    (&mut *self.fonts, &mut *self.shaper),
                    (&part.location, &values),
                    kept.to_vec(),
                ))
            }
            _ => self.frame_part(part, &values, Pt(width)),
        };
        self.number_budget = self.number_budget.saturating_sub(cost.max(frame.held()));
        #[cfg(test)]
        {
            self.numbered += 1;
        }
        Some(LaidPart::new(part, frame, &values))
    }

    /// Reports, once, that the `PAGE` fields of footnote `note` that go on to more pages keep
    /// the numbers they show.
    fn report_numbers_kept(&mut self, note: NoteId) {
        self.fonts.report_once(
            ReportKind::Overflow,
            &note_location(note),
            format!(
                "footnotes that go on to other pages are laid out again for the numbers of those \
                 pages up to {MAX_NUMBERED} characters and pieces and {NUMBERED_SHARE} times the \
                 text of the footnotes: the PAGE fields after show the number of a page before"
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::NumberFormat;
    use crate::tables::Drawn;

    #[test]
    fn a_place_in_a_note_is_as_far_after_or_in_the_same_page_number_with_another() {
        // Two numbers ten bytes long, as in words, at bytes 5 and 30, and the same text with
        // numbers of three bytes and of twelve.
        let part = |fields: [Range<usize>; 2]| {
            let number = PageNumber {
                page: 1,
                format: NumberFormat::Decimal,
            };
            LaidPart {
                frame: FramePart::Floating(Drawn::default(), (0.0, 0.0)),
                down: vec![0.0],
                fields: fields.map(|field| (field, number.clone())).into(),
                shown: Vec::new(),
            }
        };
        let here = part([5..15, 30..40]);
        let shorter = part([5..8, 23..26]);
        let longer = part([5..17, 32..44]);
        for (at, in_shorter, in_longer) in [
            (0, 0, 0),
            // Before the first number, in it, at its end and after it.
            (5, 5, 5),
            (7, 7, 7),
            (12, 8, 12),
            (15, 8, 17),
            (20, 13, 22),
            // The same of the second.
            (30, 23, 32),
            (32, 25, 34),
            (38, 26, 40),
            (45, 31, 49),
        ] {
            assert_eq!(here.byte_in(at, &shorter), in_shorter, "{at}");
            assert_eq!(here.byte_in(at, &longer), in_longer, "{at}");
        }
    }

    #[test]
    fn a_place_is_in_a_number_between_its_first_letter_and_its_last() {
        let number = PageNumber {
            page: 1,
            format: NumberFormat::Decimal,
        };
        let part = LaidPart {
            frame: FramePart::Floating(Drawn::default(), (0.0, 0.0)),
            down: vec![0.0],
            fields: [5..15, 30..32].map(|field| (field, number.clone())).into(),
            shown: Vec::new(),
        };
        let inside: Vec<usize> = (0..40).filter(|&at| part.in_number(at)).collect();
        let expected: Vec<usize> = (6..15).chain([31]).collect();
        assert_eq!(inside, expected);
    }
}
