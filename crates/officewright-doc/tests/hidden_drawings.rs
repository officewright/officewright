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
    // the line; case 05: the visible floating picture; case 13: the picture hidden only on
    // its wp:anchor. Word shows none of the hidden floating drawings of cases 06 to 11,
    // nor the hidden VML picture of case 12.
    assert_eq!(
        with_objects,
        [
            (1, vec!["picture"]),
            (3, vec!["picture"]),
            (5, vec!["text box"]),
            (9, vec!["floating picture"]),
            (25, vec!["floating picture"]),
        ]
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
    // Only the shape in the line is left out, which Word does not draw but gives room;
    // no text wraps around a hidden drawing left out, so nothing says it does not.
    let left_out: Vec<&str> = translation
        .left_out()
        .iter()
        .map(|entry| entry.message())
        .collect();
    assert_eq!(
        left_out,
        ["a drawing that shows no picture (a shape, chart or group) is left out"]
    );
}
