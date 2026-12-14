//! Drawings marked hidden (`wp:docPr`'s `hidden`) translated as Word's reference of
//! `word-rules/E-hidden-drawings.docx` shows them (#592). It reads `tests/corpus` at the
//! root of the repository, so it is left out of the published crate.
#![cfg(feature = "pdf")]

use std::path::Path;

use officewright_doc::Document;
use officewright_layout::ir;

#[test]
fn shows_hidden_drawings_as_word_does() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus/word-rules/E-hidden-drawings.docx");
    let translation = Document::open(path).unwrap().to_layout_ir();
    let blocks = translation.document().sections()[0].blocks();
    // What each paragraph of the document shows: its objects, by kind.
    let shown: Vec<Vec<&str>> = blocks
        .iter()
        .map(|block| match block {
            ir::Block::Paragraph(paragraph) => paragraph
                .inlines()
                .iter()
                .filter_map(|inline| {
                    let (content, floating) = match inline {
                        ir::Inline::Object(object) => (object.content(), false),
                        ir::Inline::Anchored(object) => (object.content(), true),
                        _ => return None,
                    };
                    Some(match (content, floating) {
                        (ir::ObjectContent::Picture(_), false) => "picture",
                        (ir::ObjectContent::Picture(_), true) => "floating picture",
                        (ir::ObjectContent::TextBox(_), false) => "text box",
                        (ir::ObjectContent::TextBox(_), true) => "floating text box",
                        _ => "other",
                    })
                })
                .collect(),
            _ => Vec::new(),
        })
        .collect();
    let with_objects: Vec<(usize, Vec<&str>)> = shown
        .into_iter()
        .enumerate()
        .filter(|(_, kinds)| !kinds.is_empty())
        .collect();
    // Cases 01 and 02: the pictures in the line, hidden or not; case 03: the text box in
    // the line; case 04: the room of the hidden shape in the line, an empty box; case 05:
    // the visible floating picture; case 13: the picture hidden only on its wp:anchor.
    // Word shows none of the hidden floating drawings of cases 06 to 11, nor the hidden
    // VML picture of case 12.
    assert_eq!(
        with_objects,
        [
            (1, vec!["picture"]),
            (3, vec!["picture"]),
            (5, vec!["text box"]),
            (7, vec!["text box"]),
            (9, vec!["floating picture"]),
            (25, vec!["floating picture"]),
        ]
    );
    // Word keeps the room of the hidden shape in the line and draws nothing of it.
    let ir::Block::Paragraph(paragraph) = &blocks[7] else {
        panic!("case 04's paragraph");
    };
    let Some(ir::Inline::Object(object)) = paragraph
        .inlines()
        .iter()
        .find(|inline| matches!(inline, ir::Inline::Object(_)))
    else {
        panic!("case 04's room");
    };
    let ir::ObjectContent::TextBox(room) = object.content() else {
        panic!("an empty box");
    };
    assert!(room.blocks().is_empty());
    assert_eq!((room.fill(), room.outline()), (None, None));
    assert_eq!(
        (object.size().width(), object.size().height()),
        (officewright_core::Pt(72.0), officewright_core::Pt(36.0))
    );
    // Word draws the hidden text box's text, not its fill and outline.
    let ir::Block::Paragraph(paragraph) = &blocks[5] else {
        panic!("case 03's paragraph");
    };
    let Some(ir::Inline::Object(object)) = paragraph
        .inlines()
        .iter()
        .find(|inline| matches!(inline, ir::Inline::Object(_)))
    else {
        panic!("case 03's box");
    };
    let ir::ObjectContent::TextBox(text_box) = object.content() else {
        panic!("a text box");
    };
    assert_eq!((text_box.fill(), text_box.outline()), (None, None));
    // Its text keeps the room of its 0.5 pt line, half of it inside the frame, though the
    // line is not drawn (from the review of #738: Word's "Box" starts at 215.45 pt, 220.22
    // pt): 7.2 and 3.6 pt of insets and 0.25 pt more.
    let insets = text_box.insets();
    assert_eq!(
        (insets.left(), insets.top()),
        (officewright_core::Pt(7.45), officewright_core::Pt(3.85))
    );
    // Nothing is left out: Word draws nothing of a hidden drawing that is no picture or
    // text box, and no text wraps around a hidden floating one.
    assert!(translation.left_out().is_empty());
}
