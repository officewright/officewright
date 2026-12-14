//! Hidden runs and paragraphs in the translation into the layout IR: the objects of hidden
//! runs, which Word does not draw, are left out as their text is, and so are paragraphs
//! hidden whole, which Word gives no room.

use officewright_layout::ir;

use super::drawing::{floating_picture, inline_picture, with_images};
use super::layout::{paragraphs, translate};
use super::vml::{floating_vml_picture, inline_vml_picture, object_preview, pict};

/// `run`, a run as the helpers write it, hidden (`w:vanish`).
fn hidden(run: &str) -> String {
    assert!(run.starts_with("<w:r>"), "{run}");
    run.replacen("<w:r>", "<w:r><w:rPr><w:vanish/></w:rPr>", 1)
}

#[test]
fn leaves_out_the_objects_of_hidden_runs() {
    // Word's reference of word-rules/E-hidden-pictures.docx draws no picture of a hidden
    // run, DrawingML or VML, in the line or floating, and gives it no room (#447).
    let body = format!(
        "<w:p>{}{}{}{}{}{}{}</w:p>",
        inline_picture("rIdPng"),
        hidden(&inline_picture("rIdPng")),
        hidden(&floating_picture("rIdJpeg")),
        hidden(&inline_vml_picture("rIdPng")),
        hidden(&floating_vml_picture("rIdJpeg")),
        hidden(&object_preview("rIdPng", "width:72pt;height:36pt")),
        // A box would list what it has that the IR does not hold: a turn, here.
        hidden(&pict(
            r#"<v:shape style="width:80pt;height:14pt;rotation:30"><v:textbox><w:txbxContent><w:p/></w:txbxContent></v:textbox></v:shape>"#
        )),
    );
    let translation = translate(&with_images(&body));
    let objects: Vec<&ir::Inline> = paragraphs(&translation)[0]
        .inlines()
        .iter()
        .filter(|inline| matches!(inline, ir::Inline::Object(_) | ir::Inline::Anchored(_)))
        .collect();
    // Only the shown picture, the first.
    assert_eq!(objects.len(), 1, "{objects:?}");
    let ir::Inline::Object(shown) = objects[0] else {
        panic!("the shown picture is in the line: {:?}", objects[0]);
    };
    assert!(matches!(shown.content(), ir::ObjectContent::Picture(_)));
    assert!(
        translation.left_out().is_empty(),
        "{:?}",
        translation.left_out()
    );
}

/// A paragraph of `text` in a run hidden or not, its mark hidden or not, with these more
/// paragraph properties.
fn paragraph(text: &str, run_hidden: bool, mark_hidden: bool, properties: &str) -> String {
    let vanish = |on: bool| if on { "<w:rPr><w:vanish/></w:rPr>" } else { "" };
    format!(
        r#"<w:p><w:pPr>{properties}{}</w:pPr><w:r>{}<w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#,
        vanish(mark_hidden),
        vanish(run_hidden)
    )
}

/// The text of each block of `blocks`, an empty string for a table.
fn texts(blocks: &[ir::Block]) -> Vec<String> {
    blocks
        .iter()
        .map(|block| match block {
            ir::Block::Paragraph(paragraph) => paragraph
                .inlines()
                .iter()
                .filter_map(|inline| match inline {
                    ir::Inline::Text { text, .. } => Some(&**text),
                    _ => None,
                })
                .collect(),
            _ => String::new(),
        })
        .collect()
}

#[test]
fn leaves_out_a_paragraph_hidden_whole_but_the_last_of_its_blocks() {
    // Word lays out a paragraph hidden whole, its mark too, with no room (#666); the last
    // of a story or a cell stays, which the IR needs.
    let body = [
        paragraph("Before", false, false, ""),
        paragraph("Hidden", true, true, ""),
        paragraph("After", false, false, ""),
        format!(
            "<w:tbl><w:tblGrid><w:gridCol w:w=\"2000\"/></w:tblGrid><w:tr><w:tc>{}{}{}</w:tc></w:tr></w:tbl>",
            paragraph("Hidden in a cell", true, true, ""),
            paragraph("Shown in a cell", false, false, ""),
            paragraph("Hidden last in a cell", true, true, "")
        ),
        paragraph("Hidden last", true, true, ""),
    ]
    .concat();
    let translation = translate(&super::open(&body));
    let blocks = translation.document().sections()[0].blocks();
    assert_eq!(texts(blocks), ["Before", "After", "", "Hidden last"]);
    let ir::Block::Table(table) = &blocks[2] else {
        panic!("a table");
    };
    assert_eq!(
        texts(table.rows()[0].cells()[0].blocks()),
        ["Shown in a cell", "Hidden last in a cell"]
    );
}

