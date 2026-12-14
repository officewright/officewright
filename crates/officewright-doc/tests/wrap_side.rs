//! The side text wraps on around the floating pictures of `word-rules/E-wrap-square.docx`
//! (DrawingML's `wrapText`) and `word-rules/E-wrap-vml.docx` (VML's `side`), as the
//! translation passes it into the layout IR: Word's renders put the text of each case on
//! the side it names. It reads `tests/corpus` at the root of the repository, so it is left
//! out of the published crate.
#![cfg(feature = "pdf")]

use std::path::Path;

use officewright_doc::Document;
use officewright_layout::ir;

/// The rule document `name` of the committed corpus.
fn open(name: &str) -> officewright_doc::Result<Document> {
    Document::open(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus/word-rules")
            .join(name),
    )
}

/// How text wraps around each floating object of the body of `document`, in order.
fn wraps(document: &Document) -> Vec<(ir::Wrap, ir::WrapSide)> {
    let translation = document.to_layout_ir();
    translation
        .document()
        .sections()
        .iter()
        .flat_map(ir::Section::blocks)
        .filter_map(|block| match block {
            ir::Block::Paragraph(paragraph) => Some(paragraph.inlines()),
            _ => None,
        })
        .flatten()
        .filter_map(|inline| match inline {
            ir::Inline::Anchored(object) => Some((object.wrap(), object.wrap_side())),
            _ => None,
        })
        .collect()
}

#[test]
fn passes_on_the_side_each_drawingml_picture_names() {
    use ir::WrapSide::{BothSides, Largest, Left, Right};
    // Cases 04 to 06 write wrapText largest, left and right; the others bothSides.
    let sides = [
        BothSides, BothSides, BothSides, Largest, Left, Right, BothSides, BothSides, BothSides,
        BothSides,
    ];
    let expected: Vec<(ir::Wrap, ir::WrapSide)> = sides
        .into_iter()
        .map(|side| (ir::Wrap::Square, side))
        .collect();
    assert_eq!(wraps(&open("E-wrap-square.docx").unwrap()), expected);
}

#[test]
fn passes_on_the_side_each_vml_picture_names() {
    use ir::Wrap::{None, Square, Through, Tight, TopAndBottom};
    use ir::WrapSide::{BothSides, Left};
    // Case 06 writes side="left"; the others write no side, and case 09 no w10:wrap.
    assert_eq!(
        wraps(&open("E-wrap-vml.docx").unwrap()),
        [
            (Square, BothSides),
            (Square, BothSides),
            (Tight, BothSides),
            (Tight, BothSides),
            (TopAndBottom, BothSides),
            (Square, Left),
            (Square, BothSides),
            (Through, BothSides),
            (None, BothSides),
        ]
    );
}
