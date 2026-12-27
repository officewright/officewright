//! Endnotes: their texts in the flow of the body, under their separator, after the last
//! line of the document (design 6.8).
//!
//! The notes follow the text as more paragraphs and tables of it would, in the order of
//! their references, as Word's render of `E-endnote-doc-end.docx` shows (case 02: the
//! separator right under the last line of the last page, then notes i to iii one under the
//! other), and so go on over pages by the body's rules: those of `E-endnote-doc-end-full.docx`
//! go with their separator to a page after the last, full one.
//!
//! Hypotheses until a Word render: the space after the text's last paragraph meets the
//! separator's space before as between two paragraphs; a page break that ends the text's
//! last paragraph sends the notes to the next page; the separator is kept on the page of
//! the first lines under it, as that of footnotes is; footnotes stay at the bottom of a page
//! that endnotes share with them; the list numbers of each note count from their start, as
//! those of a footnote do; a note whose only references are hidden is left out with them;
//! and the older modes place endnotes as mode 15 does, the only one a render shows.

use std::collections::HashSet;

use super::{Flowed, Walk, report_list_formats};
use crate::error::Result;
use crate::fonts::Fonts;
use crate::ir::{Block, Document, Inline, MAX_TABLE_DEPTH, NoteId, NoteKind, NotePosition};
use crate::itemize::{computed, hidden};
use crate::lists::Counters;
use crate::report::{Location, Step};

/// What of the endnotes a paragraph or table of the flow is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Endnote {
    /// Of the separator above them.
    Separator,
    /// Of this note.
    Note(NoteId),
}

/// The endnotes of the sections walked so far that wait for the end of the document.
#[derive(Default)]
pub(super) struct Endnotes {
    seen: HashSet<NoteId>,
    waiting: Vec<NoteId>,
}

impl Endnotes {
    /// Takes the endnotes that the body's text of section `section` of `document`
    /// references for the first time.
    pub(super) fn collect(&mut self, document: &Document, section: usize) {
        let Some(section) = document.sections().get(section) else {
            return;
        };
        if section.endnotes().position() == NotePosition::DocumentEnd {
            self.blocks(document, section.blocks(), 0);
        }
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
        let mut story = |blocks: &'d [Block], steps: &[Step], endnote: Endnote| -> Result<()> {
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
            }
            report_list_formats(&counters, fonts);
            Ok(())
        };
        let separator = document.note_separators(NoteKind::Endnote).separator();
        story(
            separator,
            &[Step::Field("endnote_separators"), Step::Field("separator")],
            Endnote::Separator,
        )?;
        for id in self.waiting.drain(..) {
            let blocks = document.note(id).map_or(&[][..], |note| note.blocks());
            story(
                blocks,
                &[
                    Step::Field("notes"),
                    Step::Index(id.index()),
                    Step::Field("blocks"),
                ],
                Endnote::Note(id),
            )?;
        }
        Ok(())
    }
}