#[test]
fn keeps_a_paragraph_that_shows_something_or_counts_in_a_list() {
    let numbering = r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>"#;
    let body = [
        // Its mark hidden, its text shown; its text hidden, its mark shown.
        paragraph("Shown text", false, true, ""),
        paragraph("Hidden text", true, false, ""),
        // A list item, which Word may count; a bookmark, which a link may go to.
        paragraph("Hidden item", true, true, numbering),
        r#"<w:p><w:pPr><w:rPr><w:vanish/></w:rPr></w:pPr><w:bookmarkStart w:id="1" w:name="mark"/><w:r><w:rPr><w:vanish/></w:rPr><w:t>Hidden mark</w:t></w:r><w:bookmarkEnd w:id="1"/></w:p>"#.to_owned(),
        paragraph("End", false, false, ""),
    ]
    .concat();
    let numbering_part = format!(
        r#"<w:numbering xmlns:w="{}"><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#,
        super::W
    );
    let document = super::with_parts(&body, &[("numbering", "numbering.xml", numbering_part)]);
    let translation = translate(&document);
    let blocks = translation.document().sections()[0].blocks();
    assert_eq!(
        texts(blocks),
        [
            "Shown text",
            "Hidden text",
            "Hidden item",
            "Hidden mark",
            "End"
        ]
    );
}

#[test]
fn takes_back_what_a_paragraph_left_out_listed() {
    // A text frame is listed once, where it is first laid out: not at a paragraph hidden
    // whole that is left out, whose place the next block takes.
    let frame = r#"<w:framePr w:w="2000" w:hAnchor="page"/>"#;
    let body = [
        paragraph("Hidden framed", true, true, frame),
        paragraph("Plain", false, false, ""),
        paragraph("Framed", false, false, frame),
    ]
    .concat();
    let translation = translate(&super::open(&body));
    let entries: Vec<String> = translation
        .left_out()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert!(
        entries[0].contains("sections[0].blocks[1]") && entries[0].contains("a text frame"),
        "{entries:?}"
    );
    // A table that follows one takes its place, and keeps what it lists.
    let table = [
        paragraph("Hidden framed", true, true, frame),
        r#"<w:tbl><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:tcFitText/></w:tcPr><w:p/></w:tc></w:tr></w:tbl>"#.to_owned(),
        paragraph("Plain", false, false, ""),
    ]
    .concat();
    let translation = translate(&super::open(&table));
    let entries: Vec<String> = translation
        .left_out()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert!(
        entries[0].contains("sections[0].blocks[0]") && entries[0].contains("text fitting"),
        "{entries:?}"
    );
    // Its mark deleted as a tracked change too, it is left out, joined to nothing.
    let deleted = [
        r#"<w:p><w:pPr><w:rPr><w:vanish/><w:del w:id="1" w:author="a" w:date="2026-01-01T00:00:00Z"/></w:rPr></w:pPr><w:r><w:rPr><w:vanish/></w:rPr><w:t>Hidden, mark deleted</w:t></w:r></w:p>"#.to_owned(),
        paragraph("Plain", false, false, ""),
    ]
    .concat();
    let translation = translate(&super::open(&deleted));
    assert_eq!(
        texts(translation.document().sections()[0].blocks()),
        ["Plain"]
    );
    assert!(
        translation.left_out().is_empty(),
        "{:?}",
        translation.left_out()
    );
    // Hidden whole and left out, it lists nothing.
    let alone = [
        paragraph("Hidden framed", true, true, frame),
        paragraph("Plain", false, false, ""),
    ]
    .concat();
    assert!(translate(&super::open(&alone)).left_out().is_empty());
}
