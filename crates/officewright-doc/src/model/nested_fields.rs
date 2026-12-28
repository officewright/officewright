//! Which form fields stand inside another field, whatever paragraphs that field spans.

use std::collections::HashSet;

use super::views::FormField;
use super::xml::Span;
use super::{Document, FieldCharKind, Kind, RevisionKind, RunItem};

/// The marks that form fields begin with inside another field of their story, by the
/// elements that hold their data: Word shows nothing of such a form field (MS-OI29500
/// 2.1.473 a, 2.1.474 a). A field may begin and end in paragraphs of its own around it. One
/// that never ends has nothing inside it: a hypothesis until a Word render.
pub(crate) fn nested_form_fields(document: &Document) -> HashSet<Span> {
    let mut nested = HashSet::new();
    let holds_data = |kind: &Kind| match kind {
        Kind::Run { content } => content.iter().any(|item| data(document, item).is_some()),
        _ => false,
    };
    if !document.nodes.iter().any(|node| holds_data(&node.kind)) {
        return nested;
    }
    let sections = &document.sections;
    let body = sections.iter().flat_map(|section| &section.blocks);
    Open::default().walk(document, body, &mut nested);
    let stories = document.stories.iter().map(|story| &story.blocks);
    let text_boxes = document.text_boxes.iter().map(|text_box| &text_box.blocks);
    for blocks in stories.chain(text_boxes) {
        Open::default().walk(document, blocks.iter(), &mut nested);
    }
    nested
}

/// The element of the mark `item` that a field with form field data begins with.
fn data(document: &Document, item: &RunItem) -> Option<Span> {
    match item {
        RunItem::FieldChar {
            kind: FieldCharKind::Begin,
            element,
        } if FormField::new(document, *element).has_data() => Some(*element),
        _ => None,
    }
}

/// The fields open at a place of a story.
#[derive(Default)]
struct Open {
    /// The form fields begun so far that no field around them has ended yet.
    waiting: Vec<Span>,
    /// For each open field, how many form fields were waiting once it had begun: those
    /// after them are inside it.
    fields: Vec<usize>,
}

impl Open {
    /// Goes through the story whose blocks are `blocks`, with a stack, never recursively.
    /// Each form field waits once and is taken once.
    fn walk<'a>(
        mut self,
        document: &'a Document,
        blocks: impl Iterator<Item = &'a u32> + 'a,
        nested: &mut HashSet<Span>,
    ) {
        /// The children left of an open node, and, for a simple field, how many fields
        /// were open before it.
        type Level<'a> = (Box<dyn Iterator<Item = &'a u32> + 'a>, Option<usize>);
        let mut levels: Vec<Level<'a>> = vec![(Box::new(blocks), None)];
        while let Some((children, _)) = levels.last_mut() {
            let Some(&index) = children.next() else {
                // A simple field ends with its content, and so does a field begun in it.
                if let Some((_, Some(before))) = levels.pop() {
                    while self.fields.len() > before {
                        self.end(nested);
                    }
                }
                continue;
            };
            let Some(node) = document.node(index) else {
                continue;
            };
            let mut before = None;
            match &node.kind {
                Kind::Run { content } => {
                    for item in content {
                        self.item(document, item, nested);
                    }
                }
                // Tracked changes are taken as accepted.
                Kind::Revision(revision)
                    if matches!(
                        revision.kind,
                        RevisionKind::Deletion | RevisionKind::MoveFrom
                    ) =>
                {
                    continue;
                }
                Kind::SimpleField { .. } => {
                    before = Some(self.fields.len());
                    self.fields.push(self.waiting.len());
                }
                _ => {}
            }
            levels.push((Box::new(node.children.iter()), before));
        }
    }

    fn item(&mut self, document: &Document, item: &RunItem, nested: &mut HashSet<Span>) {
        match item {
            RunItem::FieldChar {
                kind: FieldCharKind::Begin,
                ..
            } => {
                self.waiting.extend(data(document, item));
                self.fields.push(self.waiting.len());
            }
            RunItem::FieldChar {
                kind: FieldCharKind::End,
                ..
            } => self.end(nested),
            _ => {}
        }
    }

    /// The innermost field ends: the form fields begun in it are inside it.
    fn end(&mut self, nested: &mut HashSet<Span>) {
        if let Some(start) = self.fields.pop() {
            nested.extend(self.waiting.drain(start.min(self.waiting.len())..));
        }
    }
}
