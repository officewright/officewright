//! Which tables are joined into one, as Word lays them out: those that follow each other
//! with nothing between them (#701), though the copy Word saves keeps those of different
//! styles apart. Worked out once, when the document is read, for the formatting in effect,
//! which counts the rows of joined tables of one style through them all, and for the
//! translation into the layout IR, which makes one table of them.

use std::collections::HashMap;

use super::views::{through_containers, through_wrappers};
use super::{Document, Kind, StoryKind, Table};

/// The tables of a document that Word joins, of every story and at every depth.
#[derive(Debug, Default)]
pub(crate) struct JoinedTables {
    /// The tables joined into each table made of more than one, in document order.
    runs: Vec<Box<[u32]>>,
    /// For each of these tables, by its node, where its run is among `runs`.
    run_of: HashMap<u32, usize>,
}

impl JoinedTables {
    /// Finds the joined tables of `document`, reading each list of blocks once.
    ///
    /// Tables are joined when they follow each other in one list of blocks: a section's, a
    /// header's or footer's, a note's, a text box's, a cell's or a content control's. A
    /// custom XML element (`w:customXml`) is seen through, and anything else between two
    /// tables keeps them apart, be it an empty paragraph, a content control or a bookmark.
    /// So does floating: Word's re-saved copies of `business/form-gsa-reseller-form.docx`
    /// and `form-gsa-pacs-series-form.docx` keep a table and the floating table after it
    /// apart. A floating table is kept apart from the table after it too, which no
    /// reference shows yet. The position that makes a table float is ignored in notes; that
    /// Word ignores it in text boxes too is #1041.
    pub(crate) fn of(document: &Document) -> Self {
        let mut joined = Self::default();
        let sections = document.sections.iter();
        let body = sections.map(|section| (&section.blocks, false));
        let stories = document.stories.iter().map(|story| {
            let in_note = matches!(story.kind, StoryKind::Note { .. });
            (&story.blocks, in_note)
        });
        let text_boxes = document.text_boxes.iter();
        let text_boxes = text_boxes.map(|text_box| (&text_box.blocks, false));
        for (blocks, in_note) in body.chain(stories).chain(text_boxes) {
            joined.find(document, blocks, in_note);
        }
        joined
    }

    /// Finds the joined tables among `blocks` and in what they hold, with a stack, never
    /// recursively.
    fn find(&mut self, document: &Document, blocks: &[u32], in_note: bool) {
        let mut lists = vec![blocks];
        let mut run = Vec::new();
        while let Some(list) = lists.pop() {
            for index in through_wrappers(document, list) {
                let Some(node) = document.node(index) else {
                    continue;
                };
                match node.kind {
                    Kind::Table { .. } => {
                        run.push(index);
                        // The cells, through the rows: neither holds blocks of its own.
                        for row in through_containers(document, &node.children) {
                            let row = document.node(row);
                            let row = row.filter(|row| matches!(row.kind, Kind::Row));
                            let children = row.map_or(&[][..], |row| &row.children);
                            let cells = through_containers(document, children)
                                .filter_map(|cell| document.node(cell))
                                .filter(|cell| matches!(cell.kind, Kind::Cell));
                            lists.extend(cells.map(|cell| cell.children.as_slice()));
                        }
                        continue;
                    }
                    Kind::ContentControl { .. } => lists.push(&node.children),
                    _ => {}
                }
                self.end(document, &mut run, in_note);
            }
            self.end(document, &mut run, in_note);
        }
    }

    /// Ends a run of tables that follow each other, and keeps those of them that are
    /// joined.
    fn end(&mut self, document: &Document, run: &mut Vec<u32>, in_note: bool) {
        if run.len() > 1 {
            // Word ignores the position of a table in a note (MS-OI29500 §17.4.57(b)).
            let floats = |&index: &u32| {
                !in_note
                    && Table::at(document, index)
                        .and_then(|table| table.properties().position)
                        .is_some_and(|position| position.floats())
            };
            for tables in run.split(floats).filter(|tables| tables.len() > 1) {
                let place = self.runs.len();
                self.run_of
                    .extend(tables.iter().map(|&table| (table, place)));
                self.runs.push(tables.into());
            }
        }
        run.clear();
    }

    /// The tables joined with the table `index`, itself among them, in document order;
    /// none for a table that is not joined.
    pub(crate) fn run(&self, index: u32) -> Option<&[u32]> {
        let run = self.runs.get(*self.run_of.get(&index)?)?;
        Some(run)
    }
}
